<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { page } from '$app/state';
	import { env } from '$env/dynamic/public';
	import {
		Braces,
		Copy,
		Eraser,
		List,
		Maximize2,
		Minimize2,
		PanelBottom,
		PanelLeft,
		Pencil,
		Plus,
		Power,
		Search,
		Settings,
		Trash2,
		X
	} from 'lucide-svelte';
	import PlaygroundEditor from '$lib/components/PlaygroundEditor.svelte';
	import PlaygroundFiles from '$lib/components/PlaygroundFiles.svelte';
	import PlaygroundShell from '$lib/components/PlaygroundShell.svelte';
	import PlaygroundOutput, { type OutputLine } from '$lib/components/PlaygroundOutput.svelte';
	import QuickOpen from '$lib/components/QuickOpen.svelte';
	import { ensureDirAll, sortedFileList, writeFile } from '$lib/playground/vfs';
	import {
		FONT_SIZE_KEY,
		MODE_KEY,
		TERM_H_DEFAULT,
		TERM_H_KEY,
		TREE_W_DEFAULT,
		TREE_W_KEY,
		clampTermH,
		clampTreeW,
		parseStoredPx
	} from '$lib/playground/panes';
	import FullOsPopup from '$lib/components/FullOsPopup.svelte';
	import { filesFromProject, mergeSnapshots } from '$lib/playground/fullos/sync';
	import {
		bootStatusLine,
		isBootFailureState,
		isReadyState,
		type BootState
	} from '$lib/playground/fullos/status';
	import type { FullOsBoot } from '$lib/playground/fullos/boot';
	import {
		EXIT_CLOSE_DELAY_MS,
		allocateTab,
		cycleTab,
		exitTarget,
		hasCurrentTab,
		markExited,
		removeTab,
		type TermTab
	} from '$lib/playground/termtabs';
	import {
		CPU_OPTIONS,
		DEFAULT_WISP_URL,
		DISK_OPTIONS,
		RAM_OPTIONS,
		capRamByDevice,
		loadSettings,
		saveSettings,
		validateWispUrl,
		type VmSettings
	} from '$lib/playground/fullos/settings';
	import {
		resetVmStorage as resetVmStorageImpl,
		withTimeout,
		type ResetScope
	} from '$lib/playground/fullos/storage';
	import { engine } from '$lib/playground/engine.svelte';
	import { encodeSnippet, decodeSnippet, runnableSnippet } from '$lib/playground/share';
	import { PRESETS } from '$lib/playground/presets';
	import { parseRunOutput } from '$lib/playground/shell';
	import {
		createProject,
		createSingleFileProject,
		engineEntryOf,
		getActiveContent,
		projectFilesJson,
		removeProjectFile,
		serializeProject,
		setActiveContent,
		setProjectEntry,
		switchFile,
		allRnxFiles,
		type IdeProject
	} from '$lib/playground/project-model';
	import { loadIdeState, mergeForLoad, saveIdeState } from '$lib/playground/ide-store';

	let projects = $state<IdeProject[]>([]);
	let activeId = $state<string | null>(null);
	let code = $state('');
	type TermStatus = 'idle' | 'checking' | 'running' | 'done' | 'timeout' | 'error';
	let status = $state<TermStatus>('idle');
	let diagnostics = $state('');
	let duration = $state<number | null>(null);
	let outputLog = $state<OutputLine[]>([]);
	let lastDiagPushed = '';
	let lastBootLine = '';
	let shared = $state(false);
	let ranSource = $state<string | null>(null);
	let editorRef = $state<{
		formatDocument: () => Promise<void>;
		openSearchPanel: (mode?: 'find' | 'replace') => void;
		focusEditor: () => void;
		setFontSize: (px: number) => void;
	} | null>(null);
	let copiedPath = $state(false);
	let copyTimer: ReturnType<typeof setTimeout> | null = null;
	type ShellInstance = {
		feedOutput: (text: string) => void;
		clearTerminal: () => void;
		setGuestInput: (fn: ((data: string) => void) | null) => void;
		setGuestResize: (fn: ((cols: number, rows: number) => void) | null) => void;
		getTermSize: () => { cols: number; rows: number };
		refitNow: () => void;
		focusTerminal: () => void;
		showExited: (code: number) => void;
	};
	const shellBind: Record<string, ShellInstance | undefined> = {};
	let terms = $state<TermTab[]>([{ id: 's1', num: 1, gen: 0, exited: false }]);
	let activeTermId = $state<string | null>('s1');
	let nextTabNum = 2;
	let sessionGen = 0;
	const exitTimers = new Map<string, ReturnType<typeof setTimeout>>();

	function activeShell(): ShellInstance | null {
		return activeTermId ? (shellBind[activeTermId] ?? null) : null;
	}

	async function createTerminal(opts?: { focus?: boolean; show?: boolean }): Promise<string> {
		const allocated = allocateTab(terms, nextTabNum, sessionGen);
		nextTabNum = allocated.nextSeq;
		terms = [...terms, allocated.tab];
		activeTermId = allocated.tab.id;
		if (opts?.show !== false) {
			tab = 'terminal';
			panelVisible = true;
		}
		await tick();
		shellBind[allocated.tab.id]?.refitNow();
		if (mode === 'fullos' && boot?.ready) await attachGuestSession(allocated.tab.id);
		if (opts?.focus) shellBind[allocated.tab.id]?.focusTerminal();
		return allocated.tab.id;
	}

	async function attachGuestSession(id: string): Promise<void> {
		const b = boot;
		const gen = sessionGen;
		const inst = shellBind[id];
		if (!b?.ready || !inst) return;
		await b.startPty(id, (text) => shellBind[id]?.feedOutput(text), (code) => handleTerminalExit(id, gen, code), inst.getTermSize());
		if (boot === b && mode === 'fullos' && sessionGen === gen) {
			inst.setGuestInput((data: string) => b.writePty(id, data));
			inst.setGuestResize((c: number, r: number) => b.resizePty(id, c, r));
		}
	}

	function handleTerminalExit(id: string, gen: number, code: number): void {
		if (!exitTarget(terms, id, gen)) return;
		terms = markExited(terms, id, gen);
		shellBind[id]?.showExited(code);
		const timer = setTimeout(() => {
			exitTimers.delete(id);
			if (hasCurrentTab(terms, id, gen)) closeTerminal(id);
		}, EXIT_CLOSE_DELAY_MS);
		exitTimers.set(id, timer);
	}

	function closeTerminal(id: string): void {
		const timer = exitTimers.get(id);
		if (timer) {
			clearTimeout(timer);
			exitTimers.delete(id);
		}
		void boot?.closePty(id);
		const res = removeTab(terms, id, activeTermId);
		terms = res.tabs;
		activeTermId = res.activeId;
	}

	function destroySessions(): void {
		for (const t of terms) void boot?.closePty(t.id);
		for (const timer of exitTimers.values()) clearTimeout(timer);
		exitTimers.clear();
		terms = [];
		activeTermId = null;
		// Ids stay monotonic for the page lifetime and the generation bumps, so a
		// late PTY-end or exit timer from this session can never act on the next
		// session's tabs, even if closePty settles after recreation.
		sessionGen += 1;
	}

	async function activateTerminalForRun(): Promise<void> {
		panelVisible = true;
		tab = 'terminal';
		if (terms.length === 0) await createTerminal();
	}
	let mode = $state<'instant' | 'fullos'>(
		typeof localStorage !== 'undefined' && localStorage.getItem(MODE_KEY) === 'fullos'
			? 'fullos'
			: 'instant'
	);
	const POWER_KEY = 'rasmalai-pg-vm-power';
	let vmPower = $state<'on' | 'off'>(
		typeof localStorage !== 'undefined' && localStorage.getItem(POWER_KEY) === 'off' ? 'off' : 'on'
	);
	let powerOpen = $state(false);
	let forceConfirm = $state(false);
	let resetConfirm = $state<ResetScope | null>(null);
	let resetting = $state(false);
	let siteStorageLabel = $state('');
	let bootNote = $state('');
	let bootState = $state<BootState>('idle');
	let bootDetail = $state('');
	let bootError = $state('');
	let popupOpen = $state(false);
	let popupClosing = $state(false);
	let boot: FullOsBoot | null = null;
	let bootInFlight = false;
	let bootDisposing: Promise<void> | null = null;
	let rnxInstalled = $state(false);
	let tab = $state<'terminal' | 'output'>('terminal');
	let panelVisible = $state(true);
	let termMax = $state(false);
	let treeOpen = $state(true);
	let paletteOpen = $state(false);
	let savedFlash = $state(false);
	let treeW = $state(TREE_W_DEFAULT);
	let termH = $state(TERM_H_DEFAULT);
	let fontPx = $state(13);
	let savedTimer: ReturnType<typeof setTimeout> | null = null;
	let deviceMemoryGiB: number | undefined =
		typeof navigator !== 'undefined'
			? (navigator as { deviceMemory?: number }).deviceMemory
			: undefined;
	let vmSettings = $state<VmSettings>(
		typeof localStorage !== 'undefined'
			? loadSettings(
					localStorage,
					deviceMemoryGiB,
					(env.PUBLIC_WISP_URL as string | undefined) ?? DEFAULT_WISP_URL
				)
			: { os: 'alpine', ramMiB: 1024, cpus: 1, diskMiB: 0, netMode: 'off', wispUrl: '' }
	);
	let vmOpen = $state(false);
	let vmDraft = $state<VmSettings | null>(null);
	let projMenuOpen = $state(false);
	let creatingProject = $state(false);
	let newProjectName = $state('');
	let renamingId = $state<string | null>(null);
	let renameValue = $state('');
	let confirmingDeleteId = $state<string | null>(null);

	function pushOut(text: string, err = false): void {
		for (const line of text.split('\n')) {
			outputLog = [...outputLog.slice(-299), { text: line, err }];
		}
	}

	function feedTerm(text: string): void {
		if (!text) return;
		let normalized = text.replace(/\r\n/g, '\n').replace(/\n/g, '\r\n');
		if (!normalized.endsWith('\r\n')) normalized += '\r\n';
		activeShell()?.feedOutput(normalized);
	}

	function streamBoth(text: string, err = false): void {
		pushOut(text, err);
		feedTerm(text);
	}

	async function persistNow(): Promise<void> {
		await saveIdeState({ projects: projects.map(serializeProject), activeId });
		savedFlash = true;
		if (savedTimer) clearTimeout(savedTimer);
		savedTimer = setTimeout(() => (savedFlash = false), 1200);
	}

	function persistPaneSizes(): void {
		try {
			localStorage.setItem(TREE_W_KEY, String(treeW));
			localStorage.setItem(TERM_H_KEY, String(termH));
			localStorage.setItem(FONT_SIZE_KEY, String(fontPx));
		} catch {
			return;
		}
	}

	function applyZoom(px: number): void {
		fontPx = Math.min(20, Math.max(10, Math.round(px)));
		editorRef?.setFontSize(fontPx);
		persistPaneSizes();
	}

	let saveTimer: ReturnType<typeof setTimeout> | null = null;
	let checkTimer: ReturnType<typeof setTimeout> | null = null;

	function activeProject(): IdeProject | null {
		return projects.find((p) => p.id === activeId) ?? null;
	}

	let ap = $derived(activeProject());

	let rnxFiles = $derived(ap ? allRnxFiles(ap) : []);
	let activeSegments = $derived(ap ? ap.activePath.split('/').filter(Boolean) : []);
	let activeExt = $derived(
		ap ? (ap.activePath.split('.').pop() ?? '').toLowerCase() : ''
	);

	async function copyActivePath(): Promise<void> {
		const p = activeProject();
		if (!p) return;
		try {
			await navigator.clipboard.writeText(p.activePath.replace(/^\//, ''));
			copiedPath = true;
			if (copyTimer) clearTimeout(copyTimer);
			copyTimer = setTimeout(() => (copiedPath = false), 1500);
		} catch {
			copiedPath = false;
		}
	}

	// The preset label follows the content: it names the preset only when the
	// project is exactly that preset (single file, untouched). Anything else
	// (shared links, restored sessions, edits) reads Custom instead of lying.
	let presetMatch = $derived(
		ap && rnxFiles.length === 1 ? PRESETS.findIndex((p) => p.source === code) : -1
	);

	function persistSoon(): void {
		if (saveTimer) clearTimeout(saveTimer);
		saveTimer = setTimeout(() => {
			void saveIdeState({ projects: projects.map(serializeProject), activeId });
		}, 800);
	}

	function syncCodeFromProject(): void {
		const p = activeProject();
		code = p ? getActiveContent(p) : '';
	}

	function switchProject(id: string): void {
		const p = projects.find((x) => x.id === id);
		if (!p) return;
		activeId = id;
		syncCodeFromProject();
		ranSource = null;
		clearOutput('No diagnostics. Press Run or Cmd+Enter.');
		scheduleCheck();
		persistSoon();
	}

	function focusProjectSelect(): void {
		setTimeout(() => document.getElementById('project')?.focus(), 0);
	}

	function createNamedProject(): void {
		const name = newProjectName.trim() || `Project ${projects.length + 1}`;
		const p = createProject(name);
		projects.push(p);
		activeId = p.id;
		syncCodeFromProject();
		ranSource = null;
		clearOutput('Empty project. Press Run or Cmd+Enter.');
		scheduleCheck();
		persistSoon();
		creatingProject = false;
		newProjectName = '';
		focusProjectSelect();
	}

	function commitRename(id: string): void {
		const p = projects.find((x) => x.id === id);
		const value = renameValue.trim().slice(0, 40);
		if (p && value) p.name = value;
		renamingId = null;
		persistSoon();
		focusProjectSelect();
	}

	function confirmDeleteProject(id: string): void {
		confirmingDeleteId = null;
		projMenuOpen = false;
		deleteProject(id);
		focusProjectSelect();
	}

	function deleteProject(id: string): void {
		if (projects.length <= 1) return;
		projects = projects.filter((p) => p.id !== id);
		if (activeId === id) {
			activeId = projects[0].id;
			syncCodeFromProject();
			ranSource = null;
			clearOutput('No diagnostics. Press Run or Cmd+Enter.');
			scheduleCheck();
		}
		persistSoon();
	}

	function onProjectChanged(): void {
		const p = activeProject();
		if (!p) return;
		const fresh = getActiveContent(p);
		if (fresh !== code) code = fresh;
		scheduleCheck();
		persistSoon();
	}

	let stale = $derived(ranSource !== null && ranSource !== code);

	$effect(() => {
		const p = activeProject();
		if (p && getActiveContent(p) !== code) {
			setActiveContent(p, code);
			persistSoon();
		}
		scheduleCheck();
	});

	function selectPreset(i: number) {
		const p = activeProject();
		if (!p) return;
		setActiveContent(p, PRESETS[i].source);
		code = PRESETS[i].source;
		ranSource = null;
		clearOutput('Preset loaded. Press Run or Cmd+Enter.');
		scheduleCheck();
		persistSoon();
	}

	function clearOutput(msg: string) {
		diagnostics = '';
		duration = null;
		pushOut(msg);
	}

	function scheduleCheck() {
		if (checkTimer) clearTimeout(checkTimer);
		checkTimer = setTimeout(async () => {
			if (!engine.loaded || engine.state === 'running' || status === 'running') return;
			const p = activeProject();
			if (!p) return;
			status = 'checking';
			try {
				const { json, entry } = projectFilesJson(p);
				const text = await engine.checkProject(json, entry);
				if (status !== 'checking') return;
				diagnostics = text;
				status = text ? 'error' : 'idle';
				if (text && text !== lastDiagPushed) {
					lastDiagPushed = text;
					pushOut(text, true);
				}
				if (!text) lastDiagPushed = '';
			} catch {
				if (status === 'checking') status = 'idle';
			}
		}, 350);
	}

	async function runFullOs(): Promise<void> {
		const p = activeProject();
		if (!p || !boot || !boot.ready || status === 'running') return;
		status = 'running';
		diagnostics = '';
		duration = null;
		await activateTerminalForRun();
		const entry = engineEntryOf(p);
		streamBoth(`$ rnx run ${entry}`);
		const started = performance.now();
		try {
			if (!boot.rnxAvailable && !boot.rnxInstalled) {
				status = 'error';
				diagnostics = `rnx for the guest (aarch64-musl) is not published yet. It needs release v0.3.3+. Probe: ${boot.rnxProbeNote()}`;
				pushOut(diagnostics, true);
				feedTerm('[exit 1]');
				return;
			}
			const res = await boot.runRnx(filesFromProject(p), entry);
			duration = performance.now() - started;
			const parsed = parseRunOutput(res.stdout);
			diagnostics = parsed.diagnostics || res.stderr.trim();
			status = diagnostics ? 'error' : 'done';
			ranSource = code;
			rnxInstalled = boot.rnxInstalled;
			const body = [...parsed.stdoutLines].join('\n');
			if (body) streamBoth(body);
			if (res.stderr.trim()) streamBoth(res.stderr.trim(), true);
			const exitLine = parsed.retval || (diagnostics ? '[exit 1]' : '=> 0');
			streamBoth(exitLine, Boolean(diagnostics));
			pushOut(`took ${duration.toFixed(1)} ms`);
			if (!diagnostics && !body && !parsed.retval) pushOut('Ran with no output.');
		} catch (e) {
			status = 'error';
			diagnostics = e instanceof Error ? e.message : 'Full OS run failed.';
			pushOut(diagnostics, true);
			feedTerm('[exit 1]');
		}
	}

	function closePopupSoon(): void {
		popupClosing = true;
		setTimeout(() => {
			popupOpen = false;
			popupClosing = false;
		}, 220);
	}

	const vmOff = $derived(mode === 'fullos' && vmPower === 'off' && bootState === 'idle');

	function persistPower(p: 'on' | 'off'): void {
		vmPower = p;
		try {
			localStorage.setItem(POWER_KEY, p);
		} catch {
			return;
		}
	}

	async function startBoot(): Promise<void> {
		if (bootInFlight) return;
		bootInFlight = true;
		if (bootDisposing) {
			const pending = bootDisposing;
			await Promise.race([
				pending.catch(() => undefined),
				new Promise((r) => setTimeout(r, 15000))
			]);
			if (bootDisposing === pending) bootDisposing = null;
		}
		const p = activeProject();
		if (!p) {
			bootInFlight = false;
			return;
		}
		if (boot && !boot.ready) {
			const stale = boot;
			boot = null;
			const staleDispose = stale.dispose();
			bootDisposing = staleDispose;
			await Promise.race([
				staleDispose.catch(() => undefined),
				new Promise((r) => setTimeout(r, 15000))
			]);
			if (bootDisposing === staleDispose) bootDisposing = null;
		}
		try {
			let BootClass: typeof import('$lib/playground/fullos/boot').FullOsBoot;
			try {
				({ FullOsBoot: BootClass } = await withTimeout(
					'loading the Full OS module',
					30_000,
					import('$lib/playground/fullos/boot')
				));
			} catch {
				bootState = 'error';
				bootError = 'Timed out loading the Full OS module. Check your connection, then retry.';
				bootDetail = bootError;
				pushOut(`fullos: ${bootError}`, true);
				return;
			}
			const instance = new BootClass((s, detail) => {
				if (boot !== instance) return;
				bootState = s;
				bootDetail = detail;
				bootError = instance.error;
				rnxInstalled = instance.rnxInstalled;
				const line = `fullos: ${bootStatusLine(s, detail)}${detail && s.startsWith('ready') ? ` (${detail})` : ''}`;
				const dedupKey = line.replace(/ \d+s(\))?$/, '$1');
				if (dedupKey !== lastBootLine) {
					lastBootLine = dedupKey;
					pushOut(line, s === 'error' || s === 'unsupported');
				}
			});
			boot = instance;
			await instance.boot(filesFromProject(p), vmSettings);
			rnxInstalled = instance.rnxInstalled;
			if (boot === instance && instance.ready) {
				subscribeWorkSync();
				destroySessions();
				await createTerminal();
				if (boot === instance) closePopupSoon();
			} else if (boot === instance && !popupOpen && isBootFailureState(instance.state)) {
				mode = 'instant';
				persistMode('instant');
				bootNote = `Full OS unavailable: ${instance.error || bootStatusLine(instance.state, '')}`;
				pushOut(bootNote, true);
				const b = boot;
				boot = null;
				void b?.dispose();
			}
		} finally {
			bootInFlight = false;
		}
	}

	$effect(() => {
		if (!vmOpen || siteStorageLabel) return;
		void navigator.storage
			?.estimate()
			.then((est) => {
				if (est.usage !== undefined) {
					const mb = est.usage / (1024 * 1024);
					siteStorageLabel = `Site storage total: ${mb >= 1024 ? `${(mb / 1024).toFixed(2)} GB` : `${mb.toFixed(1)} MB`} (all playground data)`;
				}
			})
			.catch(() => undefined);
	});

	function openVmSettings(): void {
		vmDraft = { ...vmSettings };
		vmOpen = true;
		creatingProject = false;
		projMenuOpen = false;
	}

	function closeVmSettings(): void {
		vmOpen = false;
		vmDraft = null;
		setTimeout(() => document.getElementById('vm-settings-btn')?.focus(), 0);
	}

	function vmDirty(): boolean {
		return vmDraft !== null && JSON.stringify(vmDraft) !== JSON.stringify(vmSettings);
	}

	function applyVmSettings(reboot: boolean): void {
		if (!vmDraft) return;
		if (vmDraft.netMode === 'wisp' && !validateWispUrl(vmDraft.wispUrl).ok) return;
		vmSettings = { ...vmDraft };
		saveSettings(localStorage, vmSettings);
		vmOpen = false;
		vmDraft = null;
		if (reboot && mode === 'fullos') {
			const b = boot;
			boot = null;
			bootState = 'idle';
			void b?.dispose().then(() => {
				popupOpen = true;
				popupClosing = false;
				void startBoot();
			});
		} else {
			closeVmSettings();
		}
	}

	function persistMode(m: 'instant' | 'fullos'): void {
		try {
			localStorage.setItem(MODE_KEY, m);
		} catch {
			return;
		}
	}

	async function disposeCurrentBoot(): Promise<void> {
		snapshotNow();
		const b = boot;
		boot = null;
		bootState = 'idle';
		bootDetail = '';
		bootError = '';
		const p = b?.dispose() ?? null;
		bootDisposing = p;
		await p?.catch(() => undefined);
		if (bootDisposing === p) bootDisposing = null;
	}

	async function powerOn(): Promise<void> {
		powerOpen = false;
		forceConfirm = false;
		persistPower('on');
		if (boot && boot.ready) {
			destroySessions();
			await createTerminal();
			return;
		}
		popupOpen = true;
		popupClosing = false;
		await startBoot();
	}

	async function powerOffGraceful(): Promise<void> {
		powerOpen = false;
		forceConfirm = false;
		snapshotNow();
		destroySessions();
		const b = boot;
		if (b) await b.powerOff().catch(() => undefined);
		await disposeCurrentBoot();
		persistPower('off');
		pushOut('VM shut down cleanly. Disks are saved; press Power on to boot again.');
	}

	async function forceStopVm(): Promise<void> {
		powerOpen = false;
		forceConfirm = false;
		destroySessions();
		await disposeCurrentBoot();
		persistPower('off');
		pushOut('VM force-stopped. Unsynced guest writes may be lost.');
	}

	function restartVm(): void {
		powerOpen = false;
		forceConfirm = false;
		if (vmDraft && vmDirty() && mode === 'fullos') {
			applyVmSettings(true);
			return;
		}
		(async () => {
			await disposeCurrentBoot();
			persistPower('on');
			if (mode !== 'fullos') return;
			popupOpen = true;
			popupClosing = false;
			await startBoot();
		})();
	}

	async function waitBootReady(capMs = 90000): Promise<boolean> {
		const t0 = Date.now();
		while (Date.now() - t0 < capMs) {
			if (boot?.ready) return true;
			if (bootState === 'error' || bootState === 'unsupported') return false;
			await new Promise((r) => setTimeout(r, 400));
		}
		return false;
	}

	async function confirmResetVmStorage(scope: ResetScope): Promise<void> {
		if (resetting) return;
		resetting = true;
		resetConfirm = null;
		vmOpen = false;
		const wasRunning = mode === 'fullos' && vmPower === 'on' && boot !== null && boot.ready;
		try {
			if (scope === 'system') {
				if (!boot?.ready) {
					persistPower('on');
					mode = 'fullos';
					persistMode('fullos');
					popupOpen = true;
					popupClosing = false;
					await startBoot();
					if (!(await waitBootReady())) {
						pushOut('System reset aborted: the VM did not boot. Try Factory reset VM instead.', true);
						resetting = false;
						return;
					}
				}
				const b = boot;
				if (b) {
					await b
						.execShell(`rm -rf /data/distros/${vmSettings.os}/upper /data/distros/${vmSettings.os}/work`, 30000)
						.catch(() => null);
					await b.execShell('sync', 10000).catch(() => null);
				}
			}
			await disposeCurrentBoot();
			await resetVmStorageImpl(vmSettings.os, scope);
		} catch (e) {
			pushOut(`Reset failed: ${e instanceof Error ? e.message : String(e)}`, true);
			resetting = false;
			return;
		}
		resetting = false;
		const what =
			scope === 'system'
				? 'System disk reset. The guest will boot stock next start. Project files untouched.'
				: scope === 'data'
					? 'Data disk reset. /data is empty next start. Project files untouched.'
					: 'VM factory reset. Both disks wiped. Project files untouched.';
		pushOut(what);
		if (wasRunning || scope === 'system') {
			popupOpen = true;
			popupClosing = false;
			void startBoot();
		}
	}

	async function resetStorageFromPopup(): Promise<void> {
		await disposeCurrentBoot();
		try {
			await resetVmStorageImpl(vmSettings.os, 'factory');
			pushOut('VM disks reset. Booting fresh. Project files untouched.');
		} catch (e) {
			pushOut(`Reset failed: ${e instanceof Error ? e.message : String(e)}`, true);
		}
		popupOpen = true;
		popupClosing = false;
		void startBoot();
	}

	function cancelBoot(): void {
		snapshotNow();
		destroySessions();
		const b = boot;
		boot = null;
		bootState = 'idle';
		bootDetail = '';
		bootError = '';
		mode = 'instant';
		persistMode('instant');
		popupOpen = false;
		popupClosing = false;
		bootDisposing = b?.dispose() ?? null;
	}

	let snapshotTimer: ReturnType<typeof setTimeout> | null = null;
	let unsubWork: (() => void) | null = null;

	// Three-way merge of the last synced state with the project and the guest
	// /work snapshot: creations, edits, and deletions from either side survive
	// a mode switch, and the merged result is pushed back to the guest so both
	// sides converge on the same base. Genuine conflicts are logged, not silent.
	function applyWorkSnapshot(files: Record<string, string>): void {
		const p = activeProject();
		if (!p || !boot?.ready) return;
		const projectFiles = filesFromProject(p);
		const { merged, conflicts } = mergeSnapshots(boot.syncedSnapshot(), projectFiles, files);
		for (const conflict of conflicts) pushOut(conflict.detail, true);
		const entryRel = p.entry.replace(/^\//, '');
		const entryGone = entryRel in projectFiles && !(entryRel in merged);
		if (entryGone) {
			const first = Object.keys(merged)
				.filter((f) => f.endsWith('.rnx'))
				.sort()[0];
			if (first) {
				setProjectEntry(p, `/${first}`);
				pushOut(`sync: entry file ${entryRel} is gone; entry is now ${first}.`);
			}
		}
		let writes = 0;
		for (const path of Object.keys(merged).sort()) {
			if (projectFiles[path] === merged[path]) continue;
			const abs = `/${path}`;
			ensureDirAll(p.root, abs.slice(0, abs.lastIndexOf('/')) || '/');
			if (writeFile(p.root, abs, merged[path]).ok) writes++;
		}
		let removes = 0;
		for (const path of Object.keys(projectFiles).sort()) {
			if (path in merged) continue;
			if (removeProjectFile(p, `/${path}`, true).ok) removes++;
			else pushOut(`sync: could not remove /${path} from the project (entry file with no .rnx replacement).`, true);
		}
		const activeRel = p.activePath.replace(/^\//, '');
		const activeNow = merged[activeRel];
		if (activeNow !== undefined && activeNow !== code) {
			code = activeNow;
		}
		if (writes > 0 || removes > 0) {
			p.updatedAt = Date.now();
			pushOut('Synced /work changes between the project and the guest.');
		}
		boot.syncNow(merged);
		scheduleCheck();
		persistSoon();
	}

	function snapshotNow(): void {
		if (snapshotTimer) {
			clearTimeout(snapshotTimer);
			snapshotTimer = null;
		}
		if (!boot?.ready) return;
		applyWorkSnapshot(boot.snapshotWork());
	}

	function scheduleSnapshot(): void {
		if (snapshotTimer) clearTimeout(snapshotTimer);
		snapshotTimer = setTimeout(snapshotNow, 5000);
	}

	function subscribeWorkSync(): void {
		unsubWork?.();
		unsubWork = boot?.onWorkChange(scheduleSnapshot) ?? null;
	}

	function selectMode(m: 'instant' | 'fullos', opts?: { silent?: boolean }): void {
		bootNote = '';
		if (m === 'instant') {
			persistMode('instant');
			snapshotNow();
			destroySessions();
			if (bootInFlight) cancelBoot();
			else mode = 'instant';
			void createTerminal({ show: false });
			return;
		}
		mode = 'fullos';
		persistMode('fullos');
		persistPower('on');
		if (boot && boot.ready) {
			snapshotNow();
			destroySessions();
			void createTerminal({ show: false });
			return;
		}
		if (bootInFlight) {
			if (!opts?.silent) popupOpen = true;
			return;
		}
		if (!opts?.silent) popupOpen = true;
		popupClosing = false;
		void startBoot();
	}

	async function run() {
		if (mode === 'fullos') {
			await runFullOs();
			return;
		}
		const p = activeProject();
		if (!p || engine.state === 'running' || status === 'running') return;
		status = 'running';
		diagnostics = '';
		duration = null;
		await activateTerminalForRun();
		const { json, entry } = projectFilesJson(p);
		streamBoth(`$ rnx run ${entry}`);
		try {
			let loadLine = 'Downloading compiler engine...';
			await engine.ensureLoaded((f, fromCache) => {
				loadLine = fromCache
					? 'Engine restored from local cache.'
					: f === null
						? 'Downloading compiler engine...'
						: `Downloading compiler engine... ${Math.round(f * 100)}%`;
			});
			pushOut(loadLine);
		} catch (e) {
			status = 'error';
			diagnostics = e instanceof Error ? e.message : 'Engine failed to load.';
			pushOut(diagnostics, true);
			feedTerm('[exit 1]');
			return;
		}
		const diag = await engine.checkProject(json, entry).catch(() => '');
		if (diag) {
			diagnostics = diag;
			status = 'error';
			pushOut(diag, true);
			feedTerm('[exit 1]');
			return;
		}
		let res;
		try {
			res = await engine.runProject(json, entry);
		} catch (e) {
			diagnostics = e instanceof Error ? e.message : 'Run failed.';
			status = 'error';
			pushOut(diagnostics, true);
			feedTerm('[exit 1]');
			return;
		}
		ranSource = code;
		if (res.timedOut) {
			status = 'timeout';
			duration = res.duration;
			streamBoth('Run exceeded 3000 ms and was terminated.', true);
			pushOut(`took ${duration.toFixed(1)} ms`);
			return;
		}
		status = 'done';
		duration = res.duration;
		const parsed = parseRunOutput(res.output);
		if (parsed.diagnostics) {
			diagnostics = parsed.diagnostics;
			status = 'error';
			pushOut(parsed.diagnostics, true);
		}
		const body = [...parsed.stdoutLines].filter((l) => l.length > 0).join('\n');
		if (body) streamBoth(body);
		const exitLine = parsed.retval || (diagnostics ? '[exit 1]' : '=> 0');
		streamBoth(exitLine, Boolean(diagnostics));
		pushOut(`took ${duration.toFixed(1)} ms`);
		if (!diagnostics && !body && !parsed.retval) pushOut('Ran with no output.');
	}

	async function formatActive(): Promise<void> {
		if (!editorRef) return;
		try {
			await editorRef.formatDocument();
			pushOut('Formatted.');
		} catch (e) {
			diagnostics = e instanceof Error ? e.message : 'Format failed.';
			status = 'error';
		}
	}

	async function share() {
		const url = window.location.origin + window.location.pathname + '#' + encodeSnippet(code);
		window.location.hash = encodeSnippet(code);
		try {
			await navigator.clipboard.writeText(url);
			shared = true;
			setTimeout(() => (shared = false), 1500);
		} catch {
			shared = false;
		}
	}

	let wasStale = false;
	$effect(() => {
		if (stale && !wasStale && ranSource !== null) {
			pushOut('stale: edited since last run');
		}
		wasStale = stale;
	});

	$effect(() => {
		if (editorRef) editorRef.setFontSize(fontPx);
	});

	function cycleTabs(delta: number): void {
		const order = ['output', ...terms.map((t) => t.id)];
		const cur = tab === 'output' ? 'output' : (activeTermId ?? 'output');
		const idx = Math.max(0, order.indexOf(cur));
		const next = order[(idx + delta + order.length) % order.length];
		if (next === 'output') {
			tab = 'output';
		} else {
			activeTermId = next;
			tab = 'terminal';
			shellBind[next]?.refitNow();
		}
	}

	function togglePanel(): void {
		panelVisible = !panelVisible;
		if (!panelVisible) editorRef?.focusEditor();
	}

	function toggleTree(): void {
		treeOpen = !treeOpen;
		activeShell()?.refitNow();
	}

	function toggleMax(): void {
		termMax = !termMax;
		activeShell()?.refitNow();
	}

	let bodyEl = $state<HTMLElement | null>(null);

	function startTreeDrag(e: PointerEvent): void {
		if (window.innerWidth <= 1080) return;
		const h = e.currentTarget as HTMLElement;
		h.setPointerCapture(e.pointerId);
		const sx = e.clientX;
		const sw = treeW;
		const move = (ev: PointerEvent) => {
			treeW = clampTreeW(sw + (ev.clientX - sx), bodyEl?.clientWidth ?? 0);
		};
		const up = () => {
			h.removeEventListener('pointermove', move);
			h.removeEventListener('pointerup', up);
			persistPaneSizes();
			activeShell()?.refitNow();
		};
		h.addEventListener('pointermove', move);
		h.addEventListener('pointerup', up);
	}

	function startTermDrag(e: PointerEvent): void {
		if (window.innerWidth <= 1080) return;
		const h = e.currentTarget as HTMLElement;
		h.setPointerCapture(e.pointerId);
		const sy = e.clientY;
		const sh = termH;
		const move = (ev: PointerEvent) => {
			termH = clampTermH(sh - (ev.clientY - sy), bodyEl?.clientHeight ?? 0);
		};
		const up = () => {
			h.removeEventListener('pointermove', move);
			h.removeEventListener('pointerup', up);
			persistPaneSizes();
			activeShell()?.refitNow();
		};
		h.addEventListener('pointermove', move);
		h.addEventListener('pointerup', up);
	}

	function treeHandleKeys(e: KeyboardEvent): void {
		if (e.key === 'ArrowRight') {
			e.preventDefault();
			treeW = clampTreeW(treeW + 16, bodyEl?.clientWidth ?? 0);
		} else if (e.key === 'ArrowLeft') {
			e.preventDefault();
			treeW = clampTreeW(treeW - 16, bodyEl?.clientWidth ?? 0);
		} else return;
		persistPaneSizes();
		activeShell()?.refitNow();
	}

	function termHandleKeys(e: KeyboardEvent): void {
		if (e.key === 'ArrowUp') {
			e.preventDefault();
			termH = clampTermH(termH + 16, bodyEl?.clientHeight ?? 0);
		} else if (e.key === 'ArrowDown') {
			e.preventDefault();
			termH = clampTermH(termH - 16, bodyEl?.clientHeight ?? 0);
		} else return;
		persistPaneSizes();
		activeShell()?.refitNow();
	}

	let termHMax = $derived(clampTermH(Number.MAX_SAFE_INTEGER, bodyEl?.clientHeight ?? 0));
	let treeWMax = $derived(clampTreeW(Number.MAX_SAFE_INTEGER, bodyEl?.clientWidth ?? 0));

	let paletteFiles = $derived(
		ap ? sortedFileList(ap.root).filter((f) => !f.endsWith('/')).map((f) => f.replace(/^\//, '')) : []
	);

	function openPaletteFile(path: string): void {
		paletteOpen = false;
		const p = activeProject();
		if (!p) return;
		switchFile(p, `/${path}`);
		onProjectChanged();
	}

	function onPageShortcut(e: KeyboardEvent): void {
		if (e.key === 'Escape' && vmOpen) {
			e.preventDefault();
			closeVmSettings();
			return;
		}
		if (e.isComposing || paletteOpen) return;
		if (e.altKey && !e.ctrlKey && !e.metaKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
			if ((e.target as HTMLElement | null)?.closest?.('.pg-diffs-host')) return;
			e.preventDefault();
			e.stopPropagation();
			cycleTabs(e.key === 'ArrowRight' ? 1 : -1);
			return;
		}
		const mod = e.metaKey || e.ctrlKey;
		if (!mod) return;
		const key = e.key;
		if (key === '~' || (key === '`' && e.shiftKey)) {
			e.preventDefault();
			e.stopPropagation();
			panelVisible = true;
			tab = 'terminal';
			void createTerminal({ focus: true });
		} else if (key === '`') {
			e.preventDefault();
			e.stopPropagation();
			togglePanel();
		} else if (key === 'Enter') {
			e.preventDefault();
			e.stopPropagation();
			void run();
		} else if (key === 'b' || key === 'B') {
			e.preventDefault();
			e.stopPropagation();
			toggleTree();
		} else if (key === 's' || key === 'S') {
			e.preventDefault();
			e.stopPropagation();
			void persistNow();
		} else if (key === 'p' || key === 'P') {
			e.preventDefault();
			e.stopPropagation();
			paletteOpen = true;
		} else if (key === '=' || key === '+' || key === '-' || key === '_' || key === '0') {
			if ((e.target as HTMLElement | null)?.closest?.('.pg-shell-term')) return;
			e.preventDefault();
			e.stopPropagation();
			if (key === '-' || key === '_') applyZoom(fontPx - 1);
			else if (key === '0') applyZoom(13);
			else applyZoom(fontPx + 1);
		}
	}

	onMount(() => {
		try {
			treeW = parseStoredPx(localStorage.getItem(TREE_W_KEY), TREE_W_DEFAULT);
			termH = parseStoredPx(localStorage.getItem(TERM_H_KEY), TERM_H_DEFAULT);
			fontPx = parseStoredPx(localStorage.getItem(FONT_SIZE_KEY), 13);
			treeW = clampTreeW(treeW, bodyEl?.clientWidth ?? 0);
			termH = clampTermH(termH, bodyEl?.clientHeight ?? 0);
			fontPx = Math.min(20, Math.max(10, fontPx));
		} catch {
			// storage unavailable: defaults stand
		}
		window.addEventListener('keydown', onPageShortcut, { capture: true });
		const onWinResize = () => {
			treeW = clampTreeW(treeW, bodyEl?.clientWidth ?? 0);
			termH = clampTermH(termH, bodyEl?.clientHeight ?? 0);
			activeShell()?.refitNow();
		};
		window.addEventListener('resize', onWinResize);
		const onPageHide = (e: PageTransitionEvent): void => {
			snapshotNow();
			if (!e.persisted) {
				const b = boot;
				boot = null;
				void b?.dispose();
			}
		};
		window.addEventListener('pagehide', onPageHide);
		const fromQuery = page.url.searchParams.get('code');
		const fromHash = window.location.hash ? decodeSnippet(window.location.hash) : null;
		const fromLink = fromQuery ? decodeSnippet(fromQuery) : null;
		const incoming = fromLink ?? fromHash;
		void (async () => {
			if (incoming !== null && incoming.length > 0) {
				const source = runnableSnippet(incoming);
				const p = createSingleFileProject('Shared snippet', source);
				projects = [p];
				activeId = p.id;
				code = source;
				pushOut('Snippet loaded from shared link as a single-file project.');
			} else {
				const saved = await loadIdeState().catch(() => null);
				const merged = mergeForLoad(saved);
				if (merged.projects.length > 0) {
					projects = merged.projects;
					activeId = merged.activeId;
					syncCodeFromProject();
					pushOut('Restored your last session.');
				} else {
					const p = createSingleFileProject('Playground', PRESETS[0].source);
					projects = [p];
					activeId = p.id;
					code = PRESETS[0].source;
					pushOut('Engine unloaded. Press Run to download the compiler (~1MB, cached).');
				}
			}
			scheduleCheck();
			if (mode === 'fullos' && vmPower === 'on') selectMode('fullos', { silent: true });
		})();
		return () => {
			window.removeEventListener('keydown', onPageShortcut, { capture: true });
			window.removeEventListener('pagehide', onPageHide);
			window.removeEventListener('resize', onWinResize);
			snapshotNow();
			unsubWork?.();
			if (checkTimer) clearTimeout(checkTimer);
			if (copyTimer) clearTimeout(copyTimer);
			if (savedTimer) clearTimeout(savedTimer);
			const b = boot;
			boot = null;
			void b?.dispose();
		};
	});
</script>

<svelte:head>
	<title>Playground | Rasmalai</title>
	<style>
		select option {
			background-color: rgb(var(--aura-surface));
			color: rgb(var(--aura-text));
		}
	</style>
</svelte:head>

<main class="app-shell-pg">
	<div class="pg-ide">
		<div class="pg-toolbar">
			<div class="pg-tools">
			<label class="pg-field" for="preset">
				<span>preset</span>
				<select
					id="preset"
					class="pg-select"
					value={presetMatch}
					onchange={(e) => {
						const i = Number((e.target as HTMLSelectElement).value);
						if (i >= 0) selectPreset(i);
					}}
				>
					{#if presetMatch === -1}
						<option value={-1}>Custom</option>
					{/if}
					{#each PRESETS as p, i}
						<option value={i}>{p.name}</option>
					{/each}
				</select>
			</label>
			<label class="pg-field" for="project">
				<span>project</span>
				<select
					id="project"
					class="pg-select max-w-44"
					value={activeId}
					onchange={(e) => switchProject((e.target as HTMLSelectElement).value)}
				>
					{#each projects as p}
						<option value={p.id}>{p.name}</option>
					{/each}
				</select>
			</label>
			<span class="pg-proj-wrap">
				<button
					onclick={() => {
						creatingProject = !creatingProject;
						projMenuOpen = false;
						newProjectName = '';
					}}
					class="pg-icon-btn"
					aria-label="New project"
					title="New project"
					aria-expanded={creatingProject}><Plus size={15} /></button
				>
				<button
					onclick={() => {
						projMenuOpen = !projMenuOpen;
						creatingProject = false;
						confirmingDeleteId = null;
						renamingId = null;
					}}
					class="pg-icon-btn"
					aria-label="Manage projects"
					title="Manage projects"
					aria-expanded={projMenuOpen}><List size={14} /></button
				>
				{#if creatingProject}
					<span class="pg-proj-pop" role="dialog" aria-label="New project">
						<input
							bind:value={newProjectName}
							placeholder="Project name"
							aria-label="New project name"
							onkeydown={(e) => {
								if (e.key === 'Enter') createNamedProject();
								if (e.key === 'Escape') creatingProject = false;
							}}
						/>
						<button class="pg-proj-pop-act" onclick={createNamedProject}>Create</button>
						<button class="pg-proj-pop-act" onclick={() => (creatingProject = false)}>Cancel</button>
					</span>
				{/if}
				{#if projMenuOpen}
					<span class="pg-proj-pop pg-proj-menu" role="dialog" aria-label="Manage projects">
						{#each projects as p (p.id)}
							{#if confirmingDeleteId === p.id}
								<span class="pg-proj-row pg-proj-confirm">
									<span>Delete {p.name}? This cannot be undone.</span>
									<button
										class="pg-proj-pop-act is-danger"
										onclick={() => confirmDeleteProject(p.id)}>Delete</button
									>
									<button
										class="pg-proj-pop-act"
										onclick={() => (confirmingDeleteId = null)}>Cancel</button
									>
								</span>
							{:else if renamingId === p.id}
								<span class="pg-proj-row">
									<input
										bind:value={renameValue}
										aria-label="Rename project"
										onkeydown={(e) => {
											if (e.key === 'Enter') commitRename(p.id);
											if (e.key === 'Escape') renamingId = null;
										}}
									/>
									<button class="pg-proj-pop-act" onclick={() => commitRename(p.id)}>Save</button>
									<button class="pg-proj-pop-act" onclick={() => (renamingId = null)}>Esc</button>
								</span>
							{:else}
								<span class="pg-proj-row" class:is-active={p.id === activeId}>
									<button
										class="pg-proj-name"
										onclick={() => {
											switchProject(p.id);
											projMenuOpen = false;
										}}>{p.name}</button
									>
									<button
										class="pg-icon-btn"
										aria-label="Rename {p.name}"
										title="Rename"
										onclick={() => {
											renamingId = p.id;
											renameValue = p.name;
										}}><Pencil size={12} /></button
									>
									<button
										class="pg-icon-btn is-danger"
										aria-label="Delete {p.name}"
										title={projects.length <= 1
											? 'Keep at least one project'
											: 'Delete project'}
										disabled={projects.length <= 1}
										onclick={() => (confirmingDeleteId = p.id)}><Trash2 size={12} /></button
									>
								</span>
							{/if}
						{/each}
					</span>
				{/if}
			</span>
			<div class="pg-seg" role="group" aria-label="Mode">
				<button aria-pressed={mode === 'instant'} onclick={() => selectMode('instant')}
					>Instant</button
				>
				<button aria-pressed={mode === 'fullos'} onclick={() => selectMode('fullos')}
					>Full OS</button
				>
			</div>
			<span class="pg-proj-wrap">
				<button
					id="vm-power-btn"
					class="pg-icon-btn"
					aria-label="VM power"
					title={mode === 'fullos' ? 'VM power' : 'Switch to Full OS to power the VM'}
					aria-expanded={powerOpen}
					disabled={mode !== 'fullos'}
					onclick={() => {
						forceConfirm = false;
						powerOpen = !powerOpen;
					}}
				>
					<Power size={15} />
				</button>
				{#if powerOpen && mode === 'fullos'}
					<span class="pg-vm-pop pg-power-pop" role="menu" aria-label="VM power">
						<span class="pg-vm-title">VM power</span>
						{#if vmOff}
							<button class="pg-proj-pop-act" onclick={() => void powerOn()}>Power on</button>
						{:else if isReadyState(bootState)}
							<button class="pg-proj-pop-act" onclick={restartVm}>Restart VM</button>
							<button class="pg-proj-pop-act" onclick={() => void powerOffGraceful()}>Shut down VM</button>
							{#if forceConfirm}
								<span class="pg-vm-note">Force stop may lose unsynced guest writes.</span>
								<span class="pg-vm-actions">
									<button class="pg-proj-pop-act" onclick={() => (forceConfirm = false)}>Cancel</button>
									<button class="pg-proj-pop-act is-danger" onclick={() => void forceStopVm()}>Force stop</button>
								</span>
							{:else}
								<button class="pg-proj-pop-act" onclick={() => (forceConfirm = true)}>Force stop</button>
							{/if}
						{:else if isBootFailureState(bootState)}
							<button class="pg-proj-pop-act" onclick={() => void powerOn()}>Power on</button>
						{:else}
							<span class="pg-vm-note">Booting…</span>
						{/if}
					</span>
				{/if}
			</span>
			<span class="pg-proj-wrap">
				<button
					id="vm-settings-btn"
					class="pg-icon-btn"
					aria-label="VM settings"
					title="VM settings"
					aria-expanded={vmOpen}
					onclick={() => (vmOpen ? closeVmSettings() : openVmSettings())}
				>
					<Settings size={15} />
				</button>
				{#if vmOpen && vmDraft}
					<span class="pg-vm-pop" role="dialog" aria-label="VM settings">
						<span class="pg-vm-title">VM settings</span>
						<label class="pg-vm-field">
							<span>System</span>
							<select
								class="pg-select"
								value={vmDraft.os}
								onchange={(e) => {
									if (vmDraft) vmDraft.os = (e.target as HTMLSelectElement).value as VmSettings['os'];
								}}
							>
								<option value="alpine">Alpine (4 MB)</option>
								<option value="debian">Debian (77.8 MB)</option>
							</select>
						</label>
						<label class="pg-vm-field">
							<span>RAM</span>
							<select
								class="pg-select"
								value={vmDraft.ramMiB}
								onchange={(e) => {
									if (vmDraft) vmDraft.ramMiB = Number((e.target as HTMLSelectElement).value);
								}}
							>
								{#each RAM_OPTIONS as mb}
									<option value={mb}>{mb} MiB</option>
								{/each}
							</select>
						</label>
						{#if deviceMemoryGiB !== undefined && capRamByDevice(vmDraft.ramMiB, deviceMemoryGiB) < vmDraft.ramMiB}
							<span class="pg-vm-note">Capped by device memory ({deviceMemoryGiB} GiB).</span>
						{/if}
						<label class="pg-vm-field">
							<span>CPUs</span>
							<select
								class="pg-select"
								value={vmDraft.cpus}
								onchange={(e) => {
									if (vmDraft) vmDraft.cpus = Number((e.target as HTMLSelectElement).value);
								}}
							>
								{#each CPU_OPTIONS as n}
									<option value={n}>{n}</option>
								{/each}
							</select>
						</label>
						<span class="pg-vm-note">Bundled kernel is single-core; applies to SMP kernels.</span>
						<label class="pg-vm-field">
							<span>Data disk (/data)</span>
							<select
								class="pg-select"
								value={vmDraft.diskMiB}
								onchange={(e) => {
									if (vmDraft) vmDraft.diskMiB = Number((e.target as HTMLSelectElement).value);
								}}
							>
								{#each DISK_OPTIONS as mb}
									<option value={mb}>{mb === 0 ? 'None' : `${mb / 1024} GB`}</option>
								{/each}
							</select>
						</label>
						<span class="pg-vm-note">Persistent /data disk (bundled template is ~4 GB minimum).</span>
						{#if vmDraft.diskMiB === 0}
							<span class="pg-vm-note">None: the /data disk won't persist past reboot (rootfs and project files still persist).</span>
						{/if}
						<span class="pg-vm-field">
							<span>Network</span>
							<span class="pg-seg pg-vm-netseg" role="radiogroup" aria-label="Network mode">
								<button
									role="radio"
									aria-checked={vmDraft.netMode === 'off'}
									aria-pressed={vmDraft.netMode === 'off'}
									onclick={() => vmDraft && (vmDraft.netMode = 'off')}
								>
									Off
								</button>
								<button
									role="radio"
									aria-checked={vmDraft.netMode === 'wisp'}
									aria-pressed={vmDraft.netMode === 'wisp'}
									onclick={() => vmDraft && (vmDraft.netMode = 'wisp')}
								>
									Custom WISP server
								</button>
							</span>
						</span>
						{#if vmDraft.netMode === 'wisp'}
							<input
								bind:value={vmDraft.wispUrl}
								class="pg-vm-url"
								placeholder="wss://your-server.example/"
								aria-label="Wisp server URL"
								spellcheck={false}
								autocomplete="off"
							/>
							{#if vmDraft.wispUrl.trim() && !validateWispUrl(vmDraft.wispUrl).ok}
								<span class="pg-vm-err">{validateWispUrl(vmDraft.wispUrl).ok ? '' : 'Wisp URL must use wss:// (ws:// only on loopback).'}</span>
							{/if}
							<span class="pg-vm-note">Defaults to our proxy at wisp.rovelstars.com (accepts rasmalai.rovelstars.com and localhost origins). Set your own for guaranteed capacity. Servers may only accept their own site's origin.</span>
						{:else}
							<span class="pg-vm-note">Guest boots offline. Files, shell and exec still work.</span>
						{/if}
						<span class="pg-vm-title">Storage</span>
						<span class="pg-vm-field">
							<span>System disk</span>
							<span>{vmSettings.os === 'alpine' ? 'Alpine' : 'Debian'} · persistent{#if boot && !boot.rootfsIsPersisted && bootState !== 'idle'} · this run: ephemeral{/if}</span>
						</span>
						<span class="pg-vm-note">Saved overlay of the guest system. Resetting removes the guest system layer and returns the guest to stock; /data files outside the system layer are kept.</span>
						{#if resetConfirm === 'system'}
							<span class="pg-vm-note">Installed packages and system files outside /work will be lost. Your files in /data and project files in /work are kept.</span>
							<span class="pg-vm-actions">
								<button class="pg-proj-pop-act" onclick={() => (resetConfirm = null)}>Cancel</button>
								<button class="pg-proj-pop-act is-danger" disabled={resetting} onclick={() => void confirmResetVmStorage('system')}>Delete system disk</button>
							</span>
						{:else}
							<span class="pg-vm-actions">
								<button class="pg-proj-pop-act" onclick={() => (resetConfirm = 'system')}>Reset system disk</button>
							</span>
						{/if}
						<span class="pg-vm-field">
							<span>Data disk (/data)</span>
							<span>{vmSettings.diskMiB === 0 ? 'None' : `${vmSettings.diskMiB / 1024} GB`}</span>
						</span>
						{#if vmSettings.diskMiB > 0}
							{#if resetConfirm === 'data'}
								<span class="pg-vm-note">/data contents will be lost. Project files in /work are kept.</span>
								<span class="pg-vm-actions">
									<button class="pg-proj-pop-act" onclick={() => (resetConfirm = null)}>Cancel</button>
									<button class="pg-proj-pop-act is-danger" disabled={resetting} onclick={() => void confirmResetVmStorage('data')}>Delete data disk</button>
								</span>
							{:else}
								<span class="pg-vm-actions">
									<button class="pg-proj-pop-act" onclick={() => (resetConfirm = 'data')}>Reset data disk</button>
								</span>
							{/if}
						{/if}
						{#if resetConfirm === 'factory'}
							<span class="pg-vm-note">Both VM disks will be wiped. Project files in /work (stored separately) are kept.</span>
							<span class="pg-vm-actions">
								<button class="pg-proj-pop-act" onclick={() => (resetConfirm = null)}>Cancel</button>
								<button class="pg-proj-pop-act is-danger" disabled={resetting} onclick={() => void confirmResetVmStorage('factory')}>Factory reset VM</button>
							</span>
						{:else}
							<span class="pg-vm-actions">
								<button class="pg-proj-pop-act" onclick={() => (resetConfirm = 'factory')}>Factory reset VM</button>
							</span>
						{/if}
						{#if siteStorageLabel}<span class="pg-vm-note">{siteStorageLabel}</span>{/if}
						<span class="pg-vm-actions">
							<button class="pg-proj-pop-act" onclick={closeVmSettings}>Cancel</button>
							{#if vmDirty() && mode === 'fullos'}
								<button
									class="pg-proj-pop-act is-primary"
									disabled={vmDraft.netMode === 'wisp' && !validateWispUrl(vmDraft.wispUrl).ok}
									onclick={() => applyVmSettings(true)}>Apply &amp; reboot</button
								>
							{:else}
								<button
									class="pg-proj-pop-act is-primary"
									disabled={vmDraft.netMode === 'wisp' && !validateWispUrl(vmDraft.wispUrl).ok}
									onclick={() => applyVmSettings(false)}>Save</button
								>
							{/if}
						</span>
						{#if vmDirty() && mode !== 'fullos'}
							<span class="pg-vm-note">Applies on next Full OS boot.</span>
						{/if}
					</span>
				{/if}
			</span>
			</div>
			<div class="pg-actions">
				<div class="pg-seg" role="group" aria-label="Project actions">
					<button onclick={share}>{shared ? 'link copied' : 'share'}</button>
					<button onclick={() => selectPreset(Math.max(presetMatch, 0))}>reset</button>
				</div>
				<button onclick={run} class="pg-run">
					Run <kbd>Cmd+Enter</kbd>
				</button>
			</div>
		</div>

		<div
			class="pg-body"
			bind:this={bodyEl}
			class:is-tree-collapsed={!treeOpen}
			class:is-term-max={termMax}
			style="--pg-tree-w:{treeW}px;--pg-term-h:{termH}px"
		>
			<aside class="pg-side" aria-label="Explorer">
				{#if ap}
					<PlaygroundFiles project={ap} onChanged={onProjectChanged} />
				{/if}
			</aside>
			<div
				class="pg-handle pg-handle-v"
				role="separator"
				aria-orientation="vertical"
				aria-label="Resize explorer"
				tabindex="0"
				aria-valuenow={treeW}
				aria-valuemin="0"
				aria-valuemax={treeWMax}
				onpointerdown={startTreeDrag}
				ondblclick={() => {
					treeW = TREE_W_DEFAULT;
					persistPaneSizes();
				}}
				onkeydown={treeHandleKeys}
			></div>
			<div class="pg-main-col">
				<section class="pg-editor" aria-label="Editor">
					{#if ap}
						<div class="pg-pane-head pg-editor-head">
							<nav class="pg-breadcrumb" aria-label="File path">
								{#each activeSegments as segment, i (i)}
									<span class="pg-crumb" data-leaf={i === activeSegments.length - 1 || undefined}
										>{segment}</span
									>
								{/each}
								{#if ap.entry === ap.activePath}
									<span class="pg-entry">entry</span>
								{/if}
								{#if activeExt}
									<span class="pg-badge">{activeExt}</span>
								{/if}
							</nav>
							<span class="pg-head-actions">
								<button
									class="pg-icon-btn"
									onclick={toggleTree}
									aria-pressed={treeOpen}
									title="Toggle Explorer (Ctrl+B)"
									aria-label="Toggle Explorer"
								>
									<PanelLeft size={14} />
								</button>
								<button
									class="pg-icon-btn"
									onclick={togglePanel}
									aria-pressed={panelVisible}
									title="Toggle terminal (Ctrl+`)"
									aria-label="Toggle terminal panel"
								>
									<PanelBottom size={14} />
								</button>
								<button
									class="pg-icon-btn"
									onclick={() => editorRef?.openSearchPanel('find')}
									title="Find in file (Ctrl+F)"
									aria-label="Find in file"
								>
									<Search size={14} />
								</button>
								<button
									class="pg-icon-btn"
									onclick={copyActivePath}
									title={copiedPath ? 'Path copied' : 'Copy path'}
									aria-label="Copy path"
								>
									<Copy size={14} />
								</button>
								<button
									class="pg-icon-btn"
									onclick={formatActive}
									title="Format document"
									aria-label="Format document"
								>
									<Braces size={14} />
								</button>
							</span>
						</div>
						<div class="pg-editwrap">
							<PlaygroundEditor
								bind:this={editorRef}
								bind:value={code}
								onRun={run}
								filePath={ap.activePath.replace(/^\//, '')}
								getProject={() => {
									const cur = activeProject();
									return cur ? projectFilesJson(cur) : null;
								}}
							/>
						</div>
					{/if}
				</section>
				{#if panelVisible}
					<div
						class="pg-handle pg-handle-h"
						role="separator"
						aria-orientation="horizontal"
						aria-label="Resize terminal panel"
						tabindex="0"
						aria-valuenow={termH}
						aria-valuemin="0"
						aria-valuemax={termHMax}
						onpointerdown={startTermDrag}
						ondblclick={() => {
							termH = TERM_H_DEFAULT;
							persistPaneSizes();
						}}
						onkeydown={termHandleKeys}
					></div>
					<section class="pg-term-panel" aria-label="Terminal panel">
						<div class="pg-pane-head pg-term-head">
							<div class="pg-tabs" role="tablist" aria-label="Panel tabs">
							<button
								role="tab"
								aria-selected={tab === 'output'}
								class="pg-tabbtn"
								class:is-active={tab === 'output'}
								onclick={() => (tab = 'output')}
							>
								Output
							</button>
							{#each terms as t (t.id)}
								<span
									class="pg-tabwrap"
									class:is-active={tab === 'terminal' && activeTermId === t.id}
									class:is-exited={t.exited}
								>
									<button
										role="tab"
										aria-selected={tab === 'terminal' && activeTermId === t.id}
										class="pg-tabbtn"
										class:is-active={tab === 'terminal' && activeTermId === t.id}
										onclick={() => {
											activeTermId = t.id;
											tab = 'terminal';
											shellBind[t.id]?.refitNow();
										}}
									>
										Terminal {t.num}
									</button>
									<button
										class="pg-tab-close"
										aria-label="Close Terminal {t.num}"
										title="Close terminal"
										onclick={() => closeTerminal(t.id)}
									>
										<X size={12} />
									</button>
								</span>
							{/each}
							<button
								class="pg-tab-new"
								aria-label="New terminal"
								title="New terminal (Ctrl+Shift+`)"
								onclick={() => void createTerminal({ focus: true })}
							>
								<Plus size={14} />
							</button>
						</div>
						<span class="pg-head-actions">
								{#if mode === 'fullos'}<span class="dim">guest</span>{/if}
								<button
									class="pg-icon-btn"
									title="Clear panel"
									aria-label="Clear panel"
									onclick={() => {
										if (tab === 'terminal') activeShell()?.clearTerminal();
										else outputLog = [];
									}}
								>
									<Eraser size={14} />
								</button>
								<button
									class="pg-icon-btn"
									title={termMax ? 'Restore panel' : 'Maximize panel'}
									aria-label={termMax ? 'Restore panel size' : 'Maximize panel'}
									aria-pressed={termMax}
									onclick={toggleMax}
								>
									{#if termMax}<Minimize2 size={14} />{:else}<Maximize2 size={14} />{/if}
								</button>
								<button
									class="pg-icon-btn"
									title="Hide panel (Ctrl+`)"
									aria-label="Hide panel"
									onclick={() => togglePanel()}
								>
									<X size={14} />
								</button>
							</span>
						</div>
						<div class="pg-tabpane" class:is-hidden={tab !== 'terminal'}>
						{#if vmOff}
							<div class="pg-vm-off">
								<p>VM is off</p>
								<button class="pg-proj-pop-act is-primary" onclick={() => void powerOn()}>Power on</button>
							</div>
						{:else if terms.length === 0}
							<div class="pg-term-empty">
								<p>No terminals</p>
								<button class="pg-proj-pop-act is-primary" onclick={() => void createTerminal({ focus: true })}>New terminal</button>
							</div>
						{:else if ap}
							{#each terms as t (t.id)}
								<div class="pg-tabpane" class:is-hidden={activeTermId !== t.id}>
									<PlaygroundShell
										bind:this={shellBind[t.id]}
										project={ap}
										onExecuted={onProjectChanged}
										mode={mode}
										onExit={(code) => handleTerminalExit(t.id, t.gen, code)}
									/>
								</div>
							{/each}
						{/if}
					</div>
					<div class="pg-tabpane" class:is-hidden={tab !== 'output'}>
						<PlaygroundOutput lines={outputLog} />
					</div>
					</section>
				{/if}
			</div>
		</div>

		<footer class="pg-statusbar">
			{#if ap}
				<span class="truncate">entry {ap.entry}</span>
				<span class="shrink-0">{rnxFiles.length} rnx</span>
			{/if}
			{#if bootNote && mode === 'instant'}
				<span class="truncate">{bootNote}</span>
			{/if}
			{#if mode === 'fullos' && vmOff}
				<span class="truncate">fullos: VM off</span>
			{:else if mode === 'fullos'}
				<span class="truncate">fullos: {bootStatusLine(bootState, bootDetail)}</span>
				{#if isReadyState(bootState) && bootDetail}
					<span class="truncate">{bootDetail}</span>
				{/if}
				{#if bootState === 'ready-no-rnx'}
					<button
						class="pg-st-btn"
						onclick={() =>
							boot?.reprobe().then(() => {
								rnxInstalled = boot?.rnxInstalled ?? false;
							})}>retry rnx probe</button
					>
				{/if}
			{/if}
			{#if savedFlash}<span class="pg-saved">saved</span>{/if}
			<span class="pg-st-right shrink-0">
				{status}{#if duration !== null} · {duration.toFixed(1)} ms{/if}{#if stale} · stale{/if}
			</span>
		</footer>
	</div>
</main>

{#if creatingProject || projMenuOpen || vmOpen || powerOpen}
	<button
		class="pg-proj-backdrop"
		aria-label="Close menu"
		onclick={() => {
			creatingProject = false;
			projMenuOpen = false;
			confirmingDeleteId = null;
			renamingId = null;
			powerOpen = false;
			forceConfirm = false;
			if (vmOpen) closeVmSettings();
		}}
	></button>
{/if}

{#if paletteOpen}
	<QuickOpen
		files={paletteFiles}
		onPick={openPaletteFile}
		onClose={() => (paletteOpen = false)}
	/>
{/if}

{#if popupOpen}
	<div class:is-closing={popupClosing}>
		<FullOsPopup
			bootState={bootState}
			detail={bootDetail}
			error={bootError}
			onCancel={cancelBoot}
			onRetry={() => {
				const b = boot;
				boot = null;
				bootDisposing = b?.dispose() ?? null;
				bootState = 'idle';
				bootError = '';
				void startBoot();
			}}
			onResetStorage={() => void resetStorageFromPopup()}
			onStay={cancelBoot}
		/>
	</div>
{/if}

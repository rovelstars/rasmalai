<script lang="ts">
	import { onMount } from 'svelte';
	import { engine } from '$lib/playground/engine.svelte';
	import { createShellState, runShellLine, type ShellState } from '$lib/playground/shell';
	import type { IdeProject } from '$lib/playground/project-model';
	import 'wraithterm/css/xterm.css';

	let {
		project,
		onExecuted,
		mode = 'instant',
		onExit = () => undefined
	}: {
		project: IdeProject;
		onExecuted: () => void;
		mode?: 'instant' | 'fullos';
		onExit?: (code: number) => void;
	} = $props();

	let exited = false;

	export function showExited(code: number): void {
		exitSession(code);
	}

	function exitSession(code: number): void {
		if (exited) return;
		exited = true;
		term?.write(`\r\n\x1b[90mProcess exited with code ${code}\x1b[0m\r\n`);
		onExit(code);
	}

	let guestSink: ((data: string) => void) | null = null;

	export function feedOutput(text: string): void {
		term?.write(text);
	}

	export function clearTerminal(): void {
		term?.clear();
	}

	export function focusTerminal(): void {
		term?.focus();
	}

	let guestResize: ((cols: number, rows: number) => void) | null = null;

	export function setGuestInput(fn: ((data: string) => void) | null): void {
		const was = guestSink !== null;
		guestSink = fn;
		if (fn && !was) {
			term?.clear();
			if (term) guestResize?.(term.cols, term.rows);
		}
	}

	export function refitNow(): void {
		requestAnimationFrame(() => {
			requestAnimationFrame(() => {
				if (!term) return;
				try {
					fitAddon?.fit();
				} catch {
					return;
				}
				guestResize?.(term.cols, term.rows);
				try {
					term.refresh(0, Math.max(0, term.rows - 1));
				} catch {
					return;
				}
			});
		});
	}

	export function setGuestResize(fn: ((cols: number, rows: number) => void) | null): void {
		guestResize = fn;
		if (fn && term) fn(term.cols, term.rows);
	}

	export function getTermSize(): { cols: number; rows: number } {
		return { cols: term?.cols ?? 80, rows: term?.rows ?? 24 };
	}

	type TermLike = {
		open: (parent: HTMLElement) => void;
		write: (data: string) => void;
		clear: () => void;
		focus: () => void;
		dispose: () => void;
		onData: (handler: (data: string) => void) => { dispose: () => void };
		loadAddon: (addon: unknown) => void;
		attachCustomKeyEventHandler: (handler: (e: KeyboardEvent) => boolean) => void;
		onResize: (handler: (size: { cols: number; rows: number }) => void) => void;
		hasSelection: () => boolean;
		getSelection: () => string;
		scrollLines: (amount: number) => void;
		scrollToTop: () => void;
		scrollToBottom: () => void;
		refresh: (start: number, end: number) => void;
		cols: number;
		rows: number;
		options: { theme?: Record<string, string>; fontSize?: number };
	};

	const PROMPT = '$ ';

	let host = $state<HTMLDivElement | null>(null);
	let term: TermLike | null = null;
	let line = '';
	let cursor = 0;
	let history: string[] = [];
	let histIx = -1;
	let draft = '';
	let busy = false;
	let sh: ShellState = createShellState();

	function auraRgb(name: string, alpha?: number): string {
		const raw = getComputedStyle(document.documentElement).getPropertyValue(name).trim();
		const parts = raw.split(/\s+/).join(',');
		return alpha === undefined ? `rgb(${parts})` : `rgba(${parts},${alpha})`;
	}

	function auraTheme(): Record<string, string> {
		const red = auraRgb('--aura-red');
		const green = auraRgb('--aura-green');
		const orange = auraRgb('--aura-orange');
		const cyan = auraRgb('--aura-cyan');
		const pink = auraRgb('--aura-pink');
		const text = auraRgb('--aura-text');
		const bg = auraRgb('--aura-surface');
		return {
			background: bg,
			foreground: text,
			cursor: auraRgb('--aura-purple'),
			cursorAccent: bg,
			selectionBackground: auraRgb('--aura-purple', 0.35),
			selectionForeground: text,
			selectionInactiveBackground: auraRgb('--aura-purple', 0.18),
			black: auraRgb('--aura-surfaceElevated'),
			red,
			green,
			yellow: orange,
			blue: cyan,
			magenta: pink,
			cyan,
			white: text,
			brightBlack: auraRgb('--aura-faint'),
			brightRed: red,
			brightGreen: green,
			brightYellow: orange,
			brightBlue: cyan,
			brightMagenta: pink,
			brightCyan: cyan,
			brightWhite: text
		};
	}

	function writeRaw(data: string): void {
		term?.write(data);
	}

	function writePrompt(): void {
		writeRaw(PROMPT);
	}

	function writeOut(text: string, color?: number): void {
		if (!text) return;
		let normalized = text.replace(/\r\n/g, '\n').replace(/\n/g, '\r\n');
		if (!normalized.endsWith('\r\n')) normalized += '\r\n';
		writeRaw(color === undefined ? normalized : `\x1b[${color}m${normalized}\x1b[0m`);
	}

	function redrawLine(): void {
		writeRaw(`\r\x1b[K${PROMPT}${line}`);
		const back = line.length - cursor;
		if (back > 0) writeRaw(`\x1b[${back}D`);
	}

	function insertText(text: string): void {
		if (cursor === line.length) {
			line += text;
			cursor = line.length;
			writeRaw(text);
			return;
		}
		const tail = line.slice(cursor);
		line = line.slice(0, cursor) + text + tail;
		cursor += text.length;
		writeRaw(`${text}${tail}\x1b[${tail.length}D`);
	}

	function backspace(): void {
		if (cursor === 0) return;
		line = line.slice(0, cursor - 1) + line.slice(cursor);
		cursor -= 1;
		if (cursor === line.length) {
			writeRaw('\b \b');
		} else {
			const tail = line.slice(cursor);
			writeRaw(`\b${tail} \x1b[${tail.length + 1}D`);
		}
	}

	function deleteAtCursor(): void {
		if (cursor >= line.length) return;
		line = line.slice(0, cursor) + line.slice(cursor + 1);
		const tail = line.slice(cursor);
		writeRaw(`${tail} \x1b[${tail.length + 1}D`);
	}

	function historyUp(): void {
		if (history.length === 0) return;
		if (histIx < 0) draft = line;
		histIx = histIx < 0 ? history.length - 1 : Math.max(0, histIx - 1);
		line = history[histIx];
		cursor = line.length;
		redrawLine();
	}

	function historyDown(): void {
		if (histIx < 0) return;
		histIx += 1;
		if (histIx >= history.length) {
			histIx = -1;
			line = draft;
		} else {
			line = history[histIx];
		}
		cursor = line.length;
		redrawLine();
	}

	async function submitLine(): Promise<void> {
		const cmd = line;
		writeRaw('\r\n');
		line = '';
		cursor = 0;
		histIx = -1;
		draft = '';
		if (cmd.trim().length === 0) {
			writePrompt();
			return;
		}
		history = [...history, cmd].slice(-100);
		const exitMatch = /^exit(?:\s+(\d+))?\s*$/.exec(cmd.trim());
		if (exitMatch) {
			exitSession(exitMatch[1] ? Number(exitMatch[1]) : 0);
			return;
		}
		busy = true;
		try {
			try {
				await engine.ensureLoaded();
			} catch (e) {
				writeOut(e instanceof Error ? e.message : 'engine failed to load', 31);
				return;
			}
			try {
				const res = await runShellLine(project, sh, cmd, {
					checkProject: (json, entry) => engine.checkProject(json, entry),
					runProject: (json, entry) => engine.runProject(json, entry),
					testProject: (json, entry) => engine.testProject(json, entry),
					formatSource: (src) => engine.formatSource(src)
				});
				writeOut(res.stdout);
				if (res.stderr) writeOut(res.stderr, 31);
				if (res.exitCode !== 0) writeOut(`[exit ${res.exitCode}]`, 33);
			} catch (e) {
				writeOut(e instanceof Error ? e.message : 'command failed', 31);
			}
		} finally {
			busy = false;
			onExecuted();
			if (!exited) writePrompt();
		}
	}

	function onData(data: string): void {
		if (exited) return;
		if (mode === 'fullos') {
			if (guestSink) guestSink(data);
			else if (data.includes('\r') || data.includes('\n')) {
				writeOut('Full OS guest is not connected yet.', 31);
			}
			return;
		}
		let i = 0;
		while (i < data.length) {
			if (busy) return;
			const ch = data[i];
			if (ch === '\x1b') {
				const match = /^\x1b\[([0-9;~]*)([A-Za-z])/.exec(data.slice(i));
				if (!match) {
					i += 1;
					continue;
				}
				const params = match[1];
				const final = match[2];
				i += match[0].length;
				if (final === 'A') historyUp();
				else if (final === 'B') historyDown();
				else if (final === 'C') {
					if (cursor < line.length) {
						cursor += 1;
						writeRaw('\x1b[C');
					}
				} else if (final === 'D') {
					if (cursor > 0) {
						cursor -= 1;
						writeRaw('\x1b[D');
					}
				} else if (final === 'H' || (final === '~' && (params === '1' || params === '7'))) {
					if (cursor > 0) writeRaw(`\x1b[${cursor}D`);
					cursor = 0;
				} else if (final === 'F' || (final === '~' && (params === '4' || params === '8'))) {
					const fwd = line.length - cursor;
					if (fwd > 0) writeRaw(`\x1b[${fwd}C`);
					cursor = line.length;
				} else if (final === '~' && params === '3') deleteAtCursor();
				continue;
			}
			i += 1;
			if (ch === '\r' || ch === '\n') {
				if (ch === '\r' && data[i] === '\n') i += 1;
				void submitLine();
			} else if (ch === '\x7f' || ch === '\b') backspace();
			else if (ch === '\x03') {
				line = '';
				cursor = 0;
				histIx = -1;
				writeRaw('^C\r\n');
				writePrompt();
			} else if (ch === '\x04') {
				if (line.length === 0) {
					exitSession(0);
					return;
				}
				deleteAtCursor();
			}
			else if (ch === '\x0c') {
				term?.clear();
				redrawLine();
			} else if (ch === '\x15') {
				line = '';
				cursor = 0;
				redrawLine();
			} else if (ch === '\x01') {
				if (cursor > 0) writeRaw(`\x1b[${cursor}D`);
				cursor = 0;
			} else if (ch === '\x05') {
				const fwd = line.length - cursor;
				if (fwd > 0) writeRaw(`\x1b[${fwd}C`);
				cursor = line.length;
			} else if (ch >= ' ') insertText(ch);
		}
	}

	let fitAddon: { fit: () => void } | null = null;
	let termFont = 12;

	function applyTermFont(px: number): void {
		termFont = Math.min(20, Math.max(9, Math.round(px)));
		if (term) {
			term.options.fontSize = termFont;
			try {
				term.refresh(0, Math.max(0, term.rows - 1));
			} catch {
				// renderer may not support refresh yet; fit below still applies
			}
		}
		try {
			localStorage.setItem('rasmalai-pg-term-font', String(termFont));
		} catch {
			// storage unavailable: size still applies this session
		}
		requestAnimationFrame(() => {
			try {
				fitAddon?.fit();
			} catch {
				return;
			}
		});
	}

	function copySelection(): boolean {
		if (!term?.hasSelection()) return false;
		const sel = term.getSelection();
		if (sel) void navigator.clipboard?.writeText(sel).catch(() => undefined);
		return true;
	}

	async function pasteClipboard(): Promise<void> {
		try {
			const text = await navigator.clipboard.readText();
			if (!text) return;
			if (mode === 'fullos' && guestSink) guestSink(text);
			else onData(text);
		} catch {
			return;
		}
	}

	function onCustomKey(e: KeyboardEvent): boolean {
		if (e.type !== 'keydown' || !term) return true;
		const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
		const isMac = /Mac/.test(navigator.platform ?? '');
		if (e.shiftKey && !e.ctrlKey && !e.metaKey && (e.key === 'PageDown' || e.key === 'PageUp')) {
			e.preventDefault();
			term.scrollLines(e.key === 'PageDown' ? term.rows : -term.rows);
			return false;
		}
		if (e.shiftKey && !e.ctrlKey && !e.metaKey && (e.key === 'Home' || e.key === 'End')) {
			e.preventDefault();
			if (e.key === 'Home') term.scrollToTop();
			else term.scrollToBottom();
			return false;
		}
		if ((e.ctrlKey || e.metaKey) && e.shiftKey && key === 'c') {
			e.preventDefault();
			copySelection();
			return false;
		}
		if (e.ctrlKey && !e.metaKey && !e.shiftKey && e.key === 'Insert') {
			e.preventDefault();
			copySelection();
			return false;
		}
		if ((e.ctrlKey || e.metaKey) && e.shiftKey && key === 'v') {
			e.preventDefault();
			void pasteClipboard();
			return false;
		}
		if (e.shiftKey && !e.ctrlKey && !e.metaKey && e.key === 'Insert') {
			e.preventDefault();
			void pasteClipboard();
			return false;
		}
		if (e.ctrlKey && e.shiftKey && key === 'k') {
			e.preventDefault();
			term.clear();
			return false;
		}
		if (e.ctrlKey && e.shiftKey && (key === 'i' || key === 'j')) {
			e.preventDefault();
			return false;
		}
		if (e.ctrlKey && e.shiftKey && (key === '=' || key === '+')) {
			e.preventDefault();
			applyTermFont(termFont + 1);
			return false;
		}
		if (e.ctrlKey && e.shiftKey && (key === '-' || key === '_')) {
			e.preventDefault();
			applyTermFont(termFont - 1);
			return false;
		}
		if (e.ctrlKey && e.shiftKey && key === '0') {
			e.preventDefault();
			applyTermFont(12);
			return false;
		}
		if (
			(e.ctrlKey && !e.metaKey && !e.shiftKey && (key === '=' || key === '+')) ||
			(isMac && e.metaKey && !e.ctrlKey && !e.shiftKey && (key === '=' || key === '+'))
		) {
			e.preventDefault();
			applyTermFont(termFont + 1);
			return false;
		}
		if (
			(e.ctrlKey && !e.metaKey && !e.shiftKey && key === '-') ||
			(isMac && e.metaKey && !e.ctrlKey && !e.shiftKey && key === '-')
		) {
			e.preventDefault();
			applyTermFont(termFont - 1);
			return false;
		}
		if (
			(e.ctrlKey && !e.metaKey && !e.shiftKey && key === '0') ||
			(isMac && e.metaKey && !e.ctrlKey && !e.shiftKey && key === '0')
		) {
			e.preventDefault();
			applyTermFont(12);
			return false;
		}
		if (isMac && e.metaKey && !e.ctrlKey && !e.shiftKey) {
			if (key === 'c') {
				if (copySelection()) {
					e.preventDefault();
					return false;
				}
				return true;
			}
			if (key === 'v') {
				e.preventDefault();
				void pasteClipboard();
				return false;
			}
			if (key === 'k') {
				e.preventDefault();
				term.clear();
				return false;
			}
		}
		if (e.ctrlKey && !e.metaKey && !e.shiftKey && key === 'c' && term.hasSelection()) {
			e.preventDefault();
			copySelection();
			return false;
		}
		return true;
	}

	onMount(() => {
		if (!host) return;
		let disposed = false;
		let resizeObserver: ResizeObserver | null = null;
		let themeObserver: MutationObserver | null = null;
		void (async () => {
			const [{ Terminal }, { FitAddon }] = await Promise.all([
				import('wraithterm/xterm'),
				import('@xterm/addon-fit')
			]);
			if (disposed || !host) return;
			try {
				const stored = Number(localStorage.getItem('rasmalai-pg-term-font'));
				if (Number.isFinite(stored) && stored >= 9 && stored <= 20) termFont = Math.round(stored);
			} catch {
				// storage unavailable: default size stands
			}
			const created = new Terminal({
				fontFamily: "'JetBrains Mono', ui-monospace, monospace",
				fontSize: termFont,
				lineHeight: 1.0,
				scrollback: 1000,
				cursorBlink: true,
				theme: auraTheme()
			}) as unknown as TermLike;
			const fit = new FitAddon() as { fit: () => void };
			fitAddon = fit;
			created.loadAddon(fit);
			term = created;
			created.open(host);
			created.onData(onData);
			created.onResize(({ cols, rows }) => guestResize?.(cols, rows));
			created.attachCustomKeyEventHandler(onCustomKey);
			let fitQueued = false;
			const safeFit = () => {
				if (disposed || fitQueued) return;
				fitQueued = true;
				requestAnimationFrame(() => {
					fitQueued = false;
					if (disposed) return;
					try {
						fit.fit();
					} catch {
						return;
					}
				});
			};
			safeFit();
			void document.fonts?.ready.then(() => {
				fitQueued = false;
				safeFit();
			});
			resizeObserver = new ResizeObserver(safeFit);
			resizeObserver.observe(host);
			themeObserver = new MutationObserver(() => {
				if (term) term.options.theme = auraTheme();
			});
			themeObserver.observe(document.documentElement, {
				attributes: true,
				attributeFilter: ['class']
			});
			writePrompt();
		})();
		return () => {
			disposed = true;
			resizeObserver?.disconnect();
			themeObserver?.disconnect();
			term?.dispose();
			term = null;
		};
	});
</script>

<div class="pg-outpane pg-shellpane" aria-label="Shell">
	<div bind:this={host} class="pg-shell-term" aria-label="Shell terminal"></div>
</div>

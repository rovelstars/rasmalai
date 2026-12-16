<script lang="ts">
	import { onMount } from 'svelte';
	import { engine } from '$lib/playground/engine.svelte';

	let {
		value = $bindable(''),
		onRun,
		filePath = 'main.rnx',
		getProject
	}: {
		value: string;
		onRun: () => void;
		filePath?: string;
		getProject?: () => { json: string; entry: string } | null;
	} = $props();

	let host = $state<HTMLDivElement | null>(null);

	type DiffsEditor = {
		getText: () => string;
		setMarkers: (markers: unknown[]) => void;
		applyEdits: (edits: unknown[]) => void;
		focus: (options?: unknown) => void;
	};
	type DiffsViewer = {
		setup: (root: HTMLElement) => void;
		setItems: (items: unknown[]) => void;
		updateItem: (item: unknown) => void;
		setOptions: (options: unknown) => void;
		cleanUp: () => void;
		openSearch: (options?: { mode?: 'find' | 'replace'; scope?: unknown; query?: string }) => void;
		closeSearch: () => void;
		isSearchOpen: () => boolean;
		navigateSearch: (direction: 'next' | 'previous') => void;
	};

	let viewer: DiffsViewer | null = null;
	let editor: DiffsEditor | null = null;
	let version = 0;
	let applyingExternal = false;
	let diagTimer: ReturnType<typeof setTimeout> | null = null;

	function offsetToLineCol(doc: string, offset: number): { line: number; character: number } {
		const clamped = Math.max(0, Math.min(offset, doc.length));
		const head = doc.slice(0, clamped);
		const line = head.split('\n').length - 1;
		const lastNl = head.lastIndexOf('\n');
		return { line, character: clamped - lastNl - 1 };
	}

	function siteTheme(): string {
		return document.documentElement.classList.contains('light') ? 'aura-light' : 'aura-dark';
	}

	async function refreshMarkers(doc: string): Promise<void> {
		if (!editor || !engine.loaded) return;
		try {
			const proj = getProject?.() ?? null;
			const diags = proj
				? await engine.diagProject(proj.json, proj.entry)
				: await engine.diagJson(doc);
			if (!editor) return;
			const markers = [];
			for (const d of diags) {
				if (proj && d.file !== filePath) continue;
				const from = Math.max(0, Math.min(d.start, doc.length));
				const to = Math.max(from, Math.min(d.end, doc.length));
				if (from === to) continue;
				markers.push({
					start: offsetToLineCol(doc, from),
					end: offsetToLineCol(doc, to),
					severity: d.severity === 'warning' ? 'warning' : 'error',
					message: `${d.code}: ${d.message}`,
					source: 'rnx'
				});
			}
			editor.setMarkers(markers);
		} catch {
			return;
		}
	}

	function scheduleMarkers(doc: string): void {
		if (diagTimer) clearTimeout(diagTimer);
		diagTimer = setTimeout(() => void refreshMarkers(doc), 350);
	}

	onMount(() => {
		if (!host) return;
		const onKeydown = (e: KeyboardEvent) => {
			if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
				e.preventDefault();
				onRun();
			}
		};
		host.addEventListener('keydown', onKeydown);
		const onHostClick = (e: MouseEvent) => {
			if (e.target !== host || !editor) return;
			const lines = editor.getText().split('\n');
			editor.focus({
				lineNumber: lines.length,
				character: lines[lines.length - 1].length
			});
		};
		host.addEventListener('click', onHostClick);
		let disposed = false;
		let themeObserver: MutationObserver | null = null;
		let resolveSearchShortcut: ((event: KeyboardEvent) => string | undefined) | null = null;
		const onWindowKeydown = (e: KeyboardEvent) => {
			if (!viewer || !resolveSearchShortcut || e.isComposing) return;
			const shortcut = resolveSearchShortcut(e);
			if (!shortcut) return;
			if (shortcut === 'next' || shortcut === 'previous') {
				if (!viewer.isSearchOpen()) return;
				e.preventDefault();
				e.stopPropagation();
				viewer.navigateSearch(shortcut);
				return;
			}
			e.preventDefault();
			e.stopPropagation();
			viewer.openSearch({ mode: shortcut as 'find' | 'replace' });
		};
		window.addEventListener('keydown', onWindowKeydown, { capture: true });
		void (async () => {
			const [{ CodeView, registerCustomLanguage, registerCustomTheme }, editModule] =
				await Promise.all([import('@pierre/diffs'), import('@pierre/diffs/edit')]);
			const { Editor } = editModule;
			resolveSearchShortcut = editModule.resolveSearchShortcut as (
				event: KeyboardEvent
			) => string | undefined;
			if (disposed || !host) return;
			registerCustomLanguage(
				'rasmalai',
				() =>
					import('$lib/playground/rnx.tmLanguage.json').then((m) => ({
						default: [m.default]
					})),
				['rnx']
			);
			registerCustomTheme('aura-dark', () => import('$lib/playground/rnx-theme-dark.json'));
			registerCustomTheme('aura-light', () => import('$lib/playground/rnx-theme-light.json'));
			const v = new CodeView({
				theme: siteTheme(),
				preferredHighlighter: 'shiki-wasm',
				useTokenTransformer: true,
				disableFileHeader: true,
				overflow: 'wrap',
				searchOptions: { disableShortcuts: true },
				createEditor(editorType: string, options: Record<string, unknown>, key?: string) {
					const ed = new Editor(editorType as 'file', {
						...options,
						onAttach(attached: DiffsEditor) {
							editor = attached;
							lastItemId = filePath;
							scheduleMarkers(attached.getText());
						}
					}, key);
					return ed;
				},
				onItemEditChange(event: { file?: { contents?: string } }) {
					const text = event.file?.contents;
					if (typeof text !== 'string') return;
					if (!applyingExternal) value = text;
					scheduleMarkers(text);
				},
				onItemEditComplete() {
					return 'accept';
				}
			}) as unknown as DiffsViewer;
			viewer = v;
			v.setup(host);
			v.setItems([
				{
					id: filePath,
					type: 'file',
					file: { name: filePath, contents: value },
					edit: true,
					version: 0
				}
			]);
			lastItemId = filePath;
			themeObserver = new MutationObserver(() => {
				v.setOptions({ theme: siteTheme() });
			});
			themeObserver.observe(document.documentElement, {
				attributes: true,
				attributeFilter: ['class']
			});
		})();
		return () => {
			disposed = true;
			window.removeEventListener('keydown', onWindowKeydown, { capture: true });
			host?.removeEventListener('keydown', onKeydown);
			host?.removeEventListener('click', onHostClick);
			themeObserver?.disconnect();
			if (diagTimer) clearTimeout(diagTimer);
			viewer?.cleanUp();
			viewer = null;
			editor = null;
		};
	});

	let lastItemId = '';
	$effect(() => {
		const next = value;
		const name = filePath;
		if (!viewer || !editor) return;
		if (editor.getText() === next && name === lastItemId) return;
		applyingExternal = true;
		if (name !== lastItemId) {
			version += 1;
			viewer.updateItem({
				id: name,
				type: 'file',
				file: { name, contents: next },
				edit: true,
				version
			});
			lastItemId = name;
		} else {
			const lines = editor.getText().split('\n');
			editor.applyEdits([
				{
					range: {
						start: { line: 0, character: 0 },
						end: { line: lines.length - 1, character: lines[lines.length - 1].length }
					},
					newText: next
				}
			]);
		}
		applyingExternal = false;
	});

	export function openSearchPanel(mode: 'find' | 'replace' = 'find'): void {
		if (!viewer) return;
		viewer.openSearch({ mode });
	}

	export function focusEditor(): void {
		editor?.focus();
	}

	export function setFontSize(px: number): void {
		if (!host) return;
		host.style.setProperty('--diffs-font-size', `${px}px`);
		host.style.setProperty('--diffs-line-height', `${Math.round(px * 1.54)}px`);
	}

	export async function formatDocument(): Promise<void> {
		if (!editor) return;
		const doc = editor.getText();
		const out = await engine.formatSource(doc);
		if (out === doc) return;
		const lines = doc.split('\n');
		editor.applyEdits([
			{
				range: {
					start: { line: 0, character: 0 },
					end: { line: lines.length - 1, character: lines[lines.length - 1].length }
				},
				newText: out
			}
		]);
		value = out;
	}
</script>

<div bind:this={host} class="pg-diffs-host" aria-label="Rasmalai source editor"></div>

<style>
	.pg-diffs-host {
		flex: 1;
		min-height: 0;
		overflow: auto;
		background: var(--color-paper-2);
		font-family: var(--font-mono);
		font-size: 13px;
	}
</style>

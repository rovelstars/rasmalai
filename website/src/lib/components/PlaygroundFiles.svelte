<script lang="ts">
	import { onMount } from 'svelte';
	import rnxIconSymbol from '$lib/playground/icons/rnx-icon.svg?raw';
	import configIconSymbol from '$lib/playground/icons/config-icon.svg?raw';
	import { FilePlus, FolderPlus, Search } from 'lucide-svelte';
	import { ensureDirAll, getNode, sortedFileList } from '$lib/playground/vfs';
	import {
		addFile,
		moveProjectFile,
		removeProjectFile,
		setProjectEntry,
		switchFile,
		type IdeProject
	} from '$lib/playground/project-model';

	let {
		project,
		onChanged
	}: {
		project: IdeProject;
		onChanged: () => void;
	} = $props();

	type TreeItemHandle = {
		deselect: () => void;
		isSelected: () => boolean;
		select: () => void;
	};
	type FileTreeLike = {
		cleanUp: () => void;
		getExpandedPaths: () => readonly string[];
		setExpandedPaths: (paths: readonly string[]) => void;
		getFocusedPath: () => string | null;
		getItem: (path: string) => TreeItemHandle | null;
		getSelectedPaths: () => readonly string[];
		getComposition: () => unknown;
		setComposition: (composition: unknown) => void;
		resetPaths: (paths: readonly string[], options?: { initialExpandedPaths?: readonly string[] }) => void;
		add: (path: string) => void;
		startRenaming: (path?: string, options?: { removeIfCanceled?: boolean }) => boolean;
		isSearchOpen: () => boolean;
		openSearch: (initialValue?: string) => void;
		closeSearch: () => void;
		render: (props: { fileTreeContainer: HTMLElement }) => void;
	};

	const RNX_ICON_SPRITE = `<svg xmlns="http://www.w3.org/2000/svg" width="0" height="0" style="position:absolute">${rnxIconSymbol}${configIconSymbol}</svg>`;

	const TREE_UNSAFE_CSS = `
[data-file-tree-search-container][data-open='false'] {
  display: none;
}
[data-type='context-menu-trigger'] {
  display: inline-flex;
  width: 24px;
  height: 24px;
  align-items: center;
  justify-content: center;
  border-radius: 4px;
  cursor: pointer;
}
[data-type='context-menu-trigger']:hover {
  background: rgb(127 127 127 / 0.18);
}
[data-type='context-menu-trigger'] svg {
  width: 16px;
  height: 16px;
  transform: rotate(90deg);
}
`;

	let host = $state<HTMLDivElement | null>(null);
	let tree: FileTreeLike | null = null;
	let lastSyncKey = '';
	let syncingSelection = false;
	let searchOpen = $state(false);

	let treePaths = $derived(sortedFileList(project.root).map((p) => p.replace(/^\//, '')));
	let entryPath = $derived(project.entry);

	function toAbs(treePath: string): string {
		return `/${treePath}`;
	}

	function focusedParentDir(): string {
		const focused = tree?.getFocusedPath() ?? null;
		if (!focused) return '';
		if (focused.endsWith('/')) return focused;
		const cut = focused.lastIndexOf('/');
		return cut >= 0 ? focused.slice(0, cut + 1) : '';
	}

	function ancestorDirs(path: string): string[] {
		const parts = path.split('/').filter(Boolean);
		const out: string[] = [];
		let at = '';
		for (let i = 0; i < parts.length - 1; i++) {
			at += `${parts[i]}/`;
			out.push(at);
		}
		return out;
	}

	function uniquePlaceholder(base: string): string {
		let candidate = base;
		let counter = 1;
		while (
			(tree?.getItem(candidate) ?? null) !== null ||
			getNode(project.root, toAbs(candidate.replace(/\/$/, ''))) !== null
		) {
			const suffix = base.endsWith('/') ? '/' : '';
			const stem = suffix ? base.slice(0, -1) : base;
			candidate = `${stem}-${counter}${suffix}`;
			counter += 1;
		}
		return candidate;
	}

	function createPlaceholder(isFolder: boolean, parentOverride?: string): void {
		if (!tree) return;
		const parent = parentOverride ?? focusedParentDir();
		const path = uniquePlaceholder(`${parent}${isFolder ? 'untitled-folder/' : 'untitled.rnx'}`);
		tree.add(path);
		const expanded = [...tree.getExpandedPaths()];
		for (const dir of ancestorDirs(path)) {
			if (!expanded.includes(dir)) expanded.push(dir);
		}
		tree.setExpandedPaths(expanded);
		tree.startRenaming(path, { removeIfCanceled: true });
	}

	function toggleSearch(): void {
		if (!tree) return;
		if (tree.isSearchOpen()) tree.closeSearch();
		else tree.openSearch();
	}

	let menuEl: HTMLElement | null = null;
	let menuCleanup: (() => void) | null = null;

	function detachMenu(): void {
		menuEl?.remove();
		menuEl = null;
		menuCleanup?.();
		menuCleanup = null;
	}

	function buildContextMenu(
		item: { kind: string; name: string; path: string },
		context: {
			anchorRect: { top: number; bottom: number; left: number; right: number };
			close: (options?: { restoreFocus?: boolean }) => void;
		},
		rootMode = false
	): HTMLElement {
		const menu = document.createElement('div');
		menu.className = 'pg-tree-menu';
		menu.setAttribute('role', 'menu');
		menu.setAttribute('data-file-tree-context-menu-root', 'true');
		const abs = toAbs(item.path.replace(/\/$/, ''));
		const isEntry = item.kind === 'file' && project.entry === abs;
		const makeButton = (
			label: string,
			opts: { danger?: boolean; shortcut?: string } | undefined,
			action: () => void
		) => {
			const button = document.createElement('button');
			button.type = 'button';
			const text = document.createElement('span');
			text.textContent = label;
			button.appendChild(text);
			if (opts?.shortcut) {
				const hint = document.createElement('span');
				hint.className = 'pg-tree-shortcut';
				hint.textContent = opts.shortcut;
				button.appendChild(hint);
			}
			if (opts?.danger) button.className = 'is-danger';
			button.onclick = () => {
				context.close({ restoreFocus: false });
				action();
			};
			menu.appendChild(button);
		};
		const separator = () => {
			const sep = document.createElement('div');
			sep.className = 'pg-tree-sep';
			sep.setAttribute('role', 'separator');
			menu.appendChild(sep);
		};
		if (rootMode) {
			makeButton('New file', undefined, () => createPlaceholder(false, ''));
			makeButton('New folder', undefined, () => createPlaceholder(true, ''));
		} else if (item.kind === 'directory') {
			const parent = item.path.endsWith('/') ? item.path : `${item.path}/`;
			makeButton('New file here', undefined, () => createPlaceholder(false, parent));
			makeButton('New folder here', undefined, () => createPlaceholder(true, parent));
			separator();
			makeButton('Rename', { shortcut: 'F2' }, () => {
				tree?.startRenaming(item.path);
			});
			makeButton('Delete', { danger: true }, () => {
				removeProjectFile(project, abs, true);
				onChanged();
			});
		} else {
			makeButton('Rename', { shortcut: 'F2' }, () => {
				tree?.startRenaming(item.path);
			});
			if (abs.endsWith('.rnx') && !isEntry) {
				makeButton('Set as entry point', undefined, () => {
					setProjectEntry(project, abs);
					onChanged();
				});
			}
			if (!isEntry) {
				separator();
				makeButton('Delete', { danger: true }, () => {
					removeProjectFile(project, abs, true);
					onChanged();
				});
			}
		}

		detachMenu();
		menuEl = menu;
		document.body.appendChild(menu);
		const w = menu.offsetWidth;
		const h = menu.offsetHeight;
		const anchor = context.anchorRect;
		const isPoint = anchor.left === anchor.right;
		let left: number;
		let top: number;
		if (isPoint) {
			left = Math.max(8, Math.min(anchor.left, window.innerWidth - w - 8));
			top = anchor.top;
			if (top + h > window.innerHeight - 8) top = Math.max(8, window.innerHeight - h - 8);
		} else {
			left = Math.max(8, Math.min(anchor.right - w, window.innerWidth - w - 8));
			top = anchor.bottom + 4;
			if (top + h > window.innerHeight - 8) top = Math.max(8, anchor.top - h - 4);
		}
		menu.style.left = `${left}px`;
		menu.style.top = `${top}px`;

		const buttons = [...menu.querySelectorAll<HTMLButtonElement>('button:not([disabled])')];
		requestAnimationFrame(() => buttons[0]?.focus());
		const onKey = (e: KeyboardEvent) => {
			if (e.key === 'Escape') {
				e.preventDefault();
				context.close();
				return;
			}
			if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
			e.preventDefault();
			e.stopPropagation();
			const idx = buttons.indexOf(document.activeElement as HTMLButtonElement);
			const next =
				idx < 0
					? buttons[0]
					: e.key === 'ArrowDown'
						? buttons[(idx + 1) % buttons.length]
						: buttons[(idx - 1 + buttons.length) % buttons.length];
			next?.focus();
		};
		const onScroll = () => context.close();
		const onPointerDown = (e: PointerEvent) => {
			if (menuEl && !menuEl.contains(e.target as Node)) context.close();
		};
		document.addEventListener('keydown', onKey, { capture: true });
		document.addEventListener('scroll', onScroll, { capture: true, passive: true });
		document.addEventListener('pointerdown', onPointerDown, { capture: true });
		menuCleanup = () => {
			document.removeEventListener('keydown', onKey, { capture: true });
			document.removeEventListener('scroll', onScroll, { capture: true });
			document.removeEventListener('pointerdown', onPointerDown, { capture: true });
		};
		const placeholder = document.createElement('span');
		return placeholder;
	}

	onMount(() => {
		let disposed = false;
		const onTreeContextMenu = (e: MouseEvent): void => {
			const onRow = e
				.composedPath()
				.some((el) => el instanceof Element && el.getAttribute('role') === 'treeitem');
			if (onRow) return;
			e.preventDefault();
			buildContextMenu(
				{ kind: 'directory', name: '', path: '' },
				{
					anchorRect: { top: e.clientY, bottom: e.clientY, left: e.clientX, right: e.clientX },
					close: () => detachMenu()
				},
				true
			);
		};
		const onTreeKeyup = (e: KeyboardEvent): void => {
			if (e.key !== 'ArrowUp' && e.key !== 'ArrowDown' && e.key !== 'Home' && e.key !== 'End') return;
			if (
				e.composedPath().some((el) => el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement)
			) {
				return;
			}
			if (tree?.isSearchOpen()) return;
			const focused = tree?.getFocusedPath() ?? null;
			if (focused) tree?.getItem(focused)?.select();
		};
		const onTreeKeydown = (e: KeyboardEvent): void => {
			if (e.key !== 'Delete' && e.key !== 'Backspace') return;
			if (
				e.composedPath().some((el) => el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement)
			) {
				return;
			}
			if (tree?.isSearchOpen()) return;
			const focused = tree?.getFocusedPath() ?? null;
			if (!focused) return;
			const abs = toAbs(focused.replace(/\/$/, ''));
			if (abs === project.entry) return;
			e.preventDefault();
			removeProjectFile(project, abs, true);
			onChanged();
		};
		host?.addEventListener('contextmenu', onTreeContextMenu);
		host?.addEventListener('keydown', onTreeKeydown);
		host?.addEventListener('keyup', onTreeKeyup);
		void (async () => {
			const { FileTree } = await import('@pierre/trees');
			if (disposed || !host) return;
			const initialPaths = sortedFileList(project.root).map((p) => p.replace(/^\//, ''));
			const dirs = initialPaths.filter((p) => p.endsWith('/'));
			const created = new FileTree({
				paths: initialPaths,
				initialExpandedPaths: dirs,
				initialSelectedPaths: [project.activePath.replace(/^\//, '')],
				density: 'compact',
				search: true,
				unsafeCSS: TREE_UNSAFE_CSS,
				icons: {
					set: 'standard',
					colored: false,
					spriteSheet: RNX_ICON_SPRITE,
					byFileExtension: { rnx: 'file-tree-icon-rnx' },
					byFileName: {
						'Project.config': 'file-tree-icon-rnx-config',
						'Project.deplock': 'file-tree-icon-rnx-config'
					}
				},
				renaming: {
					onRename: (event: { sourcePath: string; destinationPath: string; isFolder: boolean }) => {
						const from = toAbs(event.sourcePath);
						const dest = toAbs(event.destinationPath.replace(/\/$/, ''));
						if (getNode(project.root, from) !== null) {
							moveProjectFile(project, from, dest, '/');
						} else if (event.isFolder) {
							ensureDirAll(project.root, dest);
						} else {
							addFile(project, '/', dest);
						}
						onChanged();
					}
				},
				composition: {
					contextMenu: {
						triggerMode: 'both',
						render: (
							item: { kind: string; name: string; path: string },
							context: {
								anchorRect: { top: number; bottom: number; left: number; right: number };
								close: (options?: { restoreFocus?: boolean }) => void;
							}
						) => buildContextMenu(item, context),
						onClose: () => detachMenu()
					}
				},
				renderRowDecoration: ({ item }: { item: { path: string } }) => {
					if (item.path.replace(/\/$/, '') !== project.entry.replace(/^\//, '')) return null;
					return {
						text: 'entry',
						title: 'Entry point',
						parts: [{ text: 'entry', color: 'rgb(var(--aura-faint))' }]
					};
				},
				onSearchChange: (value: string | null) => {
					searchOpen = value !== null;
				},
				onSelectionChange: (selectedPaths: readonly string[]) => {
					if (syncingSelection) return;
					for (let i = selectedPaths.length - 1; i >= 0; i -= 1) {
						const path = selectedPaths[i];
						if (path.endsWith('/')) continue;
						if (switchFile(project, toAbs(path))) onChanged();
						break;
					}
				}
			}) as unknown as FileTreeLike;
			tree = created;
			host.innerHTML = '';
			created.render({ fileTreeContainer: host });
			lastSyncKey = `${project.id}\n${initialPaths.join('\n')}`;
		})();
		return () => {
			disposed = true;
			host?.removeEventListener('contextmenu', onTreeContextMenu);
			host?.removeEventListener('keydown', onTreeKeydown);
			host?.removeEventListener('keyup', onTreeKeyup);
			detachMenu();
			tree?.cleanUp();
			tree = null;
		};
	});

	$effect(() => {
		const paths = treePaths;
		const active = project.activePath.replace(/^\//, '');
		if (!tree) return;
		const key = `${project.id}\n${paths.join('\n')}`;
		syncingSelection = true;
		try {
			if (key !== lastSyncKey) {
				lastSyncKey = key;
				const expanded = tree.getExpandedPaths().filter((p) => paths.includes(p));
				tree.resetPaths(paths, {
					initialExpandedPaths: expanded.length > 0 ? expanded : paths.filter((p) => p.endsWith('/'))
				});
			}
			const item = tree.getItem(active);
			if (item) {
				for (const selectedPath of tree.getSelectedPaths()) {
					if (selectedPath !== active) tree.getItem(selectedPath)?.deselect();
				}
				if (!item.isSelected()) item.select();
			}
		} finally {
			syncingSelection = false;
		}
	});

	let lastEntry = '';
	$effect(() => {
		const entry = entryPath.replace(/^\//, '');
		const first = lastEntry === '';
		lastEntry = entry;
		if (first || !tree) return;
		tree.setComposition(tree.getComposition());
	});
</script>

<section class="pg-sidepane" aria-label="Project files">
	<div class="pg-pane-head">
		<span class="pg-pane-title" title={project.name}>{project.name}</span>
		<span class="pg-head-actions">
			<button
				class="pg-icon-btn"
				onclick={() => createPlaceholder(false)}
				title="New file"
				aria-label="New file"
			>
				<FilePlus size={15} />
			</button>
			<button
				class="pg-icon-btn"
				onclick={() => createPlaceholder(true)}
				title="New folder"
				aria-label="New folder"
			>
				<FolderPlus size={15} />
			</button>
			<button
				class="pg-icon-btn"
				onclick={toggleSearch}
				onpointerdown={(e) => e.preventDefault()}
				aria-pressed={searchOpen}
				title={searchOpen ? 'Hide file search' : 'Search files'}
				aria-label="Search files"
			>
				<Search size={15} />
			</button>
		</span>
	</div>
	<div bind:this={host} class="pg-tree-host" aria-label="Project files"></div>
</section>

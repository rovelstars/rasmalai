<script lang="ts">
	import type { Snippet } from 'svelte';
	import type { TocEntry, TocKind } from '$lib/docs/markdown';
	import { Box, Component, ListOrdered, Menu, SquareFunction, Type, Variable, X } from 'lucide-svelte';
	import { page } from '$app/state';

	let {
		label,
		nav,
		children,
		toc = [],
		header,
		drawerLabel = label
	}: {
		label: string;
		nav: Snippet;
		children: Snippet;
		toc?: TocEntry[];
		header?: Snippet;
		drawerLabel?: string;
	} = $props();

	const KIND_ICONS: Record<TocKind, typeof Box> = {
		function: SquareFunction,
		class: Box,
		enum: ListOrdered,
		constant: Variable,
		trait: Component,
		type: Type
	};

	let activeId = $state('');
	let lockId = $state<string | null>(null);
	let lockStart = 0;
	let drawer = $state(false);
	let scroller: HTMLElement | null = $state(null);
	let shellActive = $state(false);

	$effect(() => {
		const mq = window.matchMedia('(min-width: 1024px)');
		const sync = () => (shellActive = mq.matches);
		sync();
		mq.addEventListener('change', sync);
		return () => mq.removeEventListener('change', sync);
	});

	$effect(() => {
		void page.url.pathname;
		void shellActive;
		activeId = '';
		drawer = false;
		scroller?.scrollTo({ top: 0 });
		const root = document.querySelector('[data-docs-content]');
		if (!root) return;
		const targets = root.querySelectorAll('[id]');
		if (targets.length === 0) return;
		// In the locked desktop shell the article is its own scroller, so the
		// spy must observe against it; on smaller screens the window scrolls.
		// Entries are batched through rAF: one state write per frame, and only
		// when the active heading actually changes.
		let pendingId: string | null = null;
		let ticking = false;
		const flush = () => {
			ticking = false;
			if (lockId !== null) {
				const settled = pendingId === lockId;
				const timedOut = performance.now() - lockStart > 1000;
				if (!settled && !timedOut) {
					pendingId = null;
					return;
				}
				lockId = null;
			}
			if (pendingId !== null && pendingId !== activeId) activeId = pendingId;
			pendingId = null;
		};
		const anchorOffset =
			Number.parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--anchor-offset')) || 93;
		const obs = new IntersectionObserver(
			(entries) => {
				for (const e of entries) {
					if (e.isIntersecting) pendingId = (e.target as HTMLElement).id;
				}
				if (!ticking) {
					ticking = true;
					requestAnimationFrame(flush);
				}
			},
			{
				root: shellActive && scroller ? scroller : undefined,
				rootMargin: shellActive ? '-20% 0px -70% 0px' : `-${anchorOffset}px 0px -70% 0px`
			}
		);
		targets.forEach((t) => obs.observe(t));
		return () => {
			obs.disconnect();
			pendingId = null;
		};
	});

	function onKey(e: KeyboardEvent) {
		if (e.key === 'Escape') drawer = false;
	}

	function jumpTo(e: MouseEvent, id: string) {
		e.preventDefault();
		activeId = id;
		const reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
		if (!reduced) {
			lockId = id;
			lockStart = performance.now();
		}
		document.getElementById(id)?.scrollIntoView({ behavior: reduced ? 'auto' : 'smooth', block: 'start' });
	}
</script>

<svelte:window onkeydown={onKey} />

<div class="docs app-shell-docs">
	<div class="shell">
		<div class="docs-grid">
			<nav class="docs-nav hidden lg:block" aria-label={label}>
				<div class="docs-nav-inner">
					<div class="docs-panel">
						<p class="docs-panel-title">{label}</p>
						<div class="docs-panel-scroll">
							{@render nav()}
						</div>
					</div>
				</div>
			</nav>

			<main
				class="docs-main min-w-0"
				data-docs-content
				bind:this={scroller}
				onwheel={() => (lockId = null)}
				ontouchstart={() => (lockId = null)}
			>
				<div class="docs-tools">
					<button
						onclick={() => (drawer = true)}
						class="docs-menu lg:hidden"
						aria-label="Open {drawerLabel.toLowerCase()} index"
					>
						<Menu size={15} />
						<span>Contents</span>
					</button>
					{#if header}<div class="docs-tools-head min-w-0">{@render header()}</div>{/if}
				</div>
				{@render children()}
			</main>

			{#if toc.length > 0}
				<aside class="docs-toc hidden xl:block" aria-label="On this page">
					<div class="docs-toc-inner">
						<div class="docs-panel docs-toc-panel">
						<p class="docs-group">On this page</p>
						<div class="docs-panel-scroll">
							<ul class="docs-toc-list">
								{#each toc as t}
									{@const KindIcon = t.kind ? KIND_ICONS[t.kind] : null}
									<li class:docs-toc-sub={t.level === 3}>
										<a
											href="#{t.id}"
											class:docs-toc-api={!!KindIcon}
											onclick={(e) => jumpTo(e, t.id)}
											aria-current={activeId === t.id ? 'location' : undefined}
										>
											{#if KindIcon && t.kind}
												<span class="api-kind api-kind-{t.kind}" aria-hidden="true"><KindIcon size={11} strokeWidth={1.75} /></span>
												<span class="docs-toc-name">{t.text}</span>
											{:else}
												{t.text}
											{/if}
										</a>
									</li>
								{/each}
							</ul>
						</div>
						</div>
					</div>
				</aside>
			{/if}
		</div>

		<footer class="docs-shellfoot" aria-label="Site">
			<span>Rasmalai is dual-licensed under MIT or Apache-2.0.</span>
			<span class="docs-shellfoot-links">
				<a href="https://github.com/rovelstars/rasmalai">GitHub</a>
				<a href="/discord">Discord</a>
				<a href="/license">License</a>
			</span>
		</footer>
	</div>
</div>

{#if drawer}
	<!-- svelte-ignore a11y_click_events_have_key_events: the window Escape handler closes the drawer -->
	<div class="fixed inset-0 z-50 lg:hidden" onclick={() => (drawer = false)} role="presentation">
		<div class="absolute inset-0 bg-black/60" aria-hidden="true"></div>
		<nav
			class="drawer-slide absolute bottom-0 left-0 top-0 flex w-[min(84vw,320px)] flex-col overflow-hidden border-r border-aura-border bg-aura-bg px-5 py-4"
			aria-label={drawerLabel}
		>
			<div class="mb-4 flex shrink-0 items-center justify-between border-b border-aura-border pb-3">
				<span class="docs-group !mt-0">{drawerLabel}</span>
				<button onclick={() => (drawer = false)} class="docs-close" aria-label="Close index">
					<X size={15} />
				</button>
			</div>
			<div class="docs-panel-scroll min-h-0 flex-1">
				{@render nav()}
			</div>
		</nav>
	</div>
{/if}

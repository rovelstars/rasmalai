<script lang="ts">
	import { onMount } from 'svelte';
	import HeroWorkbench from '$lib/components/HeroWorkbench.svelte';
	import ParetoScatter from '$lib/components/ParetoScatter.svelte';
	import TradeoffSwitchboard from '$lib/components/TradeoffSwitchboard.svelte';
	import ToolchainStation from '$lib/components/ToolchainStation.svelte';
	import Journey from '$lib/journey/Journey.svelte';
	import ScopeLedger from '$lib/components/ScopeLedger.svelte';
	import RegistryLedger from '$lib/components/RegistryLedger.svelte';
	import HeapField from '$lib/hero/HeapField.svelte';
	import BackgroundFX from '$lib/components/BackgroundFX.svelte';
	import { CANONICAL_HOST } from '$lib/site';

	let copied = $state(false);
	let host = $state(CANONICAL_HOST);
	let protocol = $state('https:');
	type OsKind = 'unix' | 'windows';
	let os = $state<OsKind>('unix');
	let installCmd = $derived(
		os === 'windows' ? `irm ${protocol}//${host}/install.ps1 | iex` : `curl -fsSL ${protocol}//${host}/install.sh | sh`
	);

	onMount(() => {
		host = window.location.host;
		protocol = window.location.protocol;
		const ua = (navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData;
		const hint = ua?.platform ?? navigator.platform ?? navigator.userAgent ?? '';
		os = /win/i.test(hint) ? 'windows' : 'unix';
	});

	async function copyInstall() {
		const done = (ok: boolean) => {
			copied = ok;
			if (ok) setTimeout(() => (copied = false), 1500);
		};
		try {
			if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
				await navigator.clipboard.writeText(installCmd);
				done(true);
				return;
			}
		} catch {
			/* fall through to the legacy path */
		}
		done(legacyCopy(installCmd));
	}

	function legacyCopy(text: string): boolean {
		try {
			const ta = document.createElement('textarea');
			ta.value = text;
			ta.setAttribute('readonly', '');
			ta.style.position = 'fixed';
			ta.style.opacity = '0';
			document.body.appendChild(ta);
			ta.select();
			ta.setSelectionRange(0, ta.value.length);
			const ok = document.execCommand('copy');
			document.body.removeChild(ta);
			return ok;
		} catch {
			return false;
		}
	}

	const SECTIONS = [
		{ id: 'check', label: 'Check', accent: 'green' },
		{ id: 'memory', label: 'Memory', accent: 'purple' },
		{ id: 'pipeline', label: 'Pipeline', accent: 'cyan' },
		{ id: 'speed', label: 'Speed', accent: 'orange' },
		{ id: 'taxes', label: 'Taxes', accent: 'pink' },
		{ id: 'tools', label: 'Tools', accent: 'purple' },
		{ id: 'registry', label: 'Registry', accent: 'green' }
	];

	let activeSection = $state('check');
	let lockId = $state<string | null>(null);
	let lockStart = 0;
	let lastScrollAt = 0;

	function reducedMotion(): boolean {
		return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
	}

	function jump(e: MouseEvent, id: string) {
		e.preventDefault();
		activeSection = id;
		lockId = id;
		lockStart = performance.now();
		lastScrollAt = lockStart;
		const target = document.getElementById(id);
		target?.scrollIntoView({ behavior: reducedMotion() ? 'auto' : 'smooth', block: 'start' });
		if (reducedMotion()) lockId = null;
	}

	onMount(() => {
		const targets = SECTIONS.map((s) => document.getElementById(s.id)).filter(
			(el): el is HTMLElement => el !== null
		);
		if (targets.length === 0) return;
		// Scrollspy follows the section whose top has passed the upper third
		// of the viewport. The previous IntersectionObserver picked whichever
		// tall section won the ratio test, so Speed never held focus.
		// Click-lock: while a click-driven smooth scroll is in transit the
		// spy must not overwrite the clicked section with whichever section
		// is passing through the viewport.
		let ticking = false;
		const update = () => {
			ticking = false;
			const line = window.scrollY + window.innerHeight * 0.35;
			let current = targets[0].id;
			for (const t of targets) {
				if (t.getBoundingClientRect().top + window.scrollY <= line) current = t.id;
			}
			if (lockId !== null) {
				const settled = current === lockId && performance.now() - lastScrollAt > 150;
				const timedOut = performance.now() - lockStart > 1000;
				if (!settled && !timedOut) return;
				lockId = null;
			}
			if (activeSection !== current) activeSection = current;
		};
		const request = () => {
			lastScrollAt = performance.now();
			if (!ticking) {
				ticking = true;
				requestAnimationFrame(update);
			}
		};
		const release = () => {
			lockId = null;
			request();
		};
		update();
		window.addEventListener('scroll', request, { passive: true });
		window.addEventListener('resize', request);
		window.addEventListener('wheel', release, { passive: true });
		window.addEventListener('touchstart', release, { passive: true });
		return () => {
			window.removeEventListener('scroll', request);
			window.removeEventListener('resize', request);
			window.removeEventListener('wheel', release);
			window.removeEventListener('touchstart', release);
		};
	});

	const FACTS = [
		{ figure: '0', label: 'collector pauses', note: 'Scopes free on the releasing thread.' },
		{ figure: '2', label: 'reference types', note: 'ARC for ownership, GenRef for back-edges.' },
		{ figure: '3', label: 'cycle lints', note: 'W104, W108, W109 report what stays open.' }
	];
</script>

<svelte:head>
	<title>Rasmalai | Memory safety without a garbage collector</title>
	<meta
		name="description"
		content="A systems language with ARC and GenRef memory, four backends from one LIR, and one rnx binary for check, test, build, and publish."
	/>
</svelte:head>

<div class="home">
	<BackgroundFX />
	<header class="mast">
		<div class="shell mast-grid">
			<div class="mast-main">
				<h1 class="mast-title">
					Memory safety without a <span class="mast-title-accent">garbage collector</span>
				</h1>
				<p class="mast-lede">
					Scopes free what they own, so there is no collector pause and no lifetime to
					annotate. Shared ownership is ARC, back-edges use GenRef, and one binary checks,
					runs, and links the same source for four backends.
				</p>

				<div class="mast-actions">
					<div class="install">
						<div class="install-line">
							<span class="prompt" aria-hidden="true">{os === 'windows' ? '>' : '$'}</span>
							<code>{installCmd}</code>
						</div>
						<div class="install-foot">
							<div class="os-switch" role="group" aria-label="Operating system">
								<button
									onclick={() => (os = 'unix')}
									aria-pressed={os === 'unix'}
									class:os-active={os === 'unix'}
								>
									Linux / macOS
								</button>
								<button
									onclick={() => (os = 'windows')}
									aria-pressed={os === 'windows'}
									class:os-active={os === 'windows'}
								>
									Windows
								</button>
							</div>
							<button onclick={copyInstall} class="copy" aria-label="Copy install command">
								{copied ? 'copied' : 'copy'}
							</button>
						</div>
					</div>
					<a href="/playground" class="btn btn-ghost mast-cta">Open the playground</a>
					<a href="/guide" class="mast-link">Read the guide</a>
				</div>

			</div>

			<HeapField />
		</div>
	</header>

	<div class="shell report">
		<nav class="report-index" aria-label="Sections">
			<p class="report-index-label">On this page</p>
			<div class="report-index-scroll">
				{#each SECTIONS as s, i}
					<a
						href="#{s.id}"
						onclick={(e) => jump(e, s.id)}
						class="report-index-link"
						style="--accent: rgb(var(--aura-{s.accent}))"
						aria-current={activeSection === s.id ? 'true' : undefined}
					>
						<span class="report-index-num">{String(i + 1).padStart(2, '0')}</span>
						<span>{s.label}</span>
					</a>
				{/each}
			</div>
		</nav>

		<div class="report-body">
			<section id="check" class="block" style="--accent: rgb(var(--aura-green))">
				<header class="block-head">
					<h2 class="block-title">
						The type checker <span class="title-accent">runs</span> in your browser
					</h2>
					<p class="block-note">
						This is the real checker, compiled to wasm and running off-thread in your
						browser. Edit the source, press Re-JIT once to load the engine, and the same
						frontend the CLI runs answers in place.
					</p>
				</header>
				<figure class="figure">
					<HeroWorkbench />
					<figcaption class="fig-bar">
						<span class="fig-live"><span class="fig-dot"></span>on demand</span>
					</figcaption>
				</figure>
			</section>

			<section id="memory" class="block" style="--accent: rgb(var(--aura-purple))">
				<header class="block-head">
					<h2 class="block-title">
						Shared ownership is <span class="title-accent">ARC</span>, cycles are explicit
					</h2>
					<p class="block-note">
						Objects are reference counted, and back-edges use GenRef&lt;T&gt;, so a cycle is
						a type you chose. Lints catch own-field closure captures, mutual strong fields,
						and allowed cycles that nothing clears.
					</p>
				</header>
				<div class="split">
					<figure class="figure">
						<ScopeLedger />
					</figure>
					<dl class="facts">
						{#each FACTS as f}
							<div class="fact">
								<dt class="fact-figure">{f.figure}</dt>
								<dd class="fact-body">
									<span class="fact-label">{f.label}</span>
									<span class="fact-note">{f.note}</span>
								</dd>
							</div>
						{/each}
					</dl>
				</div>
			</section>

			<section id="pipeline" class="block" style="--accent: rgb(var(--aura-cyan))">
				<header class="block-head">
					<h2 class="block-title">
						One intermediate representation, <span class="title-accent">four</span> backends
					</h2>
					<p class="block-note">
						One canonical LIR feeds four backends: an interpreter, a Cranelift JIT, an LLVM
						JIT, and LLVM AOT. The test suite asserts stdout and exit codes match across
						all four.
					</p>
				</header>
				<figure class="figure">
					<Journey />
					<figcaption class="fig-bar">
						<span class="fig-cap">src/shade.rnx through the compiler</span>
					</figcaption>
				</figure>
			</section>

			<section id="speed" class="block" style="--accent: rgb(var(--aura-orange))">
				<header class="block-head">
					<h2 class="block-title">
						Speed measured against <span class="title-accent">other</span> toolchains
					</h2>
					<p class="block-note">
						Every workload is measured against the toolchains that solve it. The plot maps
						runtime against peak RAM or build time, and bottom-left wins. The methodology
						and raw run sit under the chart.
					</p>
				</header>
				<figure class="figure">
					<ParetoScatter />
				</figure>
			</section>

			<section id="taxes" class="block" style="--accent: rgb(var(--aura-pink))">
				<header class="block-head">
					<h2 class="block-title">
						What your current toolchain <span class="title-accent">costs</span>
					</h2>
					<p class="block-note">
						Every tool charges a tax. Pick the one you have paid and see what Rasmalai does
						instead.
					</p>
				</header>
				<figure class="figure">
					<TradeoffSwitchboard />
				</figure>
			</section>

			<section id="tools" class="block" style="--accent: rgb(var(--aura-purple))">
				<header class="block-head">
					<h2 class="block-title">
						One binary for check, test, and <span class="title-accent">build</span>
					</h2>
					<p class="block-note">
						Diagnostics, isolated tests, lint fixes that apply themselves, and native C-ABI
						imports all live behind one binary. Capabilities are proved at compile time, and
						<code>rnx build --lib</code> emits a static library plus header.
					</p>
				</header>
				<figure class="figure">
					<ToolchainStation />
				</figure>
			</section>

			<section id="registry" class="block block-end" style="--accent: rgb(var(--aura-green))">
				<header class="block-head">
					<h2 class="block-title">
						Every publish is audited, then <span class="title-accent">hashed</span>
					</h2>
					<p class="block-note">
						The server runs the compiler's analyzer over the source tree, rejects
						undeclared capabilities, canonicalizes and chunks it, then names the version
						by digest.
					</p>
				</header>
				<figure class="figure">
					<RegistryLedger />
					<figcaption class="fig-bar">
						<span class="fig-cap">schematic: one package, four stages</span>
					</figcaption>
				</figure>
				<div class="cta-grid">
					<a href="/packages" class="cta-card">
						<span class="cta-card-title">Browse packages</span>
						<span class="cta-card-note">Published source, audited and hashed by digest.</span>
					</a>
					<a href="/guide/08-modules-and-packages" class="cta-card">
						<span class="cta-card-title">Publish a package</span>
						<span class="cta-card-note">Modules, dependencies, and the publish steps.</span>
					</a>
					<a href="/manual" class="cta-card">
						<span class="cta-card-title">Manual</span>
						<span class="cta-card-note">The language reference, section by section.</span>
					</a>
				</div>
			</section>
		</div>
	</div>
</div>

<style>
	.home ::selection {
		background: rgb(var(--aura-purple) / 0.32);
	}

	/* Ambient orbs sit fixed behind everything; keep content above them. */
	.home > header,
	.home > .shell {
		position: relative;
		z-index: 1;
	}

	.mast :where(a, button):focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.mast {
		position: relative;
		isolation: isolate;
		overflow: clip;
		padding-block: clamp(48px, 6vw, 88px) clamp(40px, 5vw, 64px);
	}

	.mast-grid {
		position: relative;
		z-index: 1;
		display: grid;
		grid-template-columns: minmax(0, 35rem) minmax(0, 1fr);
		align-items: stretch;
		gap: clamp(28px, 4.4vw, 56px);
	}

	.mast-main {
		max-width: 640px;
		min-width: 0;
	}

	.mast-title {
		margin-top: var(--space-md);
		max-width: 15ch;
		font-family: var(--font-display);
		font-weight: 700;
		font-size: clamp(2.9rem, 5.4vw, 4.75rem);
		line-height: 0.98;
		letter-spacing: -0.035em;
		color: var(--color-ink);
		text-wrap: balance;
	}

	.mast-title-accent {
		color: var(--color-accent);
	}

	.mast-lede {
		margin-top: var(--space-lg);
		max-width: 52ch;
		font-size: var(--text-lead);
		line-height: 1.5;
		color: var(--color-muted);
	}

	.mast-actions {
		margin-top: var(--space-2xl);
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--space-lg);
	}

	.install {
		width: min(100%, 470px);
		border: 1px solid var(--color-rule-strong);
		border-radius: var(--radius-md);
		background: var(--color-plate);
		box-shadow: var(--shadow-raised);
	}

	.install-line {
		display: flex;
		align-items: baseline;
		gap: var(--space-xs);
		padding: var(--space-sm) var(--space-md);
		overflow-x: auto;
		white-space: nowrap;
		font-size: var(--text-xs);
	}

	.prompt {
		color: var(--color-accent);
	}

	.install-line code {
		border: 0;
		border-radius: 0;
		background: none;
		padding: 0;
		font-size: inherit;
		color: var(--color-ink);
	}

	@media (max-width: 1179px) {
		.install-line {
			white-space: normal;
			overflow-wrap: anywhere;
		}
	}

	@media (max-width: 640px) {
		.install-line {
			font-size: var(--text-2xs);
		}
	}

	.install-foot {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--space-sm);
		border-top: 1px solid var(--color-rule);
		padding: var(--space-xs) var(--space-sm);
	}

	.os-switch {
		display: flex;
		align-items: stretch;
		border: 1px solid var(--color-rule);
		border-radius: var(--radius-sm);
		background: var(--color-paper-2);
		overflow: hidden;
	}

	.os-switch button {
		padding: var(--space-xs) var(--space-sm);
		font-size: var(--text-2xs);
		color: var(--color-faint);
		white-space: nowrap;
		transition:
			color var(--dur-micro) ease,
			background-color var(--dur-micro) ease;
	}

	.os-switch button:focus-visible {
		outline: none;
		box-shadow: inset 0 0 0 2px var(--color-warn);
	}

	.os-switch button + button {
		border-left: 1px solid var(--color-rule);
	}

	.os-switch button:hover {
		color: var(--color-ink);
	}

	.os-switch .os-active {
		background: var(--color-paper-3);
		color: var(--color-ink);
		font-weight: 600;
	}

	.copy {
		border: 1px solid var(--color-rule);
		border-radius: var(--radius-sm);
		background: var(--color-paper-2);
		padding: var(--space-xs) var(--space-sm);
		font-family: var(--font-mono);
		font-size: var(--text-2xs);
		color: var(--color-muted);
		white-space: nowrap;
		transition:
			color var(--dur-micro) ease,
			border-color var(--dur-micro) ease;
	}

	.copy:hover {
		border-color: var(--color-accent);
		color: var(--color-ink);
	}

	.copy:active {
		transform: translateY(1px);
	}

	@media (prefers-reduced-motion: reduce) {
		.os-switch button,
		.copy {
			transition: none;
		}

		.copy:active {
			transform: none;
		}
	}

	.mast-cta {
		min-height: 44px;
	}

	.mast-link {
		font-size: var(--text-sm);
		font-weight: 600;
		color: var(--color-ink);
		text-decoration: underline;
		text-decoration-color: var(--color-accent);
		text-decoration-thickness: 2px;
		text-underline-offset: 4px;
	}

	.mast-link:hover {
		color: var(--color-accent);
	}

	.report {
		display: grid;
		grid-template-columns: 170px minmax(0, 1fr);
		gap: var(--gap-column);
	}

	.report-index {
		align-self: start;
		position: sticky;
		top: var(--sidebar-top);
		max-height: calc(100dvh - var(--sidebar-top) - var(--sidebar-gap));
		display: flex;
		flex-direction: column;
		overflow: hidden;
		border: 1px solid var(--color-rule);
		border-radius: var(--radius-md);
		background: var(--color-plate);
		padding: var(--space-md) var(--space-xs);
		box-shadow: var(--shadow-raised);
	}

	.report-index-label {
		flex: none;
		font-family: var(--font-body);
		font-size: var(--text-xs);
		font-weight: 600;
		color: var(--color-muted);
		padding: 0 var(--space-sm) var(--space-xs);
	}

	.report-index-scroll {
		flex: 1;
		min-height: 0;
		overflow-y: auto;
		overscroll-behavior: contain;
		scrollbar-width: thin;
		padding-bottom: var(--space-sm);
	}

	.report-index-link {
		display: flex;
		align-items: baseline;
		gap: var(--space-xs);
		border-left: 2px solid transparent;
		border-radius: 0 var(--radius-sm) var(--radius-sm) 0;
		padding: var(--space-xs) var(--space-sm);
		font-size: var(--text-sm);
		color: var(--color-muted);
		transition:
			color var(--dur-micro) ease,
			border-color var(--dur-micro) ease,
			background-color var(--dur-micro) ease;
	}

	.report-index-link:hover {
		background: rgb(var(--aura-text) / 0.04);
		color: var(--color-ink);
	}

	.report-index-link:hover .report-index-num {
		color: var(--accent, var(--color-accent));
	}

	.report-index-link[aria-current='true'] {
		background: rgb(var(--aura-text) / 0.06);
		border-left-color: var(--accent, var(--color-accent));
		color: var(--color-ink);
	}

	.report-index-num {
		font-family: var(--font-mono);
		font-size: var(--text-2xs);
		color: var(--color-faint);
	}

	.report-index-link[aria-current='true'] .report-index-num {
		color: var(--accent, var(--color-accent));
	}

	.report-body {
		min-width: 0;
		padding-bottom: var(--space-3xl);
		counter-reset: report-section;
	}

	.block {
		padding-top: var(--space-4xl);
		scroll-margin-top: calc(var(--header-h) + var(--space-md));
	}

	.block + .block {
		margin-top: var(--space-3xl);
		border-top: 1px solid var(--color-rule);
	}

	.block-head {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 0.72fr);
		gap: var(--space-lg);
		align-items: start;
		margin-bottom: var(--space-2xl);
	}

	.block-title {
		max-width: 22ch;
		font-family: var(--font-display);
		font-weight: 700;
		font-size: clamp(1.8rem, 3vw, 2.5rem);
		line-height: 1.02;
		letter-spacing: -0.032em;
		color: var(--color-ink);
		text-wrap: balance;
		counter-increment: report-section;
	}

	.block-title::before {
		content: counter(report-section, decimal-leading-zero);
		display: block;
		margin-bottom: var(--space-sm);
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		font-weight: 400;
		letter-spacing: 0;
		color: var(--accent, var(--color-accent));
	}

	.block-note {
		max-width: 46ch;
		padding-top: 0.4em;
		font-size: var(--text-sm);
		line-height: 1.65;
		color: var(--color-muted);
	}

	.block-note code {
		white-space: nowrap;
		color: var(--color-ink-2);
	}

	.figure {
		min-width: 0;
	}

	.fig-bar {
		display: flex;
		align-items: center;
		gap: var(--space-sm);
		margin-top: var(--space-sm);
		font-family: var(--font-body);
		font-size: var(--text-xs);
		line-height: 1.55;
		color: var(--color-faint);
	}

	.title-accent {
		color: var(--accent, var(--color-accent));
	}

	.fig-cap {
		min-width: 0;
	}

	.fig-live {
		margin-left: auto;
		display: inline-flex;
		align-items: center;
		gap: 5px;
		color: var(--color-muted);
	}

	.fig-dot {
		width: 5px;
		height: 5px;
		border-radius: 999px;
		background: var(--color-signal);
	}

	.split {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 280px;
		gap: var(--gap-column);
		align-items: start;
	}

	.facts {
		display: flex;
		flex-direction: column;
	}

	.fact {
		display: flex;
		align-items: baseline;
		gap: var(--space-md);
		border-bottom: 1px solid var(--color-rule);
		padding: var(--space-md) 0;
	}

	.fact:first-child {
		padding-top: 0;
	}

	.fact-figure {
		font-family: var(--font-display);
		font-weight: 600;
		font-size: clamp(2rem, 2.6vw, 2.6rem);
		line-height: 0.9;
		font-variant-numeric: tabular-nums;
		color: var(--color-ink);
	}

	.fact-body {
		display: flex;
		flex-direction: column;
		gap: 1px;
		min-width: 0;
	}

	.fact-label {
		font-size: var(--text-sm);
		color: var(--color-ink);
	}

	.fact-note {
		font-size: var(--text-xs);
		color: var(--color-faint);
	}

	.cta-grid {
		display: grid;
		grid-template-columns: repeat(3, minmax(0, 1fr));
		gap: var(--space-md);
		margin-top: var(--space-xl);
	}

	.cta-card {
		display: flex;
		flex-direction: column;
		gap: var(--space-2xs);
		border: 1px solid var(--color-rule);
		border-radius: var(--radius-md);
		background: var(--color-plate);
		padding: var(--space-lg);
		box-shadow: var(--shadow-raised);
		transition:
			border-color var(--dur-micro) ease,
			background-color var(--dur-micro) ease,
			transform var(--dur-micro) ease;
	}

	.cta-card:hover {
		border-color: var(--color-accent);
		background: var(--color-paper-2);
		transform: translateY(-2px);
	}

	.cta-card-title {
		font-family: var(--font-display);
		font-size: var(--text-lg);
		font-weight: 600;
		letter-spacing: -0.02em;
		color: var(--color-ink);
	}

	.cta-card-note {
		font-size: var(--text-sm);
		line-height: 1.55;
		color: var(--color-muted);
	}

	@media (max-width: 760px) {
		.cta-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}

	@media (prefers-reduced-motion: reduce) {
		.cta-card {
			transition: none;
		}

		.cta-card:hover {
			transform: none;
		}
	}

	@media (max-width: 1199px) {
		.report {
			grid-template-columns: 148px minmax(0, 1fr);
		}
	}

	@media (min-width: 768px) {
		.mast-title {
			font-size: clamp(3.4rem, 5.4vw, 4.75rem);
		}
	}

	@media (max-width: 1179px) and (min-width: 901px) {
		.mast-grid {
			grid-template-columns: minmax(0, 24rem) minmax(0, 1fr);
			gap: var(--space-xl);
		}

		.mast-title {
			max-width: 18ch;
		}

		.mast-lede {
			font-size: var(--text-md);
		}
	}

	@media (max-width: 900px) {
		.mast-grid {
			grid-template-columns: minmax(0, 1fr);
			gap: var(--space-xl);
			align-items: start;
		}

		.mast-main {
			max-width: none;
		}
	}

	@media (max-width: 1023px) {
		.mast-title {
			max-width: 20ch;
		}

		.report {
			grid-template-columns: minmax(0, 1fr);
			gap: 0;
		}

		.report-index {
			position: static;
			max-height: none;
			overflow-x: auto;
			overflow-y: hidden;
			display: flex;
			align-items: center;
			gap: var(--space-md);
			margin-top: var(--space-md);
			padding: var(--space-xs) var(--space-sm);
		}

		.report-index-scroll {
			display: flex;
			flex: none;
			align-items: center;
			gap: var(--space-md);
			overflow: visible;
			padding-bottom: 0;
		}

		.report-index-label {
			display: none;
		}

		.report-index-link {
			border-left: 0;
			padding: 0;
			white-space: nowrap;
		}

		.report-index-link[aria-current='true'] {
			border-left: 0;
			box-shadow: inset 0 -1px 0 var(--accent, var(--color-accent));
		}

		.block-head {
			grid-template-columns: minmax(0, 1fr);
			gap: var(--space-sm);
			margin-bottom: var(--space-lg);
		}

		.block-note {
			padding-top: 0;
		}

		.split {
			grid-template-columns: minmax(0, 1fr);
		}

		.block {
			padding-top: var(--space-2xl);
		}

		.block + .block {
			margin-top: var(--space-2xl);
		}
	}

	@media (max-width: 900px) {
		.mast {
			min-height: 0;
			padding-bottom: var(--space-xl);
		}

		.mast-main {
			max-width: none;
		}
	}
</style>

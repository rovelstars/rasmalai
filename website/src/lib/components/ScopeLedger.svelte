<script lang="ts">
	import { onMount } from 'svelte';
	import { Pause, Play, RotateCcw } from 'lucide-svelte';

	interface Slot {
		name: string;
		type: string;
		from: number;
		to: number;
		scalar?: boolean;
	}

	const VALUES: Slot[] = [
		{ name: 'sun', type: 'Vec4f', from: 0, to: 100 },
		{ name: 'acc', type: 'Vec4f', from: 3, to: 96 },
		{ name: 'v', type: 'Vec4f', from: 9, to: 88 },
		{ name: 'lit', type: 'Vec4f', from: 22, to: 91 },
		{ name: 'dot', type: 'Float', from: 78, to: 100, scalar: true }
	];

	const TOTAL_US = 400;
	const TICKS = [0, 0.25, 0.5, 0.75, 1];

	let t = $state(0.62);
	let playing = $state(false);
	let frame = 0;
	let lastTs = 0;
	let scrubbing = false;

	const reduced =
		typeof matchMedia !== 'undefined' && matchMedia('(prefers-reduced-motion: reduce)').matches;

	function stateOf(v: Slot): 'pending' | 'live' | 'released' {
		if (t * 100 < v.from) return 'pending';
		if (t * 100 <= v.to) return 'live';
		return 'released';
	}

	let live = $derived(VALUES.filter((v) => stateOf(v) === 'live').length);
	let released = $derived(VALUES.filter((v) => stateOf(v) === 'released').length);
	let elapsedUs = $derived(Math.round(t * TOTAL_US));

	function tick(now: number) {
		if (!lastTs) lastTs = now;
		const dt = now - lastTs;
		lastTs = now;
		t += dt / 2400;
		if (t >= 1) {
			t = 1;
			playing = false;
			frame = 0;
			return;
		}
		frame = requestAnimationFrame(tick);
	}

	function stop() {
		playing = false;
		cancelAnimationFrame(frame);
		frame = 0;
		lastTs = 0;
	}

	function togglePlay() {
		if (playing) {
			stop();
			return;
		}
		if (reduced) {
			t = 1;
			return;
		}
		if (t >= 1) {
			t = 0;
			lastTs = 0;
		}
		playing = true;
		lastTs = 0;
		frame = requestAnimationFrame(tick);
	}

	function replay() {
		if (reduced) {
			t = 1;
			return;
		}
		stop();
		t = 0;
		playing = true;
		lastTs = 0;
		frame = requestAnimationFrame(tick);
	}

	function setFromClientX(el: HTMLElement, clientX: number) {
		const r = el.getBoundingClientRect();
		if (r.width === 0) return;
		stop();
		t = Math.min(1, Math.max(0, (clientX - r.left) / r.width));
	}

	function onSliderDown(e: PointerEvent) {
		const el = e.currentTarget as HTMLElement;
		el.setPointerCapture(e.pointerId);
		scrubbing = true;
		setFromClientX(el, e.clientX);
	}

	function onSliderMove(e: PointerEvent) {
		if (!scrubbing) return;
		setFromClientX(e.currentTarget as HTMLElement, e.clientX);
	}

	function onSliderUp() {
		scrubbing = false;
	}

	function onSliderKeys(e: KeyboardEvent) {
		const step = e.shiftKey ? 0.05 : 0.01;
		if (e.key === 'ArrowRight' || e.key === 'ArrowUp') {
			e.preventDefault();
			stop();
			t = Math.min(1, t + step);
		} else if (e.key === 'ArrowLeft' || e.key === 'ArrowDown') {
			e.preventDefault();
			stop();
			t = Math.max(0, t - step);
		} else if (e.key === 'Home') {
			e.preventDefault();
			stop();
			t = 0;
		} else if (e.key === 'End') {
			e.preventDefault();
			stop();
			t = 1;
		}
	}

	onMount(() => () => cancelAnimationFrame(frame));
</script>

<div class="ledger" data-testid="scope-ledger">
	<div class="ledger-head">
		<span class="mono-label">scope · fn shade()</span>
		<span class="tabular time">{elapsedUs} µs</span>
	</div>

	<div class="chart" style="--t:{t}">
		{#each VALUES as v}
			{@const state = stateOf(v)}
			<div class="row" class:row-live={state === 'live'} class:row-released={state === 'released'}>
				<span class="name">{v.name}</span>
				<span class="type">{v.type}</span>
				<span class="bar-track">
					<span
						class="bar"
						class:bar-scalar={v.scalar}
						style="left:{v.from}%; width:{Math.max(v.to - v.from, 1)}%"
					></span>
					{#if state !== 'pending'}
						<span class="endmark" style="left:{v.to}%"></span>
					{/if}
				</span>
				<span class="state tabular">
					{state === 'live' ? 'live' : state === 'released' ? 'freed' : '—'}
				</span>
			</div>
		{/each}

		<div class="axis-row" aria-hidden="true">
			<span></span>
			<span></span>
			<span class="axis-labels">
				{#each TICKS as p, i}
					<span
						class="axis-label tabular"
						class:axis-first={i === 0}
						class:axis-last={i === TICKS.length - 1}
						style="left:{p * 100}%">{i === TICKS.length - 1 ? `${TOTAL_US} µs` : p * TOTAL_US}</span
					>
				{/each}
			</span>
			<span></span>
		</div>

		<div class="scrub-row">
			<span></span>
			<span></span>
			<div
				class="slider"
				role="slider"
				tabindex="0"
				aria-label="Scope timeline"
				aria-valuemin={0}
				aria-valuemax={TOTAL_US}
				aria-valuenow={elapsedUs}
				aria-valuetext="{elapsedUs} microseconds"
				onpointerdown={onSliderDown}
				onpointermove={onSliderMove}
				onpointerup={onSliderUp}
				onpointercancel={onSliderUp}
				onkeydown={onSliderKeys}
			>
				<span class="slider-track"></span>
			</div>
			<span></span>
		</div>

		{#each TICKS as p}
			<span class="hair" style="--p:{p}" aria-hidden="true"></span>
		{/each}
		<span class="playhead" aria-hidden="true"></span>
		<span class="thumb" aria-hidden="true"></span>
	</div>

	<div class="ledger-foot">
		<div class="counts tabular">
			<span>{live} live</span>
			<span class="sep">/</span>
			<span>{released} freed</span>
			<span class="sep">/</span>
			<span class="muted">0 retained</span>
		</div>
		<span class="transport">
			<button
				class="icon-btn"
				onclick={togglePlay}
				aria-label={playing ? 'Pause the scope timeline' : 'Play the scope timeline'}
				title={playing ? 'Pause' : 'Play'}
			>
				{#if playing}<Pause size={14} />{:else}<Play size={14} />{/if}
			</button>
			<button class="icon-btn" onclick={replay} aria-label="Replay the scope timeline" title="Replay">
				<RotateCcw size={14} />
			</button>
		</span>
	</div>
</div>

<style>
	.ledger {
		border: 1px solid var(--color-rule);
		border-radius: var(--radius-md);
		background:
			linear-gradient(rgb(var(--aura-text) / 0.02), transparent 40%),
			var(--color-paper-2);
		box-shadow: var(--shadow-raised);
		overflow: hidden;
	}

	.ledger-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		border-bottom: 1px solid var(--color-rule);
		background: var(--color-paper-3);
		padding: var(--space-sm) var(--space-md);
	}

	.mono-label {
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		color: var(--color-muted);
	}

	.time {
		font-family: var(--font-mono);
		font-size: var(--text-xs);
		color: var(--color-ink);
	}

	.chart {
		position: relative;
		padding: var(--space-md) var(--space-md) var(--space-sm);
		--name-w: 52px;
		--type-w: 54px;
		--state-w: 56px;
		--track-x: calc(var(--space-md) + var(--name-w) + var(--type-w));
		--track-w: calc(100% - var(--track-x) - var(--state-w) - var(--space-md));
		--play-x: calc(var(--track-x) + var(--track-w) * var(--t));
	}

	.row,
	.axis-row,
	.scrub-row {
		display: grid;
		grid-template-columns: var(--name-w) var(--type-w) minmax(0, 1fr) var(--state-w);
		align-items: center;
	}

	.row {
		position: relative;
		height: 34px;
		color: var(--color-faint);
	}

	.row-live {
		color: var(--color-ink);
	}

	.name {
		font-family: var(--font-mono);
		font-size: var(--text-xs);
	}

	.row-released .name {
		color: var(--color-muted);
	}

	.type {
		font-family: var(--font-mono);
		font-size: var(--text-2xs);
		color: var(--color-faint);
	}

	.bar-track {
		position: relative;
		height: 100%;
		}

	.bar {
		position: absolute;
		top: 50%;
		height: 2px;
		transform: translateY(-50%);
		border-radius: 1px;
		background: var(--color-rule-strong);
		transition:
			height var(--dur-short) ease,
			background-color var(--dur-short) ease;
	}

	.row-live .bar {
		height: 6px;
		border-radius: 3px;
		background: rgb(var(--aura-purple) / 0.85);
	}

	.row-released .bar {
		height: 6px;
		border-radius: 3px;
		background: rgb(var(--aura-text) / 0.32);
	}

	.bar-scalar {
		background: transparent;
		border: 1px solid rgb(var(--aura-text) / 0.35);
	}

	.row-live .bar-scalar {
		background: transparent;
		border-color: rgb(var(--aura-text) / 0.75);
	}

	.row-released .bar-scalar {
		background: transparent;
		border-color: rgb(var(--aura-text) / 0.3);
	}

	.endmark {
		position: absolute;
		top: 50%;
		width: 2px;
		height: 10px;
		transform: translate(-50%, -50%);
		background: var(--color-rule-strong);
	}

	.row-live .endmark {
		background: rgb(var(--aura-purple) / 0.85);
	}

	.row-released .endmark {
		background: var(--color-ink-2);
	}

	.state {
		font-family: var(--font-mono);
		font-size: var(--text-2xs);
		text-align: right;
		color: var(--color-faint);
	}

	.row-live .state {
		color: var(--color-accent);
	}

	.row-released .state {
		color: var(--color-muted);
	}

	.axis-row {
		height: 18px;
		margin-top: var(--space-2xs);
	}

	.axis-labels {
		position: relative;
		height: 100%;
	}

	.axis-label {
		position: absolute;
		top: 0;
		transform: translateX(-50%);
		font-family: var(--font-mono);
		font-size: var(--text-2xs);
		color: var(--color-faint);
		white-space: nowrap;
	}

	.axis-first {
		transform: none;
	}

	.axis-last {
		transform: translateX(-100%);
	}

	.hair {
		position: absolute;
		top: var(--space-md);
		bottom: calc(var(--space-sm) + 28px + 18px + var(--space-2xs));
		left: calc(var(--track-x) + var(--track-w) * var(--p));
		width: 1px;
		background: var(--color-rule);
		opacity: 0.5;
		pointer-events: none;
	}

	.playhead {
		position: absolute;
		top: var(--space-md);
		bottom: calc(var(--space-sm) + 14px);
		left: var(--play-x);
		width: 1px;
		background: var(--color-ink);
		opacity: 0.65;
		pointer-events: none;
	}

	.thumb {
		position: absolute;
		bottom: calc(var(--space-sm) + 14px);
		left: var(--play-x);
		width: 11px;
		height: 11px;
		transform: translate(-50%, 50%);
		border-radius: 50%;
		border: 2px solid var(--color-paper-2);
		background: var(--color-ink);
		pointer-events: none;
	}

	.scrub-row {
		height: 28px;
	}

	.slider {
		position: relative;
		height: 28px;
		cursor: ew-resize;
		touch-action: none;
		border-radius: var(--radius-xs);
	}

	.slider:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	.slider-track {
		position: absolute;
		left: 0;
		right: 0;
		top: 50%;
		height: 2px;
		transform: translateY(-50%);
		background: var(--color-rule);
		border-radius: 1px;
	}

	.ledger-foot {
		display: flex;
		align-items: center;
		justify-content: space-between;
		border-top: 1px solid var(--color-rule);
		padding: var(--space-xs) var(--space-md);
		font-size: var(--text-2xs);
		color: var(--color-muted);
	}

	.counts {
		display: flex;
		align-items: center;
		gap: 6px;
		color: var(--color-ink-2);
	}

	.sep {
		color: var(--color-rule-strong);
	}

	.muted {
		color: var(--color-faint);
	}

	.transport {
		display: inline-flex;
		gap: var(--space-xs);
	}

	.icon-btn {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 28px;
		height: 28px;
		border: 1px solid var(--color-rule);
		border-radius: var(--radius-sm);
		color: var(--color-muted);
		background: var(--color-paper-2);
	}

	.icon-btn:hover {
		border-color: var(--color-rule-strong);
		color: var(--color-ink);
	}

	.icon-btn:focus-visible {
		outline: 2px solid var(--color-accent);
		outline-offset: 2px;
	}

	@media (max-width: 480px) {
		.chart {
			--name-w: 42px;
			--type-w: 42px;
			--state-w: 46px;
		}

		.type {
			font-size: 10px;
		}

		.state {
			font-size: 10px;
		}

		.axis-label:nth-child(2),
		.axis-label:nth-child(4) {
			display: none;
		}
	}
</style>

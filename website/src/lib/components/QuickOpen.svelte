<script lang="ts">
	import { onMount } from 'svelte';
	import { filterFiles, moveActive } from '$lib/playground/panes';

	let {
		files,
		onPick,
		onClose
	}: {
		files: string[];
		onPick: (path: string) => void;
		onClose: () => void;
	} = $props();

	let query = $state('');
	let active = $state(0);
	let input = $state<HTMLInputElement | null>(null);

	let matches = $derived(filterFiles(files, query));

	$effect(() => {
		void matches.length;
		active = 0;
	});

	function onKeydown(e: KeyboardEvent): void {
		e.stopPropagation();
		if (e.key === 'Escape') {
			e.preventDefault();
			onClose();
		} else if (e.key === 'ArrowDown') {
			e.preventDefault();
			active = moveActive(active, 1, matches.length);
		} else if (e.key === 'ArrowUp') {
			e.preventDefault();
			active = moveActive(active, -1, matches.length);
		} else if (e.key === 'Enter') {
			e.preventDefault();
			const pick = matches[active];
			if (pick) onPick(pick);
		}
	}

	onMount(() => {
		input?.focus();
	});
</script>

<div
	class="pg-quick-scrim"
	role="presentation"
	onpointerdown={(e) => {
		if (e.target === e.currentTarget) onClose();
	}}
>
	<div class="pg-quick-panel modal-pop" role="dialog" aria-modal="false" aria-label="Quick open file">
		<input
			bind:this={input}
			bind:value={query}
			onkeydown={onKeydown}
			class="pg-quick-input"
			placeholder="Type a file name…"
			aria-label="Filter files"
			spellcheck={false}
			autocomplete="off"
		/>
		<div class="pg-quick-list" role="listbox" aria-label="Project files">
			{#each matches as f, i (f)}
				<button
					role="option"
					aria-selected={i === active}
					class="pg-quick-item"
					class:is-active={i === active}
					onpointerenter={() => (active = i)}
					onclick={() => onPick(f)}
				>
					{f}
				</button>
			{:else}
				<p class="pg-quick-empty">No matching files.</p>
			{/each}
		</div>
	</div>
</div>

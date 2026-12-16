<script lang="ts">
	import { tick } from 'svelte';

	export interface OutputLine {
		text: string;
		err?: boolean;
	}

	let {
		lines
	}: {
		lines: OutputLine[];
	} = $props();

	let box: HTMLDivElement | null = $state(null);

	$effect(() => {
		void lines.length;
		void tick().then(() => {
			if (box) box.scrollTop = box.scrollHeight;
		});
	});
</script>

<div bind:this={box} class="pg-output-log" aria-label="Output">
	{#each lines as l, i (i)}
		<p class="whitespace-pre-wrap break-words" class:text-aura-red={l.err}>{l.text}</p>
	{/each}
	{#if lines.length === 0}
		<p class="text-aura-faint">No output yet. Press Run or Cmd+Enter.</p>
	{/if}
</div>

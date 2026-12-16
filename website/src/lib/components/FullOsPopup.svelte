<script lang="ts">
	import { onMount } from 'svelte';
	import LoadingBar from '$lib/components/LoadingBar.svelte';
	import {
		bootStatusLine,
		isBootFailureState,
		type BootState
	} from '$lib/playground/fullos/status';

	let {
		bootState: bootSt,
		detail = '',
		error = '',
		onCancel,
		onRetry,
		onStay,
		onResetStorage
	}: {
		bootState: BootState;
		detail?: string;
		error?: string;
		onCancel: () => void;
		onRetry: () => void;
		onStay: () => void;
		onResetStorage?: () => void;
	} = $props();

	let panel = $state<HTMLDivElement | null>(null);
	const failed = $derived(isBootFailureState(bootSt));
	const line = $derived(bootStatusLine(bootSt, detail));

	function onKeydown(e: KeyboardEvent): void {
		if (e.key === 'Escape') {
			e.preventDefault();
			if (failed) onStay();
			else onCancel();
		}
	}

	onMount(() => {
		panel?.focus();
		window.addEventListener('keydown', onKeydown);
		return () => window.removeEventListener('keydown', onKeydown);
	});
</script>

<div
	class="pg-boot-scrim"
	role="presentation"
	onpointerdown={(e) => {
		if (e.target === e.currentTarget) {
			if (failed) onStay();
			else onCancel();
		}
	}}
>
	<div
		bind:this={panel}
		class="pg-boot-panel modal-pop"
		tabindex="-1"
		role="dialog"
		aria-modal="true"
		aria-label="Full OS"
	>
		<p class="pg-boot-title">Full OS</p>
		{#if failed}
			<p class="pg-boot-cause">{error || detail || line}</p>
			<div class="pg-boot-actions">
				<button class="pg-boot-btn" onclick={onRetry}>Retry</button>
				{#if onResetStorage}
					<button class="pg-boot-btn pg-boot-btn-danger" onclick={onResetStorage}>Reset VM disks</button>
				{/if}
				<button class="pg-boot-btn is-primary" onclick={onStay}>Stay on Instant</button>
			</div>
		{:else}
			<LoadingBar />
			<p class="pg-boot-status" aria-live="polite">{line}</p>
			<div class="pg-boot-actions">
				<button class="pg-boot-btn" onclick={onCancel}>Cancel</button>
			</div>
		{/if}
	</div>
</div>

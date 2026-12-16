export interface TermTab {
	id: string;
	num: number;
	gen: number;
	exited: boolean;
}

export const EXIT_CLOSE_DELAY_MS = 1200;

export function allocateTab(
	tabs: readonly TermTab[],
	nextSeq: number,
	gen: number
): { tab: TermTab; nextSeq: number } {
	const num = tabs.reduce((max, t) => Math.max(max, t.num), 0) + 1;
	return { tab: { id: `s${nextSeq}`, num, gen, exited: false }, nextSeq: nextSeq + 1 };
}

export function hasCurrentTab(tabs: readonly TermTab[], id: string, gen: number): boolean {
	return tabs.some((t) => t.id === id && t.gen === gen);
}

export function exitTarget(tabs: readonly TermTab[], id: string, gen: number): TermTab | undefined {
	return tabs.find((t) => t.id === id && t.gen === gen && !t.exited);
}

export function markExited(tabs: readonly TermTab[], id: string, gen: number): TermTab[] {
	if (!exitTarget(tabs, id, gen)) return [...tabs];
	return tabs.map((t) => (t.id === id && t.gen === gen ? { ...t, exited: true } : t));
}

export function removeTab(
	tabs: readonly TermTab[],
	id: string,
	activeId: string | null
): { tabs: TermTab[]; activeId: string | null } {
	const idx = tabs.findIndex((t) => t.id === id);
	if (idx < 0) return { tabs: [...tabs], activeId };
	const next = tabs.filter((t) => t.id !== id);
	let nextActive = activeId;
	if (activeId === id) {
		nextActive = next[Math.min(idx, next.length - 1)]?.id ?? null;
	}
	return { tabs: next, activeId: nextActive };
}

export function cycleTab(tabs: readonly TermTab[], activeId: string | null, delta: number): string | null {
	if (tabs.length === 0) return null;
	const idx = tabs.findIndex((t) => t.id === activeId);
	const from = idx < 0 ? 0 : idx;
	const next = (from + delta + tabs.length) % tabs.length;
	return tabs[next].id;
}

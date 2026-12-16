export const TREE_W_DEFAULT = 240;
export const TERM_H_DEFAULT = 220;
export const EDITOR_MIN = 80;

export const MODE_KEY = 'rasmalai-pg-mode';
export const TREE_W_KEY = 'rasmalai-pg-tree-w';
export const TERM_H_KEY = 'rasmalai-pg-term-h';
export const FONT_SIZE_KEY = 'rasmalai-pg-font-size';

export function clampTreeW(v: number, ideW: number): number {
	if (!Number.isFinite(v)) return TREE_W_DEFAULT;
	const max = Math.max(0, ideW - EDITOR_MIN);
	return Math.min(max, Math.max(0, Math.round(v)));
}

export function clampTermH(v: number, ideH: number): number {
	if (!Number.isFinite(v)) return TERM_H_DEFAULT;
	const max = Math.max(0, ideH - EDITOR_MIN);
	return Math.min(max, Math.max(0, Math.round(v)));
}

export function parseStoredPx(raw: string | null, fallback: number): number {
	if (raw === null) return fallback;
	const v = Number(raw);
	if (!Number.isFinite(v) || v < 0) return fallback;
	return Math.round(v);
}

export function filterFiles(paths: readonly string[], query: string): string[] {
	const tokens = query.toLowerCase().split(/\s+/).filter(Boolean);
	if (tokens.length === 0) return [...paths];
	return paths.filter((p) => {
		const hay = p.toLowerCase();
		return tokens.every((t) => hay.includes(t));
	});
}

export function moveActive(active: number, delta: number, len: number): number {
	if (len <= 0) return 0;
	const next = active + delta;
	if (next < 0) return len - 1;
	if (next >= len) return 0;
	return next;
}

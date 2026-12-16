import { renderToHtml } from '@pierre/words';
import { highlightCode } from '$lib/aura/highlight';
import { rnxSpansToHtml } from '$lib/aura/rnx-captures';
import { RNX_BLOCK_SPANS } from '$lib/aura/rnx-highlight.gen';

export type TocKind = 'function' | 'class' | 'enum' | 'constant' | 'trait' | 'type';

export interface TocEntry {
	id: string;
	text: string;
	level: number;
	kind?: TocKind;
}

function escHtml(s: string): string {
	return s
		.replace(/&/g, '&amp;')
		.replace(/</g, '&lt;')
		.replace(/>/g, '&gt;')
		.replace(/"/g, '&quot;');
}

function stripTags(html: string): string {
	return html
		.replace(/<[^>]*>/g, '')
		.replace(/&amp;/g, '&')
		.replace(/&lt;/g, '<')
		.replace(/&gt;/g, '>')
		.replace(/&quot;/g, '"');
}

function slugify(text: string): string {
	return text
		.toLowerCase()
		.replace(/[^a-z0-9\s-]/g, '')
		.trim()
		.replace(/\s+/g, '-');
}

// Verbatim path data from the lucide.dev `external-link` icon, rendered as
// a string because the markdown renderer outputs raw HTML.
const LINK_ICON =
	`<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" ` +
	`stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">` +
	`<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/>` +
	`<path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>`;

const EXTERNAL_ICON =
	`<svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" ` +
	`stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">` +
	`<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/></svg>`;

function renderCode(raw: string, lang: string): string {
	const code = raw ?? '';
	const runnable = lang === 'rnx' ? ' data-runnable="rnx"' : '';
	const copy = `<button data-copy data-code="${escHtml(code)}" class="doc-btn">copy</button>`;
	const actions =
		lang === 'rnx'
			? `<button data-playground data-code="${escHtml(code)}" class="doc-btn doc-run" title="Open in Playground">${EXTERNAL_ICON}<span>open</span></button>${copy}`
			: copy;
	const body =
		lang === 'rnx'
			? (() => {
					const spans = RNX_BLOCK_SPANS[code];
					return `<pre><code>${spans ? rnxSpansToHtml(spans) : escHtml(code)}</code></pre>`;
				})()
			: (() => {
					const generic = highlightCode(code, lang);
					if (generic) {
						return `<pre><code>${generic
							.map((s) => `<span class="${s.cls}">${escHtml(s.text)}</span>`)
							.join('')}</code></pre>`;
					}
					return `<pre><code>${escHtml(code)}</code></pre>`;
				})();
	return (
		`<div class="doc-code"${runnable} data-code="${escHtml(code)}" data-lang="${lang || 'text'}">` +
		`<div class="doc-codehead"><span class="doc-lang">${lang === 'rnx' ? '.rnx' : escHtml(lang || 'text')}</span>` +
		`<span class="doc-actions">${actions}</span></div>${body}</div>`
	);
}

export interface DocMeta {
	title: string;
	description: string;
	track?: string;
	sourceLang?: string;
	section?: string;
	order?: string;
	icon?: string;
}

export function parseFrontmatter(src: string): { meta: DocMeta; body: string } {
	const meta: DocMeta = { title: '', description: '' };
	const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n?/.exec(src);
	if (!match) return { meta, body: src };
	for (const line of match[1].split(/\r?\n/)) {
		const colon = line.indexOf(':');
		if (colon < 0) continue;
		const key = line.slice(0, colon).trim();
		let value = line.slice(colon + 1).trim();
		if (
			value.length >= 2 &&
			((value.startsWith('"') && value.endsWith('"')) ||
				(value.startsWith("'") && value.endsWith("'")))
		) {
			value = value.slice(1, -1);
		}
		if (
			key === 'title' ||
			key === 'description' ||
			key === 'track' ||
			key === 'sourceLang' ||
			key === 'section' ||
			key === 'order' ||
			key === 'icon'
		) {
			(meta as unknown as Record<string, string>)[key] = value;
		}
	}
	return { meta, body: src.slice(match[0].length) };
}

export interface CompareBlock {
	lang: string;
	other: string;
	rnx: string;
}

export interface DocSection {
	html: string;
	compare?: CompareBlock;
}

const ROSETTA_LANGS: Record<string, string> = {
	rust: 'Rust',
	go: 'Go',
	cpp: 'C++',
	c: 'C',
	typescript: 'TypeScript'
};

interface Fence {
	start: number;
	end: number;
	lang: string;
	code: string;
}

interface HeadingLine {
	start: number;
	end: number;
	depth: number;
	text: string;
}

function scanFences(lines: string[]): Fence[] {
	const fences: Fence[] = [];
	let i = 0;
	while (i < lines.length) {
		const open = /^(\s*)(`{3,}|~{3,})([^`~]*)$/.exec(lines[i]);
		if (!open) {
			i += 1;
			continue;
		}
		const marker = open[2];
		const ch = marker[0];
		const len = marker.length;
		const info = open[3].trim();
		const lang = (info.split(/\s+/)[0] ?? '').toLowerCase();
		let j = i + 1;
		while (j < lines.length) {
			const closeRe = new RegExp(`^\\s*${ch === '`' ? '`' : '~'}{${len},}\\s*$`);
			if (closeRe.test(lines[j])) break;
			j += 1;
		}
		const dedent = new RegExp(`^ {0,${open[1].length}}`);
		fences.push({
			start: i,
			end: j < lines.length ? j + 1 : j,
			lang,
			code: lines.slice(i + 1, j).map((l) => l.replace(dedent, '')).join('\n')
		});
		i = j < lines.length ? j + 1 : j;
	}
	return fences;
}

function inFenceFlags(lines: string[], fences: Fence[]): boolean[] {
	const flags = new Array<boolean>(lines.length).fill(false);
	for (const f of fences) {
		for (let i = f.start; i < f.end && i < lines.length; i++) flags[i] = true;
	}
	return flags;
}

function scanHeadings(lines: string[], inFence: boolean[]): HeadingLine[] {
	const headings: HeadingLine[] = [];
	for (let i = 0; i < lines.length; i++) {
		if (inFence[i]) continue;
		const line = lines[i];
		const atx = /^ {0,3}(#{1,6})(?:\s+(.*?))?\s*$/.exec(line);
		if (atx && (atx[2] !== undefined || line.trim() === atx[1])) {
			if (!(atx[1] === '#' && atx[2] === undefined && line.trim() !== '#')) {
				const text = (atx[2] ?? '').replace(/\s+#+\s*$/, '');
				headings.push({ start: i, end: i + 1, depth: atx[1].length, text });
				continue;
			}
		}
		const next = lines[i + 1];
		if (
			next !== undefined &&
			!inFence[i + 1] &&
			line.trim() !== '' &&
			!/^\s*(>|[-+*]\s|\d+[.)]\s|#{1,6}\s)/.test(line) &&
			/^ {0,3}(=+|-+)\s*$/.test(next)
		) {
			headings.push({
				start: i,
				end: i + 2,
				depth: next.trim().startsWith('=') ? 1 : 2,
				text: line.trim()
			});
			i += 1;
		}
	}
	return headings;
}

function mdInlineText(raw: string): string {
	let t = raw;
	t = t.replace(/!\[([^\]]*)\]\([^)]*\)/g, '$1');
	t = t.replace(/\[([^\]]*)\]\([^)]*\)/g, '$1');
	t = t.replace(/\[([^\]]*)\]\[[^\]]*\]/g, '$1');
	t = t.replace(/\\([\\`*{}\[\]()#+\-.!_>])/g, '$1');
	t = t.replace(/(\*\*|__)([\s\S]*?)\1/g, '$2');
	t = t.replace(/~~([\s\S]*?)~~/g, '$1');
	t = t.replace(/`([^`]*)`/g, '$1');
	t = t.replace(/\*([^*\n]+)\*/g, '$1');
	return stripTags(t).trim();
}

function headingId(rawText: string): string {
	return slugify(stripTags(rawText));
}

export function splitSections(src: string): { sections: DocSection[]; toc: TocEntry[] } {
	const { body } = parseFrontmatter(src);
	const lines = body.split(/\r?\n/);
	const fences = scanFences(lines);
	const inFence = inFenceFlags(lines, fences);
	const headings = scanHeadings(lines, inFence);

	const firstContent = lines.findIndex((l) => l.trim() !== '');
	const dropH1 = headings.find((h) => h.depth === 1 && h.start === firstContent);

	const toc: TocEntry[] = headings
		.filter((h) => h.depth === 2 || h.depth === 3)
		.map((h) => ({ id: headingId(h.text), text: mdInlineText(h.text), level: h.depth }));

	const h2s = headings.filter((h) => h.depth === 2);
	const groups: { start: number; end: number; heading?: HeadingLine }[] = [];
	let groupStart = dropH1 ? dropH1.end : 0;
	for (const h of h2s) {
		groups.push({ start: groupStart, end: h.start });
		groupStart = h.start;
	}
	groups.push({ start: groupStart, end: lines.length });

	const sections: DocSection[] = [];
	for (const g of groups) {
		const groupLines = lines.slice(g.start, g.end);
		if (groupLines.length === 0) continue;
		const groupFences = scanFences(groupLines);
		const rnx = groupFences.find((f) => f.lang === 'rnx');
		const other = groupFences.find((f) => ROSETTA_LANGS[f.lang] !== undefined);
		if (rnx && other) {
			const drop = new Set<number>();
			for (const f of [rnx, other]) {
				for (let i = f.start; i < f.end; i++) drop.add(i);
			}
			const rest = groupLines.filter((_, i) => !drop.has(i)).join('\n');
			sections.push({
				html: renderMarkdown(rest).html,
				compare: {
					lang: ROSETTA_LANGS[other.lang],
					other: other.code,
					rnx: rnx.code
				}
			});
		} else {
			sections.push({ html: renderMarkdown(groupLines.join('\n')).html });
		}
	}
	return { sections, toc };
}

export interface RawSection {
	id: string;
	title: string;
	markdown: string;
}

// Splits a markdown body into its `##` subtopics, each carrying the raw
// markdown of that section including its own `##` heading line. Ids are
// computed exactly like the rendered `<h2 id>` values so clients can
// match buttons to headings. Content before the first `##` (title,
// preamble) belongs to no section.
export function splitRawSections(src: string): RawSection[] {
	const { body } = parseFrontmatter(src);
	const lines = body.split(/\r?\n/);
	const fences = scanFences(lines);
	const inFence = inFenceFlags(lines, fences);
	const headings = scanHeadings(lines, inFence).filter((h) => h.depth === 2);
	const sections: RawSection[] = [];
	for (let i = 0; i < headings.length; i++) {
		const h = headings[i];
		const end = i + 1 < headings.length ? headings[i + 1].start : lines.length;
		sections.push({
			id: headingId(h.text),
			title: mdInlineText(h.text),
			markdown: lines.slice(h.start, end).join('\n').trim() + '\n'
		});
	}
	return sections;
}

// Inline SVGs below reuse verbatim path data from lucide.dev icons
// (info, lightbulb, circle-alert, triangle-alert, octagon-alert),
// rendered as strings because the markdown renderer outputs raw HTML.
function admonitionIcon(kind: string): string {
	const paths: Record<string, string> = {
		note: '<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>',
		tip: '<path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/>',
		important:
			'<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>',
		warning:
			'<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/>',
		caution:
			'<polygon points="7.86 2 16.14 2 22 7.86 22 16.14 16.14 22 7.86 22 2 16.14 2 7.86 7.86 2"/><path d="M12 8v4"/><path d="M12 16h.01"/>'
	};
	const label: Record<string, string> = {
		note: 'Note',
		tip: 'Tip',
		important: 'Important',
		warning: 'Warning',
		caution: 'Caution'
	};
	return (
		`<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" ` +
		`stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${paths[kind]}</svg>` +
		`<span>${label[kind]}</span>`
	);
}

function unescapeHtml(s: string): string {
	return s
		.replace(/&lt;/g, '<')
		.replace(/&gt;/g, '>')
		.replace(/&quot;/g, '"')
		.replace(/&#39;/g, "'")
		.replace(/&amp;/g, '&');
}

function postProcess(html: string, toc: TocEntry[]): string {
	let out = html.replace(
		/<pre><code(?: class="language-([^"]*)")?>([\s\S]*?)<\/code><\/pre>/g,
		(_all, lang: string | undefined, inner: string) => {
			const code = unescapeHtml(inner).replace(/\n$/, '');
			return renderCode(code, (lang ?? '').toLowerCase().split(/\s+/)[0] ?? '');
		}
	);
	out = out.replace(/<h([1-6])>([\s\S]*?)<\/h\1>/g, (_all, depth: string, inner: string) => {
		const d = Number(depth);
		const id = slugify(stripTags(inner));
		if (d === 2 || d === 3) toc.push({ id, text: stripTags(inner), level: d });
		return `<h${d} id="${id}" class="doc-h">${inner}<a href="#${id}" class="doc-anchor" aria-label=".Anchor"> ${LINK_ICON}</a></h${d}>`;
	});
	out = out.replace(/<blockquote>([\s\S]*?)<\/blockquote>/g, (all, inner: string) => {
		const m = /^\s*<p>\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\]\s*/.exec(inner);
		if (!m) return all;
		const kind = m[1].toLowerCase();
		return `<aside class="callout callout-${kind}"><p class="callout-label">${admonitionIcon(kind)}</p>${inner.slice(m[0].length)}</aside>`;
	});
	out = out.replace(
		/<table>([\s\S]*?)<\/table>/g,
		'<div class="doc-table-wrap"><table class="doc-table">$1</table></div>'
	);
	return out;
}

export function renderMarkdown(src: string): { html: string; toc: TocEntry[] } {
	const { body } = parseFrontmatter(src);
	const toc: TocEntry[] = [];
	const html = new TextDecoder().decode(renderToHtml(body));
	return { html: postProcess(html, toc), toc };
}

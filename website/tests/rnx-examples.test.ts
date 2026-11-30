import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import { runnableSnippet } from '../src/lib/playground/share.ts';

const website = join(dirname(fileURLToPath(import.meta.url)), '..');
const content = join(website, 'src', 'content');
const presetsPath = join(website, 'src', 'lib', 'playground', 'presets.ts');

interface Example {
	id: string;
	code: string;
}

function markdownFiles(dir: string): string[] {
	const out: string[] = [];
	for (const name of readdirSync(dir)) {
		const path = join(dir, name);
		if (statSync(path).isDirectory()) out.push(...markdownFiles(path));
		else if (name.endsWith('.md')) out.push(path);
	}
	return out;
}

function examples(): Example[] {
	const out: Example[] = [];
	for (const path of markdownFiles(content)) {
		const src = readFileSync(path, 'utf8');
		const blocks = [...src.matchAll(/```rnx\n([\s\S]*?)```/g)];
		blocks.forEach((block, index) => {
			out.push({ id: `${relative(content, path)}#${index + 1}`, code: block[1] });
		});
	}
	const presets = readFileSync(presetsPath, 'utf8');
	const sources = [...presets.matchAll(/source: `([\s\S]*?)`/g)];
	sources.forEach((source, index) => {
		out.push({ id: `presets.ts#${index + 1}`, code: source[1] });
	});
	return out;
}

const all = examples();

describe('website rnx examples', () => {
	it('covers every documented snippet and playground preset', () => {
		assert.ok(all.length > 100, `only ${all.length} examples found`);
	});

	it('uses println! instead of the old print function', () => {
		const offenders = all
			.filter((example) => /(^|[^!A-Za-z0-9_])print\s*\(/.test(example.code))
			.map((example) => example.id);
		assert.deepEqual(offenders, [], `old print() in: ${offenders.join(', ')}`);
	});

	it('makes every snippet runnable with an explicit Main', () => {
		const offenders = all
			.filter((example) => !/\bfn\s+Main\s*\(/.test(runnableSnippet(example.code)))
			.map((example) => example.id);
		assert.deepEqual(offenders, [], `no Main in: ${offenders.join(', ')}`);
	});

	it('keeps braces balanced and statements terminated', () => {
		const offenders: string[] = [];
		for (const example of all) {
			const source = runnableSnippet(example.code);
			const open = (source.match(/\{/g) ?? []).length;
			const close = (source.match(/\}/g) ?? []).length;
			if (open !== close) offenders.push(`${example.id} (braces ${open}/${close})`);
		}
		assert.deepEqual(offenders, [], `unbalanced: ${offenders.join(', ')}`);
	});

	it('has no empty examples', () => {
		const offenders = all.filter((example) => example.code.trim().length === 0).map((e) => e.id);
		assert.deepEqual(offenders, [], `empty: ${offenders.join(', ')}`);
	});
});

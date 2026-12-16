import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { runnableSnippet } from '../src/lib/playground/share.ts';

type Marker =
	| { kind: 'run' }
	| { kind: 'config' }
	| { kind: 'expect-error'; code: string }
	| { kind: 'expect-runtime-error' }
	| { kind: 'fragment'; reason: string }
	| { kind: 'config-fragment'; reason: string }
	| { kind: 'host-example'; reason: string };

interface Example {
	id: string;
	code: string;
	source: string;
	marker: Marker;
}

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const repo = join(root, '..');
const contentRoot = join(root, 'src', 'content');
const vendorDir = join(repo, 'compiler', 'stdlib', 'src');

function markdownFiles(dir: string): string[] {
	const out: string[] = [];
	for (const name of readdirSync(dir)) {
		const path = join(dir, name);
		if (statSync(path).isDirectory()) out.push(...markdownFiles(path));
		else if (name.endsWith('.md')) out.push(path);
	}
	return out;
}

function parseMarker(text: string): Marker {
	const trimmed = text.trim();
	if (trimmed === 'config') return { kind: 'config' };
	if (trimmed === 'expect-runtime-error') return { kind: 'expect-runtime-error' };
	if (trimmed.startsWith('expect-error')) {
		const code = trimmed.split(/\s+/)[1];
		if (!code) throw new Error(`expect-error marker needs an error code: ${text}`);
		return { kind: 'expect-error', code };
	}
	if (trimmed.startsWith('fragment')) return { kind: 'fragment', reason: trimmed.slice('fragment'.length).trim() };
	if (trimmed.startsWith('config-fragment'))
		return { kind: 'config-fragment', reason: trimmed.slice('config-fragment'.length).trim() };
	if (trimmed.startsWith('host-example'))
		return { kind: 'host-example', reason: trimmed.slice('host-example'.length).trim() };
	throw new Error(`unknown rnx-example marker: ${text}`);
}

function markerBefore(lines: string[], fenceLine: number): Marker {
	for (let i = fenceLine - 1; i >= 0 && i >= fenceLine - 2; i -= 1) {
		const line = lines[i].trim();
		if (!line) continue;
		const match = /^<!--\s*rnx-example:\s*([\s\S]*?)\s*-->$/.exec(line);
		if (match) return parseMarker(match[1]);
		break;
	}
	return { kind: 'run' };
}

function extractMarkdownExamples(): Example[] {
	const out: Example[] = [];
	for (const path of markdownFiles(contentRoot)) {
		const src = readFileSync(path, 'utf8');
		const lines = src.split(/\r?\n/);
		const rel = relative(contentRoot, path).replaceAll('\\', '/');
		let index = 0;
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
			const lang = (open[3].trim().split(/\s+/)[0] ?? '').toLowerCase();
			let j = i + 1;
			const closeRe =
				ch === '`' ? new RegExp(`^\\s*\`{${len},}\\s*$`) : new RegExp(`^\\s*~{${len},}\\s*$`);
			while (j < lines.length && !closeRe.test(lines[j])) j += 1;
			if (lang === 'rnx') {
				index += 1;
				const dedent = new RegExp(`^ {0,${open[1].length}}`);
				const code = lines
					.slice(i + 1, j)
					.map((line) => line.replace(dedent, ''))
					.join('\n');
				out.push({
					id: `${rel}#${index}`,
					code,
					source: src,
					marker: markerBefore(lines, i)
				});
			}
			i = j < lines.length ? j + 1 : j;
		}
	}
	return out;
}

function extractPresets(): Example[] {
	const path = join(root, 'src', 'lib', 'playground', 'presets.ts');
	const src = readFileSync(path, 'utf8');
	const sources = [...src.matchAll(/source: `([\s\S]*?)`/g)];
	return sources.map((match, i) => ({
		id: `presets.ts#${i + 1}`,
		code: match[1],
		source: src,
		marker: { kind: 'run' as const }
	}));
}

function resolveBinary(): string | null {
	const candidates = [
		process.env['RNX_BIN'],
		join(repo, 'target', 'debug', 'rnx'),
		join(repo, 'target', 'ci-test', 'rnx'),
		join(repo, 'target', 'release', 'rnx')
	].filter((value): value is string => Boolean(value));
	for (const candidate of candidates) {
		if (existsSync(candidate)) return candidate;
	}
	return null;
}

interface WasmEngine {
	initSync(input: { module: Buffer }): void;
	check_project(files: string, entry: string): string;
	std_missing(source: string): string;
	std_provide(name: string, source: string): string;
}

function stdSourceFor(name: string): string | null {
	const parts = name.split('/');
	const top = parts[0];
	const candidates = [`${vendorDir}/${top}/lib.rnx`];
	if (parts.length > 1) {
		const sub = parts.slice(1).join('/');
		candidates.unshift(
			`${vendorDir}/${top}/src/${sub}.rnx`,
			`${vendorDir}/${top}/src/${sub}/lib.rnx`,
			`${vendorDir}/${top}/${sub}.rnx`,
			`${vendorDir}/${top}/${sub}/lib.rnx`
		);
	}
	for (const candidate of candidates) {
		if (existsSync(candidate)) return readFileSync(candidate, 'utf8');
	}
	return null;
}

async function loadWasmEngine(): Promise<WasmEngine | null> {
	const pkgDir = process.env['RNX_WASM_PKG'] ?? join(root, 'src', 'lib', 'wasm');
	const js = join(pkgDir, 'wasm_playground.js');
	const wasm = join(pkgDir, 'wasm_playground_bg.wasm');
	if (!existsSync(js) || !existsSync(wasm)) return null;
	const mod = (await import(pathToFileURL(js).href)) as WasmEngine;
	mod.initSync({ module: readFileSync(wasm) });
	return mod;
}

function provideStd(engine: WasmEngine, source: string): string | null {
	for (let guard = 0; guard < 100; guard += 1) {
		const raw = engine.std_missing(source);
		let parsed: { missing?: string[] };
		try {
			parsed = JSON.parse(raw) as { missing?: string[] };
		} catch {
			return raw;
		}
		if (!parsed.missing || parsed.missing.length === 0) return null;
		for (const name of parsed.missing) {
			const std = stdSourceFor(name);
			if (std === null) return `no local source for @std/${name}`;
			const result = JSON.parse(engine.std_provide(name, std)) as { ok?: boolean; error?: string };
			if (result.ok === false) return result.error ?? `cannot provide @std/${name}`;
		}
	}
	return 'standard library dependency loop';
}

interface Result {
	example: Example;
	ok: boolean;
	output: string;
	skipped?: boolean;
}

function runRnx(bin: string, args: string[], cwd: string, cacheHome: string) {
	const result = spawnSync(bin, args, {
		cwd,
		encoding: 'utf8',
		timeout: 20_000,
		env: {
			...process.env,
			NO_COLOR: '1',
			RNX_VENDOR_DIR: vendorDir,
			RNX_CACHE_HOME: cacheHome,
			RNX_CACHE_AUTO_GC: '0'
		}
	});
	if (result.error) return { status: 1, output: String(result.error) };
	return {
		status: result.status ?? 1,
		output: `${result.stdout ?? ''}${result.stderr ?? ''}`
	};
}

function prepareProject(dir: string, source: string) {
	mkdirSync(join(dir, 'src'), { recursive: true });
	mkdirSync(join(dir, 'docs'), { recursive: true });
	writeFileSync(join(dir, 'Project.config'), source);
	writeFileSync(join(dir, 'src', 'main.rnx'), 'fn Main(): Int { return 0; }\n');
	writeFileSync(join(dir, 'src', 'lib.rnx'), 'export fn placeholder(): Int { return 0; }\n');
	writeFileSync(join(dir, 'src', 'cabi.rnx'), 'export fn placeholderC(): Int { return 0; }\n');
	// Some manifest examples use ../../compiler/stdlib/src as an illustrative patch path.
	mkdirSync(join(dir, '..', 'compiler', 'stdlib', 'src'), { recursive: true });
}

function runExample(example: Example, bin: string, tempRoot: string, cacheHome: string, index: number): Result {
	const dir = join(tempRoot, `example-${index}`);
	mkdirSync(dir, { recursive: true });
	if (example.marker.kind === 'run') {
		const source = runnableSnippet(example.code);
		writeFileSync(join(dir, 'main.rnx'), source);
		const result = runRnx(bin, ['run', '--backend', 'interpreter', 'main.rnx'], dir, cacheHome);
		const bad =
			result.status !== 0 ||
			/error\[(E\d+|W\d+)\]/i.test(result.output) ||
			/(^|\n)(fatal|thrown):/.test(result.output) ||
			/(^|\n)panic/i.test(result.output);
		return { example, ok: !bad, output: result.output };
	}
	if (example.marker.kind === 'expect-error') {
		const source = runnableSnippet(example.code);
		writeFileSync(join(dir, 'main.rnx'), source);
		const result = runRnx(bin, ['run', '--backend', 'interpreter', 'main.rnx'], dir, cacheHome);
		const pattern = new RegExp(`error\\[${example.marker.code}\\]`);
		const ok = result.status !== 0 && pattern.test(result.output);
		return { example, ok, output: result.output };
	}
	if (example.marker.kind === 'expect-runtime-error') {
		const source = runnableSnippet(example.code);
		writeFileSync(join(dir, 'main.rnx'), source);
		const result = runRnx(bin, ['run', '--backend', 'interpreter', 'main.rnx'], dir, cacheHome);
		return { example, ok: result.status !== 0, output: result.output };
	}
	if (example.marker.kind === 'config') {
		prepareProject(dir, example.code);
		let result = runRnx(bin, ['check', 'src/main.rnx'], dir, cacheHome);
		if (result.status !== 0 && result.output.includes('lists multiple targets')) {
			result = runRnx(bin, ['check', '--target', 'x86_64-unknown-linux-gnu', 'src/main.rnx'], dir, cacheHome);
		}
		return { example, ok: result.status === 0, output: result.output };
	}
	return { example, ok: true, output: '' };
}

const filterIndex = process.argv.indexOf('--filter');
const filter = filterIndex >= 0 ? process.argv[filterIndex + 1] : undefined;
const allExamples = [...extractMarkdownExamples(), ...extractPresets()];
const examples = filter ? allExamples.filter((e) => e.id.includes(filter)) : allExamples;
const skipped = examples.filter((e) =>
	['fragment', 'config-fragment', 'host-example'].includes(e.marker.kind)
);
const active = examples.filter((e) => !skipped.includes(e));
const bin = process.env['RNX_FORCE_WASM'] === '1' ? null : resolveBinary();
const results: Result[] = new Array(active.length);
let mode = 'run';

if (bin) {
	const tempRoot = mkdtempSync(join(tmpdir(), 'rnx-doc-examples-'));
	const cacheHome = join(tempRoot, 'cache');
	mkdirSync(cacheHome, { recursive: true });
	let next = 0;
	async function worker() {
		for (;;) {
			const index = next;
			next += 1;
			if (index >= active.length) return;
			results[index] = runExample(active[index], bin, tempRoot, cacheHome, index);
		}
	}
	try {
		await Promise.all(Array.from({ length: 4 }, () => worker()));
	} finally {
		rmSync(tempRoot, { recursive: true, force: true });
	}
} else {
	const engine = await loadWasmEngine();
	if (!engine) {
		throw new Error(
			'rnx binary not found and no wasm playground engine found; build cli with `cargo build -p cli` or build the wasm package'
		);
	}
	mode = 'wasm-check';
	for (const [index, example] of active.entries()) {
		if (example.marker.kind === 'config' || example.marker.kind === 'expect-runtime-error') {
			results[index] = {
				example,
				ok: true,
				output: '',
				skipped: true
			};
			continue;
		}
		const source = runnableSnippet(example.code);
		const provided = provideStd(engine, source);
		if (provided) {
			results[index] = { example, ok: false, output: provided };
			continue;
		}
		const output = engine.check_project(JSON.stringify({ 'main.rnx': source }), 'main.rnx');
		if (example.marker.kind === 'expect-error') {
			const pattern = new RegExp(`error\\[${example.marker.code}\\]`);
			results[index] = { example, ok: pattern.test(output), output };
		} else {
			results[index] = { example, ok: output.trim() === '', output };
		}
	}
}

const failures = results.filter((result) => !result.ok);
for (const failure of failures) {
	const output = failure.output.trim().split('\n').slice(0, 8).join('\n');
	console.error(`FAIL ${failure.example.id} (${failure.example.marker.kind})`);
	if (output) console.error(output);
}
const checked = results.filter((result) => !result.skipped);
const engineSkipped = results.filter((result) => result.skipped).length;
const cliOnly = engineSkipped > 0 ? `, ${engineSkipped} need the CLI` : '';
console.log(
	`rnx examples (${mode}): ${checked.length - failures.length}/${checked.length} passed, ` +
		`${skipped.length} marked non-runnable${cliOnly}`
);
if (failures.length > 0) process.exit(1);

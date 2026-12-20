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
	| { kind: 'expect-warning'; code: string }
	| { kind: 'expect-runtime-error' }
	| { kind: 'fragment'; reason: string }
	| { kind: 'config-fragment'; reason: string }
	| { kind: 'host-example'; reason: string };

interface Example {
	id: string;
	code: string;
	source: string;
	marker: Marker;
	group: 'content' | 'stdlib';
	location?: string;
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
	return out.sort();
}

function stdlibPackages(): string[] {
	if (!existsSync(vendorDir)) return [];
	return readdirSync(vendorDir)
		.filter((name) => statSync(join(vendorDir, name)).isDirectory())
		.filter((name) => existsSync(join(vendorDir, name, 'lib.rnx')))
		.sort();
}

function lineAt(src: string, index: number): number {
	return src.slice(0, index).split('\n').length;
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
	if (trimmed.startsWith('expect-warning')) {
		const code = trimmed.split(/\s+/)[1];
		if (!code) throw new Error(`expect-warning marker needs a warning code: ${text}`);
		return { kind: 'expect-warning', code };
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

function extractMarkdownExamples(
	baseRoot: string,
	idPrefix: string,
	group: Example['group'],
	files?: string[]
): Example[] {
	const out: Example[] = [];
	for (const path of files ?? markdownFiles(baseRoot)) {
		const src = readFileSync(path, 'utf8');
		const lines = src.split(/\r?\n/);
		const rel = relative(baseRoot, path).replaceAll('\\', '/');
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
					id: `${idPrefix}${rel}#${index}`,
					code,
					source: src,
					marker: markerBefore(lines, i),
					group,
					location: `${relative(repo, path).replaceAll('\\', '/')}:${i + 1}`
				});
			}
			i = j < lines.length ? j + 1 : j;
		}
	}
	return out;
}

// Every unmarked stdlib block is run through runnableSnippet like content blocks:
// there is no completeness exemption, so a block that only parses as a continuation
// must carry a fragment or host-example marker instead of failing silently here.
function extractStdlibMarkdownExamples(): Example[] {
	const out: Example[] = [];
	for (const pkg of stdlibPackages()) {
		const pkgDir = join(vendorDir, pkg);
		const docsDir = join(pkgDir, 'docs');
		if (existsSync(docsDir)) {
			out.push(...extractMarkdownExamples(docsDir, `stdlib/${pkg}/docs/`, 'stdlib'));
		}
		const readme = join(pkgDir, 'README.md');
		if (existsSync(readme)) {
			out.push(...extractMarkdownExamples(pkgDir, `stdlib/${pkg}/`, 'stdlib', [readme]));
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
		marker: { kind: 'run' as const },
		group: 'content' as const
	}));
}

function braceDeltaForLabel(line: string): number {
	const stripped = line
		.replace(/"(?:\\.|[^"\\])*"/g, '""')
		.replace(/'(?:\\.|[^'\\])*'/g, "''");
	const comment = stripped.indexOf('//');
	const code = comment >= 0 ? stripped.slice(0, comment) : stripped;
	let delta = 0;
	for (const ch of code) {
		if (ch === '{') delta += 1;
		else if (ch === '}') delta -= 1;
	}
	return delta;
}

function declNameForLabel(line: string): string | null {
	const classMatch = /\b(?:class|struct|record|enum|trait|interface)\s+([A-Za-z_]\w*)/.exec(line);
	if (classMatch) return classMatch[1];
	const fnMatch = /\bfn\s+([A-Za-z_]\w*)/.exec(line);
	if (fnMatch) return fnMatch[1];
	const constMatch = /\b(?:const|let)\s+([A-Za-z_]\w*)/.exec(line);
	if (constMatch) return constMatch[1];
	const named = /^\s*(?:pub\s+|private\s+|static\s+|async\s+|unsafe\s+)*(?:fn\s+)?([A-Za-z_]\w*)\s*(?:\(|<|[:=;])/.exec(
		line
	);
	return named?.[1] ?? null;
}

function extractJsdocExamples(): Example[] {
	const out: Example[] = [];
	for (const pkg of stdlibPackages()) {
		const path = join(vendorDir, pkg, 'lib.rnx');
		const src = readFileSync(path, 'utf8');
		const lines = src.split(/\r?\n/);
		const relPath = relative(repo, path).replaceAll('\\', '/');
		const seen = new Map<string, number>();
		const classStack: { name: string; depth: number }[] = [];
		let depth = 0;
		let i = 0;
		while (i < lines.length) {
			if (!lines[i].trim().startsWith('/**')) {
				const depthBefore = depth;
				if (!lines[i].trim().startsWith('{')) {
					while (classStack.length > 0 && classStack[classStack.length - 1].depth >= depthBefore) {
						classStack.pop();
					}
				}
				const classMatch = /\b(?:class|struct|record|enum|trait|interface)\s+([A-Za-z_]\w*)/.exec(
					lines[i]
				);
				if (classMatch) classStack.push({ name: classMatch[1], depth: depthBefore });
				depth += braceDeltaForLabel(lines[i]);
				i += 1;
				continue;
			}
			const start = i;
			let end = i;
			while (end < lines.length && !lines[end].includes('*/')) end += 1;
			if (end >= lines.length) break;
			const raw = lines.slice(start, end + 1);
			const content = raw.map((rawLine, idx) => {
				let text = rawLine;
				if (idx === 0) text = text.slice(text.indexOf('/**') + 3);
				if (idx === raw.length - 1 && text.includes('*/')) text = text.slice(0, text.indexOf('*/'));
				return text.replace(/^\s*\*\s?/, '');
			});
			let declLine = end + 1;
			while (declLine < lines.length) {
				const trimmed = lines[declLine].trim();
				if (!trimmed || trimmed.startsWith('#[') || trimmed.startsWith('//') || trimmed.startsWith('/*')) {
					declLine += 1;
					continue;
				}
				break;
			}
			const declRaw = declNameForLabel(declLine < lines.length ? lines[declLine] : '');
			const enclosing = classStack[classStack.length - 1];
			const qualified =
				declRaw && enclosing && depth > enclosing.depth && !/^\s*(?:pub\s+|private\s+)*(?:class|struct|record|enum|trait|interface)\b/.test(declLine < lines.length ? lines[declLine] : '')
					? `${enclosing.name}.${declRaw}`
					: (declRaw ?? 'unknown');
			const flush = (exampleLines: string[], exampleLine: number) => {
				const codeLines = [...exampleLines];
				while (codeLines.length > 0 && !codeLines[0].trim()) codeLines.shift();
				while (codeLines.length > 0 && !codeLines[codeLines.length - 1].trim()) codeLines.pop();
				if (codeLines.length === 0) return;
				// Convention: an @example whose first line starts with
				// `host-example` needs a host/target the standalone checker
				// cannot provide (native wrappers, freestanding targets).
				// Renderers strip that line; the checker skips the block.
				let marker: Marker = { kind: 'run' };
				if (codeLines[0].trim().startsWith('host-example')) {
					marker = {
						kind: 'host-example',
						reason: codeLines[0].trim().slice('host-example'.length).trim()
					};
					codeLines.shift();
					while (codeLines.length > 0 && !codeLines[0].trim()) codeLines.shift();
				}
				const key = `${pkg}:${qualified}`;
				const count = (seen.get(key) ?? 0) + 1;
				seen.set(key, count);
				const suffix = count > 1 ? `#${count}` : '';
				out.push({
					id: `stdlib/${pkg}/lib.rnx:${qualified}${suffix}`,
					code: codeLines.join('\n'),
					source: src,
					marker,
					group: 'stdlib',
					location: `${relPath}:${exampleLine + 1}`
				});
			};
			let inExample = false;
			let exampleLines: string[] = [];
			let exampleLine = start;
			for (const [offset, contentLine] of content.entries()) {
				const trimmed = contentLine.trim();
				const tag = /^@([A-Za-z][\w-]*)(?:\s+([\s\S]*))?$/.exec(trimmed);
				if (tag) {
					if (inExample) flush(exampleLines, exampleLine);
					inExample = tag[1] === 'example';
					exampleLines = [];
					exampleLine = start + offset;
					if (inExample && tag[2]?.trim()) exampleLines.push(tag[2].trim());
					continue;
				}
				if (inExample) exampleLines.push(contentLine);
			}
			if (inExample) flush(exampleLines, exampleLine);
			i = end + 1;
		}
	}
	return out;
}

function decodeJsString(raw: string): string {
	let out = '';
	for (let i = 0; i < raw.length; i += 1) {
		const ch = raw[i];
		if (ch !== '\\' || i + 1 >= raw.length) {
			out += ch;
			continue;
		}
		const next = raw[++i];
		if (next === 'n') out += '\n';
		else if (next === 'r') out += '\r';
		else if (next === 't') out += '\t';
		else if (next === 'b') out += '\b';
		else if (next === 'f') out += '\f';
		else if (next === 'v') out += '\v';
		else if (next === '0') out += '\0';
		else if (next === '\n') continue;
		else if (next === 'u' && raw[i + 1] === '{') {
			const close = raw.indexOf('}', i + 2);
			if (close > 0) {
				out += String.fromCodePoint(parseInt(raw.slice(i + 2, close), 16));
				i = close;
			} else out += 'u';
		} else if (next === 'u') {
			out += String.fromCharCode(parseInt(raw.slice(i + 1, i + 5), 16));
			i += 4;
		} else if (next === 'x') {
			out += String.fromCharCode(parseInt(raw.slice(i + 1, i + 3), 16));
			i += 2;
		} else out += next;
	}
	return out;
}

function extractQuickstartExamples(): Example[] {
	const path = join(root, 'src', 'lib', 'docs', 'stdlib.ts');
	if (!existsSync(path)) return [];
	const src = readFileSync(path, 'utf8');
	const relPath = relative(repo, path).replaceAll('\\', '/');
	const out: Example[] = [];
	const constCodes = new Set<string>();
	for (const match of src.matchAll(/const\s+(QUICKSTART_[A-Za-z0-9_]+)\s*=\s*`((?:\\.|[^`\\])*)`/g)) {
		const code = decodeJsString(match[2]);
		constCodes.add(code.trim());
		out.push({
			id: `stdlib.ts:${match[1]}`,
			code,
			source: src,
			marker: { kind: 'run' },
			group: 'stdlib',
			location: `${relPath}:${lineAt(src, match.index)}`
		});
	}
	const moduleNames = [...src.matchAll(/\bname\s*:\s*'([^']+)'/g)].map((match) => ({
		name: match[1],
		index: match.index
	}));
	const literalRe = /'((?:\\.|[^'\\])*)'|"((?:\\.|[^"\\])*)"|`((?:\\.|[^`\\])*)`/y;
	let inlineCount = 0;
	for (const match of src.matchAll(/\bquickstart\s*:\s*/g)) {
		const rest = src.slice(match.index + match[0].length);
		if (/^QUICKSTART_[A-Za-z0-9_]+\b/.test(rest)) continue;
		literalRe.lastIndex = 0;
		const literal = literalRe.exec(rest);
		if (!literal) continue;
		inlineCount += 1;
		const code = decodeJsString(literal[1] ?? literal[2] ?? literal[3] ?? '');
		if (constCodes.has(code.trim())) continue;
		let moduleName: string | undefined;
		for (const candidate of moduleNames) {
			if (candidate.index < match.index) moduleName = candidate.name;
		}
		out.push({
			id: moduleName ? `stdlib.ts:${moduleName}` : `stdlib.ts:quickstart#${inlineCount}`,
			code,
			source: src,
			marker: { kind: 'run' },
			group: 'stdlib',
			location: `${relPath}:${lineAt(src, match.index)}`
		});
	}
	return out;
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
	if (example.marker.kind === 'expect-warning') {
		const source = runnableSnippet(example.code);
		writeFileSync(join(dir, 'main.rnx'), source);
		// `rnx run` suppresses entry-file warnings; `rnx check` reports them.
		const result = runRnx(bin, ['check', 'main.rnx'], dir, cacheHome);
		const pattern = new RegExp(`warning\\[${example.marker.code}\\]`);
		const ok = result.status === 0 && pattern.test(result.output) && !/error\[E\d+\]/.test(result.output);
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
const allExamples = [
	...extractMarkdownExamples(contentRoot, '', 'content'),
	...extractPresets(),
	...extractStdlibMarkdownExamples(),
	...extractJsdocExamples(),
	...extractQuickstartExamples()
];
const examples = filter ? allExamples.filter((e) => e.id.includes(filter)) : allExamples;
const skipped = examples.filter((e) =>
	['fragment', 'config-fragment', 'host-example'].includes(e.marker.kind)
);
const active = examples.filter((e) => !skipped.includes(e));
const bin = process.env['RNX_FORCE_WASM'] === '1' ? null : resolveBinary();
const results: Result[] = new Array(active.length);
let mode = 'run';

function makeTempRoot(): string {
	try {
		const dir = mkdtempSync(join(tmpdir(), 'rnx-doc-examples-'));
		writeFileSync(join(dir, '.probe'), 'x'.repeat(64 * 1024));
		rmSync(join(dir, '.probe'), { force: true });
		return dir;
	} catch {
		const base = join(repo, 'target');
		mkdirSync(base, { recursive: true });
		return mkdtempSync(join(base, 'rnx-doc-examples-'));
	}
}

if (bin) {
	const tempRoot = makeTempRoot();
	const cacheHome = join(tempRoot, 'cache');
	mkdirSync(cacheHome, { recursive: true });
	let next = 0;
	async function worker() {
		for (;;) {
			const index = next;
			next += 1;
			if (index >= active.length) return;
			try {
				results[index] = runExample(active[index], bin, tempRoot, cacheHome, index);
			} catch (error) {
				results[index] = { example: active[index], ok: false, output: String(error) };
			} finally {
				rmSync(join(tempRoot, `example-${index}`), { recursive: true, force: true });
			}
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
		} else if (example.marker.kind === 'expect-warning') {
			const pattern = new RegExp(`warning\\[${example.marker.code}\\]`);
			results[index] = { example, ok: pattern.test(output) && !/error\[E\d+\]/.test(output), output };
		} else {
			// Warnings alone do not fail a run example (native mode agrees).
			results[index] = { example, ok: !/error\[E\d+\]/.test(output), output };
		}
	}
}

const failures = results.filter((result) => !result.ok);
for (const failure of failures) {
	const output = failure.output.trim().split('\n').slice(0, 8).join('\n');
	console.error(
		`FAIL ${failure.example.id} (${failure.example.marker.kind})${failure.example.location ? ` ${failure.example.location}` : ''}`
	);
	if (output) console.error(output);
}
for (const example of skipped.filter((e) => e.group === 'stdlib')) {
	const reason =
		example.marker.kind === 'fragment' ||
		example.marker.kind === 'config-fragment' ||
		example.marker.kind === 'host-example'
			? example.marker.reason
			: '';
	console.error(
		`SKIP ${example.id} (${example.marker.kind})${example.location ? ` ${example.location}` : ''}${reason ? ` ${reason}` : ''}`
	);
}
function groupSummary(group: Example['group']) {
	const groupChecked = results.filter((result) => result.example.group === group && !result.skipped);
	const groupFailures = failures.filter((result) => result.example.group === group);
	const groupSkipped = skipped.filter((e) => e.group === group);
	const groupEngineSkipped = results.filter(
		(result) => result.example.group === group && result.skipped
	).length;
	return {
		passed: groupChecked.length - groupFailures.length,
		checked: groupChecked.length,
		failures: groupFailures.length,
		skipped: groupSkipped.length,
		cliOnly: groupEngineSkipped > 0 ? `, ${groupEngineSkipped} need the CLI` : ''
	};
}
const contentSummary = groupSummary('content');
const stdlibSummary = groupSummary('stdlib');
console.log(
	`rnx examples (${mode}): ${contentSummary.passed}/${contentSummary.checked} passed, ` +
		`${contentSummary.skipped} marked non-runnable${contentSummary.cliOnly}; ` +
		`stdlib examples: ${stdlibSummary.passed}/${stdlibSummary.checked} passed, ${stdlibSummary.failures} failures, ` +
		`${stdlibSummary.skipped} marked non-runnable${stdlibSummary.cliOnly}`
);
if (failures.length > 0) process.exit(1);

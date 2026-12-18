#!/usr/bin/env node
// Publishes every @std/* module as a full registry package through the
// protocol-0 source-tree frame (the server canonicalizes, redacts, chunks
// and analyses the upload), so chunks-fetch, jsdoc, and the code browser
// work for stdlib. Idempotent: already-published versions come back 409
// and are skipped. Re-run after every release; new versions publish, old
// ones skip. Every staged package declares engine >= the publishing CLI,
// so older toolchains (which cannot parse the current stdlib sources)
// keep resolving the older compatible line instead of installing bytes
// they cannot compile.
//
//   SITE_URL=https://... PUBLISH_TOKEN=... node scripts/publish-std.mjs
// Uses `target/release/rnx` when present, otherwise `cargo run -q -p cli`.
import { readFileSync, readdirSync, mkdirSync, rmSync, cpSync, writeFileSync, existsSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { execFileSync } from 'node:child_process';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const repo = join(root, '..');
const stdDir = join(repo, 'compiler', 'stdlib', 'src');
const stage = join(root, '.std-publish');

const SITE = (process.env['SITE_URL'] ?? 'https://rasmalai.rovelstars.com').replace(/\/$/, '');
const TOKEN = process.env['PUBLISH_TOKEN'];
const ARTIFACT_DIGEST = process.env['ARTIFACT_DIGEST'];
if (!TOKEN) {
	console.error('publish-std: missing PUBLISH_TOKEN');
	process.exit(1);
}
const rnxBin = join(repo, 'target', 'release', 'rnx');
const rnx = (args, cwd) => {
	if (existsSync(rnxBin)) return execFileSync(rnxBin, args, { cwd, stdio: 'pipe' });
	return execFileSync(
		'cargo',
		['run', '-q', '--manifest-path', join(repo, 'compiler', 'cli', 'Cargo.toml'), '--', ...args],
		{ cwd, stdio: 'pipe' },
	);
};

const cliVersion = readFileSync(join(repo, 'compiler', 'cli', 'Cargo.toml'), 'utf8').match(
	/^version = "(.*)"$/m
)?.[1];
if (!cliVersion) throw new Error('cannot read cli version');
// The token travels in the environment, never in argv: exec failures
// embed the command line, and argv would leak the secret into logs.
process.env['RNX_TOKEN'] = TOKEN;

const found = [];
for (const e of readdirSync(stdDir, { withFileTypes: true })) {
	if (e.isDirectory() && existsSync(join(stdDir, e.name, 'lib.rnx'))) found.push(e.name);
}
// net/http.rnx is a submodule file, not a package: it ships inside @std/net.
const SUBMODULES = { net: ['http.rnx'] };

// Publish dependencies before dependents. The server analyses each upload
// against the versions already in the registry, so a prelude published before
// its @std/time would be checked against the older time and fail on an export
// that only the new source has.
function importDeps(name) {
	let src = readFileSync(join(stdDir, name, 'lib.rnx'), 'utf8');
	for (const sub of SUBMODULES[name] ?? []) {
		src += '\n' + readFileSync(join(stdDir, name, sub), 'utf8');
	}
	src = src.replace(/\/\*[\s\S]*?\*\//g, '');
	src = src.split('\n').filter((line) => !line.trimStart().startsWith('//')).join('\n');
	return new Set(
		[...src.matchAll(/from\s+"@std\/([A-Za-z][A-Za-z0-9_]*)/g)]
			.map((m) => m[1])
			.filter((dep) => dep !== name)
	);
}

function publishOrder(names) {
	const known = new Set(names);
	const deps = new Map(names.map((name) => [name, [...importDeps(name)].filter((d) => known.has(d))]));
	const done = new Set();
	const out = [];
	const visit = (name) => {
		if (done.has(name)) return;
		done.add(name);
		for (const dep of [...deps.get(name)].sort()) visit(dep);
		out.push(name);
	};
	for (const name of [...names].sort()) visit(name);
	return out;
}

const modules = publishOrder(found);

// Declared permissions per std module: the union of the analyzer verdict
// (`rnx audit`, the same predicate as the server capability-coverage gate)
// and the textual backstop scan (website/src/lib/server/permissions.ts)
// over shipped sources. Only modules whose shipped code observably uses a
// capability sink declare one; everything else publishes with no
// permissions key (pure).
const PERMISSIONS = {
	env: [{ perm: 'env:read:*', reason: 'Env.get reads caller-provided keys' }],
	fs: [
		{ perm: 'fs:read:*', reason: 'File reads and directory scans take caller-provided paths' },
		{ perm: 'fs:write:*', reason: 'File writes, creates, and removals take caller-provided paths' },
		{ perm: 'fs:delegated', reason: 'path helpers pass caller paths through to fs sinks' },
		'term:read',
		'term:write',
		{ perm: 'raw-pointers', reason: 'mmap is backed by a raw address' }
	],
	io: [
		'term:read',
		'term:write',
		{ perm: 'env:read:NO_COLOR', reason: 'color detection reads NO_COLOR' },
		{ perm: 'env:read:COLORTERM', reason: 'color detection reads COLORTERM' },
		{ perm: 'env:read:TERM', reason: 'color detection reads TERM' },
		{ perm: 'fs:read:*', reason: 'stdin and file handles read through @std/fs' },
		{ perm: 'fs:write:*', reason: 'stdout and file handles write through @std/fs' },
		{ perm: 'fs:delegated', reason: 'file-handle helpers pass caller paths through to fs sinks' },
		{ perm: 'raw-pointers', reason: 'wrapped File handles include raw-memory mappings' }
	],
	process: [
		{ perm: 'env:read:*', reason: 'flattenEnv reads caller-provided keys' },
		{ perm: 'process:spawn:*', reason: 'Process.spawn and Process.run execute caller-provided binaries' }
	],
	log: [
		'term:write',
		{ perm: 'env:read:RNX_LOG', reason: 'RNX_LOG selects the log threshold' },
		{ perm: 'fs:read:*', reason: 'stderr handles read through @std/fs' },
		{ perm: 'fs:write:*', reason: 'stderr handles write through @std/fs' },
		{ perm: 'raw-pointers', reason: 'stderr file handles include raw-memory mappings' }
	],
	prelude: [
		'term:write',
		{ perm: 'env:read:*', reason: 're-exported io and log read environment keys' },
		{ perm: 'fs:read:*', reason: 're-exported io handles read through @std/fs' },
		{ perm: 'fs:write:*', reason: 're-exported io handles write through @std/fs' },
		{ perm: 'raw-pointers', reason: 're-exported io handles include raw-memory mappings' }
	],
	app: [
		'term:write',
		'fs:delegated',
		{ perm: 'fs:read:*', reason: 'AppFiles reads caller-provided paths' },
		{ perm: 'fs:write:*', reason: 'AppFiles and AppBundle write caller-provided paths' },
		{ perm: 'net:http:*', reason: 'font loader fetches configured font URLs' },
		{ perm: 'c-ffi:*', reason: 'app wraps the native host and text ABIs' },
		{ perm: 'raw-pointers', reason: 'frame and packet buffers cross the C ABI' },
		{ perm: 'env:read:RNX_UI_SCRIPT', reason: 'selects the headless UI script' },
		{ perm: 'env:read:RNX_INSPECT', reason: 'enables the node inspector overlay' }
	],
	uefi: ['term:write'],
	wasi: ['term:write']
};

function renderPermissions(name, manifest) {
	const decls = manifest?.permissions ?? PERMISSIONS[name];
	if (!decls || decls.length === 0) return '';
	const items = decls.map((d) =>
		typeof d === 'string' ? JSON.stringify(d) : `{ perm: ${JSON.stringify(d.perm)}, reason: ${JSON.stringify(d.reason)} }`
	);
	return `,\n    permissions: [${items.join(', ')}]`;
}

// Native and system dependencies survive. A package-relative rust: path
// source travels with the package when its directory is staged below.
function renderDependencies(name, manifest) {
	const deps = manifest?.dependencies ?? {};
	const keep = Object.entries(deps).filter(([, v]) => {
		if (!v || typeof v !== 'object') return true;
		if (!('path' in v)) return true;
		const path = v.path;
		return typeof path === 'string' && !path.includes('..') && !path.startsWith('/');
	});
	if (keep.length === 0) return '';
	const items = keep.map(([key, value]) => `${JSON.stringify(key)}: ${JSON.stringify(value)}`);
	return `,\n    dependencies: { ${items.join(', ')} }`;
}

function stagedPathSources(name, manifest) {
	return Object.values(manifest?.dependencies ?? {})
		.filter((v) => v && typeof v === 'object' && typeof v.path === 'string')
		.map((v) => v.path)
		.filter((path) => !path.includes('..') && !path.startsWith('/'))
		.filter((path) => existsSync(join(stdDir, name, path)));
}

function hasRootSourceTree(name) {
	return existsSync(join(stdDir, name, 'src'));
}

function packageRnxSources(name) {
	const base = join(stdDir, name);
	const out = [];
	const walk = (dir, rel) => {
		for (const entry of readdirSync(dir, { withFileTypes: true }).sort((a, b) =>
			a.name < b.name ? -1 : a.name > b.name ? 1 : 0
		)) {
			if (entry.name.startsWith('.')) continue;
			if (rel === '' && (entry.name === 'tests' || entry.name === 'tools' || entry.name === 'docs')) continue;
			const path = join(dir, entry.name);
			const key = rel ? `${rel}/${entry.name}` : entry.name;
			if (entry.isDirectory()) walk(path, key);
			else if (entry.name.endsWith('.rnx')) out.push(key);
		}
	};
	walk(base, '');
	return out;
}

function hasRustDependencies(manifest) {
	return Object.values(manifest?.dependencies ?? {}).some(
		(value) => value && typeof value === 'object' && typeof value.rust === 'string'
	);
}

function renderShims(manifest, rootLayout) {
	const shims = manifest?.shims;
	if (typeof shims !== 'string' || shims === '') return '';
	const staged = rootLayout ? shims : `src/${shims}`;
	return `,\n    shims: ${JSON.stringify(staged)}`;
}

function renderArtifacts(manifest) {
	const bare = manifest?.artifacts;
	if (typeof bare !== 'string' || bare === '') return '';
	return `,\n    artifacts: ${JSON.stringify(bare)}`;
}

async function sourceManifest(name) {
	const src = join(stdDir, name, 'Project.config');
	if (!existsSync(src)) return null;
	mkdirSync(stage, { recursive: true });
	const tmp = join(stage, `${name.replace('/', '_')}.manifest.mjs`);
	writeFileSync(tmp, readFileSync(src, 'utf8'));
	try {
		const mod = await import(pathToFileURL(tmp).href);
		return mod.default ?? null;
	} finally {
		rmSync(tmp, { force: true });
	}
}

const moduleBlurb = (name) => {
	const text = readFileSync(join(stdDir, name, 'lib.rnx'), 'utf8');
	const lines = [];
	for (const line of text.split('\n')) {
		if (!line.startsWith('//!')) break;
		lines.push(line.replace(/^\/\/! ?/, ''));
	}
	while (lines.length > 0 && lines[0].trim() === '') lines.shift();
	const para = [];
	for (const line of lines) {
		if (line.trim() === '') break;
		para.push(line);
	}
	return para.join('\n');
};

rmSync(stage, { recursive: true, force: true });
let published = 0;
let skipped = 0;
// Passes repeat until everything lands: a module whose @std/* dep is not
// published yet fails with "is not preloaded" and retries on the next
// pass once its dep exists. A pass that makes no progress while modules
// remain means a real error, which throws instead of looping forever.
const isMissingDep = (text) => text.includes('is not preloaded');
const isServerFailure = (text) => /HTTP 5\d\d/.test(text);
const failed = new Map();

async function alreadyPublished(full, version) {
	try {
		const res = await fetch(`${SITE}/api/v0/packages/${full}/${version}`, {
			headers: { Accept: 'application/json' },
			cache: 'no-store'
		});
		return res.status === 200;
	} catch {
		return false;
	}
}
let pending = [...modules];
let lastError = null;
while (pending.length > 0) {
	const next = [];
	let progressed = false;
	for (const name of pending) {
		const full = `@std/${name}`;
		if (await alreadyPublished(full, cliVersion)) {
			skipped++;
			progressed = true;
			console.log(`publish-std: skip ${full}@${cliVersion} (exists)`);
			continue;
		}
		const brokenDep = [...importDeps(name)].find((dep) => failed.has(dep));
		if (brokenDep) {
			failed.set(name, `dependency @std/${brokenDep} failed`);
			progressed = true;
			console.log(`publish-std: skip ${full}@${cliVersion} (dependency @std/${brokenDep} failed)`);
			continue;
		}
		const manifest = await sourceManifest(name);
		const dir = join(stage, name.replace('/', '_'));
		const rootLayout = hasRootSourceTree(name);
		const stagedRnx = [];
		if (rootLayout) {
			for (const rel of packageRnxSources(name)) {
				const dest = join(dir, rel);
				mkdirSync(dirname(dest), { recursive: true });
				cpSync(join(stdDir, name, rel), dest);
				stagedRnx.push(dest);
			}
		} else {
			mkdirSync(join(dir, 'src'), { recursive: true });
			const entry = join(dir, 'src', 'lib.rnx');
			cpSync(join(stdDir, name, 'lib.rnx'), entry);
			stagedRnx.push(entry);
			for (const sub of SUBMODULES[name] ?? []) {
				const dest = join(dir, 'src', sub);
				mkdirSync(dirname(dest), { recursive: true });
				cpSync(join(stdDir, name, sub), dest);
				stagedRnx.push(dest);
			}
		}
		for (const path of stagedPathSources(name, manifest)) {
			cpSync(join(stdDir, name, path), join(dir, path), { recursive: true });
		}
		const docsDir = join(stdDir, name, 'docs');
		if (existsSync(docsDir)) cpSync(docsDir, join(dir, 'docs'), { recursive: true });
		const stagedArtifacts = join(stdDir, name, '.rnx-cache', 'publish');
		if (existsSync(stagedArtifacts)) {
			cpSync(stagedArtifacts, join(dir, '.rnx-cache', 'publish'), { recursive: true });
		}
		if (!existsSync(join(dir, 'Project.config'))) {
			writeFileSync(join(dir, 'README.md'), `# ${full}\n\n${moduleBlurb(name)}\n`);
			cpSync(join(repo, 'LICENSE'), join(dir, 'LICENSE'));
			const mainEntry = rootLayout ? 'lib.rnx' : 'src/lib.rnx';
			writeFileSync(
				join(dir, 'Project.config'),
				`export default {\n    project: {\n        name: "${full}",\n        version: "${cliVersion}",\n        description: ${JSON.stringify(moduleBlurb(name))},\n        engine: ">=${cliVersion}"\n    },\n    entries: {\n        main: "${mainEntry}",\n        docs: "docs"\n    }${renderArtifacts(manifest)}${renderDependencies(name, manifest)}${renderPermissions(name, manifest)}${renderShims(manifest, rootLayout)}\n}\n`
			);
			rnx(['fmt', join(dir, 'Project.config')], dir);
			for (const f of stagedRnx) {
				try {
					rnx(['fmt', '--check', f], dir);
				} catch {
					throw new Error(
						`publish-std: staged source ${f} is not fmt-clean; run \`rnx fmt\` on compiler/stdlib and recommit`
					);
				}
			}
		}
		const outDir = join(dir, 'dist');
		mkdirSync(outDir, { recursive: true });
		try {
			if (hasRustDependencies(manifest)) rnx(['lock'], dir);
			const publishArgs = ['publish', '--registry', SITE];
			if (ARTIFACT_DIGEST && (manifest?.artifacts || manifest?.rustBridgeArtifacts)) {
				publishArgs.push('--artifact', ARTIFACT_DIGEST);
			}
			rnx(publishArgs, dir);
			published++;
			progressed = true;
			console.log(`publish-std: published ${full}@${cliVersion}`);
		} catch (e) {
			const text = String(e.stdout ?? '') + String(e.stderr ?? '') + String(e.message ?? '');
			const detail = (String(e.stdout ?? '').trim() || String(e.stderr ?? '').trim()).slice(0, 4000);
			if (text.includes('409') || text.includes('already published')) {
				skipped++;
				progressed = true;
				console.log(`publish-std: skip ${full}@${cliVersion} (exists)`);
			} else if (isMissingDep(text)) {
				lastError = new Error(`publish-std: ${full} waiting on an unpublished dep`);
				next.push(name);
				console.log(`publish-std: defer ${full}@${cliVersion} (dep not published yet)`);
			} else if (isServerFailure(text)) {
				const line = text.split('\n').map((s) => s.trim()).filter(Boolean).find((s) => isServerFailure(s)) ?? 'server error';
				failed.set(name, line);
				progressed = true;
				console.log(`publish-std: failed ${full}@${cliVersion} (${line})`);
				if (detail) console.error(detail);
			} else {
				if (detail) console.error(detail);
				throw e;
			}
		}
	}
	if (!progressed) throw lastError ?? new Error('publish-std: stall with modules remaining');
	pending = next;
}
rmSync(stage, { recursive: true, force: true });
console.log(`publish-std: ${published} published, ${skipped} skipped, ${modules.length} modules`);
if (failed.size > 0) {
	const list = [...failed].map(([name, why]) => `@std/${name}: ${why}`).join('; ');
	throw new Error(`publish-std: ${failed.size} module(s) failed: ${list}`);
}

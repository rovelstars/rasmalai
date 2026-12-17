import { createHash } from 'node:crypto';
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

export const WASM_PACK_VERSION = '0.15.0';

const SOURCE_FILE = /\.(rs|toml|rnx|lock)$/;
const SKIP_DIRS = new Set(['node_modules', '.git', 'target', '.rnx-cache']);
const SKIP_PATHS = new Set([
	'compiler/runtime/bundle',
	'compiler/runtime/uefi',
	'compiler/runtime/wasi'
]);

function collect(dir, repo, files) {
	let entries;
	try {
		entries = readdirSync(dir, { withFileTypes: true });
	} catch {
		return;
	}
	entries.sort((a, b) => a.name.localeCompare(b.name));
	for (const entry of entries) {
		if (entry.isDirectory()) {
			const path = join(dir, entry.name);
			const rel = relative(repo, path).split(sep).join('/');
			if (!SKIP_DIRS.has(entry.name) && !SKIP_PATHS.has(rel)) collect(path, repo, files);
		} else if (entry.isFile() && SOURCE_FILE.test(entry.name) && !entry.name.startsWith('doc-demo-')) {
			files.push(join(dir, entry.name));
		}
	}
}

export function wasmDigest(repo) {
	const files = [];
	for (const rel of ['Cargo.toml', 'Cargo.lock', '.cargo/config.toml']) {
		const path = join(repo, rel);
		if (existsSync(path)) files.push(path);
	}
	collect(join(repo, 'compiler'), repo, files);
	const byRel = new Map(
		files.map((path) => [relative(repo, path).split(sep).join('/'), path])
	);
	const hash = createHash('sha256');
	hash.update(`wasm-pack@${WASM_PACK_VERSION}\0`);
	for (const rel of [...byRel.keys()].sort()) {
		hash.update(rel);
		hash.update('\0');
		hash.update(readFileSync(byRel.get(rel)));
		hash.update('\0');
	}
	return hash.digest('hex');
}

const here = fileURLToPath(import.meta.url);
if (process.argv[1] && resolve(process.argv[1]) === here) {
	console.log(wasmDigest(join(dirname(here), '..', '..')));
}

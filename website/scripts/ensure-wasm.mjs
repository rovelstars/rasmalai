import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, readdirSync, renameSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const repo = join(root, '..');
const wasm = join(root, 'src', 'lib', 'wasm', 'wasm_playground_bg.wasm');
const inputs = [
	join(root, 'Cargo.toml'),
	join(root, 'package-lock.json'),
	join(repo, 'Cargo.toml'),
	join(repo, 'Cargo.lock'),
	join(repo, 'compiler', 'stdlib', 'src', 'lib.rs')
];

function collect(dir) {
	let entries;
	try {
		entries = readdirSync(dir, { withFileTypes: true });
	} catch {
		return;
	}
	for (const entry of entries) {
		if (entry.name.startsWith('.') || entry.name === 'target') continue;
		const path = join(dir, entry.name);
		if (entry.isDirectory()) collect(path);
		else if (/\.(rs|toml)$/.test(entry.name)) inputs.push(path);
	}
}

collect(join(repo, 'compiler', 'wasm_playground', 'src'));
collect(join(repo, 'compiler', 'frontend', 'src'));
collect(join(repo, 'compiler', 'runtime', 'src'));

if (existsSync(wasm)) {
	const built = statSync(wasm).mtimeMs;
	const newest = inputs.reduce((latest, path) => {
		try {
			return Math.max(latest, statSync(path).mtimeMs);
		} catch {
			return latest;
		}
	}, 0);
	if (built >= newest) process.exit(0);
}

console.log('playground engine is stale; rebuilding with wasm-pack...');
execFileSync(process.platform === 'win32' ? 'npm.cmd' : 'npm', ['run', 'build:wasm:ci'], {
	cwd: root,
	stdio: 'inherit'
});

// wasm-pack's built-in wasm-opt call passes no feature flags and rejects the
// bulk-memory operations rustc emits, so the npm scripts build with --no-opt.
// Apply wasm-opt -Oz here when a binary is reachable, best effort only.
function findWasmOpt() {
	const onPath = spawnSync(process.platform === 'win32' ? 'where' : 'which', ['wasm-opt'], {
		encoding: 'utf8'
	});
	const found = (onPath.stdout ?? '').trim().split('\n')[0]?.trim();
	if (found && existsSync(found)) return found;
	const cache = join(homedir(), '.cache', '.wasm-pack');
	try {
		for (const entry of readdirSync(cache).sort()) {
			const candidate = join(cache, entry, 'bin', 'wasm-opt');
			if (existsSync(candidate)) return candidate;
		}
	} catch {
		return undefined;
	}
	return undefined;
}

const wasmOpt = findWasmOpt();
if (wasmOpt && existsSync(wasm)) {
	const tmp = `${wasm}.oz-tmp`;
	const before = statSync(wasm).size;
	const result = spawnSync(
		wasmOpt,
		[wasm, '-o', tmp, '-Oz', '--enable-bulk-memory', '--enable-nontrapping-float-to-int'],
		{ stdio: 'inherit' }
	);
	if (result.status === 0 && existsSync(tmp) && statSync(tmp).size < before) {
		renameSync(tmp, wasm);
		console.log(`wasm-opt -Oz: ${before} -> ${statSync(wasm).size} bytes`);
	}
}

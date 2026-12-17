import { execFileSync, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { wasmDigest } from './wasm-digest.mjs';

const REPO = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const WEBSITE = join(REPO, 'website');
const WASM_DIR = join(WEBSITE, 'src', 'lib', 'wasm');
const RELEASE_BASE = 'https://github.com/rovelstars/rasmalai/releases/download/wasm-playground';
const REQUIRED_FILES = ['wasm_playground.js', 'wasm_playground_bg.wasm', 'wasm_playground.d.ts'];

export function wasmAssetName(digest) {
	return `wasm-playground-${digest}.tar.gz`;
}

export async function downloadPrebuilt({
	asset,
	baseUrl = RELEASE_BASE,
	waitMs = 600_000,
	pollMs = 5000,
	fetchImpl = fetch,
	log = console.log
}) {
	const deadline = Date.now() + waitMs;
	let announced = false;
	for (;;) {
		const res = await fetchImpl(`${baseUrl}/${asset}`, { redirect: 'follow' });
		if (res.ok) return Buffer.from(await res.arrayBuffer());
		if (res.body) await res.body.cancel().catch(() => {});
		if (res.status !== 404) {
			throw new Error(`prebuilt playground wasm ${asset} returned HTTP ${res.status}`);
		}
		const remaining = deadline - Date.now();
		if (remaining <= 0) {
			throw new Error(
				`timed out waiting for prebuilt playground wasm ${asset}; run the Playground wasm workflow`
			);
		}
		if (!announced) {
			log(`wasm: waiting for prebuilt ${asset}...`);
			announced = true;
		}
		await new Promise((done) => setTimeout(done, Math.min(pollMs, remaining)));
	}
}

function installPrebuilt(bytes, asset) {
	const tmp = mkdtempSync(join(tmpdir(), 'rnx-wasm-'));
	try {
		const archive = join(tmp, asset);
		writeFileSync(archive, bytes);
		mkdirSync(WASM_DIR, { recursive: true });
		execFileSync('tar', ['-xzf', archive, '-C', WASM_DIR], { stdio: 'inherit' });
	} finally {
		rmSync(tmp, { recursive: true, force: true });
	}
	for (const file of REQUIRED_FILES) {
		if (!existsSync(join(WASM_DIR, file))) {
			throw new Error(`prebuilt playground wasm archive ${asset} is missing ${file}`);
		}
	}
}

function buildFromSource() {
	const npm = process.platform === 'win32' ? 'npm.cmd' : 'npm';
	const res = spawnSync(npm, ['run', 'build:wasm:ci'], { cwd: WEBSITE, stdio: 'inherit' });
	if (res.status !== 0) process.exit(res.status ?? 1);
}

async function main() {
	if (process.env.CF_PAGES !== '1') {
		buildFromSource();
		return;
	}
	const digest = wasmDigest(REPO);
	const asset = wasmAssetName(digest);
	const branch = process.env.CF_PAGES_BRANCH ?? '';
	const production = branch === '' || branch === 'main';
	const waitMs = Number(process.env.RNX_WASM_WAIT_MS ?? (production ? 600_000 : 30_000));
	const baseUrl = process.env.RNX_WASM_BASE_URL ?? RELEASE_BASE;
	console.log(`wasm: Cloudflare build will use prebuilt ${asset}`);
	try {
		const bytes = await downloadPrebuilt({ asset, baseUrl, waitMs });
		installPrebuilt(bytes, asset);
		const mib = (bytes.length / 1_048_576).toFixed(2);
		console.log(`wasm: installed prebuilt engine (${mib} MiB archive, source ${digest.slice(0, 12)})`);
	} catch (error) {
		if (production) throw error;
		console.log(`wasm: preview has no prebuilt bundle (${error.message}); compiling from source`);
		buildFromSource();
	}
}

const here = fileURLToPath(import.meta.url);
if (process.argv[1] && resolve(process.argv[1]) === here) {
	await main();
}

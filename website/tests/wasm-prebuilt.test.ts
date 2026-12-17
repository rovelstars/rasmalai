import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { wasmDigest } from '../scripts/wasm-digest.mjs';
import { downloadPrebuilt, wasmAssetName } from '../scripts/build-wasm.mjs';

function tempRepo() {
	const dir = mkdtempSync(join(tmpdir(), 'rnx-digest-'));
	mkdirSync(join(dir, 'compiler', 'wasm_playground', 'src'), { recursive: true });
	mkdirSync(join(dir, 'compiler', 'stdlib', 'src'), { recursive: true });
	mkdirSync(join(dir, 'compiler', 'wasm_playground', 'target'), { recursive: true });
	writeFileSync(join(dir, 'Cargo.toml'), '[workspace]\n');
	writeFileSync(join(dir, 'Cargo.lock'), 'version = 4\n');
	writeFileSync(join(dir, 'compiler', 'wasm_playground', 'src', 'lib.rs'), 'pub fn a() {}\n');
	writeFileSync(join(dir, 'compiler', 'stdlib', 'src', 'lib.rnx'), 'export fn a(): Int { return 1; }\n');
	return dir;
}

describe('wasm playground digest', () => {
	it('tracks compiler sources and ignores build artifacts and demo files', () => {
		const repo = tempRepo();
		try {
			const base = wasmDigest(repo);
			assert.match(base, /^[0-9a-f]{64}$/);
			assert.equal(wasmDigest(repo), base);

			writeFileSync(join(repo, 'compiler', 'wasm_playground', 'target', 'out.rs'), 'ignored');
			writeFileSync(join(repo, 'compiler', 'wasm_playground', 'doc-demo-run.txt'), 'ignored');
			assert.equal(wasmDigest(repo), base);

			writeFileSync(join(repo, 'compiler', 'stdlib', 'src', 'lib.rnx'), 'export fn a(): Int { return 2; }\n');
			assert.notEqual(wasmDigest(repo), base);
		} finally {
			rmSync(repo, { recursive: true, force: true });
		}
	});

	it('names prebuilt assets by compiler digest', () => {
		assert.equal(wasmAssetName('abc123'), 'wasm-playground-abc123.tar.gz');
	});
});

describe('prebuilt playground download', () => {
	it('polls until the release asset appears', async () => {
		const calls: string[] = [];
		let attempts = 0;
		const bytes = await downloadPrebuilt({
			asset: 'wasm-playground-test.tar.gz',
			baseUrl: 'https://example.test/download',
			waitMs: 1000,
			pollMs: 1,
			log: () => {},
			fetchImpl: (async (url: RequestInfo | URL) => {
				calls.push(String(url));
				attempts++;
				if (attempts < 3) return new Response(null, { status: 404 });
				return new Response(new Uint8Array([9, 8, 7]), { status: 200 });
			}) as typeof fetch
		});
		assert.equal(calls.length, 3);
		assert.ok(calls.every((url) => url === 'https://example.test/download/wasm-playground-test.tar.gz'));
		assert.deepEqual([...bytes], [9, 8, 7]);
	});

	it('reports non-404 failures and timeouts without looping forever', async () => {
		await assert.rejects(
			downloadPrebuilt({
				asset: 'wasm-playground-test.tar.gz',
				baseUrl: 'https://example.test/download',
				waitMs: 20,
				pollMs: 1,
				log: () => {},
				fetchImpl: (async () => new Response(null, { status: 500 })) as typeof fetch
			}),
			/HTTP 500/
		);
		await assert.rejects(
			downloadPrebuilt({
				asset: 'wasm-playground-test.tar.gz',
				baseUrl: 'https://example.test/download',
				waitMs: 5,
				pollMs: 1,
				log: () => {},
				fetchImpl: (async () => new Response(null, { status: 404 })) as typeof fetch
			}),
			/timed out waiting for prebuilt/
		);
	});
});

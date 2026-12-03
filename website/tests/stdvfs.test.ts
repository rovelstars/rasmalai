import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
	concatChunks,
	entryCandidates,
	ensureStdModule,
	fetchStdModule,
	findFileEntry,
	isDevOrigin,
	resolveRegistryOrigin,
	sha256Hex,
	sha256HexFallback,
	stdPackageOf,
	type ChunkEntry
} from '../src/lib/playground/stdvfs.ts';
import { LATEST_REF } from '../src/lib/versions.ts';
import { createHash } from 'node:crypto';

describe('stdvfs package mapping', () => {
	it('maps a rest to its top-level package and entry candidates', () => {
		assert.equal(stdPackageOf('fs'), '@std/fs');
		assert.equal(stdPackageOf('net/http'), '@std/net');
		assert.deepEqual(entryCandidates('fs'), ['src/lib.rnx']);
		assert.deepEqual(entryCandidates('net/http'), ['src/http.rnx', 'src/http/mod.rnx', 'src/http/index.rnx']);
	});

	it('finds the first matching file entry', () => {
		const entries: ChunkEntry[] = [
			{ name: 'Project.config', size: 10, dir: false, chunks: ['a'.repeat(64)] },
			{ name: 'src/http.rnx', size: 3, dir: false, chunks: ['b'.repeat(64)] }
		];
		assert.equal(findFileEntry(entries, entryCandidates('net/http'))?.name, 'src/http.rnx');
		assert.equal(findFileEntry(entries, entryCandidates('fs')), null);
		assert.equal(findFileEntry(entries, ['src/http/mod.rnx']), null);
	});

	it('concatenates chunks in order', () => {
		const out = concatChunks([new Uint8Array([1, 2]), new Uint8Array([3])]);
		assert.deepEqual([...out], [1, 2, 3]);
		assert.equal(concatChunks([]).length, 0);
	});

	it('sha256 matches node crypto', async () => {
		const bytes = new TextEncoder().encode('export fn hello(): Int { return 1; }\n');
		const want = createHash('sha256').update(bytes).digest('hex');
		assert.equal(await sha256Hex(bytes), want);
	});

	it('sha256 fallback matches NIST vectors', () => {
		const cases: Array<[string, string]> = [
			['', 'e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855'],
			['abc', 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad'],
			['abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq', '248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1']
		];
		for (const [input, want] of cases) {
			assert.equal(sha256HexFallback(new TextEncoder().encode(input)), want, JSON.stringify(input));
		}
		// 1 MiB of pseudorandom bytes exercises multi-block padding.
		const big = new Uint8Array(1 << 20);
		for (let i = 0; i < big.length; i++) big[i] = (i * 2654435761) % 251;
		assert.equal(sha256HexFallback(big), createHash('sha256').update(big).digest('hex'));
	});
});

function mockFetch(files: Map<string, Uint8Array>, chunks: Map<string, Uint8Array>) {
	return async (url: string) => {
		const u = new URL(url);
		if (u.pathname.endsWith('/chunks')) {
			const body = JSON.stringify({
				entries: [...files.entries()].map(([name, bytes]) => ({
					name,
					size: bytes.length,
					dir: false,
					chunks: [createHash('sha256').update(bytes).digest('hex')]
				}))
			});
			return new Response(body, { status: 200 });
		}
		const m = u.pathname.match(/\/chunk\/([0-9a-f]{64})$/);
		if (m && chunks.has(m[1]!)) {
			return new Response(chunks.get(m[1]!) as BodyInit, { status: 200 });
		}
		return new Response('nope', { status: 404 });
	};
}

describe('fetchStdModule', () => {
	it('reassembles a module file from its chunks', async () => {
		const src = new TextEncoder().encode('export fn mkdir(): Int { return 0; }\n');
		const hash = createHash('sha256').update(src).digest('hex');
		const fetchImpl = mockFetch(
			new Map([['src/lib.rnx', src]]),
			new Map([[hash, src]])
		) as typeof fetch;
		const text = await fetchStdModule('fs', '0.1.0', 'https://example.test', fetchImpl);
		assert.equal(text, new TextDecoder().decode(src));
	});

	it('resolves submodule files inside the top-level package', async () => {
		const src = new TextEncoder().encode('export fn get(): Int { return 0; }\n');
		const hash = createHash('sha256').update(src).digest('hex');
		const fetchImpl = mockFetch(
			new Map([
				['src/lib.rnx', new TextEncoder().encode('net root\n')],
				['src/http.rnx', src]
			]),
			new Map([[hash, src]])
		) as typeof fetch;
		const text = await fetchStdModule('net/http', '0.1.0', 'https://example.test', fetchImpl);
		assert.ok(text.includes('export fn get'));
	});

	it('fails closed on a missing file entry', async () => {
		const fetchImpl = mockFetch(new Map(), new Map()) as typeof fetch;
		await assert.rejects(fetchStdModule('fs', '0.1.0', 'https://example.test', fetchImpl), /ships no src\/lib\.rnx/);
	});

	it('does not cache local dev stdlib sources', async () => {
		let touched = 0;
		const db = {
			transaction: () => {
				touched += 1;
				throw new Error('local dev must not use IndexedDB');
			}
		} as unknown as IDBDatabase;
		const src = new TextEncoder().encode('export fn local(): Int { return 1; }\n');
		const hash = createHash('sha256').update(src).digest('hex');
		const fetchImpl = mockFetch(new Map([['src/lib.rnx', src]]), new Map([[hash, src]])) as typeof fetch;
		const text = await ensureStdModule('fs', '0.1.0', 'http://localhost:5173', db, fetchImpl);
		assert.equal(text, new TextDecoder().decode(src));
		assert.equal(touched, 0);
	});

	it('fails closed on a chunk integrity mismatch', async () => {
		const src = new TextEncoder().encode('tampered bytes\n');
		const real = new TextEncoder().encode('real bytes\n');
		const hash = createHash('sha256').update(real).digest('hex');
		const fetchImpl = (async (url: string) => {
			if (url.split('?')[0]!.endsWith('/chunks')) {
				return new Response(
					JSON.stringify({ entries: [{ name: 'src/lib.rnx', size: src.length, dir: false, chunks: [hash] }] }),
					{ status: 200 }
				);
			}
			return new Response(src as BodyInit, { status: 200 });
		}) as typeof fetch;
		await assert.rejects(fetchStdModule('fs', '0.1.0', 'https://example.test', fetchImpl), /integrity/);
	});

	it('fetches under the origin-direct namespace past stale edge generations', async () => {
		const src = new TextEncoder().encode('export fn mkdir(): Int { return 0; }\n');
		const hash = createHash('sha256').update(src).digest('hex');
		const seen: string[] = [];
		const inner = mockFetch(new Map([['src/lib.rnx', src]]), new Map([[hash, src]]));
		const fetchImpl = (async (url: string) => {
			seen.push(url);
			return inner(url);
		}) as typeof fetch;
		const text = await fetchStdModule('fs', '0.1.0', 'https://example.test', fetchImpl);
		assert.equal(text, new TextDecoder().decode(src));
		assert.ok(seen.length > 0);
		assert.ok(seen.every((u) => u.includes('origin-direct=1')));
	});

	it('fails closed on a chunks-manifest HTTP error', async () => {
		const fetchImpl = (async () => new Response('gone', { status: 410 })) as typeof fetch;
		await assert.rejects(fetchStdModule('fs', '0.1.0', 'https://example.test', fetchImpl), /HTTP 410/);
	});

	it('falls back to the fallback origin on a 404', async () => {
		const src = new TextEncoder().encode('export fn mkdir(): Int { return 0; }\n');
		const hash = createHash('sha256').update(src).digest('hex');
		const fetchImpl = (async (url: string) => {
			const u = new URL(url);
			if (u.origin === 'https://fallback.test') return mockFetch(new Map([['src/lib.rnx', src]]), new Map([[hash, src]]))(url);
			return new Response('nope', { status: 404 });
		}) as typeof fetch;
		const text = await fetchStdModule('fs', '0.1.0', 'http://localhost:5173', fetchImpl, 'https://fallback.test');
		assert.equal(text, new TextDecoder().decode(src));
	});

	it('does not fall back on non-404 errors', async () => {
		let calls = 0;
		const fetchImpl = (async () => {
			calls++;
			return new Response('gone', { status: 410 });
		}) as typeof fetch;
		await assert.rejects(
			fetchStdModule('fs', '0.1.0', 'http://localhost:5173', fetchImpl, 'https://fallback.test'),
			/HTTP 410/
		);
		assert.equal(calls, 1);
	});
});

describe('unversioned stdlib pointer', () => {
	function pointerFetch(version: string, finalPath: string, inner: typeof fetch, seen: string[]): typeof fetch {
		return (async (input: string | URL | Request) => {
			const url = String(input);
			seen.push(url);
			if (new URL(url).pathname === finalPath) {
				const res = new Response('', { status: 302 });
				Object.defineProperty(res, 'url', {
					value: `https://example.test${finalPath}@${version}`
				});
				return res;
			}
			return inner(url);
		}) as typeof fetch;
	}

	it('follows the pointer to the concrete version before reading chunks', async () => {
		const src = new TextEncoder().encode('export fn get(): Int { return 0; }\n');
		const hash = createHash('sha256').update(src).digest('hex');
		const inner = mockFetch(new Map([['src/http.rnx', src]]), new Map([[hash, src]]));
		const seen: string[] = [];
		const fetchImpl = pointerFetch('0.3.7', '/api/v0/packages/@std/net', inner as typeof fetch, seen);
		const text = await fetchStdModule('net/http', LATEST_REF, 'https://example.test', fetchImpl);
		assert.equal(text, new TextDecoder().decode(src));
		assert.equal(seen[0], 'https://example.test/api/v0/packages/@std/net');
		assert.ok(
			seen.some((u) => u === 'https://example.test/api/v0/packages/@std/net@0.3.7/chunks?origin-direct=1')
		);
		assert.ok(
			seen.some((u) => u === `https://example.test/api/v0/packages/@std/net@0.3.7/chunk/${hash}?origin-direct=1`)
		);
	});

	it('fails closed when the pointer does not name a version', async () => {
		const seen: string[] = [];
		const fetchImpl = (async (input: string | URL | Request) => {
			const url = String(input);
			seen.push(url);
			const res = new Response('', { status: 302 });
			Object.defineProperty(res, 'url', { value: 'https://example.test/api/v0/packages/@std/web' });
			return res;
		}) as typeof fetch;
		await assert.rejects(fetchStdModule('web', LATEST_REF, 'https://example.test', fetchImpl), /did not name a stable version/);
	});
});

describe('resolveRegistryOrigin', () => {
	it('uses the page origin with the prod fallback on localhost', () => {
		const resolved = resolveRegistryOrigin('http://localhost:5173');
		assert.equal(resolved.origin, 'http://localhost:5173');
		assert.equal(resolved.fallback, 'https://rasmalai.rovelstars.com');
	});

	it('uses the page origin with no fallback in production', () => {
		const resolved = resolveRegistryOrigin('https://rasmalai.rovelstars.com');
		assert.equal(resolved.origin, 'https://rasmalai.rovelstars.com');
		assert.equal(resolved.fallback, undefined);
	});

	it('prefers the VITE_RNX_REGISTRY override with no fallback', () => {
		const local = resolveRegistryOrigin('http://localhost:5173', { VITE_RNX_REGISTRY: 'https://preview.test/' });
		assert.equal(local.origin, 'https://preview.test');
		assert.equal(local.fallback, undefined);
		const prod = resolveRegistryOrigin('https://rasmalai.rovelstars.com', { VITE_RNX_REGISTRY: 'https://preview.test' });
		assert.equal(prod.origin, 'https://preview.test');
		assert.equal(prod.fallback, undefined);
		const invalid = resolveRegistryOrigin('http://localhost:5173', { VITE_RNX_REGISTRY: 'not a url' });
		assert.equal(invalid.origin, 'http://localhost:5173');
		assert.equal(invalid.fallback, 'https://rasmalai.rovelstars.com');
	});

	it('rejects non-http origins', () => {
		assert.throws(() => resolveRegistryOrigin(''), /same-domain registry/);
	});

	it('detects dev origins', () => {
		assert.equal(isDevOrigin('http://localhost:5173'), true);
		assert.equal(isDevOrigin('http://127.0.0.1:4173'), true);
		assert.equal(isDevOrigin('http://thing.local:5173'), true);
		assert.equal(isDevOrigin('http://100.99.21.126:5173'), true);
		assert.equal(isDevOrigin('http://192.168.1.10:5173'), true);
		assert.equal(isDevOrigin('http://10.0.0.5:5173'), true);
		assert.equal(isDevOrigin('http://172.20.4.9:5173'), true);
		assert.equal(isDevOrigin('http://172.32.0.5:5173'), false);
		assert.equal(isDevOrigin('http://8.8.8.8:5173'), false);
		assert.equal(isDevOrigin('https://rasmalai.rovelstars.com'), false);
		assert.equal(isDevOrigin('not a url'), false);
	});
});

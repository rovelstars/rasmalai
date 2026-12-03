import { describe, it, before, after, beforeEach } from 'node:test';
import assert from 'node:assert/strict';
import { startFakeLibsql, type FakeLibsql } from './libsql-fake.js';
import { seedPackage } from './publish-helpers.js';
import { GET as packageGet } from '../src/routes/api/v0/packages/[...path]/+server.ts';
import { GET as aliasGet } from '../src/routes/api/packages/[...path]/+server.ts';

let fake: FakeLibsql;

before(async () => {
	fake = await startFakeLibsql();
});

after(async () => {
	await fake.close();
});

beforeEach(() => {
	fake.reset();
});

function read(path: string, search = '', seenHeaders: Record<string, string> = {}): Promise<Response> {
	const url = new URL(`https://registry.test/api/v0/packages/${path}${search}`);
	return packageGet({
		params: { path },
		request: new Request(url),
		url,
		platform: { env: fake.env },
		setHeaders: (h: Record<string, string>) => Object.assign(seenHeaders, h)
	} as never);
}

describe('unversioned package pointers', () => {
	it('redirects any package name to its latest stable version with a one-day cache', async () => {
		await seedPackage(fake.env, '@acme/widget', '2.0.0-beta.1');
		await seedPackage(fake.env, '@acme/widget', '1.2.0');
		const res = await read('@acme/widget');
		assert.equal(res.status, 302);
		assert.equal(res.headers.get('location'), '/api/v0/packages/@acme/widget@1.2.0');
		assert.equal(res.headers.get('cache-control'), 'public, max-age=86400, s-maxage=86400');
		assert.equal(res.headers.get('rnx-registry-spec'), '0');
		assert.equal(res.headers.get('content-type'), null);
	});

	it('carries the sub-resource and query string to the versioned URL', async () => {
		await seedPackage(fake.env, 'gadget', '3.1.4');
		const res = await read('gadget/chunks', '?origin-direct=1');
		assert.equal(res.status, 302);
		assert.equal(res.headers.get('location'), '/api/v0/packages/gadget@3.1.4/chunks?origin-direct=1');
		assert.equal(res.headers.get('cache-control'), 'public, max-age=86400, s-maxage=86400');
	});

	it('keeps versioned reads on immutable caching', async () => {
		await seedPackage(fake.env, '@acme/widget', '1.2.0');
		const seenHeaders: Record<string, string> = {};
		const res = await read('@acme/widget@1.2.0', '', seenHeaders);
		assert.equal(res.status, 200);
		assert.equal((await res.json() as { version: string }).version, '1.2.0');
		assert.equal(seenHeaders['Cache-Control'], 'public, max-age=31536000, immutable');
	});

	it('redirects the old path form to the pinned form', async () => {
		const res = await read('@acme/widget/1.0.0/chunks');
		assert.equal(res.status, 308);
		assert.equal(res.headers.get('location'), '/api/v0/packages/@acme/widget@1.0.0/chunks');
	});

	it('answers a missing package with JSON, not a redirect', async () => {
		const res = await read('@acme/missing');
		assert.equal(res.status, 404);
		assert.match(res.headers.get('content-type') ?? '', /application\/json/);
		assert.deepEqual(await res.json(), { code: 'not-found', message: 'package @acme/missing does not exist' });
	});

	it('redirects the legacy /api/packages namespace to the versioned namespace', () => {
		const url = new URL('https://registry.test/api/packages/@std/prelude?origin-direct=1');
		const res = aliasGet({ url } as never) as Response;
		assert.equal(res.status, 308);
		assert.equal(res.headers.get('location'), '/api/v0/packages/@std/prelude?origin-direct=1');
		assert.equal(res.headers.get('cache-control'), 'public, max-age=86400, s-maxage=86400');
	});
});

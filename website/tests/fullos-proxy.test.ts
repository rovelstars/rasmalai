import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { proxyDebianDistro } from '../src/lib/server/fullos-proxy.ts';
import { DEBIAN_GITHUB_URL, DEBIAN_URL } from '../src/lib/playground/fullos/distros.ts';

describe('debian distro proxy', () => {
	it('pins the Debian image to the unkernel release', () => {
		assert.equal(DEBIAN_URL, '/fullos/debian.erofs');
		assert.match(
			DEBIAN_GITHUB_URL,
			/^https:\/\/github\.com\/pithings\/unkernel\/releases\/download\/v0\.3\.0-261211-8c60aa6\/debian\.erofs$/
		);
	});

	it('forwards range requests and streams the upstream bytes', async () => {
		const seen: Array<{ url: string; method: string; range: string | null }> = [];
		const fakeFetch = (async (input: RequestInfo | URL, init?: RequestInit) => {
			const headers = new Headers(init?.headers);
			seen.push({
				url: String(input),
				method: init?.method ?? 'GET',
				range: headers.get('range')
			});
			return new Response(new Uint8Array([1, 2, 3, 4]), {
				status: 206,
				headers: {
					'content-range': 'bytes 0-3/77791232',
					'content-length': '4',
					'accept-ranges': 'bytes',
					etag: '"blob-etag"',
					'content-type': 'application/octet-stream'
				}
			});
		}) as typeof fetch;

		const request = new Request('https://rasmalai.rovelstars.com/fullos/debian.erofs', {
			headers: { range: 'bytes=0-3' }
		});
		const response = await proxyDebianDistro(request, fakeFetch);
		assert.deepEqual(seen, [{ url: DEBIAN_GITHUB_URL, method: 'GET', range: 'bytes=0-3' }]);
		assert.equal(response.status, 206);
		assert.equal(response.headers.get('content-range'), 'bytes 0-3/77791232');
		assert.equal(response.headers.get('accept-ranges'), 'bytes');
		assert.equal(response.headers.get('etag'), '"blob-etag"');
		assert.equal(response.headers.get('cache-control'), 'public, max-age=31536000, immutable');
		assert.deepEqual(new Uint8Array(await response.arrayBuffer()), new Uint8Array([1, 2, 3, 4]));
	});

	it('returns no body for HEAD probes', async () => {
		const fakeFetch = (async () =>
			new Response(null, {
				status: 200,
				headers: { 'content-length': '77791232', 'accept-ranges': 'bytes' }
			})) as typeof fetch;
		const request = new Request('https://rasmalai.rovelstars.com/fullos/debian.erofs', { method: 'HEAD' });
		const response = await proxyDebianDistro(request, fakeFetch);
		assert.equal(response.status, 200);
		assert.equal(response.headers.get('content-length'), '77791232');
		assert.equal(response.body, null);
	});

	it('fails closed when the upstream is unreachable', async () => {
		const fakeFetch = (async () => {
			throw new Error('network down');
		}) as typeof fetch;
		const response = await proxyDebianDistro(
			new Request('https://rasmalai.rovelstars.com/fullos/debian.erofs'),
			fakeFetch
		);
		assert.equal(response.status, 502);
	});
});

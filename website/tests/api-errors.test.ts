import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { handle, handleError } from '../src/hooks.server.ts';
import * as catchAll from '../src/routes/api/[...path]/+server.ts';

function invoke(path: string, resolve: () => Promise<Response>, method = 'GET'): Promise<Response> {
	return Promise.resolve(
		handle({
			event: {
				url: new URL(`https://registry.test${path}`),
				request: new Request(`https://registry.test${path}`, { method })
			},
			resolve
		} as never)
	);
}

function html(status: number): Response {
	return new Response('<html><body>not found</body></html>', {
		status,
		headers: { 'content-type': 'text/html; charset=utf-8' }
	});
}

describe('API error responses', () => {
	it('turns an HTML 404 into a JSON error', async () => {
		const res = await invoke('/api/no/such/route', async () => html(404));
		assert.equal(res.status, 404);
		assert.match(res.headers.get('content-type') ?? '', /application\/json/);
		assert.deepEqual(await res.json(), { code: 'not-found', message: 'resource not found' });
	});

	it('keeps the status of a framework method refusal', async () => {
		const res = await invoke('/api/v0/packages', async () => new Response('Method Not Allowed', { status: 405 }), 'POST');
		assert.equal(res.status, 405);
		assert.deepEqual(await res.json(), { code: 'method-not-allowed', message: 'method not allowed' });
	});

	it('uses the status and message of an expected error', async () => {
		const res = await invoke('/api/v0/resolve', async () => {
			throw { status: 400, body: { message: 'bad-range' } };
		}, 'POST');
		assert.equal(res.status, 400);
		assert.deepEqual(await res.json(), { code: 'bad-request', message: 'bad-range' });
	});

	it('does not leak an unexpected error message', async () => {
		const res = await invoke('/api/health', async () => {
			throw new Error('secret database password');
		});
		assert.equal(res.status, 500);
		assert.deepEqual(await res.json(), { code: 'internal-error', message: 'internal server error' });
	});

	it('leaves an existing JSON error alone', async () => {
		const res = await invoke('/api/me', async () =>
			new Response(JSON.stringify({ code: 'unauthorized', message: 'sign in' }), {
				status: 401,
				headers: { 'content-type': 'application/json' }
			})
		);
		assert.equal(res.status, 401);
		assert.deepEqual(await res.json(), { code: 'unauthorized', message: 'sign in' });
	});

	it('leaves page responses unchanged', async () => {
		const res = await invoke('/guide/01-introduction', async () => html(404));
		assert.equal(res.status, 404);
		assert.match(res.headers.get('content-type') ?? '', /text\/html/);
	});

	it('serves the catch-all route as JSON for every method', async () => {
		for (const handler of Object.values(catchAll)) {
			const res = (handler as () => Response)();
			assert.equal(res.status, 404);
			assert.match(res.headers.get('content-type') ?? '', /application\/json/);
			assert.deepEqual(await res.json(), { code: 'not-found', message: 'API route not found' });
		}
	});

	it('shapes the handleError hook for API paths', () => {
		const shaped = handleError({
			error: new Error('boom'),
			event: { url: new URL('https://registry.test/api/v0/packages') },
			status: 500,
			message: 'boom'
		} as never);
		assert.deepEqual(shaped, { code: 'internal-error', message: 'internal server error' });
	});
});

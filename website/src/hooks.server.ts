import type { Handle, HandleServerError } from '@sveltejs/kit';
import {
	apiError,
	apiErrorCode,
	apiErrorMessage,
	isApiPath,
	isJsonResponse
} from '$lib/server/api-error';

// Edge cache for registry-backed responses (Cloudflare Cache API —
// built-in, no binding, no dashboard rule). Turso is single-region, so
// every origin read is a transatlantic round-trip; this keeps repeat
// views global and instant.
//
// Lifetimes follow row mutability: versioned rows are write-once (a publish
// inserts a new row; only the yank status can flip), so versioned API paths
// cache for a year. Unversioned API pointers move on publish, so they get a
// bounded day. HTML pages keep their shorter windows. First match wins, so
// the pinned-version rule precedes each prefix. POST/PUT/DELETE, preview
// tokens, and `origin-direct=1` bypass the cache.
//
// The pinned version page shows the status of the version, so it is not
// write-once: a yank or a takedown has to show up there. A zone purge
// does not reach the Cache API entries, so the page is bounded by its own
// lifetime: 5 minutes, like the pointer.
//
// No stale-while-revalidate: the Cache API has no SWR primitive, and
// background revalidation would need waitUntil, which is not available in
// every runtime this handle runs in (prerender, dev). Tiered TTLs give
// the same shape: immutable rows cache long, pointers revalidate fast.
const LONG_TTL = 31536000;
const POINTER_TTL = 86400;
const TTL: Array<[RegExp, number]> = [
	[/^\/api\/v0\/packages\/.+@\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?($|\/)/, LONG_TTL],
	[/^\/api\/v0\/packages($|\/)/, POINTER_TTL],
	[/^\/api\/packages($|\/)/, POINTER_TTL],
	[/^\/packages\/.+\/\d+\.\d+\.\d+($|\/)/, 300],
	[/^\/packages\//, 300],
	[/^\/docs\//, 300],
	[/^\/sitemap\.xml($|\?)/, 3600],
	[/^\/api\/packages(\?|$)/, POINTER_TTL],
	[/^\/api\/benchmarks(\?|$)/, 3600],
	[/^\/api\/version(\?|$)/, 3600]
];

function ttlFor(path: string): number | null {
	for (const [re, ttl] of TTL) {
		if (re.test(path)) return ttl;
	}
	return null;
}

function thrownStatus(error: unknown): number {
	if (error && typeof error === 'object') {
		const status = (error as { status?: unknown }).status;
		if (typeof status === 'number' && status >= 400 && status < 600) return status;
	}
	return 500;
}

function thrownMessage(error: unknown, status: number): string | undefined {
	if (status >= 500) return undefined;
	if (!error || typeof error !== 'object') return undefined;
	const body = (error as { body?: unknown }).body;
	if (body && typeof body === 'object') {
		const message = (body as { message?: unknown }).message;
		if (typeof message === 'string') return message;
	}
	const message = (error as { message?: unknown }).message;
	return typeof message === 'string' ? message : undefined;
}

export const handle: Handle = async ({ event, resolve }) => {
	const isApi = isApiPath(event.url.pathname);
	if (event.request.method === 'OPTIONS' && isApi) {
		return new Response(null, {
			status: 204,
			headers: {
				'Access-Control-Allow-Origin': '*',
				'Access-Control-Allow-Methods': 'GET, HEAD, OPTIONS',
				'Access-Control-Allow-Headers': 'Content-Type',
				'Access-Control-Max-Age': '86400'
			}
		});
	}
	const stampCors = (res: Response): Response => {
		if (event.request.method !== 'GET' || !isApi) return res;
		const out = new Response(res.body, res);
		out.headers.set('Access-Control-Allow-Origin', '*');
		return out;
	};
	const direct = /[?&]origin-direct=1(?:&|$)/.test(event.request.url);
	const cache =
		event.request.method === 'GET' &&
		!direct &&
		typeof caches !== 'undefined' &&
		ttlFor(event.url.pathname) !== null
			? (caches as unknown as { default: Cache }).default
			: null;
	const ttl = cache === null ? 0 : (ttlFor(event.url.pathname) as number);
	const key = cache === null ? null : new Request(event.request.url, { method: 'GET' });
	if (cache && key) {
		try {
			const hit = await cache.match(key);
			if (hit) {
				const at = Number(hit.headers.get('x-edge-cached-at') ?? 0);
				if (Date.now() - at < ttl * 1000) return stampCors(hit);
			}
		} catch {
			/* cache read failure falls through to origin */
		}
	}
	let res: Response;
	try {
		res = await resolve(event);
	} catch (error) {
		if (!isApi) throw error;
		const status = thrownStatus(error);
		return apiError(status, apiErrorCode(status), thrownMessage(error, status));
	}
	if (isApi && res.status >= 400 && !isJsonResponse(res)) {
		return apiError(res.status);
	}
	if (!cache || !key) return stampCors(res);
	const cacheable = res.ok || (res.status >= 300 && res.status < 400);
	if (!cacheable) return stampCors(res);
	try {
		const stamped = new Response(res.body, res);
		stamped.headers.set('x-edge-cached-at', String(Date.now()));
		stamped.headers.set('Access-Control-Allow-Origin', '*');
		await cache.put(key, stamped.clone());
		return stamped;
	} catch {
		/* cache write failure still returns the origin response */
	}
	return stampCors(res);
};

export const handleError: HandleServerError = ({ error, event, status }) => {
	if (!isApiPath(event.url.pathname)) {
		console.error(error);
		return;
	}
	return { code: apiErrorCode(status), message: apiErrorMessage(status) };
};

import { DEBIAN_GITHUB_URL } from '../playground/fullos/distros';

const REQUEST_HEADERS = ['range', 'if-range'];
const RESPONSE_HEADERS = [
	'accept-ranges',
	'content-length',
	'content-range',
	'content-type',
	'etag',
	'last-modified'
];

export async function proxyDebianDistro(
	request: Request,
	fetchImpl: typeof fetch = fetch
): Promise<Response> {
	const method = request.method === 'HEAD' ? 'HEAD' : 'GET';
	const headers = new Headers();
	for (const name of REQUEST_HEADERS) {
		const value = request.headers.get(name);
		if (value) headers.set(name, value);
	}
	let upstream: Response;
	try {
		upstream = await fetchImpl(DEBIAN_GITHUB_URL, { method, headers, redirect: 'follow' });
	} catch {
		return new Response('debian distro upstream unavailable', {
			status: 502,
			headers: { 'content-type': 'text/plain; charset=utf-8' }
		});
	}
	const out = new Headers();
	for (const name of RESPONSE_HEADERS) {
		const value = upstream.headers.get(name);
		if (value) out.set(name, value);
	}
	if (!out.has('content-type')) out.set('content-type', 'application/octet-stream');
	out.set('cache-control', 'public, max-age=31536000, immutable');
	return new Response(method === 'HEAD' ? null : upstream.body, { status: upstream.status, headers: out });
}

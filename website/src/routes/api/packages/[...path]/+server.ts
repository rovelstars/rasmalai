import { specHeaders } from '$lib/server/registry';

export function GET({ url }) {
	return new Response(null, {
		status: 308,
		headers: {
			Location: `/api/v0/packages${url.pathname.slice('/api/packages'.length)}${url.search}`,
			'Cache-Control': 'public, max-age=86400, s-maxage=86400',
			...specHeaders()
		}
	});
}

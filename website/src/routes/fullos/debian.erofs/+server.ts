import { proxyDebianDistro } from '$lib/server/fullos-proxy';

export const prerender = false;

export const GET = ({ request }: { request: Request }): Promise<Response> => proxyDebianDistro(request);
export const HEAD = ({ request }: { request: Request }): Promise<Response> => proxyDebianDistro(request);

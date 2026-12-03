import { json } from '@sveltejs/kit';
import { specHeaders } from './registry';

const STATUS: Record<number, { code: string; message: string }> = {
	400: { code: 'bad-request', message: 'bad request' },
	401: { code: 'unauthorized', message: 'authentication is required' },
	403: { code: 'forbidden', message: 'access is denied' },
	404: { code: 'not-found', message: 'resource not found' },
	405: { code: 'method-not-allowed', message: 'method not allowed' },
	408: { code: 'timeout', message: 'request timed out' },
	409: { code: 'conflict', message: 'request conflicts with the current state' },
	410: { code: 'withdrawn', message: 'resource is withdrawn' },
	413: { code: 'payload-too-large', message: 'request body is too large' },
	415: { code: 'unsupported-media-type', message: 'unsupported media type' },
	429: { code: 'rate-limited', message: 'rate limit exceeded' },
	500: { code: 'internal-error', message: 'internal server error' },
	502: { code: 'bad-gateway', message: 'upstream is unavailable' },
	503: { code: 'unavailable', message: 'service is temporarily unavailable' },
	504: { code: 'gateway-timeout', message: 'upstream timed out' }
};

export function apiErrorCode(status: number): string {
	return STATUS[status]?.code ?? 'error';
}

export function apiErrorMessage(status: number): string {
	return STATUS[status]?.message ?? 'request failed';
}

export function apiError(status: number, code?: string, message?: string): Response {
	return json(
		{ code: code ?? apiErrorCode(status), message: message ?? apiErrorMessage(status) },
		{ status, headers: { ...specHeaders(), 'Cache-Control': 'no-store' } }
	);
}

export function apiErrorForStatus(status: number): Response {
	return apiError(status);
}

export function isApiPath(pathname: string): boolean {
	return pathname.startsWith('/api/');
}

export function isJsonResponse(res: Response): boolean {
	return (res.headers.get('content-type') ?? '').toLowerCase().startsWith('application/json');
}

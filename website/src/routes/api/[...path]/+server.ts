import { apiError } from '$lib/server/api-error';

const missing = () => apiError(404, 'not-found', 'API route not found');

export const GET = missing;
export const POST = missing;
export const PUT = missing;
export const PATCH = missing;
export const DELETE = missing;
export const HEAD = missing;

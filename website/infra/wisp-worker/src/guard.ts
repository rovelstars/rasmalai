export const ALLOWED_PORTS = new Set([80, 443, 8080, 8443]);

export function isReservedIp(ip: string): boolean {
	const v4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(ip);
	if (v4) {
		const a = Number(v4[1]);
		const b = Number(v4[2]);
		return (
			a === 0 ||
			a === 10 ||
			a === 127 ||
			(a === 100 && b >= 64 && b <= 127) ||
			(a === 169 && b === 254) ||
			(a === 172 && b >= 16 && b <= 31) ||
			(a === 192 && b === 168) ||
			a >= 224
		);
	}
	const lower = ip.toLowerCase();
	if (lower.includes(':')) {
		return (
			lower === '::1' ||
			lower.startsWith('fe8') ||
			lower.startsWith('fe9') ||
			lower.startsWith('fea') ||
			lower.startsWith('feb') ||
			lower.startsWith('fc') ||
			lower.startsWith('fd') ||
			lower.startsWith('ff')
		);
	}
	return false;
}

export function isLiteralIp(host: string): boolean {
	return /^\d{1,3}(\.\d{1,3}){3}$/.test(host) || host.includes(':');
}

export function originAllowed(origin: string | null): boolean {
	if (!origin) return false;
	let url: URL;
	try {
		url = new URL(origin);
	} catch {
		return false;
	}
	if (url.protocol === 'https:') {
		return url.hostname === 'rovelstars.com' || url.hostname.endsWith('.rovelstars.com');
	}
	if (url.protocol === 'http:') {
		return url.hostname === 'localhost' || url.hostname === '127.0.0.1' || url.hostname === '::1';
	}
	return false;
}

export function portAllowed(port: number): boolean {
	return ALLOWED_PORTS.has(port);
}

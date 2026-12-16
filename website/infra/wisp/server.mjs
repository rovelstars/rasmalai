import { WebSocketServer } from 'ws';
import net from 'node:net';
import dns from 'node:dns';

const HOST = process.env.WISP_HOST || '127.0.0.1';
const PORT = Number(process.env.WISP_PORT || 8080);
const TOKEN = process.env.WISP_TOKEN || '';
const ALLOW_PORTS = new Set((process.env.WISP_PORTS || '80,443').split(',').map((s) => Number(s.trim())));
const ALLOW_PRIVATE = process.env.WISP_ALLOW_PRIVATE === '1';
const MAX_STREAMS = 64;

function packet(type, id, payload) {
	const b = Buffer.alloc(5 + (payload?.length ?? 0));
	b[0] = type;
	b.writeUInt32LE(id, 1);
	if (payload) Buffer.from(payload).copy(b, 5);
	return b;
}

function credit(n) {
	const b = Buffer.alloc(4);
	b.writeUInt32LE(n, 0);
	return b;
}

function isPrivateIp(ip) {
	if (net.isIPv4(ip)) {
		const [a, b] = ip.split('.').map(Number);
		return (
			a === 0 ||
			a === 10 ||
			a === 127 ||
			(a === 100 && b >= 64 && b <= 127) ||
			(a === 169 && b === 254) ||
			(a === 172 && b >= 16 && b <= 31) ||
			(a === 192 && b === 168) ||
			(a >= 224)
		);
	}
	const lower = ip.toLowerCase();
	return (
		lower === '::1' ||
		lower.startsWith('fe8') ||
		lower.startsWith('fe9') ||
		lower.startsWith('fea') ||
		lower.startsWith('feb') ||
		lower.startsWith('fc') ||
		lower.startsWith('fd')
	);
}

async function assertPublicHost(hostname) {
	if (net.isIP(hostname)) {
		if (!ALLOW_PRIVATE && isPrivateIp(hostname)) throw new Error('private destination blocked');
		return;
	}
	const records = await dns.promises.lookup(hostname, { all: true, verbatim: true });
	if (records.length === 0) throw new Error('dns failed');
	if (!ALLOW_PRIVATE && records.some((r) => isPrivateIp(r.address))) {
		throw new Error('private destination blocked');
	}
}

const wss = new WebSocketServer({ host: HOST, port: PORT });
wss.on('connection', (ws, req) => {
	if (TOKEN) {
		const given = new URL(req.url, 'http://x').searchParams.get('t');
		if (given !== TOKEN) {
			ws.close(4401, 'unauthorized');
			return;
		}
	}
	const streams = new Map();
	const send = (type, id, payload) => {
		if (ws.readyState === 1) ws.send(packet(type, id, payload));
	};
	send(3, 0, credit(512));
	ws.on('message', (data) => {
		const m = Buffer.from(data);
		if (m.length < 5) return;
		const type = m[0];
		const id = m.readUInt32LE(1);
		const payload = m.subarray(5);
		if (type === 1) {
			const streamType = payload[0];
			const port = payload.readUInt16LE(1);
			const host = payload.subarray(3).toString('utf8');
			if (streamType !== 1 || !ALLOW_PORTS.has(port) || streams.size >= MAX_STREAMS) {
				send(4, id, Buffer.from([65]));
				return;
			}
			assertPublicHost(host)
				.then(() => {
					const socket = net.connect(port, host);
					streams.set(id, socket);
					socket.on('connect', () => send(3, id, credit(100000)));
					socket.on('data', (d) => send(2, id, d));
					socket.on('close', () => send(4, id, Buffer.from([2])));
					socket.on('error', () => send(4, id, Buffer.from([68])));
				})
				.catch(() => send(4, id, Buffer.from([68])));
		} else if (type === 2) {
			streams.get(id)?.write(payload);
		} else if (type === 4) {
			streams.get(id)?.end();
			streams.delete(id);
		}
	});
	ws.on('close', () => {
		for (const s of streams.values()) s.destroy();
		streams.clear();
	});
});
console.log(`wisp dialect server listening on ws://${HOST}:${PORT}/ ports=${[...ALLOW_PORTS].join(',')}`);

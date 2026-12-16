import { connect } from 'cloudflare:sockets';
import { isLiteralIp, isReservedIp, originAllowed, portAllowed } from './guard';

const MAX_STREAMS_PER_IP = 32;
const MAX_STREAMS_GLOBAL = 512;
const MAX_CONN_PER_MIN_PER_IP = 60;
const IDLE_TIMEOUT_MS = 180_000;

type StreamState = {
	socket?: ReturnType<typeof connect>;
	writer?: WritableStreamDefaultWriter<Uint8Array>;
	lastActivity: number;
	udpDns: boolean;
};

const perIpStreams = new Map<string, number>();
const perIpConnects = new Map<string, number[]>();
let globalStreams = 0;

function packet(type: number, id: number, payload?: Uint8Array): Uint8Array {
	const b = new Uint8Array(5 + (payload?.length ?? 0));
	b[0] = type;
	new DataView(b.buffer).setUint32(1, id, true);
	if (payload) b.set(payload, 5);
	return b;
}

function credit(n: number): Uint8Array {
	const b = new Uint8Array(4);
	new DataView(b.buffer).setUint32(0, n, true);
	return b;
}

function touch(ip: string): void {
	perIpStreams.set(ip, (perIpStreams.get(ip) ?? 0) + 1);
	globalStreams++;
}

function release(ip: string): void {
	perIpStreams.set(ip, Math.max(0, (perIpStreams.get(ip) ?? 1) - 1));
	globalStreams = Math.max(0, globalStreams - 1);
}

function connectAllowed(ip: string): boolean {
	const now = Date.now();
	const recent = (perIpConnects.get(ip) ?? []).filter((t) => now - t < 60_000);
	recent.push(now);
	perIpConnects.set(ip, recent);
	return recent.length <= MAX_CONN_PER_MIN_PER_IP;
}

async function dohQuery(wire: Uint8Array): Promise<Uint8Array | null> {
	try {
		const res = await fetch('https://cloudflare-dns.com/dns-query', {
			method: 'POST',
			headers: { 'content-type': 'application/dns-message', accept: 'application/dns-message' },
			body: wire
		});
		if (!res.ok) return null;
		return new Uint8Array(await res.arrayBuffer());
	} catch {
		return null;
	}
}

export default {
	async fetch(request: Request): Promise<Response> {
		if (!originAllowed(request.headers.get('Origin'))) {
			return new Response('not found', { status: 404 });
		}
		if (request.headers.get('Upgrade') !== 'websocket') {
			return new Response('not found', { status: 404 });
		}
		const ip = request.headers.get('CF-Connecting-IP') ?? 'unknown';
		if (!connectAllowed(ip)) {
			return new Response('not found', { status: 404 });
		}
		const pair = new WebSocketPair();
		const [client, server] = Object.values(pair) as [WebSocket, WebSocket];
		server.accept();
		const streams = new Map<number, StreamState>();
		let closed = false;

		const send = (type: number, id: number, payload?: Uint8Array) => {
			if (closed) return;
			try {
				server.send(packet(type, id, payload));
			} catch {
				closed = true;
			}
		};
		send(3, 0, credit(512));

		const sweep = setInterval(() => {
			const now = Date.now();
			for (const [id, st] of streams) {
				if (now - st.lastActivity > IDLE_TIMEOUT_MS) {
					void st.socket?.close().catch(() => undefined);
					streams.delete(id);
					release(ip);
				}
			}
		}, 30_000);

		server.addEventListener('message', (event: MessageEvent) => {
			const m = new Uint8Array(event.data as ArrayBuffer);
			if (m.length < 5) return;
			const type = m[0];
			const id = new DataView(m.buffer, m.byteOffset, m.byteLength).getUint32(1, true);
			const payload = m.subarray(5);
			if (type === 1) {
				const transport = payload[0];
				const port = new DataView(payload.buffer, payload.byteOffset, payload.byteLength).getUint16(1, true);
				const host = new TextDecoder().decode(payload.subarray(3));
				if (streams.has(id)) return;
				if (transport === 2) {
					if (port !== 53) {
						send(4, id, new Uint8Array([65]));
						return;
					}
					streams.set(id, { lastActivity: Date.now(), udpDns: true });
					touch(ip);
					return;
				}
				if (transport !== 1 || !portAllowed(port)) {
					send(4, id, new Uint8Array([65]));
					return;
				}
				if (isLiteralIp(host) && isReservedIp(host)) {
					send(4, id, new Uint8Array([68]));
					return;
				}
				if ((perIpStreams.get(ip) ?? 0) >= MAX_STREAMS_PER_IP || globalStreams >= MAX_STREAMS_GLOBAL) {
					send(4, id, new Uint8Array([65]));
					return;
				}
				const st: StreamState = { lastActivity: Date.now(), udpDns: false };
				streams.set(id, st);
				touch(ip);
				const socket = connect({ hostname: host, port }, { secureTransport: 'off', allowHalfOpen: true });
				st.socket = socket;
				const writer = socket.writable.getWriter();
				st.writer = writer;
				socket.closed.then(() => {
					if (streams.delete(id)) release(ip);
				}).catch(() => undefined);
				void (async () => {
					try {
						await socket.opened;
					} catch {
						send(4, id, new Uint8Array([68]));
						if (streams.delete(id)) release(ip);
						return;
					}
					send(3, id, credit(100000));
					try {
						const reader = socket.readable.getReader();
						for (;;) {
							const { done, value } = await reader.read();
							if (done) break;
							st.lastActivity = Date.now();
							send(2, id, value);
						}
						send(4, id, new Uint8Array([2]));
					} catch {
						send(4, id, new Uint8Array([3]));
					}
					if (streams.delete(id)) release(ip);
				})();
				return;
			}
			const st = streams.get(id);
			if (!st) return;
			st.lastActivity = Date.now();
			if (type === 2) {
				if (st.udpDns) {
					void dohQuery(payload).then((answer) => {
						if (answer) send(2, id, answer);
					});
				} else if (st.writer) {
					void st.writer.write(payload).catch(() => undefined);
				}
			} else if (type === 4) {
				void st.writer?.close().catch(() => undefined);
				if (streams.delete(id)) release(ip);
			}
		});

		const cleanup = () => {
			closed = true;
			clearInterval(sweep);
			for (const [id, st] of streams) {
				void st.socket?.close().catch(() => undefined);
				release(ip);
				void id;
			}
			streams.clear();
		};
		server.addEventListener('close', cleanup);
		server.addEventListener('error', cleanup);

		return new Response(null, { status: 101, webSocket: client });
	}
};

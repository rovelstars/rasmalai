import { IDE_DB } from '../ide-store';

export const BLOCK_SIZE = 4096;
export const DATA_DISK_NAME = 'rasmalai-pg-data';
export const DATA_DISK_DB = 'kwdisk:rasmalai-pg-data-v1';
export const VM_LOCK_NAME = 'rasmalai-pg-fullos';

export function rootfsOverlayDb(os: string): string {
	return `kwdisk:rasmalai-pg-rootfs-${os}`;
}

export type ResetScope = 'system' | 'data' | 'factory';

export function wipeDbNames(os: string, scope: ResetScope): string[] {
	if (scope === 'system') return [rootfsOverlayDb(os)];
	if (scope === 'data') return [DATA_DISK_DB];
	return [rootfsOverlayDb(os), DATA_DISK_DB];
}

export function assertWipeSafe(os: string, scope: ResetScope): void {
	for (const name of wipeDbNames(os, scope)) {
		if (name === IDE_DB || !name.startsWith('kwdisk:rasmalai-pg-')) {
			throw new Error(`refusing to wipe unexpected database ${name}`);
		}
	}
}

export function withTimeout<T>(label: string, ms: number, promise: Promise<T>): Promise<T> {
	return new Promise<T>((resolve, reject) => {
		const timer = setTimeout(() => reject(new Error(`Timed out after ${ms / 1000}s during ${label}.`)), ms);
		promise.then(
			(v) => {
				clearTimeout(timer);
				resolve(v);
			},
			(e) => {
				clearTimeout(timer);
				reject(e);
			}
		);
	});
}

export class StorageHeldError extends Error {
	dbName: string;
	constructor(dbName: string) {
		super(
			`VM storage database ${dbName} is held by another tab or run. Close other playground tabs that use Full OS, then retry.`
		);
		this.name = 'StorageHeldError';
		this.dbName = dbName;
	}
}

export interface DiskProbe {
	exists: boolean;
	identity?: string;
	initialized?: boolean;
	blockCount: number;
	sampleBadLength: boolean;
	maxKey?: number;
}

export interface DiskAssessment {
	reset: boolean;
	reasons: string[];
}

const DATA_IDENTITY_RE = /^rasmalai-pg-data-v1 size=(\d+) bs=4096( moved=opfs)?$/;

export function assessDataDisk(p: DiskProbe): DiskAssessment {
	const reasons: string[] = [];
	if (!p.exists) return { reset: false, reasons };
	if (p.identity === undefined && (p.initialized || p.blockCount > 0)) {
		reasons.push('data disk metadata is missing');
	}
	let recordedSize: number | undefined;
	const m = p.identity?.match(DATA_IDENTITY_RE);
	if (p.identity !== undefined && !m) reasons.push('data disk identity is malformed');
	if (m) {
		recordedSize = Number(m[1]);
		if (m[2]) reasons.push('data disk is fenced as moved to OPFS');
		if (!Number.isSafeInteger(recordedSize) || recordedSize <= 0 || recordedSize % BLOCK_SIZE !== 0) {
			reasons.push('data disk recorded size is invalid');
		}
	}
	if (p.initialized && p.blockCount === 0) reasons.push('data disk is marked initialized but holds no blocks');
	if (p.sampleBadLength) reasons.push('data disk has a block with the wrong length');
	if (p.maxKey !== undefined && recordedSize !== undefined && p.maxKey * BLOCK_SIZE >= recordedSize) {
		reasons.push('data disk has a block beyond its recorded size');
	}
	return { reset: reasons.length > 0, reasons };
}

export function assessRootfsOverlay(p: DiskProbe, baseSize: number): DiskAssessment {
	const reasons: string[] = [];
	if (!p.exists) return { reset: false, reasons };
	if (p.identity === undefined && p.blockCount > 0) {
		reasons.push('rootfs overlay metadata is missing');
	}
	if (p.identity !== undefined && p.identity.trim() === '') {
		reasons.push('rootfs overlay identity is empty');
	}
	if (p.sampleBadLength) reasons.push('rootfs overlay has a block with the wrong length');
	if (p.maxKey !== undefined && baseSize > 0 && p.maxKey * BLOCK_SIZE >= baseSize) {
		reasons.push('rootfs overlay has a block beyond the system image size');
	}
	return { reset: reasons.length > 0, reasons };
}

function reqP<T>(r: IDBRequest<T>): Promise<T> {
	return new Promise((resolve, reject) => {
		r.onsuccess = () => resolve(r.result);
		r.onerror = () => reject(r.error);
	});
}

function blockBytes(v: unknown): number | undefined {
	if (v instanceof ArrayBuffer) return v.byteLength;
	if (ArrayBuffer.isView(v)) return v.byteLength;
	if (typeof v === 'object' && v !== null && 'byteLength' in v) return (v as { byteLength: number }).byteLength;
	return undefined;
}

export async function probeDisk(dbName: string, timeoutMs = 6000): Promise<DiskProbe> {
	if (typeof indexedDB === 'undefined') return { exists: false, blockCount: 0, sampleBadLength: false };
	let exists: boolean | undefined;
	if (typeof indexedDB.databases === 'function') {
		try {
			exists = (await indexedDB.databases()).some((d) => d.name === dbName);
		} catch {
			exists = undefined;
		}
	}
	if (exists === false) return { exists: false, blockCount: 0, sampleBadLength: false };
	if (exists === undefined) return { exists: false, blockCount: 0, sampleBadLength: false };
	return withTimeout(`checking VM storage (${dbName})`, timeoutMs, probeOpen(dbName));
}

async function probeOpen(dbName: string): Promise<DiskProbe> {
	const db = await new Promise<IDBDatabase>((resolve, reject) => {
		const r = indexedDB.open(dbName, 1);
		let settled = false;
		r.onblocked = () => {
			setTimeout(() => {
				if (!settled) {
					settled = true;
					reject(new StorageHeldError(dbName));
				}
			}, 1500);
		};
		r.onsuccess = () => {
			settled = true;
			resolve(r.result);
		};
		r.onerror = () => {
			settled = true;
			reject(r.error);
		};
	});
	try {
		db.onversionchange = () => db.close();
		const metaTx = db.transaction('meta', 'readonly');
		const meta = metaTx.objectStore('meta');
		const [identity, initialized] = await Promise.all([
			reqP(meta.get('identity')).catch(() => undefined),
			reqP(meta.get('initialized')).catch(() => undefined)
		]);
		const blocks = db.transaction('blocks', 'readonly').objectStore('blocks');
		const blockCount = await reqP(blocks.count()).catch(() => 0);
		let maxKey: number | undefined;
		await new Promise<void>((resolve) => {
			const cur = blocks.openCursor(null, 'prev');
			cur.onsuccess = () => {
				if (cur.result && typeof cur.result.key === 'number') maxKey = cur.result.key;
				resolve();
			};
			cur.onerror = () => resolve();
		});
		let sampleBadLength = false;
		await new Promise<void>((resolve) => {
			const cur = blocks.openCursor();
			let seen = 0;
			cur.onsuccess = () => {
				const row = cur.result;
				if (!row || seen >= 32) {
					resolve();
					return;
				}
				seen++;
				const len = blockBytes(row.value);
				if (len !== undefined && len !== BLOCK_SIZE) sampleBadLength = true;
				if (row.key === maxKey) resolve();
				else row.continue();
			};
			cur.onerror = () => resolve();
		});
		return {
			exists: true,
			identity: typeof identity === 'string' ? identity : undefined,
			initialized: initialized === true,
			blockCount,
			sampleBadLength,
			maxKey
		};
	} finally {
		db.close();
	}
}

type UnkernelMod = {
	resetHttpDisk: (name: string) => Promise<void>;
	resetDataDisk: (o: { name: string }) => Promise<void>;
};

export async function resetVmStorage(os: string, scope: ResetScope): Promise<string[]> {
	assertWipeSafe(os, scope);
	const mod = (await import('unkernel/web')) as unknown as UnkernelMod;
	const wiped: string[] = [];
	if (scope === 'system' || scope === 'factory') {
		await withTimeout(`resetting the system disk`, 30_000, mod.resetHttpDisk(`rasmalai-pg-rootfs-${os}`));
		wiped.push(rootfsOverlayDb(os));
	}
	if (scope === 'data' || scope === 'factory') {
		await withTimeout(`resetting the data disk`, 30_000, mod.resetDataDisk({ name: DATA_DISK_NAME }));
		wiped.push(DATA_DISK_DB);
	}
	return wiped;
}

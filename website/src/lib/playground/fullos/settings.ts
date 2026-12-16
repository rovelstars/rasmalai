export const VM_SETTINGS_KEY = 'rasmalai-pg-vm-settings';
export const DEFAULT_WISP_URL = 'wss://wisp.rovelstars.com/';

export type VmOs = 'alpine' | 'debian';
export type NetMode = 'off' | 'wisp';

export interface VmSettings {
	os: VmOs;
	ramMiB: number;
	cpus: number;
	diskMiB: number;
	netMode: NetMode;
	wispUrl: string;
}

export const RAM_OPTIONS = [512, 1024, 2048, 4096] as const;
export const CPU_OPTIONS = [1, 2, 4] as const;
export const DISK_OPTIONS = [0, 1024, 2048, 4096] as const;

export const DEFAULT_SETTINGS: VmSettings = {
	os: 'alpine',
	ramMiB: 1024,
	cpus: 1,
	diskMiB: 1024,
	netMode: 'off',
	wispUrl: ''
};

export function capRamByDevice(ramMiB: number, deviceMemoryGiB: number | undefined): number {
	if (deviceMemoryGiB === undefined || !Number.isFinite(deviceMemoryGiB)) return ramMiB;
	const capMiB = Math.floor(deviceMemoryGiB * 1024);
	let capped = RAM_OPTIONS[0];
	for (const option of RAM_OPTIONS) {
		if (option <= capMiB) capped = option;
	}
	return Math.min(ramMiB, capped);
}

export function validateWispUrl(raw: string): { ok: true } | { ok: false; error: string } {
	const value = raw.trim();
	if (!value) return { ok: false, error: 'Enter a Wisp server URL.' };
	let url: URL;
	try {
		url = new URL(value);
	} catch {
		return { ok: false, error: 'Not a valid URL.' };
	}
	const loopback = url.hostname === 'localhost' || url.hostname === '127.0.0.1' || url.hostname === '::1';
	if (url.protocol === 'wss:') return { ok: true };
	if (url.protocol === 'ws:' && loopback) return { ok: true };
	return { ok: false, error: 'Wisp URL must use wss:// (ws:// only on loopback).' };
}

export function seedSettingsFromEnv(envUrl: string | undefined): VmSettings {
	if (envUrl && validateWispUrl(envUrl).ok) {
		return { ...DEFAULT_SETTINGS, netMode: 'wisp', wispUrl: envUrl };
	}
	return { ...DEFAULT_SETTINGS };
}

export function sanitizeSettings(raw: unknown): VmSettings {
	const out: VmSettings = { ...DEFAULT_SETTINGS };
	if (!raw || typeof raw !== 'object') return out;
	const r = raw as Record<string, unknown>;
	if (r.os === 'debian') out.os = 'debian';
	if (typeof r.ramMiB === 'number' && (RAM_OPTIONS as readonly number[]).includes(r.ramMiB)) {
		out.ramMiB = r.ramMiB;
	}
	if (typeof r.cpus === 'number' && (CPU_OPTIONS as readonly number[]).includes(r.cpus)) {
		out.cpus = r.cpus;
	}
	if (typeof r.diskMiB === 'number' && (DISK_OPTIONS as readonly number[]).includes(r.diskMiB)) {
		out.diskMiB = r.diskMiB;
	}
	if (r.netMode === 'wisp' && typeof r.wispUrl === 'string' && validateWispUrl(r.wispUrl).ok) {
		out.netMode = 'wisp';
		out.wispUrl = r.wispUrl;
	}
	return out;
}

export function loadSettings(
	storage: Pick<Storage, 'getItem'>,
	deviceMemoryGiB: number | undefined,
	envUrl?: string
): VmSettings {
	try {
		const raw = storage.getItem(VM_SETTINGS_KEY);
		if (raw) {
			const parsed = sanitizeSettings(JSON.parse(raw) as unknown);
			return { ...parsed, ramMiB: capRamByDevice(parsed.ramMiB, deviceMemoryGiB) };
		}
	} catch {
		return seedSettingsFromEnv(envUrl);
	}
	return seedSettingsFromEnv(envUrl);
}

export function saveSettings(storage: Pick<Storage, 'setItem'>, settings: VmSettings): void {
	try {
		storage.setItem(VM_SETTINGS_KEY, JSON.stringify(settings));
	} catch {
		return;
	}
}

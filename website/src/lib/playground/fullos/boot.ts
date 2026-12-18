import kernelUrl from 'unkernel/unkernel.wasm?url';
import {
	DEBIAN_SHA256,
	DEBIAN_SIZE,
	DEBIAN_URL,
	DISTRO_SHA256,
	DISTRO_SIZE,
	DISTRO_URL,
	RNX_GUEST_BIN,
	RNX_MUSL_LATEST_URL,
	installRnxCommand,
	installRnxStdlibCommand,
	planSync,
	shellQuote,
	stripLocalVendorWarning,
	versionTagFromRnxVersion
} from './sync';
import type { VmSettings } from './settings';
import { isReadyState, type BootState } from './status';
import {
	StorageHeldError,
	VM_LOCK_NAME,
	assessDataDisk,
	assessRootfsOverlay,
	probeDisk,
	rootfsOverlayDb,
	withTimeout
} from './storage';

export type { BootState } from './status';
export { bootStatusLine, isBootFailureState, isReadyState } from './status';

export const VM_HELD_MESSAGE =
	'VM storage is held by another tab or run. Close other playground tabs that use Full OS, then retry.';

type ExecResultLike = { stdout: string; stderr: string; exitCode: number | null };
type PtyLike = {
	write: (data: string) => Promise<void>;
	output: ReadableStream<Uint8Array>;
	ended: Promise<unknown>;
	close: () => Promise<void>;
	resize: (cols: number, rows: number) => void;
};
type VmLike = {
	exec: (file: string, args?: string[], opts?: Record<string, unknown>) => Promise<ExecResultLike>;
	spawn: (file?: string, args?: string[], opts?: Record<string, unknown>) => Promise<PtyLike>;
	stop: () => Promise<unknown>;
	sync: () => Promise<unknown>;
	output?: ReadableStream<Uint8Array>;
	onOutput?: (listener: (bytes: Uint8Array) => void) => unknown;
};
type MemFsLike = {
	writeFile: (path: string, content: string) => void;
	rm: (path: string, opts?: { recursive?: boolean; force?: boolean }) => void;
	readdir: (path: string) => { name: string; type: string }[];
	readText: (path: string) => string;
	onChange: (listener: () => void) => () => void;
};
type UnkernelMod = Record<string, (...a: unknown[]) => unknown> & {
	resetHttpDisk: (name: string) => Promise<void>;
	resetDataDisk: (o: { name: string }) => Promise<void>;
};

class MountProbeError extends Error {}

export class FullOsBoot {
	state: BootState = 'idle';
	detail = '';
	error = '';
	rnxProbeStatus: number | null = null;
	rnxAssetFound = false;
	rnxReleaseTag = '';
	rnxInstalled = false;
	netConfigured = false;
	storageNotices: string[] = [];

	private vm: VmLike | null = null;
	private mem: MemFsLike | null = null;
	private ptys = new Map<string, PtyLike>();
	private ptyEndedNotified = new Set<string>();
	private homeReady = false;
	private synced = new Map<string, string>();
	private booting = false;
	private disposed = false;
	private settings: VmSettings | null = null;
	private rootfsPersisted = false;
	private releaseLock: (() => void) | null = null;
	private stopStageTicker: (() => void) | null = null;
	private consoleLines: string[] = [];
	private tailStopped = false;
	private onChange: (state: BootState, detail: string) => void;

	constructor(onChange: (state: BootState, detail: string) => void) {
		this.onChange = onChange;
	}

	private set(state: BootState, detail = ''): void {
		if (this.disposed && state !== 'idle') return;
		this.state = state;
		this.detail = detail;
		this.onChange(state, detail);
	}

	private notice(text: string): void {
		this.storageNotices.push(text);
	}

	guestConsoleTail(maxLines = 12): string {
		return this.consoleLines
			.slice(-maxLines)
			.map((l) => l.slice(0, 160))
			.join('\n');
	}

	private startConsoleTail(vm: VmLike): void {
		this.tailStopped = false;
		const decoder = new TextDecoder();
		let buf = '';
		const onBytes = (bytes: Uint8Array): void => {
			if (this.tailStopped) return;
			buf += decoder.decode(bytes, { stream: true });
			if (buf.length > 16384) buf = buf.slice(-16384);
			const lines = buf.split('\n');
			buf = lines.pop() ?? '';
			for (const line of lines) {
				const clean = line.replace(/\r$/, '').trim();
				if (clean) this.consoleLines.push(clean);
			}
			if (this.consoleLines.length > 200) this.consoleLines.splice(0, this.consoleLines.length - 200);
		};
		try {
			if (vm.output) {
				void (async () => {
					try {
						const reader = vm.output!.getReader();
						for (;;) {
							const { done, value } = await reader.read();
							if (done || this.tailStopped) break;
							if (value) onBytes(value);
						}
					} catch {
						return;
					}
				})();
			} else if (vm.onOutput) {
				vm.onOutput(onBytes);
			}
		} catch {
			return;
		}
	}

	private async acquireVmLock(): Promise<(() => void) | null | 'held'> {
		if (typeof navigator === 'undefined' || !navigator.locks) return null;
		let releaseInner: (() => void) | null = null;
		const granted = new Promise<(() => void) | 'held'>((resolve) => {
			void navigator.locks
				.request(VM_LOCK_NAME, { mode: 'exclusive', ifAvailable: true }, async (lock) => {
					if (!lock) {
						resolve('held');
						return;
					}
					resolve(() => releaseInner?.());
					await new Promise<void>((r) => {
						releaseInner = r;
					});
				})
				.catch(() => resolve('held'));
		});
		return withTimeout('acquiring the VM storage lock', 5000, granted).catch(() => 'held' as const);
	}

	async reprobe(): Promise<void> {
		if (!this.vm || this.disposed) return;
		this.set('checking-rnx');
		const ok = await this.probeRnx();
		await this.probeGuestRnx();
		this.set(ok ? 'ready-with-rnx' : 'ready-no-rnx', this.rnxProbeNote());
	}

	get ready(): boolean {
		return isReadyState(this.state);
	}

	get rootfsIsPersisted(): boolean {
		return this.rootfsPersisted;
	}

	get rnxAvailable(): boolean {
		return this.rnxAssetFound;
	}

	async boot(files: Record<string, string>, settings: VmSettings): Promise<void> {
		if (this.booting || this.disposed) return;
		this.booting = true;
		this.settings = settings;
		try {
			const lock = await this.acquireVmLock();
			if (lock === 'held') {
				this.error = VM_HELD_MESSAGE;
				this.set('error', this.error);
				return;
			}
			this.releaseLock = lock;
			await this.bootInner(files, settings, false);
		} catch (e) {
			if (!this.disposed) {
				this.error = this.describeError(e);
				this.set('error', this.error);
			}
		} finally {
			this.booting = false;
			this.stopStageTicker?.();
			if (!this.ready && this.releaseLock) {
				this.releaseLock();
				this.releaseLock = null;
			}
		}
	}

	private describeError(e: unknown): string {
		if (e instanceof StorageHeldError) return VM_HELD_MESSAGE;
		const name = (e as { name?: string })?.name ?? '';
		const msg = e instanceof Error ? e.message : String(e);
		let base = msg;
		if (name === 'QuotaExceededError' || /quota/i.test(msg)) {
			base = `Browser storage is full (quota exceeded). Free space or reset VM storage in VM settings, then retry. (${msg})`;
		}
		if (e instanceof MountProbeError) {
			const tail = this.guestConsoleTail();
			if (tail) base = `${msg}\nGuest console (last lines):\n${tail}`;
		}
		return base;
	}

	private async bootInner(files: Record<string, string>, settings: VmSettings, healed: boolean): Promise<void> {
		this.set('probing-support');
		const mod = (await withTimeout(
			'loading the kernel module',
			30_000,
			import('unkernel/web')
		)) as unknown as UnkernelMod;
		const recordLog = (m: unknown): void => {
			console.warn(String(m));
		};
		const report = (await withTimeout(
			'checking browser support',
			10_000,
			(mod.checkSupport as () => Promise<{ ok: boolean; problems: string[] }>)()
		)) as { ok: boolean; problems: string[] };
		if (!report.ok) {
			this.error = report.problems.join(' ') || 'Browser support check failed.';
			this.set('unsupported', this.error);
			return;
		}
		const distroUrl = settings.os === 'debian' ? DEBIAN_URL : DISTRO_URL;
		const distroSha = settings.os === 'debian' ? DEBIAN_SHA256 : DISTRO_SHA256;
		const distroSize = settings.os === 'debian' ? DEBIAN_SIZE : DISTRO_SIZE;
		await this.probeAndHeal(mod, settings, distroSize, healed);
		this.set('downloading-distro');
		let disk: { size: number; stats?: { bytes: number } };
		try {
			const cow = await withTimeout(
				'downloading the system image',
				120_000,
				(mod.openHttpDisk as (url: string, opts: Record<string, unknown>) => Promise<unknown>)(
					distroUrl,
					{ name: `rasmalai-pg-rootfs-${settings.os}`, persist: true, log: recordLog }
				)
			);
			const DistroDisk = mod.DistroDisk as {
				open: (inner: unknown, opts: Record<string, unknown>) => Promise<unknown>;
			};
			disk = (await withTimeout(
				'opening the system image',
				60_000,
				DistroDisk.open(cow, { sha256: distroSha })
			)) as { size: number; stats?: { bytes: number } };
			this.rootfsPersisted = true;
		} catch (e) {
			if (e instanceof Error && e.message.startsWith('Timed out')) throw e;
			disk = (await withTimeout(
				'downloading the system image',
				120_000,
				(mod.openDistroDisk as (url: string, opts: Record<string, unknown>) => Promise<unknown>)(
					distroUrl,
					{ sha256: distroSha }
				)
			)) as { size: number; stats?: { bytes: number } };
			this.rootfsPersisted = false;
		}
		if (disk.size !== distroSize) {
			throw new Error(
				`${settings.os} image size mismatch: got ${disk.size} bytes, pinned ${distroSize}.`
			);
		}
		this.mem = new (mod.MemoryFs as new () => MemFsLike)();
		this.set('mounting-project');
		this.syncNow(files);
		const wispUrl =
			settings.netMode === 'wisp' && settings.wispUrl.trim() ? settings.wispUrl.trim() : '';
		this.netConfigured = Boolean(wispUrl);
		this.set(
			'booting-kernel',
			wispUrl ? '' : 'network not configured. Guest offline'
		);
		const net = wispUrl ? (mod.wispBackend as (u: string) => unknown)(wispUrl) : undefined;
		const stopTicker = this.startElapsedTicker();
		const poll = setInterval(() => {
			if (this.disposed || this.state !== 'booting-kernel') return;
			const stats =
				disk.stats ??
				(
					disk as unknown as {
						inner?: { base?: { stats?: { bytes: number } } };
					}
				).inner?.base?.stats;
			if (stats && distroSize > 0 && this.detail === '') {
				const pct = Math.min(100, Math.round((stats.bytes / distroSize) * 100));
				this.detail = `${pct}%`;
				this.onChange(this.state, this.detail);
			}
		}, 250);
		let vm: VmLike;
		try {
			const createP = (mod.createKernel as (o: Record<string, unknown>) => Promise<VmLike>)({
				kernel: kernelUrl,
				distro: disk,
				net,
				shm: true,
				mounts: { '/work': { fs: this.mem, timeout: 20_000 } },
				memoryMiB: settings.ramMiB,
				cpus: settings.cpus,
				...(settings.diskMiB > 0
					? {
							disks: [
								{
									kind: 'data',
									template: 'bundled',
									size: settings.diskMiB * 1024 * 1024,
									name: 'rasmalai-pg-data'
								}
							]
						}
					: {}),
				log: recordLog,
				onProgress: (p: { stage?: string }) => {
					if (p?.stage && this.state === 'booting-kernel') this.detail = String(p.stage);
				}
			});
			void (async () => {
				try {
					const late = await createP;
					await new Promise((r) => setTimeout(r, 0));
					if (this.disposed || this.vm !== late) {
						await withTimeout('stopping a late kernel', 5000, late.stop()).catch(() => undefined);
					}
				} catch {
					return;
				}
			})();
			try {
				vm = await withTimeout('booting the kernel', 60_000, createP);
			} finally {
				clearInterval(poll);
			}
		} finally {
			clearInterval(poll);
		}
		this.vm = vm;
		this.startConsoleTail(vm);
		const mountError = await this.probeMount();
		stopTicker();
		if (mountError) {
			if (!healed) {
				this.notice(
					'Guest did not answer on the project mount (kwtty). The saved VM disks were reset and the VM is rebooting fresh. Files in /data were lost; project files are untouched.'
				);
				await this.stopVmBounded();
				await withTimeout(
					'resetting the system disk',
					30_000,
					mod.resetHttpDisk(`rasmalai-pg-rootfs-${settings.os}`)
				);
				if (settings.diskMiB > 0) {
					await withTimeout(
						'resetting the data disk',
						30_000,
						mod.resetDataDisk({ name: 'rasmalai-pg-data' })
					);
				}
				await this.bootInner(files, settings, true);
				return;
			}
			throw mountError;
		}
		this.set('checking-rnx');
		const ok = await this.probeRnx();
		await this.probeGuestRnx();
		const note = this.storageNotices.length ? ` VM disk notice: ${this.storageNotices.join(' ')}` : '';
		this.set(
			ok ? 'ready-with-rnx' : 'ready-no-rnx',
			`${this.rnxProbeNote()} Network: ${this.netConfigured ? 'configured (wisp)' : 'not configured. Guest offline (configure in VM settings)'} Rootfs: ${this.rootfsPersisted ? 'persistent' : 'ephemeral'}.${note}`
		);
	}

	private async probeAndHeal(
		mod: UnkernelMod,
		settings: VmSettings,
		distroSize: number,
		healed: boolean
	): Promise<void> {
		if (healed) return;
		this.set('downloading-distro', 'checking VM storage…');
		const rootfsDb = rootfsOverlayDb(settings.os);
		const rootfsProbe = await probeDisk(rootfsDb);
		const rootfs = assessRootfsOverlay(rootfsProbe, distroSize);
		if (rootfs.reset) {
			await withTimeout(
				'resetting the corrupted system disk',
				30_000,
				mod.resetHttpDisk(`rasmalai-pg-rootfs-${settings.os}`)
			);
			this.notice(
				`VM system disk was corrupted (${rootfs.reasons.join('; ')}) and reset. Project files are untouched.`
			);
		}
		if (settings.diskMiB > 0) {
			const dataProbe = await probeDisk('kwdisk:rasmalai-pg-data-v1');
			const data = assessDataDisk(dataProbe);
			if (data.reset) {
				await withTimeout(
					'resetting the corrupted data disk',
					30_000,
					mod.resetDataDisk({ name: 'rasmalai-pg-data' })
				);
				this.notice(
					`VM data disk was corrupted (${data.reasons.join('; ')}) and reset. Project files are untouched.`
				);
			}
		}
	}

	private startElapsedTicker(): () => void {
		const t0 = Date.now();
		const timer = setInterval(() => {
			if (this.disposed || this.state !== 'booting-kernel') return;
			const elapsed = Math.round((Date.now() - t0) / 1000);
			const base = this.detail.replace(/ \d+s$/, '');
			this.set('booting-kernel', `${base} ${elapsed}s`);
		}, 1000);
		const stop = (): void => {
			clearInterval(timer);
			if (this.stopStageTicker === stop) this.stopStageTicker = null;
		};
		this.stopStageTicker = stop;
		return stop;
	}

	private async probeMount(): Promise<MountProbeError | null> {
		this.set('booting-kernel', 'mounting project files (kwtty)…');
		try {
			await withTimeout(
				'mounting project files (kwtty)',
				25_000,
				this.execShell('rm -f /home/user/README')
			);
			return null;
		} catch (e) {
			const msg = e instanceof Error ? e.message : String(e);
			if (/kwtty|ETIMEDOUT|Timed out/i.test(msg)) {
				return new MountProbeError(
					`Mounting project files timed out: the guest did not answer on kwtty within 25s. The guest may still be booting, or the saved VM disks may be corrupted. Use Reset VM disks to wipe both disks and boot stock.`
				);
			}
			return null;
		}
	}

	private async stopVmBounded(): Promise<void> {
		const vm = this.vm;
		this.vm = null;
		this.tailStopped = true;
		if (!vm) return;
		try {
			await withTimeout('stopping the kernel', 5000, vm.stop());
		} catch {
			return;
		}
	}

	rnxProbeNote(): string {
		if (this.rnxAvailable) return 'rnx aarch64-musl asset found in latest release.';
		return this.rnxProbeStatus === null
			? 'rnx probe failed (network).'
			: `rnx aarch64-musl asset absent from latest release (GitHub API HTTP ${this.rnxProbeStatus}); expected at ${RNX_MUSL_LATEST_URL}.`;
	}

	async probeRnx(): Promise<boolean> {
		const ctrl = new AbortController();
		const timer = setTimeout(() => ctrl.abort(), 10_000);
		try {
			const res = await fetch('https://api.github.com/repos/rovelstars/rasmalai/releases/latest', {
				headers: { accept: 'application/vnd.github+json' },
				signal: ctrl.signal
			});
			this.rnxProbeStatus = res.status;
			if (!res.ok) {
				this.rnxAssetFound = false;
				this.rnxReleaseTag = '';
				return false;
			}
			const data = (await res.json()) as {
				tag_name?: string;
				assets?: { name: string }[];
			};
			const assetName = RNX_MUSL_LATEST_URL.split('/').pop() ?? '';
			this.rnxAssetFound = (data.assets ?? []).some((a) => a.name === assetName);
			const tag = typeof data.tag_name === 'string' ? data.tag_name.trim() : '';
			this.rnxReleaseTag = /^[A-Za-z0-9._-]+$/.test(tag) ? tag : '';
		} catch {
			this.rnxProbeStatus = null;
			this.rnxAssetFound = false;
			this.rnxReleaseTag = '';
		} finally {
			clearTimeout(timer);
		}
		return this.rnxAvailable;
	}

	private async probeGuestRnx(): Promise<void> {
		if (!this.vm) {
			this.rnxInstalled = false;
			return;
		}
		try {
			const res = await this.execShell(
				`[ -x ${RNX_GUEST_BIN} ] && [ -f /data/rnx/stdlib/prelude/Project.config ] && ${RNX_GUEST_BIN} --version`,
				15000
			);
			const installedTag = versionTagFromRnxVersion(res.stdout);
			this.rnxInstalled =
				res.exitCode === 0 &&
				res.stdout.trim().length > 0 &&
				(!this.rnxReleaseTag || !installedTag || installedTag === this.rnxReleaseTag);
		} catch {
			this.rnxInstalled = false;
		}
	}

	syncedSnapshot(): Record<string, string> {
		return Object.fromEntries(this.synced);
	}

	syncNow(files: Record<string, string>): { writes: number; removes: number } {
		if (!this.mem) return { writes: 0, removes: 0 };
		const plan = planSync(this.synced, files);
		for (const path of plan.removes) {
			this.mem.rm(`/${path}`, { force: true });
			this.synced.delete(path);
		}
		for (const { path, content } of plan.writes) {
			this.mem.writeFile(`/${path}`, content);
			this.synced.set(path, content);
		}
		return { writes: plan.writes.length, removes: plan.removes.length };
	}

	async sync(files: Record<string, string>): Promise<void> {
		const { writes, removes } = this.syncNow(files);
		if (writes > 0 || removes > 0) {
			await new Promise((r) => setTimeout(r, 1100));
		}
	}

	async execShell(cmd: string, timeout = 60000): Promise<ExecResultLike> {
		if (!this.vm) throw new Error('Full OS is not booted.');
		return withTimeout(
			'running a guest command',
			timeout + 5000,
			this.vm.exec('sh', ['-c', cmd], { timeout, user: 'root' })
		);
	}

	async powerOff(): Promise<void> {
		if (!this.vm) return;
		await this.execShell('sync', 10000).catch(() => null);
		await this.execShell('poweroff', 10000).catch(() => null);
	}

	async installRnx(): Promise<boolean> {
		if (!this.vm) return false;
		this.set('installing-rnx');
		try {
			let v = await this.execShell(`${RNX_GUEST_BIN} --version`, 15000).catch(() => null);
			const existingTag = v ? versionTagFromRnxVersion(v.stdout) : '';
			const versionOk = Boolean(v && v.exitCode === 0 && v.stdout.trim().length > 0);
			const stale = Boolean(
				this.rnxReleaseTag && existingTag && existingTag !== this.rnxReleaseTag
			);
			if (!versionOk || stale) {
				const res = await this.execShell(installRnxCommand(), 300000);
				if (res.exitCode !== 0) {
					const output = `${res.stdout}\n${res.stderr}`.trim();
					throw new Error(
						output
							? `rnx download from GitHub failed: ${output.slice(-600)}`
							: `rnx download from GitHub failed (exit ${res.exitCode})`
					);
				}
				v = await this.execShell(`${RNX_GUEST_BIN} --version`, 60000).catch(() => null);
			}
			if (!v || v.exitCode !== 0 || v.stdout.trim().length === 0) {
				const output = v ? `${v.stdout}\n${v.stderr}`.trim() : '';
				throw new Error(
					output
						? `rnx --version failed in guest: ${output.slice(-300)}`
						: 'rnx --version failed in guest'
				);
			}
			const tag = this.rnxReleaseTag || versionTagFromRnxVersion(v.stdout);
			if (!tag) throw new Error('cannot determine the rnx release tag for stdlib download');
			const std = await this.execShell(installRnxStdlibCommand(tag), 300000);
			if (std.exitCode !== 0) {
				const output = `${std.stdout}\n${std.stderr}`.trim();
				throw new Error(
					output
						? `rnx stdlib download from GitHub failed: ${output.slice(-600)}`
						: `rnx stdlib download from GitHub failed (exit ${std.exitCode})`
				);
			}
			await this.execShell('apk add --no-cache build-base', 300000).catch(() => null);
			this.rnxInstalled = true;
			this.error = '';
			const versionLine =
				v.stdout
					.replace(/\x1b\[[0-9;]*m/g, '')
					.trim()
					.split('\n')[0] ?? '';
			this.set('ready-with-rnx', versionLine);
			return true;
		} catch (e) {
			this.error = e instanceof Error ? e.message : String(e);
			this.set('ready-with-rnx', `rnx install failed: ${this.error}`);
			return false;
		}
	}

	async runRnx(files: Record<string, string>, entry: string): Promise<ExecResultLike> {
		if (!this.vm) throw new Error('Full OS is not booted.');
		await this.sync(files);
		if (!this.rnxInstalled) {
			const ok = await this.installRnx();
			if (!ok) throw new Error(this.error || 'rnx is not available in the guest yet.');
		}
		const res = await this.execShell(
			`cd /work && RNX_VENDOR_DIR=/data/rnx/stdlib ${RNX_GUEST_BIN} run ${shellQuote(entry)}`,
			120000
		);
		return { ...res, stderr: stripLocalVendorWarning(res.stderr) };
	}

	snapshotWork(): Record<string, string> {
		const out: Record<string, string> = {};
		if (!this.mem) return out;
		const walk = (dir: string): void => {
			let entries: { name: string; type: string }[];
			try {
				entries = this.mem!.readdir(dir);
			} catch {
				return;
			}
			for (const entry of entries) {
				const path = dir === '/' ? `/${entry.name}` : `${dir}/${entry.name}`;
				if (entry.type === 'dir') walk(path);
				else if (entry.type === 'file') {
					try {
						out[path.replace(/^\//, '')] = this.mem!.readText(path);
					} catch {
						continue;
					}
				}
			}
		};
		walk('/');
		return out;
	}

	onWorkChange(listener: () => void): () => void {
		return this.mem?.onChange(listener) ?? (() => undefined);
	}

	resizePty(id: string, cols: number, rows: number): void {
		try {
			this.ptys.get(id)?.resize(cols, rows);
		} catch {
			return;
		}
	}

	hasPty(id: string): boolean {
		return this.ptys.has(id);
	}

	async startPty(
		id: string,
		onChunk: (text: string) => void,
		onEnd: (code: number) => void,
		size?: { cols: number; rows: number }
	): Promise<void> {
		if (!this.vm || this.ptys.has(id)) return;
		const persistentHome = (this.settings?.diskMiB ?? 0) > 0;
		if (persistentHome && !this.homeReady) {
			await this.execShell('mkdir -p /data/home && chown -R user:user /data/home').catch(() => null);
			this.homeReady = true;
		}
		const pty = await withTimeout(
			'starting the guest shell',
			30_000,
			this.vm.spawn(undefined, undefined, {
				cwd: '/work',
				cols: size?.cols ?? 80,
				rows: size?.rows ?? 24,
				...(persistentHome ? { env: { HOME: '/data/home' } } : {})
			})
		);
		this.ptys.set(id, pty);
		const fireEnd = (code: number) => {
			// closePty removes the pty from the map before closing it, so a late
			// end event from a closed pty must not notify as a guest exit.
			if (this.ptys.get(id) !== pty) return;
			if (this.ptyEndedNotified.has(id)) return;
			this.ptyEndedNotified.add(id);
			onEnd(code);
		};
		const decoder = new TextDecoder();
		void (async () => {
			try {
				const reader = pty.output.getReader();
				for (;;) {
					const { done, value } = await reader.read();
					if (done) break;
					if (value) onChunk(decoder.decode(value, { stream: true }));
				}
			} catch {
				return;
			}
			fireEnd(0);
		})();
		void pty.ended.then(
			(end) => fireEnd(typeof end === 'object' && end !== null && 'code' in end ? Number((end as { code: unknown }).code ?? 1) : 0),
			() => fireEnd(1)
		);
	}

	writePty(id: string, data: string): void {
		void this.ptys.get(id)?.write(data).catch(() => undefined);
	}

	async closePty(id?: string): Promise<void> {
		const ids = id ? [id] : [...this.ptys.keys()];
		for (const pid of ids) {
			const pty = this.ptys.get(pid);
			this.ptys.delete(pid);
			this.ptyEndedNotified.delete(pid);
			if (!pty) continue;
			try {
				await withTimeout('closing the guest shell', 3000, pty.close());
			} catch {
				continue;
			}
		}
	}

	async dispose(): Promise<void> {
		this.disposed = true;
		this.tailStopped = true;
		await this.closePty().catch(() => undefined);
		try {
			if (this.vm) await withTimeout('syncing guest disks', 5000, this.vm.sync());
		} catch {
			// guest already gone
		}
		try {
			if (this.vm) await withTimeout('stopping the kernel', 5000, this.vm.stop());
		} catch {
			// guest already gone
		}
		this.vm = null;
		this.mem = null;
		if (this.releaseLock) {
			this.releaseLock();
			this.releaseLock = null;
		}
		this.set('idle');
	}
}

import { readFile, sortedFileList } from '../vfs';
import type { IdeProject } from '../project-model';

export const DISTRO_GITHUB_URL =
	'https://github.com/pithings/unkernel/releases/download/v0.3.0-261211-8c60aa6/alpine.erofs';
export const DISTRO_URL = '/fullos/alpine.erofs';
export const DISTRO_SHA256 = '562fe5903b78ff621cb06ba89c16a07a62eb951fbbad3a2873975a09541c28bc';
export const DISTRO_SIZE = 4046848;
export const DEBIAN_URL = '/fullos/debian.erofs';
export const DEBIAN_SHA256 = '15c80aff5089bf6cbcd82964bcecafa1bea5086aa526170bcbd4974b947cdf78';
export const DEBIAN_SIZE = 77791232;
export const RNX_MUSL_LATEST_URL =
	'https://github.com/rovelstars/rasmalai/releases/latest/download/rnx-aarch64-linux-musl.tar.gz';
export const RNX_GUEST_BIN = '/data/rnx/bin/rnx';
export const RNX_INSTALLER_URL = 'https://rasmalai.rovelstars.com/install.sh';

export function filesFromProject(p: IdeProject): Record<string, string> {
	const out: Record<string, string> = {};
	for (const path of sortedFileList(p.root)) {
		if (path.endsWith('/')) continue;
		const r = readFile(p.root, path);
		if (r.ok) out[path.replace(/^\//, '')] = r.value.content;
	}
	return out;
}

export interface SyncPlan {
	writes: { path: string; content: string }[];
	removes: string[];
}

export function planSync(prev: ReadonlyMap<string, string>, next: Record<string, string>): SyncPlan {
	const writes: { path: string; content: string }[] = [];
	for (const [path, content] of Object.entries(next)) {
		if (prev.get(path) !== content) writes.push({ path, content });
	}
	const removes: string[] = [];
	for (const path of prev.keys()) {
		if (!(path in next)) removes.push(path);
	}
	return { writes, removes };
}

export interface MergeConflict {
	path: string;
	detail: string;
}

export interface MergeResult {
	merged: Record<string, string>;
	conflicts: MergeConflict[];
}

// Three-way merge of the last synced state (base) with the editor project and
// the guest /work snapshot. A side that changed since base wins over a side
// that did not, so creations, edits, and deletions on either side survive a
// mode switch in any order. When both sides changed the same file, the guest
// version wins for an edit/edit conflict and the edited version wins over a
// deletion; both cases are reported in conflicts so the caller can log them.
export function mergeSnapshots(
	base: Readonly<Record<string, string>>,
	project: Readonly<Record<string, string>>,
	guest: Readonly<Record<string, string>>
): MergeResult {
	const merged: Record<string, string> = {};
	const conflicts: MergeConflict[] = [];
	const paths = new Set<string>([...Object.keys(base), ...Object.keys(project), ...Object.keys(guest)]);
	for (const path of [...paths].sort()) {
		const b = base[path];
		const p = project[path];
		const g = guest[path];
		const projectChanged = p !== b;
		const guestChanged = g !== b;
		if (!projectChanged && !guestChanged) {
			if (b !== undefined) merged[path] = b;
		} else if (projectChanged && !guestChanged) {
			if (p !== undefined) merged[path] = p;
		} else if (!projectChanged && guestChanged) {
			if (g !== undefined) merged[path] = g;
		} else if (p === g) {
			if (p !== undefined) merged[path] = p;
		} else if (p === undefined || g === undefined) {
			merged[path] = (p ?? g) as string;
			conflicts.push({
				path,
				detail: `conflict in /work sync: ${path} was deleted on one side and edited on the other; kept the edited version.`
			});
		} else {
			merged[path] = g;
			conflicts.push({
				path,
				detail: `conflict in /work sync: ${path} changed on both sides; kept the guest version.`
			});
		}
	}
	return { merged, conflicts };
}

export function shellQuote(s: string): string {
	return `'${s.replace(/'/g, `'\\''`)}'`;
}

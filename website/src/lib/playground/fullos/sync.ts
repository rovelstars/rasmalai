import { readFile, sortedFileList } from '../vfs';
import type { IdeProject } from '../project-model';
import { RNX_MUSL_LATEST_URL } from './distros';

export {
	DEBIAN_GITHUB_URL,
	DEBIAN_SHA256,
	DEBIAN_SIZE,
	DEBIAN_URL,
	DISTRO_GITHUB_URL,
	DISTRO_SHA256,
	DISTRO_SIZE,
	DISTRO_URL,
	RNX_GUEST_BIN,
	RNX_INSTALLER_URL,
	RNX_MUSL_LATEST_URL
} from './distros';

function downloadLines(file: string, url: string): string[] {
	return [
		`rm -f ${file}`,
		'attempts=0',
		'while [ "$attempts" -lt 3 ]; do',
		'\tif command -v curl >/dev/null 2>&1; then',
		`\t\tif curl -fsSL -o ${file} ${url}; then break; fi`,
		'\telse',
		`\t\tif wget -q -O ${file} ${url}; then break; fi`,
		'\tfi',
		'\tattempts=$((attempts + 1))',
		'\tif [ "$attempts" -lt 3 ]; then sleep 1; fi',
		'done',
		`[ -s ${file} ] || exit 1`
	];
}

export function installRnxCommand(): string {
	const archive = RNX_MUSL_LATEST_URL.split('/').pop() || 'rnx-aarch64-linux-musl.tar.gz';
	const root = archive.replace(/\.tar\.gz$/, '');
	const url = shellQuote(RNX_MUSL_LATEST_URL);
	const file = shellQuote(archive);
	return [
		'set -eu',
		'rm -rf /tmp/rnx-install',
		'mkdir -p /tmp/rnx-install /data/rnx/bin /data/rnx/lib',
		'cd /tmp/rnx-install',
		...downloadLines(file, url),
		`tar -xzf ${file}`,
		`cp -r ${shellQuote(root)}/bin/. /data/rnx/bin/`,
		`if [ -d ${shellQuote(root)}/lib ]; then cp -r ${shellQuote(root)}/lib/. /data/rnx/lib/; fi`,
		'chmod +x /data/rnx/bin/rnx',
		'rm -rf /tmp/rnx-install'
	].join('\n');
}

export function rnxStdlibArchiveUrl(tag: string): string {
	return `https://github.com/rovelstars/rasmalai/archive/refs/tags/${encodeURIComponent(tag)}.tar.gz`;
}

export function installRnxStdlibCommand(tag: string): string {
	const url = shellQuote(rnxStdlibArchiveUrl(tag));
	return [
		'set -eu',
		'rm -rf /tmp/rnx-stdlib /tmp/rnx-src',
		'mkdir -p /tmp/rnx-stdlib /tmp/rnx-src',
		'cd /tmp/rnx-stdlib',
		...downloadLines('src.tar.gz', url),
		'tar -xzf src.tar.gz -C /tmp/rnx-src',
		'rm -rf /data/rnx/stdlib',
		'mkdir -p /data/rnx/stdlib',
		'cp -r /tmp/rnx-src/*/compiler/stdlib/src/. /data/rnx/stdlib/',
		'rm -rf /tmp/rnx-stdlib /tmp/rnx-src'
	].join('\n');
}

export function versionTagFromRnxVersion(output: string): string {
	const clean = output.replace(/\x1b\[[0-9;]*m/g, '');
	const match = clean.match(/\brnx\s+(\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?)/);
	return match ? `v${match[1]}` : '';
}

export function stripLocalVendorWarning(text: string): string {
	return text
		.split('\n')
		.filter((line) => !line.replace(/\x1b\[[0-9;]*m/g, '').includes('using local packages from'))
		.join('\n')
		.trim();
}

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

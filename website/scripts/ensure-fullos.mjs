import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const outDir = join(root, 'static', 'fullos');

const PINNED_VERSION = 'v0.3.0-261211-8c60aa6';
const DISTROS = [
	{
		file: 'alpine.erofs',
		size: 4046848,
		sha256: '562fe5903b78ff621cb06ba89c16a07a62eb951fbbad3a2873975a09541c28bc'
	},
	{
		file: 'debian.erofs',
		size: 77791232,
		sha256: '15c80aff5089bf6cbcd82964bcecafa1bea5086aa526170bcbd4974b947cdf78'
	}
];

function digest(bytes) {
	return createHash('sha256').update(bytes).digest('hex');
}

for (const distro of DISTROS) {
	const outPath = join(outDir, distro.file);
	if (existsSync(outPath)) {
		const existing = readFileSync(outPath);
		if (existing.length === distro.size && digest(existing) === distro.sha256) {
			console.log(`fullos distro ${distro.file}: cached and verified`);
			continue;
		}
		rmSync(outPath, { force: true });
	}
	const url = `https://github.com/pithings/unkernel/releases/download/${PINNED_VERSION}/${distro.file}`;
	console.log(`fullos distro: downloading ${url}`);
	const res = await fetch(url);
	if (!res.ok) {
		throw new Error(`fullos distro download failed: HTTP ${res.status} for ${url}`);
	}
	const bytes = Buffer.from(await res.arrayBuffer());
	if (bytes.length !== distro.size) {
		throw new Error(`fullos distro ${distro.file} size mismatch: got ${bytes.length}, pinned ${distro.size}`);
	}
	if (digest(bytes) !== distro.sha256) {
		throw new Error(`fullos distro ${distro.file} SHA-256 mismatch against pin`);
	}
	mkdirSync(outDir, { recursive: true });
	const tmpPath = `${outPath}.tmp`;
	writeFileSync(tmpPath, bytes);
	renameSync(tmpPath, outPath);
	console.log(`fullos distro: mirrored ${bytes.length} bytes to static/fullos/${distro.file}`);
}

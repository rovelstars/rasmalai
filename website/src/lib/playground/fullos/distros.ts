const PINNED_VERSION = 'v0.3.0-261211-8c60aa6';
const RELEASE_BASE = `https://github.com/pithings/unkernel/releases/download/${PINNED_VERSION}`;

export const DISTRO_GITHUB_URL = `${RELEASE_BASE}/alpine.erofs`;
export const DISTRO_URL = '/fullos/alpine.erofs';
export const DISTRO_SHA256 = '562fe5903b78ff621cb06ba89c16a07a62eb951fbbad3a2873975a09541c28bc';
export const DISTRO_SIZE = 4046848;

export const DEBIAN_GITHUB_URL = `${RELEASE_BASE}/debian.erofs`;
export const DEBIAN_URL = '/fullos/debian.erofs';
export const DEBIAN_SHA256 = '15c80aff5089bf6cbcd82964bcecafa1bea5086aa526170bcbd4974b947cdf78';
export const DEBIAN_SIZE = 77791232;

export const RNX_MUSL_LATEST_URL =
	'https://github.com/rovelstars/rasmalai/releases/latest/download/rnx-aarch64-linux-musl.tar.gz';
export const RNX_GUEST_BIN = '/data/rnx/bin/rnx';
export const RNX_INSTALLER_URL = 'https://rasmalai.rovelstars.com/install.sh';

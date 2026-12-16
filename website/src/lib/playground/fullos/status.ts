export type BootState =
	| 'idle'
	| 'probing-support'
	| 'downloading-distro'
	| 'mounting-project'
	| 'booting-kernel'
	| 'checking-rnx'
	| 'installing-rnx'
	| 'ready-no-rnx'
	| 'ready-with-rnx'
	| 'unsupported'
	| 'error';

export function isReadyState(s: BootState): boolean {
	return s === 'ready-no-rnx' || s === 'ready-with-rnx';
}

export function isBootFailureState(s: BootState): boolean {
	return s === 'unsupported' || s === 'error';
}

export function bootStatusLine(state: BootState, detail: string): string {
	switch (state) {
		case 'probing-support':
			return 'Checking browser support…';
		case 'downloading-distro':
			return detail ? `Downloading Alpine system… ${detail}` : 'Downloading Alpine system…';
		case 'mounting-project':
			return 'Mounting your project…';
		case 'booting-kernel':
			return detail ? `Booting kernel… ${detail}` : 'Booting kernel…';
		case 'checking-rnx':
			return 'Checking for rnx in guest…';
		case 'installing-rnx':
			return 'Installing rnx in guest…';
		case 'ready-no-rnx':
			return 'Full OS ready (rnx not published for guest yet)';
		case 'ready-with-rnx':
			return 'Full OS ready';
		case 'unsupported':
			return 'This browser cannot run Full OS';
		case 'error':
			return 'Full OS could not start';
		default:
			return '';
	}
}

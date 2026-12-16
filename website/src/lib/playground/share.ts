export function encodeSnippet(code: string): string {
	const bytes = new TextEncoder().encode(code);
	let bin = '';
	for (const b of bytes) bin += String.fromCharCode(b);
	return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

const DECL_PREFIX = '(?:(?:pub|private|static|async|unsafe|test|comptime)\\s+)*';
const TOP_LEVEL = new RegExp(
	`^(?:import|export|use|bench)\\b|^${DECL_PREFIX}(?:fn|class|struct|record|enum|trait|interface|impl|extension|const|type)\\b|^#\\[|^///|^//!|^/\\*\\*`
);

function braceDelta(line: string): number {
	let delta = 0;
	for (const ch of line) {
		if (ch === '{') delta++;
		else if (ch === '}') delta--;
	}
	return delta;
}

export function runnableSnippet(code: string): string {
	if (/\bfn\s+Main\s*\(/.test(code)) return code;
	const head: string[] = [];
	const body: string[] = [];
	let depth = 0;
	let inBlockComment = false;
	for (const line of code.split('\n')) {
		const trimmed = line.trim();
		if (inBlockComment) {
			head.push(line);
			if (trimmed.includes('*/')) inBlockComment = false;
			continue;
		}
		if (depth === 0 && trimmed.startsWith('/*')) {
			head.push(line);
			inBlockComment = !trimmed.includes('*/');
			continue;
		}
		if (depth > 0 || TOP_LEVEL.test(trimmed)) {
			head.push(line);
			depth += braceDelta(line);
		} else {
			body.push(line);
		}
	}
	const statements = body.join('\n').trimEnd();
	const asyncMain = /\bawait\b/.test(code);
	const mainHead = asyncMain ? 'async fn Main(): Int {' : 'fn Main(): Int {';
	if (!statements) return `${code.trimEnd()}\n${asyncMain ? 'async fn' : 'fn'} Main(): Int { return 0; }`;
	const prefix = head.length > 0 ? `${head.join('\n').trimEnd()}\n\n` : '';
	return `${prefix}${mainHead}\n${statements}\n    return 0;\n}`;
}

export function decodeSnippet(hash: string): string | null {
	try {
		let s = hash.replace(/^#/, '').replace(/-/g, '+').replace(/_/g, '/');
		while (s.length % 4 !== 0) s += '=';
		const bin = atob(s);
		const bytes = new Uint8Array(bin.length);
		for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
		return new TextDecoder().decode(bytes);
	} catch {
		return null;
	}
}

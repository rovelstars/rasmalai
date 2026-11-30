export function encodeSnippet(code: string): string {
	const bytes = new TextEncoder().encode(code);
	let bin = '';
	for (const b of bytes) bin += String.fromCharCode(b);
	return btoa(bin).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

const TOP_LEVEL = /^(import|export|use|fn|class|struct|enum|trait|impl|const|type)\b/;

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
	for (const line of code.split('\n')) {
		if (depth > 0 || TOP_LEVEL.test(line.trim())) {
			head.push(line);
			depth += braceDelta(line);
		} else {
			body.push(line);
		}
	}
	const statements = body.join('\n').trimEnd();
	if (!statements) return `${code.trimEnd()}\nfn Main(): Int { return 0; }`;
	const prefix = head.length > 0 ? `${head.join('\n').trimEnd()}\n\n` : '';
	return `${prefix}fn Main(): Int {\n${statements}\n    return 0;\n}`;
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

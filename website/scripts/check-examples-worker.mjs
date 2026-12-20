import { existsSync, readFileSync } from 'node:fs';
import { parentPort, workerData } from 'node:worker_threads';
import { pathToFileURL } from 'node:url';

const { wasmJsPath, wasmPath, vendorDir, jobs, sharedBuffer } = workerData;
const engine = await import(pathToFileURL(wasmJsPath).href);
engine.initSync({ module: readFileSync(wasmPath) });

function stdSourceFor(name) {
	const parts = name.split('/');
	const top = parts[0];
	const candidates = [`${vendorDir}/${top}/lib.rnx`];
	if (parts.length > 1) {
		const sub = parts.slice(1).join('/');
		candidates.unshift(
			`${vendorDir}/${top}/src/${sub}.rnx`,
			`${vendorDir}/${top}/src/${sub}/lib.rnx`,
			`${vendorDir}/${top}/${sub}.rnx`,
			`${vendorDir}/${top}/${sub}/lib.rnx`
		);
	}
	for (const candidate of candidates) {
		if (existsSync(candidate)) return readFileSync(candidate, 'utf8');
	}
	return null;
}

function provideStd(source) {
	for (let guard = 0; guard < 100; guard += 1) {
		const raw = engine.std_missing(source);
		let parsed;
		try {
			parsed = JSON.parse(raw);
		} catch {
			return raw;
		}
		if (!parsed.missing || parsed.missing.length === 0) return null;
		for (const name of parsed.missing) {
			const std = stdSourceFor(name);
			if (std === null) return `no local source for @std/${name}`;
			const result = JSON.parse(engine.std_provide(name, std));
			if (result.ok === false) return result.error ?? `cannot provide @std/${name}`;
		}
	}
	return 'standard library dependency loop';
}

function check(job) {
	const provided = provideStd(job.source);
	if (provided) return { ok: false, output: provided };
	const output = engine.check_project(JSON.stringify({ 'main.rnx': job.source }), 'main.rnx');
	if (job.marker.kind === 'expect-error') {
		const pattern = new RegExp(`error\\[${job.marker.code}\\]`);
		return { ok: pattern.test(output), output };
	}
	if (job.marker.kind === 'expect-warning') {
		const pattern = new RegExp(`warning\\[${job.marker.code}\\]`);
		return { ok: pattern.test(output) && !/error\[E\d+\]/.test(output), output };
	}
	return { ok: !/error\[E\d+\]/.test(output), output };
}

const counter = new Int32Array(sharedBuffer);
for (;;) {
	const index = Atomics.add(counter, 0, 1);
	if (index >= jobs.length) break;
	try {
		const result = check(jobs[index]);
		parentPort.postMessage({ index, ok: result.ok, output: result.output });
	} catch (error) {
		parentPort.postMessage({ index, ok: false, output: String(error) });
	}
}

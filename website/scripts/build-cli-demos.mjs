import { execFileSync, execSync } from 'node:child_process';
import { existsSync, mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const compilerDir = join(root, '..', 'compiler');
const dataFile = join(root, 'static', 'data', 'cli-demos.json');

const RELEASE_TARGETS = {
	'linux-x64': 'x86_64-linux',
	'linux-arm64': 'aarch64-linux',
	'darwin-arm64': 'aarch64-macos'
};

function releaseBin() {
	const target = RELEASE_TARGETS[`${process.platform}-${process.arch}`];
	if (!target) return null;
	const dir = join(tmpdir(), `rnx-release-${target}`);
	const bin = join(dir, `rnx-${target}`, 'bin', 'rnx');
	if (existsSync(bin)) return bin;
	const tgz = join(dir, 'rnx.tar.gz');
	mkdirSync(dir, { recursive: true });
	execFileSync(
		'curl',
		['-fsSL', '--retry', '3', '-o', tgz, `https://github.com/rovelstars/rasmalai/releases/latest/download/rnx-${target}.tar.gz`],
		{ stdio: 'pipe' }
	);
	execFileSync('tar', ['-xzf', tgz, '-C', dir], { stdio: 'pipe' });
	return existsSync(bin) ? bin : null;
}

function rnxBin() {
	// Dev fast path: a warm local build wins. Otherwise use the latest
	// public release instead of a cold cargo build (demos depict CLI
	// output, which does not need HEAD), falling back to cargo offline.
	const candidates = [
		join(compilerDir, '..', 'target', 'debug', 'rnx'),
		join(compilerDir, 'target', 'debug', 'rnx')
	];
	const hit = candidates.find((p) => existsSync(p));
	if (hit) return hit;
	try {
		const rel = releaseBin();
		if (rel) return rel;
	} catch {
		// fall through to the cargo build
	}
	try {
		execFileSync('cargo', ['build', '-q', '-p', 'cli'], { cwd: compilerDir, stdio: 'pipe' });
	} catch {
		throw new Error('cargo build failed');
	}
	const built = candidates.find((p) => existsSync(p));
	if (!built) throw new Error('rnx binary not found in workspace or compiler target dir');
	return built;
}

function makeFixture(withError) {
	const dir = mkdtempSync(join(tmpdir(), 'rnx-demo-'));
	mkdirSync(join(dir, 'src'), { recursive: true });
	writeFileSync(
		join(dir, 'Project.config'),
		'export default {\n    project: {\n        name: "demo",\n        version: "0.1.0"\n    }\n}\n'
	);
	writeFileSync(
		join(dir, 'src', 'main.rnx'),
		'fn Main(): Int {\n    println!("demo ok");\n    return 0;\n}\n'
	);
	if (withError) {
		writeFileSync(
			join(dir, 'src', 'bad.rnx'),
			'fn broken(): Int {\n    return nosuchvar;\n}\n'
		);
	} else {
		mkdirSync(join(dir, 'tests'), { recursive: true });
		writeFileSync(
			join(dir, 'tests', 'demo.rnx'),
			'test fn adds_up() {\n    assert(1 + 1 == 2, "math");\n}\ntest fn shadows() {\n    let x = 1;\n    let x = x + 1;\n    assert(x == 2, "shadow");\n}\n'
		);
	}
	return dir;
}

function makeLintFixture() {
	const dir = makeFixture(false);
	writeFileSync(
		join(dir, 'tests', 'demo.rnx'),
		'test fn lint_demo() {\n    let x = 1;\n    let y = 2;\n    assert(y == 2, "y");\n}\n'
	);
	return dir;
}

function capture(bin, dir, args) {
	const cmd = [bin, ...args].map((a) => `'${a.replace(/'/g, "'\\''")}'`).join(' ');
	const env = {
		...process.env,
		COLORTERM: 'truecolor',
		TERM: 'xterm-256color'
	};
	delete env.NO_COLOR;
	try {
		const out = execSync(`script -q -e -c ${JSON.stringify(cmd)} /dev/null`, {
			cwd: dir,
			env,
			maxBuffer: 1024 * 1024
		});
		return out.toString();
	} catch (e) {
		return ((e.stdout ?? Buffer.alloc(0)).toString() || (e.message ?? '')).toString();
	}
}

function stripCarriage(s) {
	return s.replace(/\r\n/g, '\n').replace(/\r/g, '\n');
}

try {
	const bin = rnxBin();
	const errDir = makeFixture(true);
	const okDir = makeFixture(false);
	const lintDir = makeLintFixture();
	try {
		const lintBefore = stripCarriage(capture(bin, lintDir, ['lint', 'tests/demo.rnx']));
		const lintFix = stripCarriage(capture(bin, lintDir, ['lint', '--fix', 'tests/demo.rnx']));
		const demos = {
			check: stripCarriage(capture(bin, errDir, ['check', 'src/bad.rnx'])),
			test: stripCarriage(capture(bin, okDir, ['test'])),
			lint: lintBefore,
			lintFix
		};
		mkdirSync(dirname(dataFile), { recursive: true });
		writeFileSync(dataFile, JSON.stringify(demos, null, 2) + '\n');
		console.log('demos: cli-demos.json regenerated');
	} finally {
		rmSync(errDir, { recursive: true, force: true });
		rmSync(okDir, { recursive: true, force: true });
		rmSync(lintDir, { recursive: true, force: true });
	}
} catch (e) {
	console.log(`demos: skipped (${e instanceof Error ? e.message : e})`);
}

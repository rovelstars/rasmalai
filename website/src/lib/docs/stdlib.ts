import type { DocModule } from '$lib/docs/api';
import { dev } from '$app/environment';
import { fetchDataFile } from '$lib/docs/data-url';

// api.json is generated at build time (prebuild) into static/data and
// served same-origin. This export is the legacy unversioned fallback;
// resolution prefers the deploy-versioned copy via /data/version.json
// (see data-url.ts), so no build carries a snapshot from the repo.
// Point a deploy somewhere else by editing the fallback here.
export const apiUrl = '/data/api.json';

interface ApiSnapshot {
	modules: DocModule[];
}

let cached: ApiSnapshot | null = null;
let inflight: Promise<ApiSnapshot | null> | null = null;

export function ensureApi(fetchFn: typeof fetch = fetch): Promise<ApiSnapshot | null> {
	if (cached) return Promise.resolve(cached);
	inflight ??= (async () => {
		try {
			if (dev) {
				try {
					const local = await fetchFn('/api/std-local');
					if (local.ok) {
						const data = (await local.json()) as ApiSnapshot;
						if (data && Array.isArray(data.modules)) {
							cached = data;
							return cached;
						}
					}
					console.warn(`rnx docs: local snapshot unusable (${local.status}), falling back to static api.json`);
				} catch {
					console.warn('rnx docs: /api/std-local unreachable, falling back to static api.json');
					/* fall through to the static files */
				}
			}
			const res = await fetchDataFile(fetchFn, 'api.json');
			if (!res) return null;
			const data = (await res.json()) as ApiSnapshot;
			if (!data || !Array.isArray(data.modules)) return null;
			cached = data;
			return cached;
		} catch {
			return null;
		} finally {
			inflight = null;
		}
	})();
	return inflight;
}

export function hasApi(): boolean {
	return cached !== null;
}

export const STD_LICENSE = 'MIT';

export interface StdModuleMeta {
	name: string;
	tagline: string;
	primaryExport: string;
	whenToUse: string;
	capabilities: string[];
	quickstart?: string;
}

const QUICKSTART_BYTES = `import { ByteBuffer } from "@std/bytes";


let buf = ByteBuffer.allocate(16);
buf.writeInt32BE(0, 0x01020304);
println!(buf.readInt32BE(0));
println!(buf.writeString(4, "Rasmalai"));
println!(buf.readString(4, 8));
`;

const QUICKSTART_OS = `import { OS } from "@std/os";


println!(OS.platform(), OS.arch());
println!(OS.cpuCount());
println!(OS.tmpdir());
`;

const QUICKSTART_PROCESS = `import { Process } from "@std/process";


let out = Process.run("echo", ["hello"]);
println!(out.exitCode);
println!(out.stdoutText().contains("hello"));
`;

const QUICKSTART_TESTING = `import { blackBox } from "@std/testing";


let x = blackBox(40 + 2);
println!(x);
`;

const QUICKSTART_WEB = `import { URL, Headers, statusCode, HttpStatus } from "@std/web";


let u = new URL("https://example.com:8080/a/b?x=1#frag");
println!(u.href());
println!(u.hostname(), u.port(), u.pathname());
let h = new Headers();
h.set("Content-Type", "text/plain");
println!(h.get("content-type") ?? "missing");
println!(statusCode(HttpStatus.NotFound));
`;

const QUICKSTART_JSON = `import { JSON } from "@std/json";


println!(JSON.stringify(JSON.parse("12345")));
println!(JSON.stringify(JSON.parse("\\\"hello world\\\"")));
let obj = JSON.parseObject("\\{\\\"count\\\": 41}");
println!(obj.get("count"));
`;

const QUICKSTART_CONFIG = `import { Config } from "@std/config";


let doc = Config.parse("export default \\{ name: \\"demo\\", port: 8080 }");
println!(doc.text("name"), doc.number("port"));
println!(Config.stringify(doc));
`;

const QUICKSTART_NET = `import { TcpListener } from "@std/net";


let listener = TcpListener.bind("127.0.0.1", 0);
println!(listener.port() > 0);
listener.close();
`;

const QUICKSTART_PRELUDE = `println!("no import needed");
let found = [1, 2, 3].find((n: Int): Bool => n > 1);
println!(found ?? -1);
assert("abc".contains("b"), "prelude");
`;

const QUICKSTART_ASYNC = `import { Promise } from "@std/async";


println!(Promise.resolve(41).wait().unwrapOr(0));
`;

const QUICKSTART_FS = `import fs, { Path } from "@std/fs";


let path = Path.join("demo", "hello.txt");
fs.mkdirAll("demo");
fs.writeText(path, "hello", .Overwrite);
println!(fs.readText(path).unwrapOr("missing"));
`;

const QUICKSTART_SYNC = `import { AtomicInt } from "@std/sync";


let counter = AtomicInt.byId(7);
counter.set(40);
counter.fetchAdd(2);
println!(counter.get());
`;

const QUICKSTART_UI = `import { Page, Text, TextEngine, Tree, View } from "@std/ui"

fn Main(): Int {
    let tree = new Tree(TextEngine.fixed())
    tree.beginFrame()
    let root = View.mount(tree, <Page title="Today" padding={20} gap={12}>
        <Text>3 open</Text>
        <Text>Write the docs</Text>
    </Page>)
    tree.endFrame()
    tree.layout(root, 320)
    println!(tree.snapshot())
    return 0
}
`;

const QUICKSTART_FREESTANDING = `fn Main(): Int {
    let xs = [40, 2];
    assert(xs[0] + xs[1] == 42, "total");
    return 0;
}
`;

export const STD_MODULES: StdModuleMeta[] = [
	{
		name: 'foundation',
		tagline: 'Foundation types and Array/String extensions, independent of io and log.',
		primaryExport: 'Result',
		whenToUse:
			'Reach for @std/foundation when building a target prelude or a library that must not pull console or logging runtime code. It declares the language catalog and the Array/String extension methods; the stock prelude re-exports it.',
		capabilities: ['Int/Float/Bool/String/Array/Map/Set', 'Result/Iterator/Iterable', 'Array/String extensions'],
		quickstart:
			'import { Result } from "@std/foundation";\n\nlet hit = [1, 2, 3].find((n: Int): Bool => n == 2);\nprintln!(hit ?? -1);\n'
	},
	{
		name: 'prelude',
		tagline: 'Implicit scope: foundation types, root intrinsics, and Array/String extensions.',
		primaryExport: 'Result',
		whenToUse:
			'The prelude is already imported everywhere: every file sees the foundation types, Date, Promise, Map, println!, assert, and the Array/String extension methods with no import. Reference @std/prelude explicitly only to disambiguate a shadowed name.',
		capabilities: ['Foundation re-exports', 'Date and promise re-exports', 'println!/assert/typeOf intrinsics', 'Array/String extensions'],
		quickstart: QUICKSTART_PRELUDE
	},
	{
		name: 'async',
		tagline: 'Promises, settlement handles, and async result records.',
		primaryExport: 'Promise',
		whenToUse:
			'Reach for @std/async when a function returns a value later: an async fn returns a Promise, await settles it, and the combinators in this package run several promises together. The stock prelude re-exports the types, so desktop programs need no import.',
		capabilities: ['Promise', 'PromiseWithResolvers', 'PromiseResult', 'all/allSettled/race combinators'],
		quickstart: QUICKSTART_ASYNC
	},
	{
		name: 'config',
		tagline: 'Parse and write the sandboxed .config document format.',
		primaryExport: 'Config',
		whenToUse:
			'Reach for @std/config when a program reads or writes Project.config-style data: parse with Config.parse or Config.parseWith (declared throws) or Config.tryParse for a Result, navigate the ConfigObject and ConfigList trees, then render canonical text with Config.stringify. The package takes and returns strings, so @std/fs stays a separate choice.',
		capabilities: ['Config.parse/tryParse', 'target.os/arch/env evaluation', 'Canonical stringify', 'No filesystem dependency'],
		quickstart: QUICKSTART_CONFIG
	},
	{
		name: 'bytes',
		tagline: 'Binary allocation, endian-aware reading/writing, byte slicing.',
		primaryExport: 'ByteBuffer',
		whenToUse:
			'Reach for @std/bytes when a program talks to the outside world in binary: wire protocols, file headers, or any format where byte order matters. Text stays in String; everything else goes through a ByteBuffer.',
		capabilities: ['Fixed-size raw buffers', 'Explicit-endian int/float lanes', 'Zero-copy slicing'],
		quickstart: QUICKSTART_BYTES
	},
	{
		name: 'collections',
		tagline: 'Generic Map<K, V>, Set<T>, and collection utilities.',
		primaryExport: 'Map',
		whenToUse:
			'Reach for @std/collections when keys need lookup or members need deduplication. Map preserves insertion order for keys() and values(); Set is built on top of it with the same guarantee.',
		capabilities: ['Insertion-ordered Map', 'Distinct-member Set', 'for..in iteration']
	},
	{
		name: 'crypto',
		tagline: 'SHA-256/384/512 digests, HMAC, HKDF, PBKDF2, hex helpers, and OS entropy over ByteBuffer.',
		primaryExport: 'Hasher',
		whenToUse:
			'Reach for @std/crypto when bytes need a fingerprint or a secret: sha256Hex for file and cache digests, Hasher for streamed input, sign and verify for message authentication, deriveKey and pbkdf2 for derived keys, and randomBytes for OS entropy. Hashing needs no capability; randomBytes needs the random capability from @std/random.',
		capabilities: ['SHA-256/384/512 one-shot and streaming digests', 'HMAC, HKDF, and PBKDF2', 'Hex encode/decode', 'randomBytes via @std/random'],
		quickstart:
			'import { sha256HexText, Hasher, HashAlgorithm } from "@std/crypto";\nimport { ByteBuffer } from "@std/bytes";\n\nprintln!(sha256HexText("abc"));\nlet h = new Hasher(HashAlgorithm.Sha256);\nh.update(ByteBuffer.fromString("abc"));\nprintln!(h.finishHex());\n'
	},
	{
		name: 'env',
		tagline: 'Environment variables, command-line arguments, working directory.',
		primaryExport: 'Env',
		whenToUse:
			'Reach for @std/env when a program reads its configuration from the outside: CLI arguments, environment variables, or the current directory. Process.run covers spawning; Env covers reading.',
		capabilities: ['argv access', 'Environment get/set', 'Working directory']
	},
	{
		name: 'fs',
		tagline: 'Filesystem one-shots, file handles, and path helpers.',
		primaryExport: 'fs',
		whenToUse:
			'Reach for @std/fs when a program persists anything. Bare names are sync and blocking one-shots (readText/writeText/copy/remove) with *Async twins on the process-wide pool; File handles carry a cursor with seek/tell plus advisory locks; Path covers joins and queries; mmap maps files into unsafe memory.',
		capabilities: ['One-shot read/write plus *Async twins', 'File handles with cursor and locks', 'Path helpers', 'Mmap address mapping'],
		quickstart: QUICKSTART_FS
	},
	{
		name: 'math',
		tagline: 'Scalar helpers, Vec2, and numeric utilities.',
		primaryExport: 'Math',
		whenToUse:
			'Reach for @std/math for scalar numerics (sqrt, trig, floor/ceil) and the Vec2 value type for 2D geometry. For 4-lane vector throughput, step up to @std/simd.',
		capabilities: ['IEEE-754 intrinsics', 'Vec2 geometry', 'Float helpers']
	},
	{
		name: 'os',
		tagline: 'System architecture, platform constants, CPU counts, uptime.',
		primaryExport: 'OS',
		whenToUse:
			'Reach for @std/os when a program adapts to where it runs: platform branches, CPU-count-sized pools, temp directories, or uptime telemetry. Pure queries, no handles to close.',
		capabilities: ['Platform/arch queries', 'CPU and uptime', 'Standard directories'],
		quickstart: QUICKSTART_OS
	},
	{
		name: 'process',
		tagline: 'Process lifecycle, child spawning, pipe I/O, signals.',
		primaryExport: 'Process',
		whenToUse:
			'Reach for @std/process to control the host (args, env, cwd, exit) or to run children: Process.run captures a command to completion, while spawn plus ByteBuffer pipes drives interactive children. Always wait() what you spawn.',
		capabilities: ['Host control', 'spawn/run lifecycles', 'ByteBuffer pipes'],
		quickstart: QUICKSTART_PROCESS
	},
	{
		name: 'random',
		tagline: 'Deterministic seeded streams and OS entropy.',
		primaryExport: 'Rng',
		whenToUse:
			'Reach for @std/random in two shapes: Rng.seeded(n) for deterministic streams that replay bit-identically (simulations, tests), CryptoRng for OS entropy when unpredictability matters.',
		capabilities: ['Seeded Rng streams', 'OS-backed CryptoRng', 'Ints, bools, ranges']
	},
	{
		name: 'simd',
		tagline: '128-bit SIMD vector value types with no heap allocation.',
		primaryExport: 'Vec4f',
		whenToUse:
			'Reach for @std/simd when four floats (or ints) move together: graphics, physics, signal processing. Vec4f lives inline with plain operators — no heap, no ARC traffic, no intrinsics headers.',
		capabilities: ['Vec4f/Vec4i lanes', 'Reductions (dot/min/max)', 'Zero-allocation ops']
	},
	{
		name: 'sync',
		tagline: 'Concurrency primitives: AtomicInt, mutexes, barriers, channels.',
		primaryExport: 'AtomicInt',
		whenToUse:
			'Reach for @std/sync whenever threads share anything. Every primitive is constructed byId so separate threads open the same cell — the only legal cross-thread sharing path in the language.',
		capabilities: ['AtomicInt counters', 'Mutex/RwLock guards', 'Channel/Barrier coordination'],
		quickstart: QUICKSTART_SYNC
	},
	{
		name: 'testing',
		tagline: 'Benchmark helpers and optimizer fences.',
		primaryExport: 'blackBox',
		whenToUse:
			'Reach for @std/testing inside benchmarks: blackBox keeps the optimizer from deleting the code being measured. Tests themselves live in test fn blocks and run under rnx test.',
		capabilities: ['blackBox fences', 'Benchmark support'],
		quickstart: QUICKSTART_TESTING
	},
	{
		name: 'time',
		tagline: 'Deterministic virtual clocks and monotonic time.',
		primaryExport: 'Clock',
		whenToUse:
			'Reach for @std/time in two shapes: Clock.mono for real monotonic durations, and Clock.virtual plus tick() for deterministic virtual time that tests can drive step by step.',
		capabilities: ['Monotonic clock', 'VirtualClock control', 'Duration math']
	},
	{
		name: 'web',
		tagline: 'Synchronous web primitives: status codes, headers, URLs, query strings.',
		primaryExport: 'URL',
		whenToUse:
			'Reach for @std/web for pure URL and header work with zero I/O: parsing hrefs, resolving relative references, manipulating query strings, or mapping status codes. fetch() and WebSocket stay out until the network RFC lands.',
		capabilities: ['HttpStatus codes', 'Case-insensitive Headers', 'URL parse/resolve', 'URLSearchParams'],
		quickstart: QUICKSTART_WEB
	},
	{
		name: 'json',
		tagline: 'JSON parsing, stringification, and object mapping.',
		primaryExport: 'JSON',
		whenToUse:
			'Reach for @std/json at every process boundary that speaks JSON: parsing request bodies and config files with JSON.parse, emitting responses with JSON.stringify, or pulling typed maps out with JSON.parseObject and JSON.asMap.',
		capabilities: ['JSON.parse/stringify', 'parseObject to Map', 'asMap/asArray casts'],
		quickstart: QUICKSTART_JSON
	},
	{
		name: 'net',
		tagline: 'Non-blocking TCP, TLS, and DNS over the background reactor.',
		primaryExport: 'TcpStream',
		whenToUse:
			'Reach for @std/net when a program touches the network directly: TcpStream.connect for clients, TcpListener.bind plus accept for servers, TcpListener.bindReusePort when several listeners share one port, TlsStream for encrypted sessions, Dns.lookup for resolution. Every operation parks in the kernel until ready; nothing spins.',
		capabilities: ['TcpStream connect/read/write', 'TcpListener bind/accept', 'TlsStream sessions', 'Dns.lookup'],
		quickstart: QUICKSTART_NET
	},
	{
		name: 'log',
		tagline: 'Leveled logging macros that write to stderr.',
		primaryExport: 'info',
		whenToUse:
			'Reach for @std/log when diagnostics need severities and a runtime threshold. The macros format like @std/io, honor RNX_LOG, and keep stdout for program data. The stock prelude re-exports them.',
		capabilities: ['log/debug/info/warn/error macros', 'RNX_LOG threshold', 'stderr output']
	},
	{
		name: 'io',
		tagline: 'Terminal streams, pretty-printing, line input, and raw mode.',
		primaryExport: 'io',
		whenToUse:
			'Reach for @std/io when a program talks to the terminal: write and writeError for color-aware pretty-printing with newlines, writeRaw for exact bytes, read and readLine for input, width and height for layout, colorProfile for the ColorLevel tier, setRawMode for character-at-a-time input. File I/O stays in @std/fs.',
		capabilities: ['Color-aware pretty-printing', 'stdin/stdout/stderr handles', 'Line input and size queries', 'Raw mode toggling']
	},
	{
		name: 'uefi',
		tagline: 'Prelude and console output for x86_64-unknown-uefi applications.',
		primaryExport: 'println',
		whenToUse:
			'@std/uefi is the prelude for a firmware application built with rnx build --target x86_64-unknown-uefi. It re-exports the foundation catalog and Date, and println! renders its arguments and writes one line to ConOut and to COM1, so a qemu serial capture sees the same text the screen shows.',
		capabilities: ['Foundation and Date re-exports', 'println! call macro', 'ConOut UTF-16 writes', 'COM1 capture fallback']
	},
	{
		name: 'wasi',
		tagline: 'Prelude and console output for wasm32-unknown-wasi modules.',
		primaryExport: 'println',
		whenToUse:
			'@std/wasi is the prelude for a WASI command module built with rnx build --target wasm32-unknown-wasi. println! and eprintln! render their arguments and write through wasi_snapshot_preview1.fd_write on descriptor 1 or 2, so the host captures exactly those bytes.',
		capabilities: ['println! and eprintln! call macros', 'fd_write console output', 'proc_exit status']
	},
	{
		name: 'ui',
		tagline: 'Declarative views in markup syntax, layout, controls, text, and accessibility for native apps.',
		primaryExport: 'Page',
		whenToUse:
			'Reach for @std/ui when an app needs a declarative value tree: write Page, Stack, Card, Text, and Button as markup elements such as <Page title="Today" padding={20}>...</Page>, or call the same constructors directly. Both forms return View values that App.launchView mounts. The package is headless, so the same view runs under the native host and under Driver tests.',
		capabilities: ['Markup elements and View value constructors', 'Layout and focus', 'Controls and text', 'Accessibility projection'],
		quickstart: QUICKSTART_UI
	},
	{
		name: 'app',
		tagline: 'Native window, frame clock, input, renderer, and app runtime for @std/ui views.',
		primaryExport: 'App',
		whenToUse:
			'Reach for @std/app when a @std/ui view needs a window: App.launchView mounts the view, owns the frame clock and renderer, and routes pointer, keyboard, scroll, and accessibility events through the same handlers the headless driver uses. Text shaping uses generated parley wrappers, so measureText, styled text, rich spans, and grapheme helpers no longer call parley_cabi.',
		capabilities: ['App.launchView and show', 'Frame clock and damage', 'Pointer and keyboard input', 'Headless Driver and MCP projection', 'Generated parley text layout']
	},
	{
		name: 'webserver',
		tagline: 'HTTP/1.1 wire parsing, response framing, and a reactor listener over @std/web types.',
		primaryExport: 'Server',
		whenToUse:
			'Reach for @std/webserver when a native program needs to serve HTTP/1.1: HttpRequestParser turns bytes into a core Request, serializeResponse frames a core Response, and Server.listen runs a reactor-task listener with timeouts and keep-alive. ServerOptions.workers runs extra accept loops on their own threads behind SO_REUSEPORT listeners. Routing, middleware, and response helpers stay in third-party packages built on the handler shape fn(Request): Promise<Response>.',
		capabilities: ['HTTP/1.1 request parser', 'Response serializer and chunked encoder', 'Reactor listener and ServerOptions', 'Throws/rejects become 500'],
		quickstart:
			'import { Headers, Request, Response } from "@std/web";\n\nasync fn app(req: Request): Promise<Response> {\n    if req.method == "POST" && req.url.pathname() == "/echo" {\n        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), req.body);\n    }\n    if req.url.pathname() == "/ping" {\n        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");\n    }\n    return new Response(404, "Not Found", new Headers(), "");\n}\n\nlet ping: Response = await app(new Request("GET", "/ping"));\nprintln!(ping.status, ping.text());\n'
	},
	{
		name: 'regex',
		tagline: 'Linear-time regular expressions over compiled patterns.',
		primaryExport: 'Pattern',
		whenToUse:
			'Reach for @std/regex when a program needs pattern matching beyond literal search: Pattern.compile builds one immutable pattern that can be shared, tested, searched, and replaced many times, and a /pattern/flags literal builds the same value inline. The engine guarantees linear time and rejects lookaround and backreferences at compile time.',
		capabilities: ['Pattern.compile and tryCompile', 'Linear-time search and matching', 'Capture groups and replacement'],
		quickstart:
			'import { Pattern } from "@std/regex";\n\nlet p = Pattern.compile("[0-9]+");\nprintln!(p.isMatch("abc123"));\n'
	},
	{
		name: 'alloc',
		tagline: 'Bump allocation arenas with bulk release.',
		primaryExport: 'FrameArena',
		whenToUse:
			'Reach for @std/alloc when a program needs fast short-lived allocations that are released together: FrameArena hands out blocks from preallocated chunks and reset or destroy reclaims them at once, while installGlobalArena swaps the program allocator for one shared arena.',
		capabilities: ['FrameArena bump allocation', 'Bulk reset and destroy', 'Set-once global arena swap'],
		quickstart:
			'import { FrameArena } from "@std/alloc";\n\nfn Main(): Int {\n    let scratch = new FrameArena(4096);\n    let p = scratch.alloc(16, 8);\n    scratch.reset();\n    println!(scratch.alloc(16, 8) == p);\n    return 0;\n}\n'
	},
	{
		name: 'realm',
		tagline: 'Loaded-instance lifecycles: scoped realms, typed emitters, containers, and seam versions.',
		primaryExport: 'Realm',
		whenToUse:
			'Reach for @std/realm when a host loads plugins or drivers as live instances. A Realm scopes registrations and grants to one instance and unwinds them together on unload; Emitter<T> delivers typed events to scoped subscriptions; ContainerWriter and ContainerReader frame project-chosen module bytes; SeamRegistry resolves seam providers by semver range with several versions registered at once; verifySha256 checks a buffer against an expected digest.',
		capabilities: ['Scoped unload steps in reverse order', 'Smooth realm replacement', 'Typed events with scoped subscriptions', 'Project-configured containers and semver seam resolution'],
		quickstart:
			'import { Realm } from "@std/realm";\n\nfn Main(): Int {\n    let realm = Realm.create();\n    realm.onUnload(() => println!("cleaned up"));\n    try {\n        realm.unload();\n    } catch (err) {\n        return 1;\n    }\n    return 0;\n}\n'
	},
	{
		name: 'hardware',
		tagline: 'Interrupts, port I/O, and per-architecture assembly intrinsics for freestanding targets.',
		primaryExport: 'Interrupts',
		whenToUse:
			'Reach for @std/hardware on x86_64-unknown-none when a kernel needs interrupt handlers, port input and output, or system register access. It requires the hardware capability, which hosted targets do not provide.',
		capabilities: ['Interrupt registration and end-of-interrupt', 'x86 port I/O via Ports', 'AArch64 system registers via SysRegs']
	},
	{
		name: 'freestanding',
		tagline: 'Prelude for none targets with no clock, console, or log packages.',
		primaryExport: 'String',
		whenToUse:
			'@std/freestanding is the prelude on x86_64-unknown-none and aarch64-unknown-none. It re-exports the foundation catalog and RnxHost from @std/env, and leaves out the packages that need OS capabilities (clock, console, log) that none targets do not declare.'	,
		capabilities: ['Foundation catalog re-exports', 'RnxHost from @std/env', 'No clock, console, or log packages'],
		quickstart: QUICKSTART_FREESTANDING
	}
];

export function stdMeta(name: string): StdModuleMeta {
	const meta = STD_MODULES.find((m) => m.name === name);
	if (!meta) throw new Error(`unknown @std module: ${name}`);
	return meta;
}

export function stdApiModule(name: string): DocModule | null {
	const mod = cached?.modules.find((m) => m.name === name);
	return mod ?? null;
}

export function stdApiModules(): DocModule[] | null {
	return cached?.modules ?? null;
}

export function importSnippet(name: string): string {
	if (name === 'prelude') return '// @std/prelude is implicit: no import required';
	return `import { ${stdMeta(name).primaryExport} } from "@std/${name}";`;
}

function stripHostExample(text: string): string {
	const trimmed = text.trimStart();
	if (!trimmed.startsWith('host-example')) return text;
	const nl = trimmed.indexOf('\n');
	return nl >= 0 ? trimmed.slice(nl + 1).trimStart() : '';
}

export function firstExample(name: string): string | null {
	const mod = stdApiModule(name);
	if (!mod) return null;
	for (const c of mod.classes) {
		for (const meth of c.methods) {
			const ex = meth.docs.tags.find((t) => t.kind === 'example');
			if (ex) {
				const code = stripHostExample(ex.text);
				if (code) return code;
			}
		}
	}
	for (const f of mod.functions) {
		const ex = f.docs.tags.find((t) => t.kind === 'example');
		if (ex) {
			const code = stripHostExample(ex.text);
			if (code) return code;
		}
	}
	return null;
}

export function quickstartFor(name: string): string {
	return stdMeta(name).quickstart ?? firstExample(name) ?? importSnippet(name);
}

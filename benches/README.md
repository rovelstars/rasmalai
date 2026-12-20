# Rasmalai benchmark suite

One runner lives in this directory:

- `harness/runner.py`: the unified multi-language suite (`compute/`,
  `memory/`) across rnx, C, Rust, Go, Node.js, Java, and Dart, emitting
  `data/benchmarks.json` for the website Pareto chart. Timing flows
  through the C helper (`harness/measure.c` via `measure.sh`), a single
  code path for all languages.

Each workload prints `RESULT <key> <values>` lines; the runner checks every
value on every execution and reports wall time, CPU time and peak RSS.

## One point per (language, mode)

A row in `benchmarks.json` is a single configuration, not a single
language. Languages whose toolchain has a real debug/release switch are measured
twice, so the rnx debug artifact and release artifact can be read against
each other directly on the chart. The rnx debug row is an unoptimized
artifact, not the `rnx dev` hot-reload session:

| language | dev | rel |
| --- | --- | --- |
| rnx | `rnx build --debug` (LLVM AOT: unoptimized object, debug info) | `rnx build` (LLVM `-O3` AOT, static runtime) |
| c | `clang -O0` | `clang -O3 -march=native` |
| rust | `rustc` (unoptimized) | `rustc -C opt-level=3 -C codegen-units=1` |
| dart | `dart compile kernel` (portable Kernel AST; VM JIT paid in the run) | `dart compile exe` (AOT native) |
| go | - | `go build` only: Go always compiles optimized |
| node | - | interpreted, no build step; the timed step is a parse check |
| java | - | `javac`, which has no `-O` flag; HotSpot tiers its own JIT |

The three single-mode languages are not padded with synthetic flags. Each
row records its own `build_ms` (median of 3 cold builds after one untimed
warm-up), so the chart's y axis is per-point: a dev dot sits low and slow,
its release sibling sits high and fast, and that gap is the language's own
dev/rel tradeoff.

The warm-up only primes the OS page cache. Before each timed build the runner
deletes the output artifact and gives rnx a fresh `.rnx-cache` next to the
source and Go a fresh `GOCACHE`. Without that step rnx and Go reported a
cache lookup as a build while C, Rust, Java and Dart recompiled every time.
`--no-rebuild` reuses artifacts already in the workdirs and skips build
timing; it fails if an artifact is missing.

`build_ms` is 0 with `artifact: false` only when a toolchain genuinely has
nothing to time; both the runner and the website benchmark ingest API
reject a zero build time on a row that claims to produce an artifact.

## Unified suite layout

```
benches/
  harness/
    runner.py    # cold builds, interleaved runs, validation, JSON output
    measure.sh   # standalone wall-time + CPU-time + peak-RSS wrapper for one command
  data/
    benchmarks.json  # generated, gitignored: {system, versions, benchmarks[]}
                     # (monthly CI POSTs it to /api/benchmarks, stored in Turso)
  compute/
    fib/ mandelbrot/ nbody/ spectral/ matmul/
  memory/
    binary_trees/ json_stress/
```

Each benchmark directory holds one idiomatic implementation per
language (`main.rnx`, `*.c`, `*.rs`, `*.go`, `*.js`, `*.java`, `*.dart`).
Fixed sizes: fib(35), mandelbrot 400x400 @ 1000 iterations, nbody 5
bodies / 100k steps (Benchmarks-Game units, energy printed, 1e-12
relative tolerance), spectral N=300 x 10 iterations (1e-12 tolerance),
matmul 256x256 integers, binary trees depth 16 in struct-of-arrays
form, json 20000 flat objects (~1.4 MB) x 5 parse+serialize rounds.

`python3 benches/harness/runner.py --dry-run` prints the plan
(toolchain detection, source matrix) without building. Full run:

```
python3 benches/harness/runner.py [--benches fib,matmul] [--langs rnx,c]
                                  [--runs 5] [--out benches/data/benchmarks.json]
```

Configurations take turns on each run index, so a change in machine load
is spread across all of them. Each row reports median wall time, median user
and system CPU time, min and max wall time, and the number of timed runs.
Expected checksums are computed independently from the workload definitions;
every `RESULT` line from every execution is checked against them and against
the first configuration that produced each key. Floats use a 1e-12 tolerance.

Per language: release build + run (`rnx build`, `clang -O3
-march=native`, `rustc -C opt-level=3 -C codegen-units=1`, `go build`,
`node`, `javac` + `java`, `dart compile exe`). All three float benches
(mandelbrot, nbody, spectral) use strict IEEE-754 in every language: the
rnx sources use `Float`, C adds `-ffp-contract=off` so `-march=native`
does not fuse `a*b+c` into FMA, and rustc, Go, HotSpot, V8 and Dart already
evaluate strictly. No implementation gets an implicit FMA or relaxed
reassociation. `build_ms` is benchmark source to runnable artifact
(`rnx build --debug`: unoptimized LLVM object with debug info, `-O0` /
unoptimized compiles, `javac`); Dart's dev step compiles a portable Kernel
AST with `dart compile kernel` and pays VM JIT compilation inside each
timed run, and Node has no compile step at all, so it runs the
`node --check` parse check. Each result row records its own `build` string,
and the chart methodology blurb says which cells are which.
The `rnx` compiler binary prefers `target/release/rnx` when
present (recorded in `rnx_compiler`); the runtime archive rnx links is
built at `-O3` (`compiler/runtime/build.rs`), program body at
LLVM `default<O3>` for the host CPU. Set `RNX_RUNTIME_TARGET_CPU=native`
(or pass `-C target-cpu=` via `RUSTFLAGS`) before building `rnx` to
compile the runtime archive for the host CPU as well; default is
portable generic x86-64. Every result row carries `build` and `run`
descriptors with the exact commands, surfaced on the website tooltip
and methodology list. Languages whose toolchain is missing are skipped
with a reason; Go/Java sources are provided for machines that have them.
Timing uses the compiled `harness/measure` helper (fork/exec plus
`wait4` from a ~16 KB parent, JSON on stdout). The binary is generated
and gitignored: `measure.sh` rebuilds it from `measure.c` with `${CC:-cc}`
when missing or stale, and has no other code path, so the child's
`ru_maxrss` is the benchmark binary itself.

Comparability notes:

- External wall time includes process startup for every language
  (JVM/HotSpot and V8 startup, AOT process init). It matters most for
  the shortest benches (fib); all implementations still do the same
  timed work after startup.
- mandelbrot, nbody and spectral C are built with `-ffp-contract=off`:
  `-march=native` otherwise fuses FMA, changing results versus strict
  IEEE evaluation in every other language. The rnx sources use `Float`
  for the same reason. nbody/spectral checksums use a 1e-12 tolerance,
  tight enough to catch a numeric-contract change rather than hide it.
- spectral `aElem` does integer division in every language (the
  dividend is always even, so exact); the JS spelling says so
  explicitly with `| 0`.
- binary_trees keeps the depth-16 long-lived tree alive through the
  loop in every language (Benchmarks-Game shape); growth policy is
  each language's default (C seeds 1024 and doubles, the rest use
  growable vectors/lists). Java uses unboxed `long[]` tables like the
  integer arrays everywhere else, not boxed `ArrayList<Long>`.
- json_stress compares parser and serializer implementations, not raw
  language speed. The design differs on each row:

  | row | parser and serializer design |
  | --- | --- |
  | rnx | streaming tape with interned strings; one `JSON.stringifyInto` into a reused buffer |
  | c | hand-rolled generic DOM, per-value allocation; fresh compact serializer |
  | rust | hand-rolled generic DOM, owned values; fresh compact serializer |
  | java | hand-rolled generic DOM, per-value allocation; fresh compact serializer |
  | go | `encoding/json` into typed `[]Obj`; fresh `json.Marshal` output |
  | node | V8 `JSON.parse`/`JSON.stringify`; fresh string each round |
  | dart | `dart:convert`; fresh string each round |

  Read the gaps as design differences, not as a pure language comparison.
- All rows read the same ASCII-only fixture with sorted key order
  (`id`, `name-7`, `ok`, `score`, `tags`, `1.5`, `true`), so every
  serializer emits the same compact bytes. Each program prints
  `RESULT out` with the serialized document; the harness compares it
  byte for byte across every execution and against an independently
  generated document, in addition to `doclen` and the byte-sum `checksum`.
- rnx `Array` has no pre-sized allocation API, so nbody/spectral/matmul
  build working arrays with `push` (growth cost inside the timed
  region) where C uses BSS and Rust/Go/Java/Dart pre-size. Same
  element counts and flops.
- rnx strings interpolate `{expr}`: brace literals must be escaped as
  `\{`. `charCodeAt` in a hot loop is quadratic; fold checksums through
  a reused `ByteBuffer` window (`readInt64LE` lanes plus a `readUInt8`
  tail) instead.
- CPU-target asymmetry, documented not hidden: C builds with
  `-march=native` and the rnx program body with host CPU + features,
  while Rust (`rustc` without `-C target-cpu=native`) and Go
  (`GOAMD64=v1` baseline) compile for portable x86-64. C is the only
  peer that sees AVX2+ in its own code; the rnx runtime archive is
  generic x86-64 unless `RNX_RUNTIME_TARGET_CPU` is set at `rnx` build
  time (see above). Rows therefore compare portable-Rust/Go against
  host-tuned C/rnx-body - read cross-language gaps as lower bounds.
- nbody velocities are AU/day and must be scaled by 365.24; the sun's
  velocity comes from momentum offset. Step-0 energy is -0.169075164.

## Standalone workloads

Four `.rnx` programs at the top level, exercised directly by the
`benches_smoke` CLI test (`rnx run` at tiny scale on all three
backends, checksums must agree):

- `binary_trees.rnx`: bottom-up binary trees in struct-of-arrays form
  (three parallel `Array<Int>` tables, child = index, -1 = empty) plus
  flat object allocation loops. Checksums follow the Benchmarks Game
  shape (stretch, per-depth, long-lived); `live_delta` counts net new
  live allocations over the run.
- `parallel_workers.rnx`: `ThreadPool.parallelFor` reductions over 1,
  2, 4, and 8 workers with per-index `AtomicInt` slots. Checksums must
  agree across worker counts (`scaling_ok`).
- `net_throughput.rnx`: one server thread echoes 64-byte payloads; the
  client counts round trips through the mio reactor. `pingsum` is
  validated against an independent Python computation.
- `json_stress.rnx`: `JSON.parse` + `JSON.stringify` over a generated
  nested document (~1 MB at full scale, two-level build to avoid
  quadratic concat garbage). Canonical output must match the Node
  baseline byte for byte.

## Compiler throughput

`compiler/throughput.rnx` measures the rnx compiler itself, not the
programs it compiles. It builds a fixed corpus cold (fresh temp
directory and cache per run): a generated hello-world, `compute/fib`,
`compute/matmul`, `memory/json_stress`, and a generated module of 800
functions with an array-style loop body each. Every build runs with
`--time-passes`, and the tool reports the median wall time plus the
median milliseconds and peak RSS (`peakMB` column) per pass over the
runs.

```
RNX_VENDOR_DIR=$PWD/compiler/stdlib/src rnx run benches/compiler/throughput.rnx -- [--runs 3] [--rnx target/release/rnx] [--extra-flag FLAG ...] [--json OUT]
```

`RNX_VENDOR_DIR` defaults to `compiler/stdlib/src`, the same value
`.cargo/config.toml` sets, so the builds serve the bundled stdlib
locally. `--extra-flag` forwards flags to `rnx build` (for example
`--debug` to keep LLVM codegen cheap while profiling the frontend and
LIR passes). Failed builds abort the run with the compiler output, so
a broken corpus entry cannot be recorded as a timing sample. The
tool is manual only; no CI workflow runs it.

## Scales

`RNX_BENCH_SCALE` selects `tiny` (smoke, seconds), `small`, or `full`
(default). The `benches_smoke` CLI test runs every workload at tiny
scale on all three backends and asserts identical checksums.

## Reading the numbers

- `live_delta` means different things per backend: the interpreter
  reports live arena/table entries, the JIT backends report the
  `rnx_alloc` balance. Small constants are healthy; growth
  proportional to workload size points at retained temporaries.
- Peak RSS includes allocator arena retention (freed pages the C
  library keeps mapped), so it overstates steady-state use after
  allocation-heavy phases such as document building.

## Known runtime defects found while building this suite

The three ownership leaks below are fixed. The fixes live in
`lir::temp_sweep` (single-use fresh-value release insertion),
the LLVM/Cranelift call lowering (post-call `Any`-argument release
gated by callee analysis), and `runtime::native` (owned map keys,
streaming JSON parse, string interning).

1. Anonymous concat temporaries: chained `Concat`/`ToStr` products and
   discarded call results now get explicit `Release` instructions from
   the `temp_sweep` LIR pass (single-use fresh values only), so all
   backends stay balanced.
2. `Any`-argument call retains: the caller now emits `Release` after a
   `CallTarget::Fn` call returns, but only when the callee provably
   does not consume its parameters (no parameter flows into
   `release_box`/`json_unwrap`/`gmap_free`/`bytes_free`/
   `channel_drop`). Consuming callees keep the historical
   caller-retains/callee-frees balance.
3. Statement-boundary orphans: untyped temporaries produced by calls,
   boxing, and string conversion are released after their single
   consuming use (copy into an `Any` slot, concat operand, or a
   discarded result) instead of accumulating until frame exit.

Supporting runtime fixes (all in `crates/runtime/src/native.rs`):

- Map keys are owned, not borrowed: `set` retains the key,
  `delete`/`clear`/destroy release it. This was load-bearing before:
  the old call-site retain leak kept borrowed keys alive by accident.
- `JSON.parse` streams through the serde lexer directly into runtime
  values (no intermediate DOM), buffers object entries to preserve
  sorted key order, and interns repeated strings. Parse time more
  than halved; peak memory no longer carries a second copy.
- The `Any`-box registry is a flat open-addressing set instead of a
  hash set with per-entry nodes.
- Small maps (at most 8 entries) skip the hash index and scan
  linearly.

Historical note: the three items above replace the original defect
descriptions (anonymous `Any` temporaries orphaning interpreter table
entries, per-call `Any`-argument retains, unreleased concat call-result
temporaries). No other pre-existing issues are known in this area.

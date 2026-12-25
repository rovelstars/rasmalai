# Runtime in rnx (Phases 10a-10f)

Staged replacement of the Rust runtime (`compiler/runtime/src`, 51,524 lines
including in-file tests, at HEAD 3ddc9d9) with rnx implementations behind the
identical `__rnx_*` / `rnx_*` C-ABI surface, so the compiler and its products
do not change while the logic moves.

- Stage A: runtime logic reimplemented in rnx over the existing Rust
  substrate primitives.
- Stage B: the substrate shrinks to foreign declarations (libc/kernel C-ABI:
  allocator syscalls and `mmap`, thread creation, epoll and sockets) plus
  the entry trampoline.
- Stage C (optional): `_start` in rnx via `RootASM`.

The permanently native end state is only the trampoline and the
foreign-declaration surface, the same shape as Rust std over libc.

Slice 10a delivers the survey, the staging plan, the prerequisite
designs, and one byte-verified logic port (`json_scanner`). Slice 10b
adds the `json_tape` core port. Slice 10d adds the `value.rs`
representation port below. Slice 10f collapses the explicit registries
onto the 10e threadlocal substrate. None makes Rust compiler or
runtime edits.

## Running the ported package

```sh
cd compiler/selfhost/runtime
RNX_VENDOR_DIR="$PWD/../../stdlib/src" timeout 180 \
  ../../../target/ci-test/rnx test
```

`RNX_VENDOR_DIR` must be absolute. Run from the package directory (the
in-package convention used by sibling packages such as `linker` and
`checksum`), or from `compiler/selfhost` with `--project runtime`.
`rnx test --project runtime` from the repository root reports
`unknown workspace member runtime` because the workspace root is
`compiler/selfhost/Project.config`; invoke from inside the workspace.
Both invocation forms pass (verified in this slice); the oracle test
resolves its fixtures under either working directory.

## Survey method

Every file under `compiler/runtime/src` was counted and classified from its
source: line count, `#[test]` count, exported `#[no_mangle]` symbols,
`thread_local!` / `static` / `OnceLock` state, raw-pointer and allocation
use, and external crates (mio, rustls, ring, regex). The ABI surface below
was extracted mechanically: 452 distinct exported symbol names exist across
all `cfg` variants in the tree. The hosted (non-freestanding) files alone
export 450 names before deduplication (the asm stubs in `native/sync.rs`
and `native/interrupt.rs` overlap, as do the reactor/futures bindings);
the freestanding skeleton re-exports most of the same names. Prefix counts
over the distinct tree-wide set: `__rnx_*` 49, `rnx_fs_*` 42, `rnx_*`
process/file/bytes/error/net/string/thread/sync families making up the
rest. Modules with no `#[no_mangle]` symbols are internal Rust consumers
only (the interpreter side: `machine/`, `value.rs`, `json_tape.rs`,
`scheduler.rs` internals, and friends).

Categories:

- (a) pure logic portable to rnx now over the existing substrate: the
  module's decisions can be reimplemented today calling current runtime
  primitives; no new compiler feature is required.
- (b) substrate: stays Rust longest and becomes foreign declarations in
  Stage B (syscalls, libc calls, hardware, crate bindings).
- (c) blocked on a named prerequisite (layout intrinsics, TLS statics,
  allocator registration, panic handler), including modules blocked
  transitively through a (c) dependency.

### Per-module classification

| Module | Lines | Tests | Exports | Class | Notes |
| --- | ---: | ---: | ---: | --- | --- |
| `json_scanner.rs` | 441 | 8 | 0 | (a) | Done in 10a. No exports; consumed by `json_tape`. SIMD paths analyzed below. |
| `json_tape.rs` | 1,787 | 16 | 0 | (a) core / (c) sliver | Tape parse logic over the scanner. One `thread_local!` intern-key cache (~line 937) waits on TLS statics or an explicit cache parameter. |
| `lir_pipeline.rs` | 98 | 3 | 0 | (a) | Pass-name constants and subset logic; optimizer/verify calls stay compiler-internal substrate. |
| `stdlib_cache.rs` | 284 | 6 | 0 | (a) core / (b) tail | Cache key/path logic is portable now. `LoadedStdlib` (dlopen symbol lookup) is substrate. |
| `native/fs.rs` | 1,330 | 17 | 42 `rnx_fs_*` | (a) mostly | Logic over `std::fs`-equivalent substrate; glob and pool-depth logic portable. `mmap` entry points are (b). Needs the fs sandbox absolute-path rule respected in tests. |
| `native/math.rs` | 265 | 6 | 20 `rnx_math_*`/`rnx_float_*` | (a) | Thin libm wrappers plus pure splitmix/xoshiro PRNG logic (`prng_seed_state`, worth porting first inside the module). |
| `native/error.rs` | 465 | 11 | 10 `rnx_error_*` | (a) core / (b) tail | Error-record stash/take logic portable; backtrace capture is substrate. |
| `native/pretty.rs` | 1,039 | 11 | 5 `rnx_note_*`/`rnx_io_pretty` | (a) over (c) | Formatting decisions portable; value representation it prints is `value.rs` (c). |
| `native/export.rs` | 138 | 0 | 6 `rnx_export_*` | (a) logic | Push/pop/drain stacks over collections + guard substrate. |
| `comptime.rs` | 365 | 0 | 0 | (c) via machine | Deny-list logic is trivially portable, but it drives the interpreter (`machine/`), so it waits with it. |
| `ichan.rs` | 150 | 0 | 0 | (c) via value | Inter-thread channel over `value.rs` heaps (`Arena`, `ArrayTable`, `MapTable`). |
| `machine/mod.rs` | 1,571 | 15 | 0 | (c) | Machine state and heap tables over `value.rs`; representation first. |
| `machine/builtin_json.rs` | 189 | 0 | 0 | (c) via machine/value | Tape-to-`Value` conversion; logic small once `Value` lands. |
| `value.rs` | 1,718 | 6 | 0 | (c) | The `Value` representation itself (asserted `size_of::<Value>() <= 32`), heap tables behind `Arc`/`Mutex`. Needs layout intrinsics and allocator registration to state its invariants in rnx. |
| `lib.rs` | 32 | 0 | 0 | (b) | Embeds `libruntime_native.a`, exposes archive hash/ABI. This is the trampoline boundary Stage B keeps. |
| `guard.rs` | 163 | 0 | 2 `rnx_guard_*` | (b) | Signal handler + alternate stack + guard zone. Also needs TLS (per-thread bounds cache) in any rnx form. |
| `threads.rs` | 589 | 2 | 0 | (b) | Thread spawn/join over the interpreter heaps; the spawn primitive itself is substrate. |
| `scheduler.rs` | 1,509 | 26 | 9 `__rnx_sched_*` | (b) | Timer/task queues over `Condvar`/`Mutex`; queue logic is (a)-shaped but wakeups bind it to the reactor substrate. |
| `reactor.rs` | 3,377 | 28 | 8 `__rnx_reactor_bind_*` | (b) | mio/epoll driver and socket handles. Request-table bookkeeping inside is portable logic once the driver is foreign-declared. |
| `reactor_wasm.rs` | 337 | 0 | 33 (cfg variants) | (b) | Wasm host-import variants of the reactor/future/scheduler ABI. |
| `tls.rs` | 439 | 0 | 3 `__rnx_reactor_bind_tls_*` | (b) | Note: TLS here is Transport Layer Security (rustls sessions), not thread-local storage. Foreign-crate substrate permanently. |
| `machine/exec.rs` | 1,816 | 2 | 0 | (b) | Interpreter execution loop. Substrate for comptime; shrinks only when the interpreter itself is replaced or retired. |
| `machine/builtin.rs` | 4,283 | 1 | 0 | (b) | Builtin dispatch table of the interpreter; individual pure builtins can move earlier, the dispatch substrate stays. |
| `native/common.rs` | 2,615 | 28 | 30 (`rnx_alloc`, `rnx_arena_*`, `rnx_freelist_*`, `rnx_retain`/`rnx_release`, ...) | (b) core, gated by (c) | The allocator, arenas, object headers, and ARC accounting. This is the module Stage A cannot finish until layout intrinsics and `#[GlobalAllocator]` exist. |
| `native/collections.rs` | 11,931 | 88 | 93 (`rnx_array_*`, `rnx_map_*`, `rnx_bytes_*`, `rnx_any_*`, closures, GenRef, ...) | (b) core, gated by (c) | Heap object/array/map/set/byte-buffer representations, headers with `size_of`/`align_of` layout math (886 `unsafe` uses). Largest single module; port representation-first after P1+P3. |
| `native/string.rs` | 1,213 | 20 | 24 `rnx_string_*` | (b), gated by (c) | String header layout (`STR_HEADER` offsets into `common.rs`). Waits on layout intrinsics. |
| `native/sync.rs` | 3,044 | 31 | 81 (`rnx_sync_*`, atomics, `rnx_defer_*`, asm-stub floor) | (b) | Atomics, locks, barriers, defer stacks, plus hosted asm stubs. Heavy `thread_local!` use (8 sites): waits on TLS statics. |
| `native/io.rs` | 3,305 | 39 | 66 (`rnx_print_*`, `rnx_file_*`, `rnx_env_*`, `rnx_clock_*`, `rnx_panic`, spawn restriction, ...) | (b) | fd/process/env/clock substrate. Pure sub-logic (protected-path checks, arg handling) is (a)-shaped inside it. |
| `native/net.rs` | 165 | 0 | 28 `rnx_net_*`/`rnx_dns_*` | (b) | Thin binding layer over `reactor.rs`; moves with it. |
| `native/futures.rs` | 504 | 8 | 3 `__rnx_future_*` | (b) | Future poll/cancel bridging to scheduler + reactor. |
| `native/crypto.rs` | 285 | 0 | 6 `rnx_crypto_*` | (b) | AES-GCM and Ed25519 via the `ring` crate. Reimplementing the algorithms in rnx is possible but is a separate project; treat as foreign substrate. |
| `native/regex.rs` | 405 | 6 | 13 `rnx_regex_*` | (b) | Regex compilation/matching via the `regex` crate. Same treatment as crypto. |
| `native/dev.rs` | 75 | 1 | 1 `rnx_dev_tick` | (b) | Tick installer hook. Tiny; moves with the trampoline. |
| `native/interrupt.rs` | 1,199 | 0 | 27 `__rnx_hw_*`/`__rnx_asm_*`/`__rnx_msr_*`/... | (b) | Hardware interrupt floor, freestanding only. Permanently native. |
| `native/isr_stubs.rs` | 2,129 | 0 | 0 | (b) | Generated asm ISR vector stubs. Permanently native (generated). |
| `native/freestanding_stub.rs` | 2,165 | 0 | 271 names (freestanding universe) | (b) | Freestanding skeleton: real `common`, stub everything else. The freestanding build keeps its own substrate regardless of Stage A. |
| `native/mod.rs` | 104 | 0 | 0 | (b) | Module wiring and `cfg` selection. |

Counts by primary class: (a) 9 files / 5,847 lines, (b) 23 files /
41,684 lines, (c) 5 files / 3,993 lines. Several (b) files contain (a)
logic pockets (reactor request tables, io path checks, scheduler queues);
the staging order below harvests those pockets at their natural points
rather than reclassifying whole files.

### ABI surface summary

Exported to compiled products through `libruntime_native.a`
(`compiler/runtime/src/lib.rs`):

- Collections/objects: `rnx_array_*`, `rnx_map_*`, `rnx_set_*`,
  `rnx_bytes_*`, `rnx_any_*`, `rnx_closure_*`, `rnx_genref_*`,
  `rnx_obj_*`, `rnx_ptr_*` (93 names in `native/collections.rs`).
- Allocator and arenas: `rnx_alloc`, `rnx_free`, `rnx_set_allocator`,
  `rnx_arena_*` (11), `rnx_freelist_*` (3), `rnx_retain`/`rnx_release`
  family, debug live counters (`native/common.rs`).
- Strings: `rnx_string_*`, `rnx_str_free`, `rnx_int_to_str` and friends
  (24, `native/string.rs`).
- Sync/atomics/defer: 81 names (`native/sync.rs`), including the hosted
  `__rnx_asm_*`/`__rnx_hw_*` stub floor.
- IO/process/env/clock/files: 66 + 42 names (`native/io.rs`,
  `native/fs.rs`, plus `rnx_os_*` process helpers in io).
- Async/network: `__rnx_sched_*` (9), `__rnx_future_*` (3),
  `__rnx_reactor_bind_*` (8 hosted, more in wasm/freestanding variants),
  `rnx_net_*`/`rnx_dns_*` (28), TLS handshake/recv/send (3).
- Support: `rnx_error_*` (10), `rnx_regex_*` (13), `rnx_math_*` /
  `rnx_float_*` / `rnx_prng_*` (20), `rnx_crypto_*` (6),
  `rnx_export_*` (6), `rnx_guard_*` (2), `rnx_note_*` (5),
  `rnx_io_pretty` (1), `rnx_dev_tick` (1), `rnx_panic`,
  `rnx_test_check`/`rnx_test_event`, assert helpers.

Stage A keeps every one of these names and signatures. The porting rule is
that an rnx module replaces the Rust module's *behavior* behind the same
names; nothing downstream (compiler codegen, stdlib rnx sources, products)
changes.

## First port: `json_scanner.rs` (done in 10a)

Choice evidence: 441 lines, zero exported symbols (internal to
`json_tape.rs`, so no ABI risk), no allocation except the output vector,
no TLS, no locks, no OS calls. Its only substrate-flavored parts are the
SSE/AVX2 chunk scans and the `OnceLock` feature probe, and the Rust tests
already contain a scalar reference implementation (`scan_tail`) that the
SIMD paths are tested against. That makes it the cheapest module on which
to prove the whole pattern: port, 1:1 tests, differential oracle, perf
baseline. Alternatives considered and rejected for the first slice:
`lir_pipeline.rs` (smaller, but its value is pass constants calling back
into compiler crates, so it proves less about the runtime pattern),
`native/math.rs` PRNG (genuinely pure and a good second port, but only
~40 lines of logic), and `json_tape.rs` (the natural successor, blocked
slightly by its TLS intern cache).

Port shape (`compiler/selfhost/runtime/lib.rnx`):

- `ScanCarry`, `StructuralIndex`, `StreamCursor` classes mirror the Rust
  structs field for field.
- `JsonScanner.scanTail` is the Rust scalar `scan_tail` verbatim
  (including its end-of-chunk carry reset), kept as the reference the
  ported Rust tests compare against.
- `JsonScanner.scanStructurals` and `streamNext` implement the mask
  semantics of the SIMD paths (see the finding below) with a plain
  byte loop: a quote is escaped exactly when the backslash run
  immediately before it has odd length, whatever the string state.
  Chunking in `streamNext` is 16 bytes with carry propagation matching
  `classify_masks`.
- As in sibling selfhost packages, the public surface is an exported
  class with static methods. Free `export fn` functions are treated as
  C-ABI exports and reject class/array parameters with E108 (probe
  finding, confirmed in this slice).

Tests (`tests/json_scanner.rnx`): the 8 Rust tests ported 1:1
(`emptyAndPlain`, `objectBoundaries`, `stringsHideStructurals`,
`escapedQuotesBranchFree`, `escapesAcrossChunkEdge`,
`longRunMatchesScalar`, `chunkBoundariesMatchScalar` (the AVX2 test,
renamed since there is no SIMD path here), `fuzzAgainstScalar`), plus
`streamNextReportsEndOfInput` and `maskRuleEscapesQuoteOutsideString`.
Two documented deviations: the fuzz generator uses a 31-bit LCG instead
of bit-exact u64 wrapping (rnx `Int` shift/multiply semantics make the
Rust constants awkward; the corpus still produces 500 documents checked
scan-vs-scalar and scan-vs-streamed), and recursion depth is capped at
6 in the generator. Fixed-expectation tests are unchanged.

### Finding: the Rust SIMD and scalar paths disagree on invalid input

Differential testing against the real Rust module surfaced a genuine
divergence inside `json_scanner.rs` itself. For the byte soup
`9} \u \[u\"ba{[}` (fixture case 606), `scan_structurals` on x86_64
(AVX2 path) returns `[1, 7, 13, 14, 15]`, while the scalar `scan_tail`
over the whole input returns `[1, 7]`. Cause: `classify_masks` computes
escaped quotes from the raw backslash mask, so the quote at offset 10,
preceded by an odd backslash run *outside* any string, counts as escaped
and does not open a string; `scan_tail` only honors escapes inside
strings, so the quote opens a string and hides the trailing structurals.
Valid JSON never contains a backslash outside a string, which is why the
Rust tests (valid documents plus escape-heavy strings) never see it. The
hosted observable behavior (`scan_structurals`, `stream_next`) is the
mask rule, so that is what this port implements; on wasm32 the Rust
`scan_chunk` falls back to `scan_tail` and would produce the scalar
answer instead, i.e. the Rust module's behavior on invalid inputs is
target-dependent today. Worth a Rust-side decision independent of this
port: pick one rule and pin it with a byte-soup test.

### Equivalence evidence

- Ported suite: `rnx test` in `compiler/selfhost/runtime` passes
  (11 tests: 8 ported, oracle differential, stream end, mask-rule pin).
- Differential oracle: a small Rust binary `include!`s the real
  `compiler/runtime/src/json_scanner.rs` verbatim (the file is
  self-contained) and prints `scan_structurals` offsets; the committed
  corpus in `tests/fixtures/` (667 cases, 26,583 bytes: fixed edge
  docs, a filler-by-escape sweep over chunk boundaries 0..66, trailing
  backslash runs 0..40 at edges, 60 generated JSON documents, 60 byte
  soups, raw non-UTF-8 bytes including all 256 byte values) was produced
  by that oracle, with `stream_next` asserted equal to
  `scan_structurals` for every case at generation time. The rnx oracle
  test checks both `scanStructurals` and the streamed variant against
  every fixture. All 667 pass. Host CPU has AVX2, so the oracle
  exercised the AVX2 path; the SSE path shares `classify_masks` logic
  at width 16 and the 16-byte chunking in this port covers the same
  boundaries (filler sweep includes lengths 15/16/17 and 31/32/33).
- Regenerate the corpus: build the oracle with
  `rustc -O -o target/10a-out/oracle target/10a-out/oracle.rs` (the
  source lives outside the tree; recreate it from the description in
  `tests/json_scanner_oracle.rnx`), then rerun the generator. The
  committed fixtures are the contract; regeneration must reproduce
  them byte for byte.

### Perf baseline

Method: 512 KiB generated JSON document (`target/10a-out/bench.json`,
524,368 bytes). Rust: oracle `bench` mode calling `scan_structurals`
200 times. rnx: `tests/bench_json_scanner.rnx` under `rnx test` (JIT),
20 iterations, `Clock.mono()` timing printed on stdout.

- Rust oracle (AVX2, `rustc -O`): 200 iterations in 62-64 ms,
  about 0.32 ms per scan, roughly 1.6 GB/s.
- rnx port (scalar byte loop, JIT): 20 iterations in 57 ms, about
  2.9 ms per scan, roughly 180 MB/s.

The scalar port is about 9x slower than the AVX2 Rust path on this
input. That is the expected cost of dropping SIMD, not a correctness
risk: the scanner is linear and allocation-light either way. If the
JSON stack later needs the throughput back, the lever is a SIMD
intrinsic surface in rnx (the stdlib has a `simd` package), not a
return to Rust. The bench test skips silently when `bench.json` is
absent, so the suite stays green on a clean checkout.

## Byte-parity oracle strategy (per module class)

1. Self-contained modules (like `json_scanner`): single-file Rust
   oracle via `include!` of the real source, fixture corpus committed
   under `tests/fixtures/`, expected outputs generated by the oracle.
   Suite passes without the oracle binary present.
2. Modules coupled to crate context (`value.rs`, `machine/*`,
   `json_tape.rs`): oracle crate under `target/` with a path
   dependency on `compiler/runtime` (the `linker` package precedent),
   replaying identical call sequences and comparing outputs; committed
   fixtures still preferred where the oracle can be reduced to canned
   inputs/outputs.
3. C-ABI modules (`native/*`): differential call sequences. Drive the
   same sequence of `__rnx_*`/`rnx_*` calls (same arguments, same order,
   including error and panic paths) against the Rust archive and
   against the rnx implementation, comparing return values, buffer
   contents, and error texts byte for byte. This needs the Stage A
   rnx side to export the same C names, which needs the allocator and
   panic prerequisites below; until then, logic-level fixtures (case 1)
   cover the pure parts.
4. Every module: port its Rust `#[test]` module 1:1 first (the tests
   are the cheapest specification), keep the Rust tests runnable
   against the Rust module throughout, and add a perf smoke with the
   method recorded in this README.

## Staging plan

Order is driven by prerequisite cost and by what unblocks the most
logic per slice. Sizes are rough compiler-side line counts excluding
tests.

1. (done, 10a) `json_scanner` port + oracle pattern.
2. (a)-only logic harvest, no prerequisites: `json_tape` core (parse,
   tape accessors; intern cache taken as an explicit parameter until
   TLS lands), `native/math` PRNG and wrappers, `native/error` stash
   logic, `stdlib_cache` key/path logic, `lir_pipeline` constants,
   protected-path checks inside `native/io`. Each is one slice with
   its own fixture corpus.
3. (done, 10c) P1 layout intrinsics (`sizeof`/`alignof`/`offsetof`).
   Smallest prerequisite, no IR or backend change. Unblocks stating
   header sizes in rnx (`STR_HEADER`, `Value` size assert,
   byte-buffer state).
4. (done, 10e; registries collapsed in 10f) P2 TLS statics,
   substrate-backed first (slot table in the Rust runtime),
   native TLS as a follow-up. Unblocks `native/sync`,
   `native/error`, `native/common` per-thread caches, `guard.rs`
   bounds cache, `json_tape` intern cache.
5. P3 `#[GlobalAllocator]` registration, reusing the existing
   `rnx_set_allocator` hook. Unblocks `native/common` arena/freelist
   logic and `native/collections` representations.
6. (done, 10i) P4 `#[PanicHandler]` registration. Unblocks faithful
   `rnx_panic` routing and the `native/error` backtrace-adjacent paths.
7. Stage A bulk: `native/collections` (representation-first, then
   operations), `native/string`, `native/common` logic over P1+P3;
   `native/sync`/`native/io`/`native/fs` logic over P2+substrate;
   reactor/scheduler request-table logic over the still-Rust drivers.
8. Stage B: replace substrate innards with foreign declarations
   (mmap/munmap, pthread_create, epoll_wait, socket/connect/accept,
   open/read/write, clock_gettime, dlopen/dlsym) and keep only the
   entry trampoline (`lib.rs` archive embedding, `rnx_init` path) in
   Rust. `ring`/`regex` bindings either stay foreign calls or are
   reimplemented as a separate decision.
9. Stage C (optional, only if ever needed): `_start` in rnx via
   `RootASM`, following the freestanding skeleton.

## Prerequisite designs

### P1. Layout intrinsics: `sizeof`, `alignof`, `offsetof`

Shape: type-argument builtins usable in any expression position:

```rnx
let n = sizeof(Point);
let a = alignof(Point);
let off = offsetof(Point, "x");
```

Touch points:

- Frontend: reserve the three identifiers as builtins (no user
  definitions may shadow them; reject non-type arguments with E108 and
  a span). Recognition point is the call lowering, following the
  existing `label(...)` precedent in
  `compiler/lir/src/lower/calls/mod.rs` (`lower_call_ident`, around
  line 422), where a name check intercepts the call before symbol
  lookup. The type argument arrives as `targs` on the existing
  `lower_call` path, so no parser change is expected; if the parser
  cannot currently attach type arguments to a bare identifier call in
  this position, that is the one frontend change, in
  `compiler/frontend/src/parser.rs`.
- LIR lowering (`compiler/lir/src/lower/calls/intrinsics.rs` and
  `compiler/lir/src/lower/views.rs`): resolve the type argument to a
  `LirType`, compute size/alignment/field offset from the class layout
  the lowering already maintains (field ordering in
  `compiler/lir/src/lower/classes.rs`; primitive sizes via
  `elem_size` in `compiler/lir/src/instr.rs` line 1071, extended with
  a class-layout query), and emit `Instr::Const` with `Lit::Int` via
  the existing `const_int` helper (`views.rs` line 565). No new IR
  instruction.
- Backends: none. `Instr::Const` already works in cranelift
  (`compiler/cranelift/src`) and LLVM (`compiler/llvm/src`); the
  intrinsic is fully folded at compile time. A cross-check test must
  pin the compiler's class layout against the runtime header layout
  (`STR_HEADER` in `native/common.rs`, byte-buffer state in
  `native/collections.rs`) so the two cannot drift silently.

Tests: frontend rejection cases (value argument, unknown field,
shadowed builtin); lir lowering tests asserting the folded constants
for primitives, arrays, and multi-field classes with alignment
padding; e2e on both backends (cranelift JIT and LLVM) printing
`sizeof`/`alignof`/`offsetof` for a struct with mixed field sizes.
Size: roughly 200-350 lines plus tests. Risk: low. This is why it goes
first.

Status: landed in 10c, with two recorded deviations from the sketch
above. First, both spellings are accepted: the type-argument form
(`sizeof<Point>()`, `offsetof<Point>("x")`) and the README's original
value form (`sizeof(Point)`, `offsetof(Point, "x")`). The design text
called these type-argument builtins while the example wrote the value
form, so accepting both removes the ambiguity instead of picking one
silently. Second, class layout is slot based, not packed: the survey
found `HEADER_SIZE` 16 and `SLOT_SIZE` 8 in `compiler/lir/src/instr.rs`,
with every field at `16 + 8 * index` regardless of its declared type.
There is no C-style alignment padding between fields to fold; a
`Byte` field and an `Int` field occupy the same slot. The intrinsic
folds through `instance_size`, `field_offset`, `enum_instance_size`,
and `elem_size` rather than re-deriving arithmetic, so it cannot
drift from the layout the backends emit.

Semantics as implemented (all three return `Int`, folded to
`Instr::Const` at lowering in `lower_layout_intrinsic`, intercepted in
`lower_call_ident` after the local-lookup check and before function
and class resolution; a local named `sizeof` still shadows, a
top-level function with these names does not):

| Type | `sizeof` | `alignof` |
| --- | ---: | ---: |
| `Int`, `UInt`, `Float`, `FastFloat`, `Bool`, `Byte`, `String`, `Char`, `Any` | 8 | 8 |
| `Float32`, `FastFloat32` | 4 | 4 |
| `Pointer<T>`, `Address`, `GenRef<T>`, function types | 8 | 8 |
| `Array<T>` | 8 (the reference, not the buffer) | 8 |
| `Range` | 32 (four slots) | 8 |
| Class/record/struct, `n` fields including inherited | `16 + 8*n` (header included) | 8 |
| Enum | `16 + 8*(1 + widest payload)` | 8 |

`offsetof` accepts only class/record/struct types and returns
`16 + 8*index` for the named field; inherited fields keep their
parent slots first. E108 with a span covers: unknown type, variable
or value argument, wrong argument or type-argument count, generic
type parameter, interface (no concrete layout), tuple/vector/`Void`
types, `offsetof` on a non-class type, and unknown field names.
Frontend support is the scope-builtin registration plus an `Int`
inference rule, matching `typeOf`; no parser change was needed.

Tests: LIR lowering tests in `compiler/lir/tests/lower.rs`
(fold values for primitives, mixed-field struct, nested struct,
record, inherited class, enum; nine E108 cases), a frontend
scope-check test in `compiler/frontend/tests/suites/prelude.rs`, and
one JIT execution test per backend (`compiler/cranelift/tests/jit.rs`,
`compiler/llvm/tests/jit.rs`) asserting the same folded checksum
(188) plus a manual `rnx run` (Cranelift JIT) and release `rnx build`
(LLVM) program printing identical layout values. One survey limit:
a tuple type argument (`sizeof<(Int, Int)>()`) does not parse in
type-argument position today, so the tuple rejection is reachable
only through the value form's type resolution; the parser diagnostic
is E108 either way.

### P2. Thread-local statics

Shape: a `threadlocal` declaration for a class-level or module-level
static with a constant initializer, lazy per-thread initialization on
first access, and no escaping references to thread-local storage
(enforced in semantic analysis, since a reference taken on one thread
is meaningless on another):

```rnx
threadlocal let deferStack: DeferStack;
```

Touch points:

- Parser/AST (`compiler/frontend/src/parser.rs`,
  `compiler/frontend/src/ast.rs`): declaration form and AST node.
- Semantic (`compiler/frontend/src/semantic/walker.rs`): registration
  alongside other statics, initializer constness check, escape lint.
- LIR lowering (`compiler/lir/src/lower/`): two-step plan.
  P2a (Stage A): lower accesses to substrate calls into a per-thread
  slot table owned by the Rust runtime (new `__rnx_tls_*` entries in
  Stage B become foreign declarations over the libc TLS API or a
  pthread-key table). P2b (later, optional): native TLS globals in
  both backends (cranelift and LLVM both support TLS global kinds;
  this touches `compiler/cranelift/src/jit` and
  `compiler/llvm/src/codegen`).

Tests: two-thread isolation (each thread sees its own initializer and
mutations), lazy init exactly once per thread, lint rejection of an
escaping reference, warm-thread reuse after join. Size: P2a roughly
400-600 lines; P2b roughly 800+ and deferred until a module actually
needs native TLS performance.

Status: landed in 10e as P2a (substrate-backed), with recorded
deviations. There was no pre-existing thread-local ABI to reuse:
`compiler/runtime/src/tls.rs` is Transport Layer Security, and no
`__rnx_tls_*` thread-local symbols exist anywhere in the tree. The
substrate therefore adds `__rnx_tls_load` / `__rnx_tls_store` in
`native/common.rs` over a Rust `thread_local!` slot map keyed by the
compiler-assigned slot index. Declarations are function-local
(`threadlocal let` on a statement), following the existing
function-local `static let` convention, because class static fields
are rejected today and mutable module-level variables do not exist
in rnx (only `const` crosses functions). The initializer is an
arbitrary expression evaluated lazily per thread on first execution
of the declaration, not a constant expression: the motivating uses
construct an object (`new DeferStack()`), and this matches both
`static let` and Rust `thread_local!` initializer closures. No
escape lint is enforced: rnx variables are values, there is no
address-of-storage operation to escape, and any heap object stored
in the slot can be returned through an accessor function exactly as
with `static let`. `Thread.spawn` tasks run on a shared pool
(`submit_shared_job` in `native/sync.rs`), so values persist across
tasks that land on the same pooled OS thread and initialize fresh
only on a brand-new OS thread, which is ordinary `thread_local!`
semantics. The full record is in the 10e section below.

### P3. `#[GlobalAllocator]` registration

Shape: at most one class in the program carries the attribute and
provides static `alloc(size: Int, align: Int): Int` and
`free(ptr: Int, size: Int, align: Int): Void` methods returning a raw
pointer as `Int` (the `__rnx_*` spelling stays private inside the
runtime; the public rnx surface is the attribute plus the two
camelCase statics). The compiler-generated module initializer calls
the existing runtime hook `rnx_set_allocator`
(`compiler/runtime/src/native/common.rs` line 486), which already
implements install-once semantics and the `AllocatorHook{alloc, free}`
pair with `AlreadyInstalled` / `TooLateAfterFirstAlloc` /
`IncompletePair` diagnostics.

Touch points:

- Frontend: add `"GlobalAllocator"` to `KNOWN_ATTRS`
  (`compiler/frontend/src/macros.rs` line 191). Semantic validation
  in `compiler/frontend/src/semantic/walker.rs`: exactly one
  registration per program, required static methods with exact
  signatures, attribute only on classes.
- LIR lowering: during module initialization emission, materialize
  the two static methods as function pointers (the same machinery
  used for closures and thread spawn roots) and emit the
  `rnx_set_allocator` call before any user code or static
  initialization. No IR or backend change.
- Runtime: unchanged for Stage A (the hook is already there). Stage B
  reimplements the hook's caller side in rnx.

Tests: counting allocator e2e on both backends (every allocation in a
test program routes through it), duplicate-registration diagnostic,
missing-method diagnostic, too-late diagnostic preserved from the
runtime hook. Size: roughly 300-500 lines plus tests. Risk: medium,
mostly in init ordering (registration must precede the first
allocation, including allocator-adjacent statics).

Status: landed in 10g (see the 10g section below). Two recorded
deviations from the sketch: registration rides on a synthesized
public LIR function instead of new IR or a module field (the CLI
cache stream constraint), and semantic validation accepts both the
pre-desugar static members and the post-desugar lifted functions.
The runtime hook is unchanged.

### P4. `#[PanicHandler]`

Shape: at most one function marked `#[PanicHandler]` with signature
`(msg: String): Void`. It is invoked instead of the default
print-and-abort path; if it returns, the runtime aborts (the handler
cannot resume). Panic sites today are runtime C calls (`rnx_panic`,
`compiler/runtime/src/native/io.rs` line 184) and compiler-generated
traps that call into them, so registration mirrors P3: a new substrate
entry `rnx_set_panic_handler` (added to the Rust runtime when this
slice lands, foreign-declared in Stage B) stores the handler pointer;
`rnx_panic` dispatches to it when set and keeps the current default
behavior otherwise. Throws/`ErrorVal` handling is a separate mechanism
and is not touched.

Touch points:

- Frontend: `"PanicHandler"` in `KNOWN_ATTRS` (`macros.rs` line 191);
  semantic checks in `walker.rs` (exactly one, exact signature,
  `throws`-free).
- LIR lowering: same init-emission point as P3, emitting the
  registration call with the handler as a function pointer.
- Runtime substrate: `rnx_set_panic_handler` next to `rnx_panic` in
  `native/io.rs` (future slice; not part of 10a).

Tests: handler receives the exact panic message for a forced trap
(index out of bounds), returning handler aborts with the distinct
exit path, unregistered programs keep today's output byte for byte.
Size: roughly 250-400 compiler-side lines plus tests. Risk: low-medium
(init ordering, and handler must not allocate through an allocator
that may itself be panicking; document the restriction).

Status: landed in 10i (see the 10i section below). The signature is a
free function `(msg: String): Void`; the panic path carries only the
message, so no location or thread identity is passed. Registration
rides on a synthesized `__rnx_panic_handler_init` LIR function exactly
like P3, and the runtime hook `rnx_set_panic_handler` in
`native/io.rs` dispatches from `rnx_panic` with a thread-local
reentrancy guard. Throws and `ErrorVal` handling are untouched.

### Sequence rationale

Layout intrinsics first because they need no IR/backend work and
every representation port (string headers, `Value`, byte buffers)
needs to state sizes in rnx. TLS second because several modules'
per-thread caches are the only thing between their logic and a port,
and the substrate-backed version is mechanical. Allocator third
because it shares init-emission machinery with the panic handler and
unlocks the largest module (`collections.rs`). Panic handler last
because nothing blocks on it for correctness of the logic ports, only
for exact panic-path fidelity.

## 10a deliverables and verification

- `compiler/selfhost/runtime/lib.rnx`: `json_scanner` port
  (`JsonScanner`, `ScanCarry`, `StructuralIndex`, `StreamCursor`).
- `compiler/selfhost/runtime/tests/json_scanner.rnx`: Rust tests 1:1
  plus stream-end and mask-rule tests.
- `compiler/selfhost/runtime/tests/json_scanner_oracle.rnx` and
  `tests/fixtures/` (667 cases): differential corpus vs the real Rust
  module.
- `compiler/selfhost/runtime/tests/bench_json_scanner.rnx`: perf
  smoke (skips when the bench document is absent).
- `compiler/selfhost/runtime/Project.config`: sibling-style package
  config (`fs` capability, `lib.rnx` entry).
- `compiler/selfhost/Project.config`: one appended workspace member,
  `runtime`.
- This README: survey, staging plan, prerequisite designs.

Verification performed: `rnx test` in the package (11 passed),
`rnx fmt --check` on the new files, oracle generated from the real
Rust source at HEAD 3ddc9d9, bench numbers above. No Rust sources,
no `rustdep/`/`linker/`/`cli/`/`frontend/` sources touched; the four
pre-existing unstaged `benches/*.rnx` formatting tweaks were left
alone.

## Second port: `json_tape.rs` core (done in 10b)

Survey of `compiler/runtime/src/json_tape.rs` (1,787 lines at HEAD
9742406), split three ways:

- Core, ported here: the word/dump accessors (`tape_tag`/`tape_aux`/
  `tape_payload` helpers, `node_words`, array/object counts and
  element/key/value addressing, `int_at`/`float_at`/`bool_at`,
  `str_at`/`key_at` slices, `tape_key_eq`, `find_key`), the scanner-fed
  builder behind `parse_tape` (string/number/literal/array/object
  parsing, key interning with the FNV `key_hash`, float memo cache,
  object pair sorting by key fingerprint then key bytes with
  last-duplicate-wins, depth cap 64, and every `JsonError`
  message/offset), and the canonical writer behind `tape_write_doc`
  reimplemented over the same formatting rules as
  `json_push_int`/`json_fmt_float_into`/`json_escape_into` in
  `native/collections.rs` (integral floats print with one decimal via
  the same `fmt_float` path `Float.toString()` uses; invalid UTF-8 in
  a string or key prints `<invalid>`).
- Explicit-parameter analogues: the per-document key index (the Rust
  `key_index` map, here a `TapeKeyIndex` object owned by the doc and
  rebuilt lazily by `internKey` exactly when the Rust code rebuilds
  it) and the tape handle registry. The Rust registry is global state
  (`TAPE_DOCS`, `NEXT_DOC_ID`, `TAPE_UPGRADED`) plus a thread-local
  fast slot (`TLS_DOC`), so it is not ported as a global: a
  `TapeHandleTable` instance carries the same entries and the same
  refcount arithmetic, each instance holding its own last-entry hint
  where Rust has `TLS_DOC`. No `AtomicInt`-keyed global is faked.
- Deferred (class (c) sliver and machine glue): the upgraded-map raw
  pointer table (`TAPE_UPGRADED`, `*mut u8` generic maps owned by the
  machine), `parse_typed`/`TypedVal`/`split_typed_desc` (typed decode
  into machine values; its only tape test is deferred with it), and
  everything in `machine/builtin_json.rs` (`json_from_tape`,
  `json_write` over `Value`, `typed_to_value`). Those wait on the
  `value.rs` port and P1 layout intrinsics. Rust sources are
  untouched.

Tape representation: `JsonDoc.nodes` is a flat `Vec<u64>` word array.
Each word packs tag (bits 0-8), aux (bits 8-32: counts, string/key
lengths, the wide-int flag `0x800000`), and payload (bits 32-64:
string pool offset, interned key id, bool, or the low half of a
narrow int). Wide ints and floats take a second word with raw bits.
Strings and keys live in separate byte pools; keys are interned in
first-seen order (`key_ends` holds cumulative ends) and object pairs
are sorted by a key fingerprint (first 8 key bytes big-endian,
shifted, with a length bit) and then by key bytes, duplicates
collapsed keeping the last pair in source order (the sort is stable
in effect: the port breaks fingerprint/key ties by source index).
The rnx port stores one signed `Int` per word (wrapping arithmetic
preserves the bit pattern) and `Array<Int>` byte pools, which is
what the dump format below pins word for word.

Refcount invariant (the 5d39dd9 multi-pass crash fix): a tape doc
handle is a packed `(id, root)` with a magic top byte. Materializing
increments the doc entry refcount every time (same doc reuses its id);
`tape_retain` increments without creating a handle; a release that
leaves the count above zero changes nothing observable, and only the
release that takes it to zero unregisters the doc. The fast paths
never drop the last reference (`tape_release_fast` refuses at count
1) and only work through the remembered last entry. The machine side
of the same fix (`json_refs` in `builtin_json.rs`, where a map shared
by two live `Value`s must survive either one's release) is deferred
with the machine port, but the tape-level half is preserved exactly
and exercised by repeated-traversal, partial-read, shared-handle,
and error-then-retry tests in `tests/json_tape.rnx`, alongside the
two Rust handle tests ported 1:1.

Number parsing deserves a note: Rust accepts the token with
`parse::<i64>()` (fast path, magnitude tracked in u64 with overflow
detection) and otherwise `parse::<f64>()`, correctly rounded. The
rnx port keeps the same int fast path and the same token grammar,
but computes the float with an exact decimal-to-binary conversion
over base-2^32 limbs (round-to-nearest-even, subnormals included)
because rnx has no string-to-float parser. Token-level behavior that
falls out of the grammar (leading zero ends the int part, overflow
to infinity is `invalid number`, underflow rounds to signed zero)
matches the Rust branches, and error offsets are taken at the same
builder positions as the Rust `self.pos` at each failure point.

Port shape (`compiler/selfhost/runtime/lib.rnx`, appended after the
scanner): `JsonError`, `JsonDoc`, `TapeParseResult`, `TapeKeyIndex`,
`FloatBits`, `TapeHandleTable`, and the `JsonTape` facade (static
methods, following the scanner package shape). `parseTape` returns a
result holder instead of `Result` so no nullable payload is ever
read; `findKey` returns -1 for absent (Rust `None`); handle fast
paths return -1 for "no fast entry" (Rust `None`/`Option<u64>`).
The builder uses the 10a scanner through `JsonScanner.streamNext`
with the same 8192-entry pending compaction as `StructFeed`, so
invalid input follows the pinned mask rule from 10a.

Files: the port appended to `lib.rnx`;
`tests/json_tape.rnx` (ported tests), `tests/json_tape_oracle.rnx`
(diff dumps), `tests/json_tape_evidence.rnx` (gated dumps),
`tests/bench_json_tape.rnx` (perf smoke), `tests/tape_fixtures/`
(858 committed expectations plus 191 generated inputs). Suite count
goes from 12 to 36 tests (the tape bench skips when its document is
absent), passing from both the package directory and
`compiler/selfhost` with `--project runtime`.

Tests (`tests/json_tape.rnx`): 15 of the 16 Rust tests ported 1:1
(`typedStringRuns` deferred above), plus five additions:
`multiPassTraversalKeepsDocAlive`, `sharedHandlesBothTraverse`,
`errorThenRetry` (the `tryParse` text surface:
`json parse error: <msg> at offset <n>`, or
`json max depth exceeded` for depth errors, empty on success),
`invalidUtf8StringWritesInvalidPlaceholder`, and
`wordPackingMatchesRustLayout`. One Rust test is weakened to what
rnx can observe: `numericDocDoesNotRetainStringCapacity` asserts the
string pool is empty (Vec capacity has no rnx counterpart).

### Equivalence evidence

Dump format (shared by the Rust oracle and `JsonTape.dumpText`):
`OK nodes=<n> strings=<n> keys=<n> keyends=<n>`, one
`W<i> <16 hex digits>` line per word, `S:<hex of string pool>`,
`K:<hex of key pool>`, `E:<comma key ends>`, `WRITE:<canonical
text>`; on error, `ERR depth=<0|1> offset=<n> msg=<msg>` and
`ERRTEXT:<parse-error text>`.

The oracle is a small Rust binary under `target/10b-out/` that
`include!`s the real `json_scanner.rs` and `json_tape.rs` verbatim
with a thin `super::` scaffold (the `JsonSink` int/float/escape
helpers copied from `native/collections.rs`). It produced the
committed expectations in `tests/tape_fixtures/` (1,049 files):
dumps for all 667 scanner fixtures as tape inputs (`expNNNN.txt` —
byte soup included, so error offsets on invalid JSON are pinned
against the real builder over the mask-rule scanner) and 191
generated documents (`genNNNN.bin`/`.txt`: nested containers,
escapes, unicode, raw invalid-UTF8 string bytes, number edge forms
including i64/u64 boundaries, 40-digit ints, subnormal and overflow
exponents, duplicate keys, 300-key sorted objects, depth 63/64/65/70,
and a malformed-input set covering each error message). The oracle
test compares `dumpText` against every expectation; all 858 pass.
The gated harness `tests/json_tape_evidence.rnx` writes the same
dumps to `$RNX_10B_DUMP_DIR` when set (no-op otherwise) for diffing
against a fresh oracle run; verified byte-identical for all 858.

Regenerate: build with
`rustc --edition 2024 -O -o target/10b-out/oracle target/10b-out/oracle.rs`
(2024 for the let-chains in `json_tape.rs`), recreate the generator
from the case list in `tests/json_tape_oracle.rnx` if needed, and
rerun it. The committed expectations are the contract.

### Perf

Method: 727,773-byte generated document (`target/10b-out/bench.json`,
6,000 objects with nested values). Rust: oracle `bench` mode
(parse + canonical write x20). rnx: `tests/bench_json_tape.rnx`
under `rnx test` (JIT), same 20 iterations, prints elapsed ms; the
bench skips silently when the document is absent.

- Rust oracle (`rustc -O`): 20 iterations in 167-180 ms, about
  8-9 ms per build+write, roughly 85 MB/s.
- rnx port (JIT): 21 build+write iterations (one probe plus 20 timed)
  in about 4.0 s, about 190 ms per iteration, roughly 3.8 MB/s
  (about 21x the Rust oracle). The scanner-only bench on the same
  document is 63 ms for 20 scans, so most of the gap is tape building
  and writing, not scanning.

Object compaction ports the Rust in-place cycle permutation over the
segments (source, length, destination triples with a visited set),
rather than rebuilding the word array per object: a first version
that rebuilt a fresh prefix per object was correct but quadratic
(145 s for the bench above) and was replaced before landing. As with
the scanner (10a, about 9x), the scalar rnx port pays for dropping
SIMD and for per-byte array pushes instead of `Vec` extension;
error offsets and float bits are exact either way. If the JSON stack
later needs the throughput back, the levers are the same as in 10a
(SIMD intrinsics), plus pool-push batching and a wider scanner chunk.


## Third port: `value.rs` representation (done in 10d)

Survey of `compiler/runtime/src/value.rs` (1,718 lines at HEAD
955ef90). The Rust `Value` is an enum with 19 variants, asserted to
fit in 32 bytes. String-like and composite variants hold `Arc`
payloads (`Arc<str>`, `Arc<[Value]>`, `Arc<EnumVal>`,
`Arc<ClosureVal>`, `Arc<RangeVal>`, `Arc<ErrorVal>`); array and
object variants hold plain ids (`Array { id }`, `Obj { slot, epoch }`,
`GenRef { slot: Option, epoch }`). There is no tagged-word or
serialized layout anywhere in the file: the enum discriminant and
Arc pointers are in-memory only, so a byte-level contract has to be
defined by the port and pinned against the real enum by an oracle.
The rest of the file is four pure helpers (`type_tag`, `truthy`,
`display`, `value_digest`), the pretty printer over a
`PrettyCtx` (module descriptors plus the arena, array and generic
map tables), the `Arena` and `ArrayTable` slot tables behind the
`Shared<T>` mutex fast path, `GenericMapState` list logic, and the
`MapTable`/`GenericMapTable` handle tables. `machine/builtin_json.rs`
(189 lines) splits into pure value logic (`gmap_key`, with NaN key
canonicalization; `typed_to_value` except its `Nested` arm;
`json_write` over the tables) and machine-coupled logic
(`json_from_tape` allocates through `new_array`/`shared` and the
json map/ref registries; `json_release_ref` cascades into
`drop_value`). The `shared` helper itself lives in
`machine/builtin.rs` but is table logic only (retain arena/array
children, recurse enum payloads, rebuild closures over heap
captures), so it ports with the context below.

Port shape (appended to `lib.rnx`):

- `RtValue` is an explicit tagged record: a tag word (Rust
  declaration order, 0 to 18), four payload/bit slots (i64, u64 and
  f64 bit patterns ride in `Int`, as in the tape port), a byte array
  for string-like payloads, an item array for struct fields, enum
  payloads and closure captures, and one text slot (error messages).
  `RtValues` carries the constructors, `truthy`, `type_tag` over
  caller-supplied class/enum name tables (Rust takes a whole
  `Module`), `display`, `digest`, scalar conversions (float and
  f32 bit patterns, code points through `char::from_u32` rules),
  and the canonical word codec. Per variant the encoding is the
  tag followed by its payload slots in declaration order; strings
  pack little-endian into words; struct, enum and closure children
  encode recursively after a count word. Heap identity is modeled
  by explicit ids (array ids, arena slots with epochs, string
  bytes), never by pointers: two values compare equal on exactly
  the fields the Rust enum compares, and Arc allocation sharing is
  not modeled (no ported test observes it). `sizeof(RtValue)`
  folds to 80 under the rnx slot layout (16-byte header plus eight
  slots), against the Rust 32-byte bound; the difference is the
  modeling cost and is pinned by a layout test.
- `RtArena` and `RtArrayTable` are explicit-parameter analogues of
  the Rust tables: same free-list (LIFO) reuse, epoch bumps,
  refcount arithmetic, and the release edge cases (a count of zero
  still frees the slot; the branch is unreachable through the
  public API today and kept for fidelity). Callback accessors
  (`with_live`/`with_fields`) become direct accessors returning the
  live entry (`elemsOf`, `fields` copy-or-reference as documented
  per method) because the single-threaded model has no claim to
  make. `GenericMapState` ports over entry lists with linear
  lookup: the Rust hash index is unobservable, insertion order is
  the entry order, and set-after-delete appends a fresh entry
  behind the inactive one, exactly as the index removal does.
  `RtGenericMapTable` keeps the id-plus-one handle arithmetic.
- `RtJsonContext` holds the arena, array table, generic map table,
  the json map/ref registries and a `dropped` sink, and implements
  `sharedValue`, `newArray`, `gmapKeyOf`, `jsonFromTape`,
  `typedToValue`, `retainRef`, `releaseRef` and `jsonWrite` over
  them. `releaseRef` records values the Rust machine would drop
  into the sink instead of calling `drop_value` (dtor/deinit runs
  and arena releases stay machine glue). String conversion on
  tape and typed boundaries uses a Rust `from_utf8_lossy`
  implementation (maximal-subpart replacement), pinned by corpus
  below.
- `RtJson.splitTypedDesc` and `RtJson.parseTyped` close the 10b
  deferral list: the `Cursor` port (raw strings with surrogate
  pair handling, the number grammar with the i64 fast path and
  the exact decimal-to-f64 conversion from 10b, literals, and
  container-end scanning for `Nested` values over `JsonTape`),
  plus `RtTypedVal`. The Rust test `typed_string_runs` ports 1:1.

Deferred, named: `pretty` and `PrettyCtx` rendering (needs module
class/field/namespace descriptors and color handling, a separate
slice over descriptor tables); the `Shared<T>`/`HeapGuard` fast
path, thread token and slow-lock counters (substrate threads; the
two Rust thread tests over it stay Rust-only, and the sole-owner
test ports with its operation sequence only); `MapTable` over
`NativeMapState` (native collections substrate); machine/exec
integration (the `drop_value` runs, `json_refs` inside a real
`Machine`, the `__rnx_json_parse_typed` dispatch and C-ABI
callers); TLS/global registry forms (P2).

Equivalence evidence:

- The oracle is a small Rust crate under `target/10d-out/` that
  `include!`s the real `value.rs`, `json_scanner.rs`,
  `json_tape.rs` and `machine/builtin_json.rs` verbatim behind a
  thin scaffold (a mini `Machine` with the same table fields,
  `shared`/`new_array` copied from the machine sources, and a
  `digest_pub` shim calling the real private `value_digest`).
  Edition 2024, `lir` as a path dependency. It produced the
  committed corpus in `tests/value_fixtures/` (2,061 files):
  244 value dumps (`expNNNN`, covering all 19 tags, wide-int and
  float edges including NaN payloads, signaling NaNs, subnormals
  and negative zero, f32 bit patterns, bool/char-adjacent scalar
  edges, unicode and control strings, deep nesting past the
  digest cap, plus 140 generated values) with their oracle-encoded
  words (`wordsNNNN`); 1,185 `from_utf8_lossy` cases (all single
  bytes, lead-byte sweeps, 400 seeded random byte strings);
  24 tape-to-value cases (`tapeNNNN`, including invalid-UTF-8
  string and key bytes); 32 typed-decode cases (`typedNNNN` with
  `.bin` inputs and `.desc` descriptors, covering every error
  message of the cursor and nested containers); and 244
  `gmap_key` cases (`gkeyNNNN`).
- Always-on: `tests/value_oracle.rnx` decodes every oracle words
  file and compares the dump byte for byte (244), recomputes every
  lossy case (1,185), and rebuilds every tape, typed and gkey dump
  (24, 32, 244). Corpus sizes are asserted exactly.
- Cross-decode both directions: the gated harness
  `tests/value_evidence.rnx` (`RNX_10D_DUMP_DIR`) re-encodes every
  value and rewrites every dump; all 1,973 emitted files are
  byte-identical to the committed fixtures. The oracle `decode`
  mode then reads the rnx-encoded words files, reconstructs real
  Rust `Value`s, and reproduces the oracle dumps for all 244
  cases. Round-trip identity holds in both directions.
- Ported Rust tests 1:1: `display_composite_exact`,
  `replace_field_returns_old_once`, `active_entries_skips_deleted`
  (value.rs) and `typed_string_runs` (json_tape.rs), plus the
  sole-owner arena/array sequence without its counters.

Regenerate the corpus: build the oracle with
`CARGO_TARGET_DIR=$PWD/target/10d-out/cargo-target cargo build
--release --manifest-path target/10d-out/oracle-crate/Cargo.toml`
(edition 2024, for the JSON tape let-chains) and run its `gen`
mode into `tests/value_fixtures/`; recreate the crate source from
the description above if `target/10d-out/` was cleaned. The
committed fixtures are the contract.

Findings worth keeping:

- The Rust digest assigns UInt and Pointer the same tag code (10).
  The port replicates it; the unit test pins the collision.
- rnx has no float remainder operator, so the f32 display helper
  strips a trailing `.0` from the shortest rendering instead of
  testing `fract() == 0.0`; the corpus (integral, subnormal and
  non-finite f32 values) verifies the equivalence.
- A first bench checksum mismatch traced to display length units:
  Rust `String::len()` counts bytes, rnx `String.length()` counts
  characters. The bench now folds byte length on both sides.

Perf:

Method: 20,000 iterations over the 244-value words corpus, per
iteration decode, re-encode, digest, truthy classify and display;
checksum folds digest xor plus word count, truthy bit and display
byte length. Rust: oracle `bench` mode over the same words files.
rnx: `tests/bench_value.rnx` under `rnx test` (JIT); the timer
starts after corpus load on both sides, and the checksums agree
exactly (`6763e7b086ca6343`).

- Rust oracle (release): 20,000 iterations in 8-9 ms.
- rnx port (JIT): 20,000 iterations in 89 ms, about 10x the Rust
  oracle, dominated by per-value allocation in decode/display.

Files: the port appended to `lib.rnx` (+3,188 lines);
`tests/value.rnx` (401 lines, ported and behavior tests),
`tests/value_oracle.rnx` (318), `tests/value_evidence.rnx` (260),
`tests/bench_value.rnx` (108), `tests/value_fixtures/` (2,061
files). Suite count goes from 36 to 65.

## Slice 10e: P2 thread-local statics (landed)

`threadlocal let name: Type = initializer;` as a statement, lowering
through new `Instr::TlsLoad` / `Instr::TlsStore` instructions to the
substrate calls named in the P2 status note above. The lowering
mirrors the existing function-local `static let` path (`StaticAlloc`
value plus flag slots, lazy-init branch, retain/release on store,
assignment writeback), with three differences: the flag and value
cells ride in the per-thread slot table instead of the process-wide
static cells, the initialization branch runs once per OS thread
instead of once per process, and assignment writeback goes through
`TlsStore` for threadlocal variables. Slot indices come from the
same allocator as static slots, so the runtime map keys never
collide with anything else (the two tables are separate).

Semantics as implemented:

- The initializer expression evaluates on the first execution of
  the declaration on each OS thread. Later executions on the same
  thread load the stored value, including assignments made by
  earlier calls. Reads inside one invocation use the local copy,
  as with `static let`.
- `Thread.spawn` tasks run on pooled OS threads, so a task that
  lands on a previously used pool thread sees that thread's value;
  a brand-new OS thread initializes fresh. Main-thread values are
  never visible to workers.
- Restrictions, all `E108` with spans: `threadlocal const`,
  `threadlocal static`, missing initializer, destructuring forms,
  class members, and the `static let` type bans (tuple, range,
  vector, void, struct). The semantic walker also rejects a
  threadlocal declaration parsed without mutability and a declared
  `Void` type. There is no escape lint (see the P2 status note).
- The interpreter (`machine/exec.rs`) keeps its threadlocal slots
  in a Rust `thread_local!` map keyed by slot, so simulated threads
  on one OS thread share interpreter slots; native codegen is the
  reference behavior.
- Freestanding builds fall back to a fixed 256-slot global array
  in `native/common.rs`; hosted and wasm builds use the
  `thread_local!` map.

Tests: five parser cases (accept, const, missing initializer,
`threadlocal static`, class field), two LIR lowering cases (TLS
cells emitted with no shared static cells touched, tuple type
rejected), one JIT execution test per backend (persistence across
calls on one thread), one runtime unit test (slot isolation across
a spawned OS thread), and end-to-end `rnx run` (Cranelift JIT) and
release `rnx build` (LLVM) programs spawning real `@std/sync`
threads. The thread test is barrier based, not sleep based: two
workers claim distinct markers through an `AtomicInt`, write them
through one declaration site, rendezvous at a `Barrier`, then read
the same site back; a shared slot makes exactly one worker read
the other's marker. It runs 25 rounds plus main-thread persistence
and fresh-init-on-new-thread assertions on both backends. The
manual example in Concurrency and Threads prints `1 1 1` for the
main thread and two workers, which is the isolation property in
one line.

Files: `compiler/frontend/src/token.rs` and `ast.rs` (keyword and
`Stmt::Var.is_threadlocal`), `parser.rs`, `semantic/walker.rs`;
`compiler/lir/src/instr.rs` plus lowering (`lower/stmt.rs`,
`lower/mod.rs`, `lower/builder.rs`) and pass mirrors (`opt`,
`accum`, `verify`, `escape`, `arc_opt`, `temp_sweep`,
`codegen_hash`); `compiler/cranelift` and `compiler/llvm` declare
and call `__rnx_tls_load` / `__rnx_tls_store` (runtime ids, JIT
symbols, instruction lowering); `compiler/runtime/src/native/common.rs`
(substrate plus unit test) and `machine/exec.rs` (interpreter);
`compiler/cli` gained only the forced compile-preserving arms (AST
hash field, LIR stream tags 69/70). Website: a Thread-local statics
section in manual 14. The full change is 728 insertions across 38
files including tests and docs, against the 400-600 estimate for
P2a: the estimate did not price the second backend's symbol
plumbing, the interpreter arm, or the CLI stream mirror.

Verification: `package(frontend) and kind(lib)` (1,422),
`package(lir) and kind(lib)` (155), `package(runtime) and
kind(lib)` (380), `package(cli) and kind(lib)` (217), both JIT test
binaries (101), the ten new threadlocal tests, `rnx test
--project runtime` (65), and the end-to-end program on both
backends, default jobs and `--jobs 2`.

## Slice 10f: registries collapsed onto the TLS substrate (landed)

Each collapsed registry follows the landed 10e pattern: one
function-local `threadlocal let` declaration site inside a single
accessor function, initializer evaluated lazily per OS thread, the
heap object behind the accessor carrying the per-thread state.
Registry by registry:

- `TapeHandleTable` fast slot (collapsed). The per-instance
  `lastId`/`lastSerial` hint is gone. `tapeDocSlot()` returns the
  thread's `TapeDocSlot` (table serial, entry id, doc serial), the
  analogue of Rust `TLS_DOC` holding `(id, Weak<DocEntry>)`:
  materialize and resolve remember into it, `materializeFast`,
  `releaseFast` and the new `resolveFastRoot` validate it against
  the table (a stale slot misses once the entry is removed, exactly
  as a dead `Weak` fails to upgrade), and `retain` gained the Rust
  fast path (its slow path still does not remember, as in Rust).
  `resolveRoot` now remembers before the bounds check, matching
  `tape_resolve`; the 10b port remembered only on success, which
  was observable only through a fast path after a failed resolve.
  Entry ids, refcount arithmetic, the refuse-at-one fast release,
  and the 5d39dd9 multi-pass invariant are unchanged. The table
  itself stays an explicit instance: Rust `TAPE_DOCS` is a
  process-global locked registry, so the shared form is
  `TapeHandleTable.shared()`, a `static let` global instance in
  the Rust shape. Two documented gaps against Rust: `shared()`
  has no mutex (the Rust lock is substrate; callers must not
  mutate the shared table concurrently from several threads, and
  the tests phase accesses across joins), and entry ids are a
  per-table counter where Rust draws them from the global
  `NEXT_DOC_ID` (explicit instances are separable registries by
  design; `shared()` is the one global id space). Table identity
  for the slot guard comes from `AtomicInt.byId(761010001)`,
  the `NEXT_DOC_ID` analogue for tables only.
- `TapeKeyIndex` intern cache (collapsed as a memo, index stays
  per-document). Rust `key_index` is per-`JsonDoc`, rebuilt lazily
  by `intern_key`; the 10a survey line calling it a thread-local
  cache was wrong, and the per-document hash index (with the
  FNV-1a `keyHashOf` keys and first-seen ids) is unchanged. What
  TLS adds is a one-entry memo in `internKey`: `tapeInternSlot()`
  returns the thread's `TapeInternSlot` (document, index
  generation, hash, key id, hit count). A hit requires document
  identity, a matching index generation (`clear()` bumps it), the
  hash, and key-byte equality, so the memo can never return a stale
  id or skip inserting into the index: it is populated only after
  the index lookup or insert that establishes the id. The slot
  strongly retains the last interned document on each thread (one
  document bound). Dumps are unchanged (see equivalence below).
- `RtJsonContext` registries (TLS form added, explicit form kept).
  Rust keeps the arena, array table, generic map table and the
  `json_maps`/`json_refs` registries as per-`Machine` fields over
  the `Shared<T>` tables, which are cross-thread visible by
  design (handles produced on one thread are used on another), so
  the tables and registries must stay explicit/shared state; a
  threadlocal table would collide ids across threads. The
  collapsed form is `RtJsonContext.current()`: a threadlocal
  context with its own tables, the machine-per-thread analogue.
  Explicit contexts remain the shared form (several contexts on
  one thread, or one context used by several threads under caller
  synchronization). Within `current()`, the json map/ref
  registries are per-thread because the context is.

Tests (`tests/threads_tls.rnx`, 7 new tests, suite 65 to 72): real
`Thread.spawn` workers with barrier phases and `AtomicInt` result
slots, no sleeps, following the 10e precedent (same declaration
site before and after the barrier, per-spawn freshness never
assumed because pooled threads keep their TLS values). Same-thread
tests pin fast-path semantics, slot identity, intern memo hits and
clear invalidation, and `current()` persistence plus registries
cleanup. Worker tests pin: doc-slot fast paths complete
independently per worker (511 code), the shared table resolves
cross-thread while the main thread's slot is untouched, intern
memo hit deltas (3 per worker) and first-seen ids are per-thread,
and `current()` contexts allocate disjoint handle pairs with
per-thread registry deltas. A worker's handles are asserted in
the 1..2 range its own freshly cleaned table produces, which is
what a process-global context would break.

Mutation check (performed and reverted): all three `threadlocal
let` sites replaced by `static let`, `threads_tls` run twice. Both
runs: the four worker tests fail deterministically (each worker
observes the other's slot values) and the three same-thread tests
pass, exactly the isolation property. The mutation was reverted
by hand (no checkout) and the suite re-verified green.

Equivalence: `rnx test --project runtime` passes 72 tests. Gated
evidence rerun and compared file by file against the committed
fixtures: `RNX_10B_DUMP_DIR` emits 858 tape dumps, 0 mismatches
against `tests/tape_fixtures/`; `RNX_10D_DUMP_DIR` emits 1,973
files, 0 mismatches against `tests/value_fixtures/` (the emitted
words files are byte-identical to the committed oracle words, so
the 10d cross-decode direction carries over unchanged).

Perf (bounded `rnx test` bench singles, before and after on this
machine, generated 1,171,965-byte tape document in place of the
absent 10b bench file): tape build+write 20 iterations 5.4-5.8 s
before, 4.1 s after (no regression; the parse path does not use
the intern memo, so treat the delta as load variance with a
parallel agent active). Value bench (20,000 iterations) 85-93 ms
before, 87-92 ms after, against the 10d baseline of 89 ms.

Files: `lib.rnx` edits (slot classes and accessors, handle-table
fast paths, intern memo, `current()`, generation counter),
`tests/threads_tls.rnx` (new), this README section. No Rust
sources touched; no new substrate gap found (the missing mutex
around `shared()` is named above as port work, in the `native/sync`
slice, not a substrate gap).

## Slice 10g: P3 `#[GlobalAllocator]` registration (landed)

`#[GlobalAllocator]` on one class with static
`alloc(size: Int, align: Int): Int` and
`free(ptr: Int, size: Int, align: Int): Void` methods. The
compiler registers the pair with the existing
`rnx_set_allocator` hook (`native/common.rs`) at program entry,
before the entry function runs. No runtime change was needed:
the hook already has install-once semantics, the
`AlreadyInstalled` / `TooLateAfterFirstAlloc` /
`IncompletePair` diagnostics, and both dispatch paths
(`alloc_dispatch` / `free_dispatch`), so every `rnx_alloc` and
`rnx_free` block routes through the registered pair and blocks
allocated before registration never exist in practice (the hook
refuses a late install instead of mixing allocators).

Semantics as implemented:

- Registration timing: native entry points install before the
  first user allocation. The Cranelift JIT installs inside
  `Jit::call` (the path `rnx run` and the `rnx test` harness
  use), once per `Jit` instance. The LLVM object glue calls
  `rnx_set_allocator` in the synthesized `main` before
  `rnx_init` and before the entry wrapper. The LLVM JIT
  installs in `Jit::call` on first use. Allocations the host
  made before entry (Rust-side argument setup and the like)
  are not dispatched through the hook at all; the first
  `rnx_alloc` dispatch in the program already sees the custom
  allocator. The install is process-wide and set-once through
  the runtime hook, so embedders running several programs in
  one process reset between programs (the existing
  `reset_allocator` embedder API, as the arena tests already
  do).
- Recursion: once installed, the allocator's own rnx
  allocations dispatch through itself. `alloc`/`free` must
  therefore be backed by substrate that does not dispatch
  (`malloc`, a preallocated arena, or runtime calls that use
  the Rust allocator), and any counter handle creation must
  happen behind a plain flag that routes early calls around
  the counter until the handle exists. The test programs use
  exactly that shape (a mode-coded accessor over
  function-local statics: arm first, count after). The manual
  states both rules.
- Failure: `alloc` returning 0 is fatal today. Verified on
  both backends with string and array creation: `rnx_alloc`
  returns null and the JIT/LLVM creation paths dereference
  the block without a null check (SIGSEGV, exit 139). There
  is no catchable allocation-failure error yet; a checked
  failure path is follow-up work in the creation sites, not
  in the hook.
- Threading: the pair is called from every allocating thread
  with no lock held. The interface contract (stated in the
  manual) requires concurrent-call safety in both methods and
  `free` accepting blocks allocated on other threads. The
  counting test allocator meets it with `@std/sync` atomic
  cells behind the arm flag.
- Not covered: the interpreter (`run_source` / comptime
  execution) and the Cranelift dev hot-reload path
  (`resolve_entry` + `invoke`) do not install the allocator;
  programs run there keep the default allocator and allocator
  side effects (counters) stay at zero. Native entry points
  above are the supported paths. The freestanding build uses
  the same hook shape; nothing freestanding-specific was
  added.

Deviations from the 10a sketch, with reasons:

- No new IR instruction and no new `Module` field. The CLI
  LIR cache stream serializes functions but not new module
  fields, and a new instruction variant needs CLI stream arms;
  `cli/` is outside this slice. Registration instead rides on
  a synthesized public LIR function
  `__rnx_global_allocator_init` holding two `ClosureNew`
  references (alloc, then free) and a
  `__rnx_set_global_allocator` builtin call, following the
  `__rnx_hw_register_code` precedent. `is_pub` keeps it alive
  through dead-function elimination, function ids ride the
  existing stream encoding, and the shake remap keeps them
  correct after dead-function removal. Backends read the two
  function ids at entry time and emit the `rnx_set_allocator`
  call themselves; the synthesized body also compiles (the
  builtin handlers mirror `hw_register_code`) but is never
  executed, because executing it would allocate closure
  objects before the install and trip the hook's too-late
  guard. Both backends gained the builtin to their
  `check_supported` allowlists so the body type-checks.
- Desugar lifts static methods out of the class into
  top-level functions (`Counting.alloc`) before semantic
  check and LIR lowering, so members no longer hold the
  statics at those stages. Frontend validation accepts both
  shapes (a declared static member pre-desugar, or the lifted
  top-level function post-desugar, with an instance method in
  the class rejected as not static); LIR lookup goes through
  `fn_index` with the class method map as fallback.
- The slice brief described the attribute on "a static
  holding an Allocator-interface value". rnx has no mutable
  module-level statics and class static fields are rejected
  (the P2 finding), so the 10a shape stands: the attribute is
  on the class, the interface is its two static methods. A
  `free` with no return annotation counts as `Void`.
- The selfhost frontend/LIR ports (`compiler/selfhost/semantic`,
  `compiler/selfhost/lir`) were not updated in this slice;
  they lag the Rust frontend by one attribute until their
  next port pass.

Validation (all E108 with spans, `KNOWN_ATTRS` registration
in `macros.rs`, program-wide scan in `semantic/walker.rs`):
only on classes, no arguments, at most one per program,
non-generic, both methods present, static, exact signatures
(no defaults, no `throws`, not async, no type parameters).

Finding (pre-existing, not fixed here): in the Cranelift JIT,
`let p = unsafe { malloc(n) }` compiled the foreign result as
an `Any` value (the disassembly shows the result discarded
and `rnx_any_retain(0)` / `rnx_any_unbox(0)` calls instead),
so the allocator saw address 0 and the program crashed at the
first allocation site. The statement form
(`let p: Int = 0; unsafe { p = malloc(n); }`) compiles
correctly. The manual example and every test program use the
statement form. Worth a separate look at unsafe-block
expression typing in LIR lowering.

Tests and evidence:

- Frontend: 7 cases in `tests/suites/global_allocator.rs`
  (valid, duplicate, missing `free`, instance method, wrong
  signature, on a function, with an argument).
- LIR: synthesized registration function carries the alloc
  and free ids in order; absent attribute synthesizes
  nothing (`compiler/lir/tests/lower.rs`).
- Execution, both backends (`jit_global_allocator_counting`,
  `llvm_global_allocator_counting`): a malloc-backed counting
  allocator; the program asserts its scoped work allocates
  and frees balanced, nonzero counts. Exact-sequence probes
  run by hand (bounded): counting program delta 26 allocs /
  23 frees on Cranelift JIT and on the LLVM release binary
  (3 blocks live at the snapshot: the string, the box, and
  one temporary); two worker threads allocating concurrently
  delta 106 / 104 on both backends (2 live thread handles),
  deterministic across runs because the counters are atomic
  cells and the bounds are per-iteration lower bounds.
- Mutation check: the counting probe with the attribute line
  removed prints deltas 0 / 0 and returns its failure code,
  so a silently ignored registration fails the e2e loudly.
- Failing allocator (always returns 0): both backends crash
  with SIGSEGV at the first string/array creation, as
  recorded under Failure above.
- Tiers: `package(frontend) and kind(lib)` +
  `package(lir) and kind(lib)` + `package(runtime) and
  kind(lib)` (1,957 tests), `package(cranelift)` +
  `package(llvm)` (180 tests), the 11 targeted
  global-allocator tests by name, and `rnx test --project
  runtime` (72 tests, bounded) all pass. Programs without
  the attribute are unchanged: no registration function is
  synthesized and dispatch keeps the default path.

Docs: manual 24 ("Allocation Arenas") gained a "The global
allocator" section with the interface contract, timing,
recursion and threading rules, the failure behavior, and a
complete counting example verified under `rnx run`.

## Slice 10h: `native/common` arena/freelist core port (landed)

Survey of `compiler/runtime/src/native/common.rs` (2,680 lines at
HEAD 5dfc533c), split three ways:

- Pure arithmetic, ported in `RtAllocLogic`: header pack/unpack and
  `header_offset`, `align_up_addr`, freelist size-class/span/
  high-water/batch rounding, `install_decision`, `plain_release_step`.
  Rust `Option` becomes `-1` (class, span-for-size) or a holder.
- Logic over substrate, ported as classes: `RnxArena` bump/reset/
  generation/track (`RtBumpArena`), and the freelist hook pair
  (`RtFreelist` over `RtFreelistGlobal` plus `RtFreelistCache`):
  class routing, cache pop/push, take-all/take-some, global
  splice/take, refill chains, the overflow drain-half rule, and the
  `live_add` pending flush at 256 into a shared `AtomicInt` cell
  (`byId(761020001)`, the `LIVE_ALLOCS` analogue).
- Substrate, not ported: `std::alloc` chunk/block storage (here
  `rtSysAlloc`/`rtSysFree`: malloc with the base pointer stashed
  below the aligned block, the 10g counting-allocator shape; invalid
  layouts return 0 exactly where Rust `Layout` fails), the per-class
  `Mutex` globals (one explicit `RtFreelistGlobal`; callers
  serialize, as the Rust arena contract already states for its own
  instances), the Rust `thread_local!` cache (one explicit cache
  per `RtFreelist`; its TLS-destruction branches become the
  `allocFnFallback`/`freeFnFallback` entry points, and thread-exit
  draining is the explicit `drainCacheToGlobal`), `__rnx_tls_*`
  (10e substrate), `rnx_alloc`/`rnx_free` header stores and the
  atomic retain/release counts (collections substrate; only the
  pure `plainReleaseStep` arithmetic ports), string bodies,
  `fmt_float`, and the CPU feature probe.

Port shape (appended to `lib.rnx`, +724 lines after fmt): the
substrate calls are module-private `rtSysAlloc`/`rtSysFree` plus
link read/write helpers over `Pointer<Int>`; the freelist link
lives in the first word of each block, exactly as in Rust, with
address 0 as the null sentinel. `RtBumpArena.destroy` releases the
chunks and bricks the instance (the Rust C API frees the arena
object itself; the ported tests assert the bricked behavior).
Installed-path form: `installed_allocator_check.rnx` at the
package root is a `#[GlobalAllocator]` freelist in rnx over raw
malloc-backed head/count cells and the same `RtAllocLogic`
arithmetic, in the 10g recursion-safe shape (mode-coded static
`Int` cells, no heap objects on the alloc/free path). It is not in
`tests/` on purpose: the test harness compiles every `tests/` file
into one program, so a `#[GlobalAllocator]` there installs for
sibling tests too (verified during this slice: the two
worker-thread TLS tests fail under it with `rnx_release on zero
count`, and pass once the file moves out). Run it directly:
`rnx run installed_allocator_check.rnx` from the package directory
(exit 0 on Cranelift JIT; the LLVM `rnx build` binary also exits
0). Its raw-cell form is single-threaded by construction; the
lock is the named gap against the Rust per-class mutex globals.

Unsafe-expression fix (compiler/lir, both backends): the 10g
finding traced to `lower_expr_unsafe` in
`compiler/lir/src/lower/expr.rs`, which lowered the block as
statements and then emitted a `Null` constant, discarding the
block value. `let p = unsafe { malloc(n) }` therefore typed `p`
as managed/Any (reproduced before the fix: E108 on the foreign
call argument). The fix follows the switch-case block pattern:
lower all but the last statement as statements, lower a trailing
expression statement as the block value (preserving its type),
and keep the `Null` result for empty or non-expression tails.
Regression tests in both JIT suites use the exact 10g shape
(expression form, statement form, and a multi-statement block
ending in an expression): `jit_unsafe_expr_foreign_result` and
`llvm_unsafe_expr_foreign_result` pass. The deviation from the
slice brief (which named `compiler/cranelift`) is deliberate: the
typing decision is made in shared LIR lowering, so one fix covers
both backends; the LLVM test is the parity evidence.

Deferred, named:

- Interpreter/dev-path registration (item 3): `run_source`
  (`compiler/cli/src/lib.rs:276`) and `resolve_entry`
  (`compiler/cli/src/lib.rs:268`) never install the allocator,
  and the Cranelift dev path reaches `invoke`
  (`compiler/cranelift/src/jit/mod.rs:637`) without the `Jit::call`
  install. The fix belongs in `cli/` (install after lowering in
  `run_source`, and on the dev entry path), which is outside this
  slice. Until then those paths keep the default allocator.
- Checked allocation failure (design only, per brief): Rust
  creation sites already check `rnx_alloc` null and propagate it
  (for example `native/collections.rs:3261` checks and returns
  null; array growth at line 3312 panics on null), and the null
  chain ends at backend-generated creation code that dereferences
  without a check (SIGSEGV, the 10g finding). Two designs: (A)
  panic inside `rnx_alloc` when dispatch returns null for a valid
  layout (`native/common.rs:517`), keeping the early null returns
  for oversize/invalid layouts that are contractual today; (B)
  null checks at every backend creation site (object, array,
  string, Any box) in `compiler/cranelift/src/jit/compile.rs` and
  `compiler/llvm/src/codegen/`. Recommendation: A, as its own
  slice with a full-tier null-caller audit, because B repeats the
  check at many sites and A converts the segfault into the true
  failure point. No prototype landed: A changes the embedder
  visible `rnx_alloc` contract, and `compiler/runtime/` is outside
  this slice's scope (item 3 was the only runtime allowance, and
  it deferred to `cli/`).

Equivalence evidence:

- Oracle: `target/10h-out/oracle` (gitignored; sources kept,
  binary and generated dumps removed after this slice) includes
  lines 242-1356 of the real `native/common.rs` verbatim plus
  `plain_release_step` (lines 1422-1427), behind two stubs
  (`rnx_panic` panics if called, `heap_untrack` no-op; neither is
  reached by the oracle sequences). Recreate: copy those ranges
  into a `mod common` with the std imports, add the driver from
  the description here, `rustc --edition 2021 -O`.
- Dumps (committed in `tests/common_fixtures/`, 909 lines):
  `pure.txt` (class/span/header-offset/header/install/release
  sweeps), `arena.txt` (bump/chunk/reset/track/generation-wrap
  script), `freelist.txt` (direct-routing script mirroring the
  Rust test, the 140-block overflow sequence, and a 400-op LCG
  churn with per-class global/cache counts at checkpoints).
  Normalization: arena addresses print as chunk index plus offset
  relative to that chunk's first allocation (absolute padding
  depends on chunk-base alignment, which is malloc history, not
  logic); freelist addresses print as first-seen ids. The LCG
  churn stays inside freelist classes (size at most 16384, align
  at most 8) because direct-route reuse after free-to-malloc is
  malloc history; direct routing itself is pinned by the phase-1
  fixed script. `tests/common_oracle.rnx` recomputes all three
  dumps and compares byte for byte; the gated direction
  (`RNX_10H_DUMP_DIR`) was diffed against a fresh oracle run:
  0 mismatches on all three files.
- Ported Rust tests 1:1 in `tests/common_core.rnx` (12 tests):
  `install_decision_matrix`, `plain_release_step_...`,
  `arena_bump_chunks_and_reset_rewinds_first_chunk`,
  `arena_generation_and_tracked_log`,
  `freelist_class_boundaries_and_align_routing`,
  `freelist_direct_routing_and_reuse`,
  `freelist_overflow_drains_half_and_keeps_warm_cache`,
  `freelist_churn_balance_and_retained_cache` (10,000 iterations),
  `oversize_request_fails_...` (mask plus substrate guard; the
  `rnx_alloc` half stays Rust), plus header round-trips, an
  explicit drain/fallback test replacing the Rust cross-thread
  and thread-exit tests (explicit-instance model), and the live
  flush. The Rust hook-install tests stay Rust-side: the hook is
  substrate, and the installed rnx allocator above covers the
  rnx-side path.

Perf: same op sequence on both sides (2,000 held class-1 blocks
freed, 200,000 churn alloc/free pairs of 56 bytes with every 97th
kept up to 128, 50,000 arena bumps of 48 bytes; `tests/bench_common.rnx`
against the oracle `bench` mode): Rust oracle 1-2 ms,
rnx port 38 ms on this machine (checksum stable across runs;
`cached=2016`). The fill loops dominate both sides (memset in
Rust, per-byte `Pointer<Byte>` writes in rnx), so read the ratio
as an upper bound on the bookkeeping gap, not a pure allocator
throughput ratio.

Files: `lib.rnx` (+724), `tests/common_core.rnx` (327),
`tests/common_oracle.rnx` (358), `tests/common_fixtures/` (3
files), `tests/bench_common.rnx` (77),
`installed_allocator_check.rnx` (265), `compiler/lir/src/lower/expr.rs`
(unsafe-expression value fix), JIT regression tests in
`compiler/cranelift/tests/jit.rs` and `compiler/llvm/tests/jit.rs`,
this README section. Verification: bounded `rnx test` in the
runtime package (86 passed: 72 prior + 12 ported + oracle + bench),
`package(lir) and kind(lib)` (155), both JIT binaries (105), the
installed-allocator program on JIT and LLVM, `rnx fmt --check` on
the touched rnx files. One load-related rerun during the slice
(a threads_tls single failed once under parallel-agent load and
passed on the rerun with no other change already covered above;
the deterministic failures traced to the harness-program
allocator, fixed by moving that file).

## Slice 10i: P4 `#[PanicHandler]` registration (landed)

Survey of the panic path before coding. Every runtime panic goes
through `rnx_panic(msg_ptr, msg_len)` in `native/io.rs`: it builds the
message text, records an export trap when inside an export wrapper,
prints `rnx panic: <msg>` to stderr, optionally prints a backtrace,
and aborts. `rnx_panic_str` delegates to it. No location and no
thread identity travel with the message, so the handler signature is
the message alone. The rnx-level triggers `PanicIf!` and uncaught
`throw` are a separate mechanism (the throw/ErrorVal path) and are
not touched. A real runtime panic in rnx code is an array index out
of bounds, which reaches `rnx_array_get` and then `rnx_panic`. No
existing registration hook fit: the allocator hook takes a pair and
owns its own dispatch, and the issue-handler slot in
`native/interrupt.rs` is hardware-interrupt machinery. The slice
therefore adds one small hook next to `rnx_panic`, mirroring
`rnx_set_allocator`: `rnx_set_panic_handler`, set-once, addr stored
in an atomic, with an embedder `reset_panic_handler` beside
`reset_allocator`.

Semantics as implemented:

- Signature: one free function `fn name(msg: String): Void` (a
  missing return annotation counts as `Void`), marked
  `#[PanicHandler]`. Validation is E108 with spans in the semantic
  walker, in the GlobalAllocator style: only on free functions (a
  desugared static-method lift is rejected by its dotted name), no
  arguments, at most one per program, no type parameters, no
  `throws`, not async, not a macro, exactly one `String` parameter
  with no default.
- Registration: a synthesized public LIR function
  `__rnx_panic_handler_init` holds one `ClosureNew` reference to the
  handler and a `__rnx_set_panic_handler` builtin call, following
  the 10g shape. The body compiles but is never executed (executing
  it would allocate a closure object before install). Backends read
  the handler id at entry time: the Cranelift JIT installs inside
  `Jit::call` and the LLVM JIT on first call, both before the
  allocator install; the LLVM synthesized `main` calls
  `rnx_set_panic_handler` before `rnx_set_allocator` and before
  `rnx_init`. Installing the panic handler first means a failure in
  the allocator install itself dispatches through it.
- Dispatch: `rnx_panic` consults the handler after the existing
  export-trap record and before the default print. The runtime
  builds a fresh rnx string from the message (through the normal
  allocator; a null result falls back to the default path) and calls
  the handler on the panicking thread. Handler state is process-wide
  (the handler pointer), with a thread-local in-handler flag.
- Noreturn expectation: the handler is expected not to return. If it
  does, the runtime prints the default `rnx panic: <msg>` line and
  aborts, so a returning handler's stderr is byte-identical to the
  no-handler path. With no handler registered the path is unchanged,
  including the optional backtrace, which the handler path skips.
- Reentrancy: a panic inside the handler sees the in-handler flag,
  skips dispatch, and takes the default print-and-abort path at
  once. No recursion, no second handler invocation.
- Threading: the handler pointer is global and set-once; a panic on
  any thread invokes the handler on that thread. There is no
  per-thread handler registration.
- Not covered: the interpreter (`run_source`) and the Cranelift dev
  hot-reload path (`resolve_entry` + `invoke`) do not install the
  handler, the same gap 10g recorded for the allocator. Those paths
  keep the default behavior. The freestanding stub gains a no-op
  `rnx_set_panic_handler` so freestanding links resolve; its
  `rnx_panic` still loops forever. The selfhost frontend/LIR ports
  were not updated in this slice.

Tests and evidence:

- Frontend: 9 cases in `tests/suites/panic_handler.rs` (valid,
  duplicate, wrong parameter, missing parameter, wrong return,
  `throws`, on a class, on a method, with an argument).
- LIR: the synthesized registration function carries the handler id;
  absent attribute synthesizes nothing (`compiler/lir/tests/lower.rs`).
- Runtime unit tests (`native/io.rs`): no-handler dispatch is false,
  a recording fake handler receives the exact message and a nested
  dispatch attempt returns false, a null install keeps the default
  path. The set-once abort on a second non-null install is covered
  by construction (it aborts the process, so it cannot run
  in-process).
- Execution, both backends (`jit_panic_handler_dispatch_child`,
  `llvm_panic_handler_dispatch_child`): a self-exec child pattern,
  because a real dispatch ends in abort and cannot run inside the
  test harness process. Three modes: handler prints
  `PANIC-HANDLER: index out of bounds` and returns (marker once,
  default stderr line, abort), handler panics again (marker exactly
  once, abort, no hang), no handler (no marker, default line,
  abort). The parent asserts the child never recovers.
- Manual `rnx run` probes (bounded): handler program on Cranelift
  JIT and on `--backend llvm` prints the marker plus the default
  line and exits 134 (SIGABRT); the release `rnx build` binary does
  the same; the handler-panics program prints the marker exactly
  once; the no-handler program prints only the default line.
- Mutation check: the no-handler program is the handler program
  with registration removed, and it produces no marker, so a
  silently ignored registration fails the child tests' marker
  assertion.
- Tiers: `package(frontend) and kind(lib)` + `package(lir) and
  kind(lib)` (1,577 tests), `package(runtime) and kind(lib)` (383),
  `package(cranelift)` + `package(llvm)` (184), the targeted
  panic-handler tests by name, the pre-existing default-path test
  `test_bce_short_array_still_traps` in the cli suite, and bounded
  `rnx test --project runtime` (86 passed) all pass. The canonical
  full gate is the parent's pre-push job.

Docs: manual 01a ("Prelude and Intrinsics") gained a "The panic
handler" subsection after the `PanicIf!` paragraph, with the
signature, timing, noreturn and reentrancy rules, the allocation
warning, and thread semantics as implemented.

## Slice 10j: checked allocation failure (design A) and dev-path registration parity (landed)

Design A from the 10h section landed in `rnx_alloc`
(`compiler/runtime/src/native/common.rs`). A null from the dispatch
(custom hook or the default freelist path) for a valid layout now
panics with the message `rnx_alloc out of memory` instead of
propagating the null into backend creation code that dereferences
it (SIGSEGV, exit 139, the 10g finding). The panic goes through
`rnx_panic`, so a registered `#[PanicHandler]` (10i) runs first
when one exists, followed by the default `rnx panic:` line and
abort. The default allocator is covered by the same check: its
`std::alloc` failure surfaces as a dispatch null and takes the
panic path. Freestanding keeps null propagation (its `rnx_panic`
loops forever, and its checked callers handle null); the panic
branch is `#[cfg(not(feature = "freestanding"))]`.

Null-caller audit (every production `rnx_alloc` call site in
`native/common.rs` and `native/collections.rs`, plus the growth
paths around them):

| Site | Disposition |
| --- | --- |
| `rnx_alloc` early returns (size over the 2^48 header mask, `body_layout` failure) | Keep null. Contractual for invalid layouts; existing oversize test plus a new invalid-align case pin it. |
| `rnx_alloc` dispatch null, valid layout | Now panics (`rnx_alloc out of memory`). |
| `rnx_any_box` (hosted and freestanding copies) | Keep null through the new internal `rnx_alloc_inner`: on failure it still returns the raw payload unboxed, the pre-existing graceful fallback. This was the one audited site with a real null fallback, so it is the one caller kept off the panic path. |
| `rnx_array_new` (both copies): inline block, header block, separate data buffer | Now panics for valid layouts (was: return null into a backend deref). The invalid-layout null return is unchanged. |
| `rnx_array_push` growth (both copies) | Valid-layout failure now panics inside `rnx_alloc` with the generic message; its own `array push out of memory` check still covers invalid-layout nulls (oversize growth). |
| `rnx_closure_new` (both copies) | Now panics for valid layouts (was: return null into a backend deref). |
| `str_alloc` / `alloc_str` (`common.rs`) and their callers across `io.rs`, `collections.rs`, `string.rs` | Now panic for valid layouts via `rnx_alloc`; the null checks stay for invalid layouts (string lengths that cannot form a layout). |
| Panic-handler message build (`try_dispatch_panic_handler`, `native/io.rs`) | Keep the fallback, hardened: the in-handler flag is now set before `alloc_str` runs, so an allocation failure while building the handler string panics into the default print-and-abort path instead of recursing into another handler-string allocation. Verified by the fail-always test mode below (no marker, one default line, abort, no hang). |
| `bytes_alloc_impl` (`collections.rs`) | Unchanged, and not on this path: it allocates through `rnx_freelist_alloc_fn` / `std::alloc` directly and already panics `byte buffer out of memory` on null. Finding: it never consults a custom `#[GlobalAllocator]` hook, which predates this slice. |
| Arena paths (`alloc_raw`, `rnx_arena_alloc`, chunk growth) | Keep null, unchanged. They allocate chunks directly, never through `rnx_alloc`, and their invalid-argument nulls are tested today. An arena installed as the global hook still gets the panic conversion at the `rnx_alloc` dispatch point. |
| Freelist paths (`rnx_freelist_alloc_fn`, refill, system alloc) | Unchanged: they return null on `std::alloc` failure, which hosted `rnx_alloc` now converts to the panic; direct callers (`bytes_alloc_impl`) keep handling null themselves. |
| Test-only call sites (sync, pretty, scheduler, collections test helpers) | Assert non-null as before; an OOM there now aborts through the panic path instead of failing the assert. |

Registration parity, split by path:

- Dev hot-reload (cranelift): landed. `Jit::ensure_registrations`
  (extracted from `Jit::call`, panic handler first, then the
  allocator) is now called from `DevRunner::call` and
  `run_entry` in `compiler/cli/src/dev.rs` before the
  `resolve_entry` address goes to `Jit::invoke`, closing the gap
  the 10h section recorded. A `DevRunner` counting test
  (`test_dev_path_installs_global_allocator`) pins it. Set-once
  semantics are unchanged: a hot swap that introduces an
  allocator or handler into a program that started without one
  does not retro-install, matching the single-compile `Jit::call`
  behavior.
- Interpreter (`run_source` and the interpreter branch of
  `run_files`): deferred as a whole, on measured evidence. The
  counting program under `--backend interpreter` still returns
  its zero-delta code and the fail-once program returns normally,
  because the interpreter heap (`Arena`/`ArrayTable` in
  `machine/`) deliberately never routes through `rnx_alloc`, and
  interpreted functions have no native entry pointer to register
  as a C hook without a same-`Machine` reentrant bridge (statics
  are per-`Machine`, and `Machine::call` dispatches to a worker
  thread). That bridge is a dedicated slice, not a minimal cli
  touch. Until it lands the interpreter keeps the default
  allocator and the default panic path, as the manual states.

Tests and evidence:

- Runtime unit: `inner_alloc_returns_null_on_dispatch_failure`
  (failing hook: inner path null, invalid-layout public path
  null) plus the pre-existing oversize test.
- Execution, both backends, child-process pattern like 10i
  (`jit_alloc_failure_child`, `llvm_alloc_failure_child`): a
  counting allocator armed to fail once (handler mode), fail
  always (handler-always mode), or fail once with no handler
  (none mode). Handler mode: `PANIC-HANDLER: rnx_alloc out of
  memory` once on stdout, the default line on stderr, SIGABRT.
  Handler-always: no marker, default line, SIGABRT, completes
  under the harness with no hang and no recursion. None: default
  line only, SIGABRT. No mode dies with SIGSEGV.
- Manual probes (bounded, `ulimit -v` 4 GiB, timeout 120):
  Cranelift JIT and LLVM JIT (`rnx run --backend llvm`) and the
  LLVM release binary (`rnx build`) all reproduce the three
  modes above byte for byte in shape (handler, handler-always,
  none), exit 134 under the shell.
- Mutation check, by construction: the none mode is the handler
  program without the attribute, and it produces no marker; the
  fail-always mode proves the handler-string allocation failure
  cannot recurse.
- Tiers: `package(runtime) and kind(lib)` (384),
  `package(cranelift)` + `package(llvm)` (186),
  `package(cli) and kind(lib)` (217), `binary(dev_hot_reload)`
  (5), the targeted alloc-failure/counting/panic-handler tests
  by name, and bounded `rnx test --project runtime` (86) all
  pass. The canonical full gate is the parent's pre-push job.

Finding (pre-existing, not changed here): the counting probe
returns its zero-delta code under a manual `rnx run` at the
default optimization level on both backends, and passes at
`-O 0` on both. The optimizer is removing or scalarizing the
counted allocations in `work()` at opt level 1; the counting
tests run through the JIT harness at its existing setting and
are unaffected.

Docs: manual 24 ("Allocation Arenas") now states the checked
failure behavior, the handler interplay, and the dev-path
install; manual 01a ("Prelude and Intrinsics") updates the
panic-handler registration paths and the allocation-failure
rule for handlers.

## Slice 10k (first chunk): `native/collections` survey and chunk plan

Survey of `compiler/runtime/src/native/collections.rs` (11,931 lines at
HEAD e3b626e2, 88 `#[test]` functions, 185 `#[no_mangle]` occurrences
counting both cfg copies). The file is two near-duplicate trees: the
hosted module `host_items` (lines 1-6662, `#[cfg(not(feature =
"freestanding"))]`) and the freestanding floor (lines 6666-11929,
`#[cfg(feature = "freestanding")]`), re-exported at the end. Where the
freestanding copy of a representation exists, its logic was checked
against the hosted copy: for `NativeMapState` they are identical apart
from the lock type (`RwLock` hosted, `SpinMutex` freestanding), so the
port targets the shared logic once.

Hosted structure map, by area and status against the earlier slices:

- Byte buffers (lines 15-425): `ByteBufferState`/`ByteData`
  (inline-vs-owned storage), `bytes_alloc_impl` (freelist-or-alloc
  routing on `freelist_span_for_size`, zero-fill, the 10j
  `byte buffer out of memory` panic), range-checked LE/BE
  read/write, `copy_within`, string read/write, the
  `bytes_read_int!`/`bytes_write_int!` macro families (sign/zero
  extension at 1/2/4/8 bytes) and f32/f64 LE/BE bit accessors, and the
  `rnx_bytes_to_array`/`from_array` conversions. Substrate:
  allocation routing (10h freelist logic now exists in rnx shape) and
  raw block layout. Deferred whole to 10l as chunk 2: it is the next
  largest self-contained piece, but its `to_array`/`from_array`
  conversions cross into the native array layout below, so it lands
  cleaner paired with that decision.
- Generic maps (lines 426-1062): `GKey`/`GVal` reprs, the
  `SplitMixHasher`/`SplitMixBuild` index hasher (fixed seed
  `0x9E3779B97F4A7C15`, so the Rust `HashMap` traversal used only for
  lookup never leaks into observable order; iteration is the entry
  list), `GenericMapState` list logic and the `rnx_gmap_*` C API,
  including the tape-handle fast paths (`tape_read`/`tape_has_key`
  via `tape_resolve_fast`). Already ported in 10d as `RtGMapState`
  over `RtValue` keys (list lookup instead of the hash index, which
  is unobservable). The tape fast-path branch and the C-API release
  cascade stay machine glue. Not re-ported here.
- JSON over native values (lines 1064-1768): sharded json-map
  registry (64 `RwLock` shards), tape upgrade/free, `JsonSink` and
  escape/float formatting, `rnx_json_stringify*`. The tape-side
  writer was ported in 10b; the native `Any`-word writer and the
  upgraded-map registry are machine/substrate glue. Deferred whole.
- GenRef slot table (lines 2228-2447 and the C API at 2917-3035):
  sharded `GenSlot` chunks (`Arc<[GenSlot]>` pool, epoch-checked
  reads, `AtomicUsize` active counts, spin-wait unpin). The
  slot/epoch arithmetic is `(a)`-shaped, but chunk sharing, the
  pin/wait atomics and pointer identity are substrate. Deferred to
  the sync/substrate slice; only its interaction with map values
  (values are opaque words here) matters for this chunk.
- Native string maps (lines 2449-2798): `NativeMapState` +
  `NativeMapStateInner` + `MapEntry`/`MapSlot`, FNV-1a hashing, the
  `rnx_map_*` C API and `rnx_release_map`. This is chunk 1 (below).
  Its handle table `MapTable` lives in `value.rs` (lines 1459-1582)
  and was deferred in 10d explicitly as "native collections
  substrate"; it lands with chunk 1.
- Lock registries (lines 2802-2915): `MUTEX_CACHE`/`RWLOCK_CACHE`
  thread-local caches over `sync.rs` entries. Substrate
  (`native/sync`), out of scope.
- Native arrays (lines 3243-3485, plus checked accessors at
  5266-5430): inline-vs-separate data, `arr_header_size`, growth in
  `rnx_array_push` (the 10j audit site), slice/pop semantics, and
  `rnx_release_array` running the element dtor in index order before
  freeing storage then header. Layout is raw-pointer arithmetic
  against `common.rs` headers; the 10d `RtArrayTable` already models
  the interpreter-side slot table, which is a different
  representation. Deferred whole to 10l paired with byte buffers.
- `Any` boxing and heap tracking (lines 3487-4230): inline encodings,
  `BoxSet` (open-addressing address set, 64 shards), `HEAP_TRACK`
  sharded `HashMap<usize, TrackInfo, SplitMixBuild>`, cycle-suspect
  dry runs. Address-keyed and lock-sharded; the set/growth logic is
  portable in principle but observable dumps would be
  address-normalization exercises, not representation logic.
  Deferred whole.
- Errors, type names, fatal spans (lines 4231-4578): pending-error
  atomics, `ERROR_NAMES`, sharded type-name table. Registry/glue
  shaped; deferred.
- `rnx_any_retain/release` cascade (lines 4579-4677): inline words
  return immediately; boxed words decrement a box count and, at
  zero, release a boxed string payload, unregister and free;
  heap-tracked words take the tracked release and `heap_destroy`
  cascade. The order is logic, but every step consults substrate
  registries (`HEAP_TRACK`, `BoxSet`, `common.rs` counts). Deferred
  as a named cascade chunk after the tables it consults.
- JIT epoch residency and closure machinery (lines 4694-5265):
  epoch cells, span registry, closure boxes and capture descriptors,
  `release_capture` cascade (dtor or GenRef-skip by capture kind).
  Substrate (JIT code residency) and machine glue; deferred whole.
- Tests inside the file (88 total): two hosted test modules early
  (common-adjacent, lines 1770-2226), then per-area modules
  (genref 3037-3242, arrays 5431-5575, floats 5576-5614, maps/gmap
  5615-5715, any-box 5716-6020, jit-epoch 6021-6228, fatal 6229-6262,
  cycle suspects 6263-6686). Only the map module ports 1:1 here.

Boundary to `machine/` and to the `Shared<T>` substrate (the
10d deferral): `value.rs` `Shared<T>`/`HeapGuard` (lines 772-970)
wrap the arena/array/generic-map tables behind a thread-token fast
path (owner claim via CAS, callback nesting depth, slow mutex
fallback). `NativeMapState` is not behind `Shared`: it carries its
own `RwLock<NativeMapStateInner>` (hosted) and `MapTable` carries an
`Arc<Mutex<MapState>>`. So the map chunk's substrate boundary is
exactly two named locks, both explicit-sink in the port: the inner
read/write lock (Rust `RwLock` read/write scopes; the port is the
single-threaded explicit-instance model used since 10d, with lock
acquisition named as the substrate call it replaces) and the
`MapTable` mutex (same treatment, matching `RtGenericMapTable`).
`Shared<T>` does not fall out of this chunk: nothing in the map
path reads a strong count or a thread token, and its fast path
belongs with the arena/array tables it already wraps. It stays
deferred named, with the pure `enter` decision table (input:
active-owner, strong count, mutating, callback) as the recorded
future port shape. `drop_value` machine glue likewise stays out:
the map stores opaque `u64` value words and its Rust logic never
releases them (update, delete, clear, grow-compaction and
`rnx_release_map` all drop the word without a release call), so the
cascade order for this chunk is exactly that absence, pinned by a
sink that must stay empty. Cross-module check: `RtValue` words from
the 10d fixtures feed map values through their canonical encoding,
standing in for the opaque Rust `u64` reprs.

Finding (pre-existing Rust bug, proven on the real logic): the
`find`/`delete_inner` probe loops terminate only on an `Empty`
slot or a match, and nothing maintains an Empty-slot invariant.
`set` grows at `count * 4 > slots * 3` (live count only), `delete`
turns slots `Dead`, and `place` takes the first non-`Live` slot in
probe order, so `Dead` slots can persist while the last `Empty`
slots are filled: six inserts into the initial 8-slot table, two
deletes, and two inserts whose hashes probe to the empties first
leave `LLDDLLLL` (live 6, dead 2, empty 0). Any absent-key
`get`/`has`/`delete`/`set` then loops forever. Reproduced against
the extracted real `NativeMapStateInner` (bounded timeout, killed
mid-call) and by exact simulation. The port bounds its probes at
one full table cycle and returns a miss where Rust hangs; that
divergence is pinned by a test and is the only intended one. The
differential corpus seeds below were verified hang-free (all 40
generated twice before committing), and the bench drivers carry an
explicit clear guard for the no-Empty state so neither side hangs.

Chunk 1 plan (this slice), lands top-down:

1. `RtNativeMap` in `lib.rnx`: `MapEntry`/`MapSlot` analogues over
   byte-array keys (lossy-stored exactly as Rust `String::from_utf8_lossy`
   stores them, via the 10d `rtLossyUtf8`), the FNV-1a hash
   (`0xCBF29CE484222325`, prime `0x100000001B3`, wrapping), open
   addressing with linear probing over a power-of-two slot table
   starting at 8, `find`/`place`/`grow` transcribed branch for
   branch (growth threshold `count * 4 > slots * 3`, compaction of
   dead entries on grow, live-slot reinsertion in old slot order,
   clear keeping slot capacity), and insertion-ordered
   `keys`/`values` over active entries. Iteration order is
   deterministic in Rust (entry-list order; the slot table is
   lookup-only), and the oracle runs twice to prove it.
2. `RtNativeMapTable` (`MapTable` analogue): the `value.rs`
   id-plus-one handles, LIFO free list, and `alloc` transcribed
   exactly, including its free-list branch, which returns the raw
   pooled index where the fresh branch returns index-plus-one.
   `MapTable` exposes no remove operation today, so that branch is
   unreachable through the current Rust API; the port transcribes it
   for fidelity and the divergence becomes observable only if a
   Rust-side remove lands.
3. The map Rust tests 1:1 (`insert_get_update_delete`,
   `insertion_order_and_resize`), a seeded-LCG differential corpus
   against a Rust oracle that `include!`s the real
   `NativeMapState` inner logic, growth-boundary and tombstone
   probes, the invalid-UTF-8 lossy-key quirk (a key set by bytes is
   stored lossy and therefore not findable by its original bytes),
   and a throughput bench against the oracle.

Deferred named, whole areas: byte buffers (chunk 2 candidate,
paired with the native array layout decision), native array
layout/growth/release cascade, `BoxSet`/`HEAP_TRACK` address sets,
GenRef slot table and pin/wait substrate, closure capture/release
cascades, `rnx_any_*` release cascade over its registries, JSON
native writer and upgraded-map registry, error/type-name
registries, lock caches (`native/sync`), `Shared<T>` fast path,
pretty/`PrettyCtx`, and the freestanding copies beyond the shared
map logic.

Landed disposition for chunk 1: items 1-3 above are in. `lib.rnx`
gains `RtMapEntry`, `RtMapSlot`, `RtNativeMap` (entries/slots/count
mirroring `NativeMapStateInner`, `findEntry`/`place`/`grow`
transcribed branch for branch, lossy key storage through the 10d
`rtLossyUtf8`, insertion-ordered `keysText`/`keysBytes`/`values`,
deep `cloneMap`), `RtOptNativeMap`, and `RtNativeMapTable` (the
`value.rs` `MapTable` handle layer). The inner `RwLock` and the
table `Mutex` are the named substrate boundary, in the
single-threaded explicit-instance model used since 10d: lock
acquisition is the substrate call the model replaces, and no lock
state is observable in any dump. `droppedVals` is the release
sink: the Rust map logic releases no values on update, delete,
clear, grow-compaction or map release, so the sink stays empty by
construction and the corpus dumps pin that. Item 3 of the brief
(`Shared<T>` fast path) did not fall out: the map path never reads
a strong count or thread token (see the survey boundary above), so
it stays deferred named with its decision-table shape recorded.

Equivalence evidence:

- The oracle (`target/10k-out/`, gitignored, removed after this
  slice) was a single-file rustc build (edition 2024) extracting
  the real logic verbatim: `fnv1a`/`fnv1a_bytes`, `SlotState`,
  `MapSlot`, `MapEntry`, `NativeMapStateInner` (struct plus impl,
  collections.rs lines 2421-2453, 2473-2478, 2553-2682) behind a
  small driver. It generated the committed corpus in
  `tests/map_fixtures/` (40 cases, seeds `1000 + i * 7919`,
  120 seeded-LCG ops each mixing set/get/delete/has/clear/iterate
  over a 26-key pool including empty, long, unicode and
  invalid-UTF-8 byte keys). Per-op traces pin length and slot
  capacity after every op; final dumps pin entries (stored key
  bytes, active flag, signed value), slots (state, hash, index)
  and insertion-ordered keys/values. Generation ran twice with
  byte-identical output, which is the iteration-order evidence:
  order is the entry list and is deterministic (the slot table is
  lookup-only; growth reinserts in old slot order but `keys`
  reads entries, so slot order never surfaces except in the slot
  dump itself, which matches anyway).
- Always-on: `tests/native_map_oracle.rnx` recomputes all 40
  traces and compares byte for byte. Gated direction
  (`RNX_10K_DUMP_DIR`) writes the same dumps; diffed against a
  fresh oracle generation and against the committed fixtures:
  0 mismatches both ways.
- Ported Rust tests 1:1 in `tests/native_map.rnx`:
  `insert_get_update_delete`, `insertion_order_and_resize`, plus
  growth-threshold, clear-capacity, tombstone, lossy-key,
  bounded-probe, clone, sink, table-handle and RtValue-key
  crossover tests (the last feeds 10d `RtValue` str bytes and
  `RtGMapKey` bytes into map ops).
- Regenerate: extract the three ranges above into a module with
  no imports (the logic is std-only), add a driver implementing
  the op spec in `tests/native_map_oracle.rnx` (draw order:
  kind draw, pool draw, invalid-key draw only when the pool draw
  selects key 25), build with `rustc --edition 2024 -O`, run
  `gen` for 40 cases. The committed fixtures are the contract.

Perf: same op sequence on both sides (LCG seed 424242, 300 rounds
x 2,000 ops on a fresh map, clear guard when no slot is Empty,
600,000 ops total; `tests/bench_native_map.rnx` against the
oracle `bench` mode). Checksums agree (`000000000c67349e`).

- Rust oracle (release): 103 ms.
- rnx port (JIT): about 1.9 s, roughly 18x the oracle. The gap is
  per-op byte-array key materialization and linear slot scans in
  the guard, against in-place Rust slices; the table logic itself
  is identical work.

Deviations and new findings:

- The no-Empty-slot hang above is the one behavioral divergence:
  the port bounds probes at one full table cycle and returns a
  miss where Rust loops forever. Pinned by
  `noEmptySlotProbeIsBounded`. A Rust-side fix (maintain an
  Empty invariant, or bound the probe) is a separate decision;
  this port does not change Rust behavior for reachable states.
- `MapTable.alloc` free-list branch returns the raw pooled index
  (fresh branch returns index-plus-one) and is unreachable today
  because `MapTable` has no remove operation. Transcribed
  exactly; if a Rust remove lands, the reused handle resolves one
  slot low and that becomes observable.
- `get` returns the 0 word for absent keys exactly as Rust
  `get_inner` does; legitimate stored 0 values are distinguished
  through `has`, as in Rust.
- No Rust sources were touched; no minimal hook in
  `collections.rs` was needed. The `native/sync` lock caches,
  `Shared<T>`, GenRef substrate, byte buffers, native array
  layout, and the `Any`/closure cascades remain deferred as
  listed in the survey.

Verification: bounded `rnx test --project runtime` from
`compiler/selfhost` passes 99 tests (86 prior + 11 map tests +
oracle corpus + bench), `rnx fmt --check` clean on all touched
files. Files: `lib.rnx` (+338 lines), `tests/native_map.rnx`
(248), `tests/native_map_oracle.rnx` (235),
`tests/bench_native_map.rnx` (116), `tests/map_fixtures/`
(40 files), this README section.

Recommended 10l: byte buffers paired with the native array
layout/growth/release decisions (the `to_array`/`from_array`
crossings make them one coherent chunk), then the `Shared<T>`
decision-table port over the 10d tables with explicit `Mutex`
substrate calls. The Rust `find` hang wants a Rust-side decision
before any caller relies on delete-heavy 8-slot tables.

## Recommended 10k slice

The `native/collections` representation port proper over P1+P3
(the largest remaining common-adjacent module; the freelist/arena
core above is its substrate), now that allocation failure has
checked semantics at the dispatch point the port builds on. The
`Shared<T>` thread-token shape over the 10h accessor pattern and
the `pretty` printer over module descriptor tables remain queued
behind that. The interpreter registration bridge (same-`Machine`
reentrant hook dispatch, or a documented decision that the
interpreter heap stays outside `rnx_alloc` by design) is the
named follow-up for the deferred half of 10j item 2.

## Slice 10l: byte buffers and native arrays (landed)

Boundary recorded before coding, from the survey of the hosted
tree in `native/collections.rs` at HEAD ec55b9a2:

- Byte buffers (lines 15-424): `ByteBufferState` (data plus
  `block_total`) over `ByteData` in two forms, `Inline { ptr, len }`
  for `bytes_alloc_impl` buffers and `Owned(Vec<u8>)` for the
  `from_owned_vec` machine path (callers in `native/fs.rs`,
  `native/io.rs`, `machine/builtin.rs`, all with `block_total` 0).
  There is no growth and no append in the native layer: length and
  capacity are the same number (`rnx_bytes_len` and `rnx_bytes_cap`
  both return `data.len()`), writes are bounds-checked against it,
  and the stdlib `ByteBuffer` documents the same fixed-size rule.
  Allocation is header (32 bytes, `size_of::<ByteBufferState>()`)
  plus capacity, routed to the freelist when
  `freelist_span_for_size(total)` is `Some` and to `std::alloc`
  otherwise (the 10j finding that this path never consults a
  custom global allocator stands). Free always goes through the
  freelist path when `block_total > 0`, even for std-alloc blocks,
  and drops the box when `block_total == 0`.
- Native arrays (arr helpers and new/push/slice/pop at lines
  3196-3404, checked and unchecked get/set at 5266-5342, release
  at 5405-5429): header is 40 bytes (ARR_HEADER in common.rs):
  refcount u32 at 0, inline-bytes u32 at 4, scratch u64 at 8,
  len u64 at 16, cap u64 at 24, data pointer at 32. Creation with a
  known fitting capacity puts the element buffer inline in the
  header block; growth (0 to 4, then wrapping doubling) always
  allocates separately and never updates the inline-bytes word, so
  the header block is freed at its original size forever. Release
  order at count zero is: element dtor in index order, separate
  data buffer, header block.
- Out, deferred whole as before: string map internals, the GenRef
  slot table, error and type registries, `rnx_array_sync_from_any`
  (Any unboxing plus string release substrate), the C string
  variants of the byte API (`rnx_bytes_read_string` through
  `str_alloc`), io/reactor/sync ports, and machine glue.

Landed disposition: `RtByteBuffer` (alloc with the freelist route
decision through `RtAllocLogic.freelistSpanForSize`, zero fill,
`fromOwnedVec`, range-checked LE/BE reads and writes with the
full typed macro family and sign/zero extension, f32/f64 bit
accessors with round-to-nearest narrowing through `Float32`,
`copyWithin`, lossy string read/write at the impl level,
`toArray`/`fromArray`, free) and `RtNativeArray` (new with the
inline rule and its u32 bound, push growth transcribed including
the wrapping doublings and the separate drops, pop, checked
get/set with the `index out of bounds` panic, unchecked get/set,
slice with clamps and the elem-8 retain sink, retain, and the
release-count ladder with dtor order and free order in
`droppedVals`/`freeLog`). Item 3 of the brief did not fall out:
the counters here are plain header words, not table entries
behind `Shared<T>`; the pure `plainReleaseStep` arithmetic
already landed in 10h and the atomic `release_count` ladder ports
as array logic above. `Shared<T>` stays deferred named with its
decision-table shape recorded in 10k.

Hang item decision: option (b), minimal Rust fix, taken. Survey
proof: `place` always terminates, because `set_inner` grows
before placing whenever the live count would pass three quarters
of the slots, so a non-Live slot exists within one probe cycle.
`find` and `delete_inner` now probe at most one full cycle.
A present key is always reached within one cycle (its probe chain
holds no Empty slot: `place` takes the first non-Live slot and
slots only move Empty to Live to Dead), so the bound returns
exactly the old answer wherever the old loops terminated, and a
miss where they hung. The change is four sites (hosted and
freestanding copies of `find` and `delete_inner`) plus one
regression test (`absent_key_probe_terminates_without_empty_slot`,
which asserts the no-Empty precondition from the 10k repro
key0..key5, delete key2/key5, set key12/key13, then absent get,
has and delete). The 10k port's bounded-probe divergence is now
the Rust behavior too, so the pinned divergence closes.
Verification: `package(runtime) and kind(lib)` 385 passed
(384 prior plus the new test). Residual risk stated plainly:
the freestanding feature build cannot complete in this
environment for a pre-existing unrelated reason (the bundle
build script fails on unresolved `ring` in `native/crypto.rs`
before reaching collections code); the freestanding edit is the
identical mechanical transform and the file parses clean under
rustfmt. The canonical full gate remains the parent's pre-push
job.

Port-side models where Rust is undefined or process-fatal, each
unreachable from the corpus drivers: a Rust panic becomes
`panicMsg` on the object (first panic wins; drivers record the
message and clear it, which matches the oracle drivers skipping
the mutation-free panicking op). Allocation failure above
256 MiB is modeled (Rust depends on the allocator; the 10j
design A panic message is kept). Unchecked access outside
capacity returns 0 or no-ops (Rust reads uninitialized memory).
Use after free is a no-op. `fromArray` reads through the
elem-8 unchecked accessor only; on narrow-element arrays the
Rust code reads packed memory at an 8-byte stride (past the
allocation at the tail), so the corpus restricts the crossing
to elem 8, matching real callers. The dtor word read is
implemented as the packed byte reconstruction Rust performs,
but corpus dtor releases use elem 8 exactly like the Rust test,
since the packed read walks off the slot end otherwise.

Equivalence evidence:

- The oracle (`target/10l-out/`, gitignored; sources kept,
  binary removed) extracts verbatim from ec55b9a2: the macros
  and sign/zero extend helpers (common.rs lines 1698-1733),
  the byte region (collections.rs lines 15-424), the array
  ranges (3196-3404, 5265-5342, 5404-5429 by anchor: arr_len
  through rnx_array_pop, rnx_array_get through set_unchecked,
  rnx_release_array), behind allocator stubs (record-only
  freelist and free logs, no-deref retain log, malloc-backed
  alloc returning zeroed blocks) and real `release_count` and
  `freelist_span_for_size` logic. One mechanical transform for
  the oracle copy only: `extern "C"` becomes `extern "Rust"` so
  the panic stub can unwind into the driver's `catch_unwind`;
  no logic text changes. The hang-fix edits above shift hosted
  line numbers after line 2558 by 9, so regenerate by anchor
  names, not numbers alone. Build with
  `rustc --edition 2024 -O`, run `gen` for 24 cases.
- Corpus: 24 cases, seeds `5000 + i * 104729`, 220 seeded-LCG
  ops each (draw order r1..r6 every op) over 4 buffer slots and
  4 array slots: alloc with boundary caps (16352/16353 against
  the 16384 freelist max, negative caps), owned-vec buffers,
  LE/BE and typed reads and writes including sizes 9 and 16
  (pinning the masked-shift behavior of release builds),
  float bit accessors, copy_within, lossy string reads, bytes
  to array crossings, array new/push/pop/get/set/slice/release
  with per-op len and cap traces. Generation ran twice with
  byte-identical output. `tests/bytes_array_oracle.rnx`
  recomputes all 24 traces byte for byte (always on), and the
  gated direction (`RNX_10L_DUMP_DIR`) diffed identical
  against the committed fixtures and against a fresh oracle
  generation. 690 PANIC lines across the corpus pin the exact
  panic messages (`byte buffer out of bounds`,
  `null byte buffer`, `negative byte buffer capacity`,
  `index out of bounds`).
- Ported Rust tests 1:1 in `tests/bytes_array.rnx`:
  `byte_buffer_alloc_free_roundtrip` (caps 0..20000, reuse
  zeroing, owned-vec box free), and the array_tests six
  (`new_push_get_len`, `pop_returns_last_and_empties_to_zero`,
  `new_with_cap_set`, `release_runs_dtor_per_element` adapted
  to the droppedVals sink, `release_null_is_noop`,
  `empty_no_data_buffer`), with `new_with_cap_is_single_allocation`
  and `tracked_inline_array_destroy_frees_one_block` adapted
  from live-block counts to structural facts (dataInlineFlag,
  inlineBytes persistence, freeLog sizes and order). Directed
  additions pin the growth cap sequence 4/8/16/32/64, range
  saturation and negative probes, wide-size masked shifts,
  f32 narrowing edges (min subnormal to zero, negative zero),
  slice clamps and retain rules, elem masking, and the
  immortal/zero release ladder.

Perf: same op sequence on both sides (LCG seed 424242, 300
rounds x 2,000 ops over 4 buffers of 4096 bytes and 4 arrays;
`tests/bench_bytes_array.rnx` against the oracle `bench` mode).
Checksums agree (`46a0424c83b38dc2`).

- Rust oracle (release): about 5 ms.
- rnx port (JIT): about 71 ms test elapsed, roughly 14x the
  oracle. The gap is per-element array slot materialization
  and per-byte buffer loops against in-place Rust slices.

Files: `lib.rnx` (+748 lines), `tests/bytes_array.rnx` (468),
`tests/bytes_array_oracle.rnx` (714),
`tests/bench_bytes_array.rnx` (129), `tests/bytes_array_fixtures/`
(24 files), `compiler/runtime/src/native/collections.rs`
(bounded probes, 4 sites, plus regression test), this README
section. Suite: bounded `rnx test` in the package passes 123
tests (99 prior + 22 directed/ported + oracle corpus + bench),
`rnx fmt --check` clean on touched rnx files.

Deviations and new findings:

- The native byte buffer has no length separate from capacity
  and no append or reserve anywhere in the layer. Any future
  growth semantics belong to the stdlib ByteBuffer lane, which
  today also documents fixed size.
- Wide accesses (size above 8) are reachable through the
  generic read/write impls: release-build shift masking makes
  byte 8 of a 9-byte LE write repeat byte 0. The corpus pins
  the masked behavior as built by rustc -O; the port
  transcribes `shift & 63` explicitly.
- `bytes_free_impl` sends std-alloc blocks (total above the
  freelist max) through `rnx_freelist_free_fn` with the full
  block total. The port mirrors the free log exactly; the
  freelist direct-route behavior itself stays 10h substrate.
- The dtor in `rnx_release_array` reads a full word at each
  slot regardless of elem_size. For elem below 8 that reads
  into neighboring slots and past the allocation at the tail.
  Recorded here; the port implements the packed reconstruction
  and the corpus avoids the tail over-read.
- No other Rust changes were needed. The `Shared<T>` fast path,
  `sync_from_any`, the C string-header variants, and the
  freestanding copy beyond the map probe bound remain deferred
  as listed in the boundary above.

Recommended 10m: the `Shared<T>` decision-table port over the
10d arena/array/generic-map tables with explicit mutex
substrate calls (the shape is recorded in 10k and nothing new
blocks it), then the native string header logic
(`STR_HEADER` layout, `str_alloc`/`str_bytes` arithmetic) that
the byte API string variants and `sync_from_any` both wait on.

## Slice 10m boundary (recorded before coding)

Survey of `Shared<T>` in `compiler/runtime/src/value.rs`
(lines 749-948 at HEAD 91fba0e0), the native string header in
`native/common.rs` and `native/string.rs`, and the two callers
the string header blocks (`rnx_array_sync_from_any` and the C
string variants of the byte API in `native/collections.rs`).

`Shared<T>` decision table. State: `lock: Mutex<()>`,
`owner: AtomicU64`, `active: AtomicU64`, `depth: AtomicU32`,
`mutating: AtomicBool`, plus `#[cfg(test)]` `fast_hits` and
`slow_locks` counters. Thread identity is
`heap_thread_token()`: a `thread_local!` cell starting at 0,
filled lazily from the process counter
`NEXT_HEAP_THREAD_TOKEN` (starts at 1, `fetch_add`), so tokens
are 1, 2, 3... in first-use order and persist per OS thread;
pool threads keep their token across tasks (the 10e rule).
`enter(strong_count, mutating, callback)` decides in this
order (battle order matters and is the parity target):

1. `active == me` (this thread holds a callback claim):
   - `mutating` requested, or the stored `mutating` flag set:
     panic `reentrant interpreter heap access` (no guard, no
     counter, state unchanged).
   - `callback`: `depth += 1`, return `Active{nested:true}`.
   - otherwise: `fast_hits += 1`, return `Fast`.
2. `callback` and `active` CAS 0 to `me` succeeds:
   - `strong_count == 1 && claim_owner(me) && strong_count == 1`
     (the recount is the same parameter read twice):
     `depth = 1`, `mutating = requested`, `fast_hits += 1`,
     return `Active{nested:false}`.
   - otherwise: `active = 0` again, fall through to slow.
   CAS failure also falls through to slow.
3. Non-callback, `strong_count == 1 && active == 0 &&
   claim_owner(me)`: `fast_hits += 1`, return `Fast`.
4. Slow path `enter_slow(me)`: spin while `active` is some
   other token; take the mutex (poison recovered via
   `into_inner`); re-read `active`: if 0 or `me`,
   `slow_locks += 1` and return `Slow{lock}`; otherwise drop
   the mutex and loop. `claim_owner` loops load/CAS until it
   either sees `me` or wins the CAS, so it always terminates
   with `owner == me` barring starvation and never fails.

Guard drop: `Fast` does nothing; `Slow` unlocks;
`Active{nested:true}` does `depth -= 1`;
`Active{nested:false}` stores `depth = 0`,
`mutating = false`, `active = 0` (release).

Which tables sit behind it in Rust (value.rs only; nothing in
`native/common.rs`, `collections.rs` or `sync.rs` uses
`Shared`): `Arena` (`Shared<ObjState>`, line 951) and
`ArrayTable` (`Shared<ArrayState>`, line 1187) only.
`GenericMapTable` and `MapTable` are plain
`Arc<Mutex<...>>` (lines 1460, 1472), and `NativeMapState`
carries its own `RwLock` (the 10k two-lock boundary), so the
10d gmap tables are NOT fronted by the decision table and
stay plain-mutex explicit forms. Entry points and their
`(mutating, callback)` flags: arena `alloc`/`retain`/
`release`/`release_if_last`/`replace_field`/`set_field` are
`(true, false)`; `count`/`live_count`/`get`/`inspect`/
`fields`/`field` are `(false, false)`; `with_fields` is
`(false, true)`. Array table `alloc`/`alloc_with`/`retain`/
`release` are `(true, false)`; `count`/`len`/`live_count`
are `(false, false)`; `with_live` is `(true, true)`. The
sole-owner test also pins that a handle moved to a new
thread (`share()` then dropping the original, strong count
back to 1) claims the fast path there.

Native string header (`STR_HEADER` = 32 bytes, common.rs
lines 1516-1599, `native/string.rs`). There is no inline
storage: every string is one heap block from `rnx_alloc`
sized `str_body_size(len) = 32 + len + 1`. Header words:
offset 0 refcount `u32` (init 1; `0xFFFFFFFF` is
`IMMORTAL`), offset 4 ascii flag `u32` atomic (0 unknown,
1 ascii, 2 non-ascii), offset 8 scratch `u64` (0 at alloc),
offset 16 length in bytes `u64`, offset 24 char-count cache
`u64` (0 unknown, else count+1; hosted only). Body at
offset 32 is the bytes plus a NUL terminator.
`str_len` reads offset 16 (null reads 0); `str_bytes` is
body[0..len] (null is empty); `str_ascii` returns true for
null, trusts a nonzero flag, otherwise scans and stores the
flag unless the refcount is IMMORTAL; `str_chars` (hosted)
returns byte length for ascii, else the cache or a lossy
char count stored as count+1. `str_alloc` writes counts 1,
0, 0, len, 0 and returns null only when `rnx_alloc` does.
Release ladder (`release_count`): IMMORTAL no-ops,
prev 0 panics `rnx_release on zero count` (the wrapped
fetch_sub leaves IMMORTAL behind), prev 1 frees, above 1
just decrements; `rnx_retain` no-ops on IMMORTAL.
`rnx_release_str` releases at `str_body_size(str_len)`;
`rnx_str_free` frees unconditionally at that size.

Waiters: `rnx_bytes_read_string` (lossy-read bytes then
`str_alloc` + copy + NUL) and `rnx_bytes_write_string`
(`bytes_write_string_impl` over `str_bytes`) in
collections.rs, and `rnx_array_sync_from_any`
(collections.rs line 5354): null dst/src or elem_size 0
no-ops; `narrow` shrinks f64 to f32 bits only for TAG_FLOAT
at elem_size 4; over the shared prefix it unboxes each src
word (`rnx_any_unbox_heap` for TAG_STR, `rnx_any_unbox`
otherwise), writes dst, and for strings releases the old
dst word after the write when nonzero; a longer src pushes
the tail (no release), a longer dst pops and for strings
releases each popped nonzero word.

Port shape for this slice, top-down: (1) `RtShared` as an
explicit-state decision core over atomic cells (owner,
active, depth, mutating, strong-handle count, fast/slow
counters) plus a named mutex substrate (`Mutex.byId` in
real mode, a modeled held flag in simulation mode), with a
threadlocal token source (`AtomicInt.byId(761030001)`
fetch-add from 1) mirroring `HEAP_THREAD_TOKEN`;
`enterAs(me, ...)` is the deterministic simulation form
(spin budget 0: a would-spin entry returns a `blocked`
guard with counters and lock state unchanged), `enter()` is
the real-token form with a large spin budget. State
injection (`forceActive` etc.) exists only to drive the
decision matrix deterministically and is named as sim-only.
(2) `RtNativeStr` mirroring the header words over a byte
array, with the hosted `str_chars` cache, the
eq/cmp/slice/indexOf/trim/char-code surface over the landed
lossy substrate, the release ladder, and the byte-buffer C
variants; `sync_from_any` lands over `RtNativeArray` with
pre-unboxed src words (the Any unbox substrate stays named)
and string releases recorded to a sink. (3) `RtArena` and
`RtArrayTable` wired through the table: `share()`/
`dropHandle()` move the modeled strong count,
`same()`/`fastHits()`/`slowLocks()` expose it, every Rust
entry point runs under the matching `(mutating, callback)`
guard, and `withFields`/`withLive` take the callback forms.
The `TapeHandleTable.shared()` mutex from 10f does not fall
out of this shape (the tape registry is not behind
`Shared` in Rust) and stays a named deferral. Real
multi-threaded contention correctness beyond the
deterministic outcomes and the two ported Rust thread
scenarios stays out.

## Slice 10m: Shared decision table, native string header, sync_from_any (landed)

Landed disposition, top-down from the boundary above:

1. `RtShared` decision core in `lib.rnx`: owner/active/depth/
   mutating/strong/fast/slow as `AtomicInt` cells (unique id
   block per instance from a disjoint counter id), thread
   token from a threadlocal slot fed by
   `AtomicInt.byId(761030001)` fetch-add from 1 (the
   `HEAP_THREAD_TOKEN` analogue; pool persistence follows the
   10e rule), and a named mutex substrate: `Mutex.byId` in
   real mode (`RtShared.withRealMutex()`), a modeled held
   flag plus lock log in simulation mode. `enterAs(me, ...)`
   is the deterministic form (spin budget 0: a would-spin
   entry returns `blocked-spin`, a would-block lock returns
   `blocked-lock`, counters and lock state unchanged);
   `enter(...)` takes the real token with a large spin
   budget. `RtHeapGuard.release()` transcribes the Rust
   `Drop` arms. State injection (`forceActive`/`forceOwner`/
   `forceDepth`/`forceMutating`/`forceLockHeld`) is sim-only
   and exists to drive the decision matrix.
2. `RtNativeStr` mirroring the 32-byte header word for word
   (refcount, ascii flag, scratch, byte length, char cache)
   over `RtByteBuffer` bytes, with the hosted `str_chars`
   cache, concat/eq/cmp/slice/indexOf/indexOfFrom/trim/
   char-code/from-char-code/int/uint/bool conversions, the
   `release_count` ladder (including the zero-count panic
   that leaves IMMORTAL behind), `rnx_str_free`, and the
   byte-buffer string variants. `sync_from_any` lands as
   `RtNativeArray.syncFromAny(events, srcWords)`: src words
   arrive pre-unboxed (the Any box substrate stays named),
   string retain/release steps are recorded to the events
   sink in Rust order (retain on unbox, release of the old
   word after the write, pop releases on shrink, tail push
   releases nothing), float narrowing only at elem 4.
3. Table wiring where Rust wiring does it: `RtArena` and
   `RtArrayTable` now hold a `RtShared`, `share()`/
   `dropHandle()` move the modeled strong count, `same()`,
   `fastHits()` and `slowLocks()` expose it, and every Rust
   entry point runs under its `(mutating, callback)` guard
   (bodies renamed `*Body`, wrappers added; `withFields` and
   `withLive` take the callback forms). The gmap tables stay
   plain-mutex explicit forms, matching Rust. The
   `TapeHandleTable.shared()` mutex does not fall out (the
   tape registry is not behind `Shared` in Rust) and stays a
   named deferral. No Rust sources were touched.

Deviations and findings, all modeled or pinned:

- Blocked entries: Rust spins in `enter_slow`; the sim form
  returns a blocked guard instead of spinning (the 10h/10k
  explicit-substrate precedent). The real-token form spins
  with a 100M budget under the bounded harness.
- rnx `&&` is eager: the Rust short-circuit chain
  `strong == 1 && claim_owner(me) && strong == 1` (and the
  non-callback twin) is transcribed as nested ifs, because
  an eager `claimOwner` steals the owner token on paths
  Rust never reaches it. Found by the blocked-spin directed
  test (owner was 7 where Rust keeps 0), pinned there.
- Cell-id allocation: the per-instance atomic block counter
  must not alias the first block; the counter id
  (761099900) is disjoint from the block range (761030100).
  The aliased form made the first instance's owner read 7.
- `sync_from_any` entry shape: the elem size comes from the
  destination array's created elem size, and the tag rides
  in the header scratch word (the Rust header's own scratch
  slot). Real callers always pass the destination's element
  size, so behavior is identical for reachable calls; the
  explicit-elemSize form stays available only inside the
  logic. The reason for the staging is a stage-0 walker
  bug: a three-parameter method of the natural shape
  (arrays plus tag) with this body present makes the walker
  misread `scanTail`'s parameters (spurious E108 bitwise
  errors at lib.rnx lines 79-98 in every test file). The
  two-parameter staged form is clean; the full signature
  should be restored when the walker bug is fixed. A
  related misattribution: a precedence error in a test file
  (`x == 70000 & 65535` without parentheses) was reported
  at those same scanTail lines in every file, then vanished
  when parenthesized.
- String corpus restrictions, each forced by Rust UB:
  slice/indexOf/trim on invalid UTF-8 bytes are skipped in
  the corpus driver (`skip=badutf8`, both sides); char
  count and char code use the lossy path exactly as Rust
  does. `indexOf` with an invalid-UTF8 needle behaves as
  the empty pattern but still runs the haystack ascii scan
  (flag store observable), transcribed in that order. The
  oracle's from-cstr pool entries are NUL-terminated copies
  (an unterminated buffer reads out of bounds in Rust).
- Oracle transforms for `Shared` (documented in
  target/10m-out/extract.py): T1 token injection, T2
  spin/try_lock blocked returns with two added guard
  variants, T3 counters unconditional (the `#[cfg(test)]`
  form compiled in), T4 field visibility, T5 pub(crate)
  types for the driver, T6 a `Sync` impl the extraction
  needs to share `&Shared` with driver threads. Decision
  text is otherwise verbatim value.rs lines 772-948.

Equivalence evidence:

- The oracle (target/10m-out/, sources kept, binaries
  removed) extracts verbatim `Shared`/`HeapGuard` (two
  copies: real and sim), the common.rs/string.rs header
  logic over malloc-backed blocks, and
  `rnx_array_sync_from_any` over modeled array/Any stubs
  (10l-proven mask/push/pop semantics, unbox_heap retain
  side effect recorded as events). Regeneration of all
  three corpora was rerun and is byte-identical.
- Corpora: `tests/shared_fixtures/` (16 cases, seeds
  `9000 + i * 104729`, 120 ops each over enter/drop/force/
  check with all seven paths exercised: fast 98,
  active-nested 46, active-top via force paths, slow 37,
  blocked-spin 421, blocked-lock 73, panic 175),
  `tests/string_fixtures/` (20 cases, seeds
  `31000 + i * 7919`, 120 ops each over a 12-entry byte pool
  and 6 text pool), `tests/sync_fixtures/` (12 cases,
  seeds `77000 + i * 31337`, 60 ops each, pool strings
  preset to refcount 1000 so no pool string frees
  mid-case). Always-on oracle tests recompute every case;
  gated dumps (RNX_10M_SHARED_DUMP_DIR,
  RNX_10M_STR_DUMP_DIR, RNX_10M_SYNC_DUMP_DIR) diffed
  identical against the fixtures.
- Ported Rust tests 1:1: `sole_owner_access_skips_the_mutex`
  (shared_table), `shared_handle_takes_the_mutex_on_both_threads`
  and `moved_handle_claims_fast_path_on_the_new_thread`
  (shared_threads, barrier/flag based, delta assertions;
  each run three times clean, 12/12), plus the string_tests
  subset (concat, slice clamps, multibyte slice/index,
  indexOf offsets, trim/char-code, eq, immortal, int_to_str,
  release_str) and a callback-claim blocking scenario
  (waiter observes the holder's active token, then takes
  Slow deterministically).
- Oracle thread mode on the verbatim copy prints the same
  counter outcomes (`t1 fast=5 slow=0`, slow increments on
  both threads, moved handle slow unchanged).

Perf: same op sequences on both sides with checksum
equality asserted (200000 decision-path, 840000 string
header). Oracle bench modes print under 1 ms (shared,
50,000 ops) and 1-2 ms (string, 2,000 rounds x 12 pool
strings); rnx JIT lands about 10-12 ms (shared decisions,
at least roughly 10x, sub-millisecond oracle resolution)
and about 67-75 ms (string header, roughly 40x). The
string gap is per-byte copies and lossy conversions
against in-place Rust slices; the decision gap is the
atomic substrate calls per enter.

Files: `lib.rnx` (+1,301/-21), `tests/shared_table.rnx`
(205), `tests/native_string.rnx` (257),
`tests/shared_threads.rnx` (252),
`tests/shared_oracle.rnx` (195),
`tests/string_oracle.rnx` (486),
`tests/sync_oracle.rnx` (211),
`tests/sync_directed.rnx` (75),
`tests/bench_shared_str.rnx` (65),
`tests/shared_fixtures/` (16), `tests/string_fixtures/`
(20), `tests/sync_fixtures/` (12), this README section.
Suite: bounded `rnx test --project runtime` passes 160
tests (123 prior + 37 new), `rnx fmt --check` clean on
touched files. No Rust tiers were needed (no Rust touched).

Recommended 10n: the `native/io` pure-logic pocket
(protected-path checks, arg handling) over the landed
substrates, or the `TapeHandleTable.shared()` mutex now
that the explicit-lock shapes are proven. The stage-0
walker scanTail corruption (three-parameter method plus
body) wants a compiler-side fix before the sync entry
point can take its natural signature.

## Slice 10n: walker investigation, sync signature restored, io pocket (landed)

Three items, in order.

1. Walker corruption: no reproduction at HEAD c47c77cd in any
   tried shape, and no walker change landed. Shapes tried,
   each bounded (`ulimit -v` 4 GiB, timeout 120) on the
   prebuilt ci-test binary: delegating and inlined bodies;
   three-parameter orders (srcWords, tag, events) and
   (events, srcWords, tag); the four-parameter natural
   signature (events, srcWords, tag, elemSize) in both
   orders; updated call sites with the full 160-test suite;
   a minimal standalone program with the method before and
   after the scanTail-shaped function; and the restored
   signature through `rnx run` (Cranelift JIT) and
   `rnx build` (LLVM), whose binary printed the same
   events/len/offsets line as the JIT run. Every shape
   checked and ran clean: no E108 at the scanTail lines in
   any test file. Two audit notes for whoever revisits this:
   bitwise-operand E108s are produced by LIR lowering
   (`lower_binary_bitwise`), not by the semantic walker,
   which performs no bitwise type check; and the semantic
   walker's per-function state (scopes, expected,
   enum_hint, allow_this, current_class) is saved and
   restored on every path audited, with parameter types
   read from per-name maps built before walking. The
   likeliest remaining explanations are a stale binary or
   a stale on-disk cache during the 10m attempt (the
   wandering lines and the test-file precedence error
   reported at scanTail lines both fit span replay better
   than a live walker leak), or a body shape not recovered
   here. What landed instead of a speculative fix: a
   regression pin, `three_param_method_does_not_corrupt_scan_tail_params`
   in `compiler/frontend/tests/suites/walker_regressions.rs`,
   which checks the exact reported shape (scanTail-shaped
   free function with a static wrapper, plus a
   three-parameter (array, tag, array) method with a
   substantial body in the same module) and must stay
   diagnostic-free. Frontend tier: `package(frontend) and
   kind(lib)` 1,422 passed.
2. `syncFromAny` natural signature restored in `lib.rnx`:
   `syncFromAny(events, srcWords, tag, elemSize)` delegating
   to `rtSyncFromAny`. The 10m staging (tag in the header
   scratch word, elem size from `createdElem`) is gone from
   the method and its callers; `sync_oracle` passes the
   drawn tag and elem size explicitly and the scratch
   staging lines are removed from both sync test files.
   Behavior is unchanged: the sync fixtures are untouched
   and still match byte for byte through the oracle test,
   and the bounded runtime suite passes.
3. `native/io` pure-logic pocket, appended to `lib.rnx`
   (~240 lines): `RtIoLogic` (decimal formatting over the
   landed hi/lo u64 division, with the i64 magnitude taken
   by wrapping negation so `i64::MIN` formats correctly;
   `parsePanicBacktraceEnv` over an explicit has-env flag
   and unset default; the splitmix `fileHash` finalizer with
   shift masks reproducing u64 logical shifts on signed
   `Int`; `prefixedLine` over the landed lossy UTF-8
   substrate) and `RtProtectedPath` (`normalizedAbs` lexical
   normalization over explicit cwd and canonical parameters,
   `hasManifestAbove` over an explicit manifest-dir set,
   `isProtectedPath` with its case-insensitive name and
   component checks plus the target-under-manifest gate,
   `s301Message` with the trap text verbatim, and
   `checkProtectedWrite` as the boolean decision). Deferred,
   named: the trap substrate itself (export trap, stderr
   print, exit), real canonicalize/current_dir/is_file
   probes, the stdio cache and `read_line_with` loop (the
   `prefixedLine` helper ports ahead of its only caller),
   file/process/clock/env syscall paths, and
   backslash-separated paths (the port splits on '/', the
   unix separator the oracle host uses).

Equivalence evidence (item 3): the oracle
(`target/10n-out/oracle.rs`, sources kept, binary removed)
extracts verbatim `dec_u64_str`/`dec_i64_str`,
`file_hash`, `prefixed_line`, the protected-path region
(`normalized_abs`, `has_manifest_above`,
`is_protected_path`) and the S301 format string, with five
documented transforms (env cfg! to a parameter, cwd and
canonicalize to parameters, is_file to an explicit dir set,
the two protected-path helpers called in model form, trap
substrate dropped from the message formatter). Regeneration
of the corpus is byte-identical, and the gated direction
(`RNX_10N_IO_DUMP_DIR`) diffed identical against the
fixtures. Corpus: `tests/io_fixtures/` (12 cases, seeds
`41000 + i * 7919`, 60 ops each over path ops with drawn
cwd/canonical/manifest sets, dec ops, hash ops, env ops,
and prefixed-line ops; 3,600 dump lines). Always-on:
`tests/io_oracle.rnx` recomputes every case. Ported Rust
tests 1:1 in `tests/io_pocket.rnx`: `dec_helpers_match_to_string`,
`panic_backtrace_env_parsing` (the `None` arm becomes the
explicit unset-default parameter, both values pinned),
`prefixed_line_valid_and_invalid_utf8`, and
`protected_path_git_component_case_insensitive` (the
scratch-dir base becomes the model path `/proj`), plus
directed pins for lexical normalization, target gating,
the exact S301 text, and file-hash vectors.

Perf (item 3): same op sequence on both sides with equal
checksums (200,000 iterations of dec length xor, file hash
xor, and protected-path check; oracle `bench` mode prints
40 ms, checksum `1a2a3c1cfc928314`). rnx JIT
(`tests/bench_io_pocket.rnx`): 1,735 ms, roughly 43x the
oracle, dominated by per-check string splitting and
substring allocation in path normalization against
in-place Rust component iteration.

Docs: manual 17's two S301 rows now state the enforced
rules as implemented (case-insensitive `Project.config` /
`Project.deplock` file names, case-insensitive `.git` /
`.rnx` components, and `target` components gated on a
`Project.config` above the parent directory).
`check:content` passes (325/325 rnx examples, 1430/1430
stdlib examples); `npm test` shows only the pre-existing
publish-trust failure; `npm run build` passes.

Files: `lib.rnx` (signature restore, +240 pocket lines),
`tests/sync_directed.rnx` and `tests/sync_oracle.rnx`
(explicit tag/elemSize call sites), `tests/io_pocket.rnx`
(8 tests), `tests/io_oracle.rnx`, `tests/io_fixtures/`
(12 files), `tests/bench_io_pocket.rnx`,
`compiler/frontend/tests/suites/walker_regressions.rs`
(new) and its `mod.rs` registration,
`website/src/content/manual/17-diagnostics-directory.md`
(S301 rows), this README section. Suite: bounded
`rnx test` in the package passes 170 tests (160 prior +
8 pocket + oracle + bench), `rnx fmt --check` clean on
touched files.

Recommended 10o: the `TapeHandleTable.shared()` mutex (the
10f named gap, now that the explicit-lock shapes are
proven), or the `read_line_with` loop over modeled chunk
scripts with the mutex substrate named, since its line
splitting logic is the largest remaining pure piece in
`native/io`. If the walker corruption ever reproduces,
the pin in item 1 is the starting shape; check binary
and cache freshness first.

## Slice 10o boundary (recorded before coding)

Survey of the Rust lock discipline in `json_tape.rs` (lines
907-1156) and `native/io.rs` (lines 460-773, tests 2879-3052):

- Tape registry: one `Mutex<TapeDocs>` (`TAPE_DOCS`,
  `LazyLock`), poison recovered with `into_inner` at every
  acquisition. `tape_materialize` holds it across the by_ptr
  lookup, the hit refcount bump, and the miss insert (with
  `NEXT_DOC_ID` an independent `AtomicU32` drawn under the
  lock); `tls_remember` runs after the drop. `tape_resolve`
  holds it, clones the entry, and remembers into TLS before
  the bounds check; the `TAPE_UPGRADED` lock nests inside it
  (order DOCS before UPGRADED, the only nesting). `tape_retain`
  tries the TLS fast entry first (atomic bump, no lock), then
  the lock. `tape_release_fast`, `tape_materialize_fast` and
  `tape_resolve_fast` never lock (TLS Weak upgrade plus the
  atomic `DocEntry.refs`). `tape_release` is two-phase: lock,
  clone, drop; `fetch_sub`; above one returns; fence; lock
  again, recheck zero, remove by_id/by_ptr, and remove the
  upgraded entry under the nested lock. `tape_is_handle`
  locks once. `id_ok` gates before every lock. The
  freestanding copy swaps in `SpinMutex` and a global slot;
  the hosted shape above is the port target. There are no
  Rust thread tests for the registry (the two handle tests
  are single-threaded).
- Read line: `STDIN_READ_SERIAL` (`Mutex<()>`) is held across
  the whole call including blocking reads; `STDIN_LEFTOVER`
  (`Mutex<Vec<u8>>`) guards only buffer operations and is
  released before every chunk read (order serial before
  leftover, never reverse). Each iteration scans the leftover
  for LF (10); a hit returns `prefixed_line` of the bytes
  before it and drains through the LF. Otherwise one chunk
  fills from `next_chunk` (4096-byte buffer): 0 is EOF (empty
  leftover returns `"E"`, otherwise the leftover returns as a
  prefixed partial line and clears), -2 loops back to the
  scan, -1 returns `"R"` with the leftover preserved, and a
  positive count appends to the leftover. `prefixed_line`
  prefixes `L` to the lossy UTF-8 text; CR bytes are content.
  The leftover helpers (`take`/`len`/`splice_front`) lock
  independently and are used by the stdin read path. The
  stdio cache (`StdioCache`, 470-553) is two `BTreeMap`s
  under one `Mutex`: key (fd, readable) to (handle, count),
  handle to key; insert drops stale entries from the other
  map on overwrite/move, close decrements or removes both
  entries at the final count. `read_line_with` itself does
  not consult the cache; only the leftover pair is required.

Port shape, top-down: (1) `TapeHandleTable` gains a real
`@std/sync Mutex` (10m pattern) taken in exactly the Rust
phases above when the table is the shared one
(`makeSharedTapeTable` enables it; explicit instances keep
the caller-synchronized model), per-entry refcounts become
`AtomicInt` cells mirroring `DocEntry.refs`, and the doc
serial assignment moves inside the lock (the port's Arc-ptr
identity analogue). A lock log records lock/unlock pairs for
the decision-level test. (2) `RtStdinState` carries the
leftover bytes behind the serial+leftover mutex pair with
the same lock order and log, `RtScriptedChunks` models the
Rust test feeder as an explicit parameter (steps, rest,
max-step, its own chunk mutex), and `RtIoLogic.readLineWith`
transcribes the loop. `RtStdioCache` transcribes the cache
logic with an opt-in real lock matching the Rust global
helpers. Real fd reads, poison recovery, the
`stdio_write` fd map, and the upgraded-map registry stay
deferred named.

## Slice 10o: shared-table mutex, read_line loop, stdio cache (landed)

Landed disposition, top-down from the boundary above:

1. Shared-table mutex. `TapeHandleTable.shared()` now
   constructs through `makeSharedTapeTable`, which enables
   a real `Mutex` (`Mutex.byId`, ids from
   `AtomicInt.byId(761070050)`). `materialize` (hit and
   miss), `resolveRoot`, `isHandle`, slow-path `retain`,
   and both `release` phases lock in the Rust order;
   `materializeFast`, `resolveFastRoot`, `releaseFast` and
   fast-path `retain` never lock; `id_ok` rejection precedes
   every lock. Refcounts are per-entry `AtomicInt` cells
   (ids from `AtomicInt.byId(761060001)`), so fast-path
   bumps and the release CAS loop mirror the Rust atomics;
   `release` transcribes the two-phase shape (lock, clone
   cell, unlock, decrement, lock, recheck, remove) with the
   pre-existing zero-count guard kept in place of the Rust
   wrapping `fetch_sub`. The exhausted-id assert unlocks
   first (Rust panics under the lock and recovers through
   poison; the rnx mutex has no poison, so holding it would
   self-deadlock). The `TAPE_UPGRADED` nested lock stays
   deferred with the upgraded registry; when it lands the
   order is DOCS before UPGRADED as in Rust. Explicit
   instances keep `useLock` off by default;
   `enableRealLock()` turns the same discipline on for the
   decision test.
2. Read-line loop. `RtStdinState` (leftover bytes, serial
   and leftover `Mutex`es, lock log; ids from
   `AtomicInt.byId(761090001)` step 2), `RtScriptedChunks`
   plus `RtChunkStep` (the Rust `ScriptedChunks` with its
   per-call chunk mutex from `AtomicInt.byId(761091001)`),
   and `RtIoLogic.readLineWith` transcribing the scan,
   refill, EOF, retry and error arms branch for branch. The
   leftover `take`/`len`/`spliceFront` helpers port 1:1.
   Deviations: a 10M-iteration guard returns `"R"` where
   Rust loops forever on a perpetual retry source (finite
   scripts terminate first), and an out-of-contract feeder
   code below -2 returns `"R"` where Rust would slice-panic
   on the negative count (the modeled feeder never produces
   one).
3. Stdio cache. `RtStdioCache` transcribes both maps and
   all three operations, including both overwrite-drop
   branches. The Rust instance methods run unlocked (local
   `mut cache`); the port matches with `useLock` off by
   default and `enableLock()` for the global-helper form.
   Removal truncates by rebuild, not `Array.pop()` (see
   findings).

Equivalence evidence:

- Read-line differential corpus: the oracle
  (`target/10o-out/oracle.rs`, sources kept, binary
  removed) extracts verbatim `prefixed_line`,
  `read_line_with`, the leftover helpers, `StdioCache`, and
  the test `ScriptedChunks`/`scripted_reader` from io.rs
  (edition 2024, for the let-chains; the only transforms are
  dropping the stdin globals and the fd reader, which the
  modeled feeder replaces). Corpus in
  `tests/readline_fixtures/` (24 cases, seeds
  `51000 + i * 104729`, 30 calls each): headers pin seed,
  max-step (1/2/3/5/4096), full stream hex and step count;
  per call the result bytes, leftover bytes and pending
  step count. Streams mix empty segments, NUL/CR/0xFF/0xC3/
  0x80 bytes, LF-terminated and EOF-partial tails, and
  9,000-11,000-byte lines; chunk plans slice at 1-9 bytes
  with retry steps (1-in-11 draws) and error steps
  (1-in-29 draws) injected. Generation ran twice
  byte-identical. `tests/read_line_oracle.rnx` recomputes
  every case; the gated direction
  (`RNX_10O_READLINE_DUMP_DIR`) diffed identical against
  the fixtures and against a fresh oracle generation.
  `stdio.txt` pins the cache lifecycle and overwrite
  sequences against the same oracle.
- Ported Rust tests 1:1 in `tests/read_line.rnx`:
  `read_line_splits_chunks_mid_line_and_eof_without_newline`,
  `read_line_retry_error_nul_and_long_line` (NUL bytes and
  the 10,000-byte line byte-compared; note the Rust test
  drains the preserved leftover with `take_stdin_leftover_from`
  before the EOF call, transcribed), `stdin_leftover_splice_roundtrip`,
  `read_line_concurrent_readers_preserve_lines` (2 workers
  x 5 lines over a max-step-3 feeder, sorted comparison),
  `stdio_cache_refcount_lifecycle`,
  `stdio_cache_overwrite_drops_reverse_index`, and
  `stdio_cache_global_helpers_parallel_balance` (4 workers
  x 200 iterations, per-worker code 200*31). The
  poison-recovery test is not ported: the @std/sync mutex
  has no poison state, so there is nothing to recover; its
  outcome sequence is covered by the retry/error test.
  Directed additions pin the empty-bytes-step EOF quirk
  (an empty `Bytes` step returns 0 from the feeder, so the
  call ends as EOF and the next call continues the script),
  empty lines, CR retention, and the exact lock-order log
  (serial-lock, five leftover pairs for scan/extend/scan/
  extend/scan-found, serial-unlock).
- Tape mutex: `tests/tape_mutex.rnx` pins the decision
  sequences from the survey (materialize one pair, fast
  paths zero, slow retain one, release-above-one one,
  final release two, failed resolve still locks and
  remembers, id gate zero) on an explicitly locked table,
  plus the shared table in real mode. Real-thread tests in
  `tests/tape_shared_threads.rnx`: four workers
  materializing distinct docs concurrently (distinct ids,
  per-worker code 511), two workers materializing the same
  shared doc (equal handles, code sum 22, exactly one
  final release), a 4x200 retain/releaseFast hammer on one
  handle (zero failures, count unchanged), and main/worker
  fast-slot coherence under barrier contention (both sides
  code 31, main slot untouched). Determinism evidence: the
  standalone distinct-docs test ran 20/20 clean after the
  fixes below, and the full suite ran 189/189 five times.
  The Rust oracle (`target/10o-out/tape_oracle.rs`)
  extracts the verbatim registry region and runs the same
  three scenarios: three runs print distinct ids 1-4 with
  codes 511x4, same-doc handles equal with code sum 22,
  hammer fails [0,0,0,0], matching the port's outcomes
  exactly. What is proven deterministic: per-call lock
  phases and outcome codes given the barrier phasing.
  What is modeled: the fast paths scan the entry lists
  under no lock where Rust upgrades a Weak directly, so
  the tests phase structural mutation (materialize,
  final release) behind barriers and keep entry lists
  stable during fast-path phases; interleaving-dependent
  outcomes (which worker takes the final release) are
  asserted as sums, as in Rust.

Perf: same op sequence on both sides with equal checksums
(2,000 lines, max-step 37, 20 passes; oracle `bench` mode
22 ms, checksum `134337920`). rnx JIT
(`tests/bench_read_line.rnx`): the harness test time is
about 518 ms including stream construction on the rnx side
only (the oracle timer starts after its stream is built),
so read the ratio as an upper bound of roughly 23x. The
gap is the 4096-element buffer allocation per refill and
per-byte leftover copies against in-place Rust slices.

Findings:

- `Array.pop()` on an `Array<Int>` holding the handle
  value 131941395333120 (0x780000000000) kills the process
  (exit 1, no diagnostic); the same pop on small ids and
  on the 0x7700... handles works. The popped word is
  evidently released as if it were a managed reference.
  `RtStdioCache` removal therefore truncates by rebuild.
  Worth a stage-0 look at pop's element release for plain
  `Int` arrays; other port code popping handle-like values
  (none found outside this cache) would hit the same fault.
- First concurrent access to a `static let` object is not
  safe in the stage-0 runtime: four workers racing the
  first `TapeHandleTable.shared()` call received two
  table instances (duplicate doc id 1, distinct locks),
  failing the distinct-docs test intermittently (2 of 10
  standalone runs) until the test touched `shared()` on
  the main thread first. Rust `LazyLock` initializes once
  under contention. The mitigation (main-thread first
  touch) is in the test; the substrate race itself is a
  compiler-side follow-up, out of this slice's directories.
- The distinct-docs worker originally released its entry
  while peers still ran lock-free fast scans, which read
  the swapped entry list mid-removal. Rust fast paths have
  no scan and no such window. The test now phases removals
  behind barriers; the port's scan-based slotHit remains
  the modeled gap recorded above, and any future caller
  mixing fast paths with concurrent structural mutation on
  the shared table inherits it.
- `guard`, `pass` and `from` are reserved in rnx and reject
  with E108 at the use site; the new code avoids them
  (`iters`, `round`, `loIdx`/`hiIdx`).

Files: `lib.rnx` (+603/-24: lock wiring and atomic refs in
`TapeHandleTable`, the read-line/feed/state classes, the
stdio cache), `tests/tape_mutex.rnx` (109),
`tests/tape_shared_threads.rnx` (295),
`tests/read_line.rnx` (357), `tests/read_line_oracle.rnx`
(249), `tests/bench_read_line.rnx` (72),
`tests/readline_fixtures/` (25 files), this README section.
Suite: bounded `rnx test --project runtime` passes 189
tests (170 prior + 19 new) five times consecutively;
`rnx fmt --check` clean on touched files. No Rust sources
touched.

Recommended 10p: the `stdio_write` fd map and
`is_stdin_handle` over `RtStdioCache` (the parallel-balance
test ports the same way), or the `TAPE_UPGRADED` registry
with its DOCS-before-UPGRADED nesting over the now-locked
table, which is the last deferred piece of the tape
registry. The `Array.pop()` release fault and the
concurrent-first-touch static-let race want compiler-side
decisions before any port leans on either.

## Slice 10p boundary (recorded before coding)

Survey of the Rust registries at HEAD 07fe25c6:

- `TAPE_UPGRADED` (json_tape.rs lines 929-935, 1040-1046,
  1102-1156): one `Mutex<IntHashMap<(u32, u32), RawMap>>`
  keyed by (doc id, root). It carries no refcount of its own:
  entry lifetime is the doc entry's. `tape_upgrade_get`
  takes the UPGRADED lock alone and returns the raw pointer
  or null (bad id also null, no lock). `tape_upgrade_set`
  takes it alone, inserts or overwrites, and stores a null
  pointer as a present entry. `tape_resolve` takes DOCS,
  remembers into TLS, bounds-checks, then nests UPGRADED
  inside DOCS for the lookup (order DOCS before UPGRADED,
  the only nesting in the registry). `tape_release` in its
  final phase re-takes DOCS, removes the doc entry, then
  nests UPGRADED to remove the one entry for (id, this
  handle's root) and returns it as `Some(ptr)`; entries for
  other roots of the same doc survive under the dead id.
  The consumers are the native JSON writer paths in
  `native/collections.rs` (`json_write_gmap` over the raw
  map); those stay Rust with the machine glue. There are no
  Rust tests for the upgrade functions.
- `STDIO_HANDLES` (native/io.rs lines 1109-1126): one
  `RwLock<BTreeMap<usize, i64>>` from raw handle to fd.
  The accessor is named `stdio_write()` because it returns
  the write guard; `stdio_fd_of` is the read-guard lookup
  (null handle reads `None` before any lock) and
  `is_stdin_handle` is `stdio_fd_of(handle) == Some(0)`.
  Writes happen in `file_from_handle_impl` (all three cfg
  arms, after `file_register`, and on unix before the
  stdio-cache insert) and the one removal is in
  `rnx_file_close`, after the cache close is not
  `Decremented` and `file_unregister` succeeds. Readers
  that matter: `file_read_impl` and `file_read_bytes_impl`
  take the stdin serial lock only for fd 0. The Rust test
  `stdio_handles_parallel_balance` (8 threads x 400 over
  0x7400... addresses) ports 1:1.

Port shape, top-down: (1) `TapeHandleTable` gains the
upgraded side tables (parallel id/root/map arrays, raw
pointers modeled as caller-chosen map ids with 0 as null)
behind a second mutex taken in exactly the Rust phases,
with lock-log tokens `lockU`/`unlockU` on the same timeline
as the docs tokens so nesting is dump-observable. (2)
`RtStdioFdMap` transcribes the handle-to-fd map with
read/write lock tokens (`rlock`/`wlock`) and a
`fileCloseStep` helper carrying the `rnx_file_close`
ordering over `RtStdioCache`. The `Array.pop()` kill and
the static-let race are investigated with bounded repros;
fixes land only if the owning layer is inside this slice.

## Slice 10p: upgraded registry, stdio fd map, pop and static-let investigations

Items 1 and 2 landed. Items 3 and 4 are root-caused and
deferred named (below): both owning layers are in
`compiler/lir`, outside this slice's sanctioned dirs, and
neither fix is small enough to land safely from the runtime
side.

1. Upgraded registry. `TapeHandleTable` gains `upIds` /
   `upRoots` / `upMaps` side tables and `upMutex`
   (`Mutex.byId` ids from `AtomicInt.byId(761071050)`).
   `upgradeGet` / `upgradeSet` take the upgraded lock alone
   after the id gate, matching Rust. `resolveUpgraded`
   transcribes `tape_resolve` (docs lock held, remember,
   bounds check, nested upgraded lookup) and returns Rust
   `None` as -2, absent as -1, else the stored map id
   (0 for a present null). `releaseWithUpgraded` returns
   -1 for Rust `None` and the stored map id (0 for absent
   or present null) on the final release, removing only
   the released handle's root entry under the nested lock;
   `release` is its boolean wrapper, unchanged for callers.
   `resolveRoot` now holds the docs lock through the bounds
   check and the nested upgraded lookup as Rust does
   (remembering before the check), where the 10o port
   unlocked first; the three lock-log expectations in
   `tests/tape_mutex.rnx` now pin the nested sequences.
   Presence vs null is observable only through
   `upgradedPresent` / `upgradedCount` / `upgradedDump`
   (sorted by id then root), as in Rust the distinction is
   internal to the map. Removal truncates by rebuild, not
   `Array.pop()` (item 3).
2. Stdio fd map. `RtStdioFdMap` holds handle/fd pairs with
   `insert` (overwrite), `remove` (by rebuild), `fdOf`
   (-1 absent; handle 0 always absent, matching the Rust
   null check before the lock), `has` (presence, for the
   fd -1 case), `isStdinHandle` (one read lock, no lock for
   handle 0), `count` and a sorted `dumpText` (BTreeMap
   order; handles here are positive, so signed order is
   unsigned order). One modeled `Mutex` stands for the
   RwLock in lock-enabled mode: readers serialize where
   Rust shares them, which changes no outcome, only
   contention. `RtStdioFdMap.fileCloseStep(cache, map,
   handle, registered)` transcribes `rnx_file_close` lines
   587-593: a `Decremented` cache close returns `dec`, an
   unregistered handle returns `noreg`, otherwise the fd
   entry is removed (`fin-removed` / `fin-absent`).

Equivalence evidence:

- Upgraded corpus: the oracle (`target/10p-out/
  upgraded_oracle.rs`, sources kept, binary removed) reuses
  the 10o verbatim registry extraction of json_tape.rs
  (materialize/resolve/retain/release/upgrade region) with
  a new seeded driver. Corpus in `tests/
  tape_upgraded_fixtures/` (16 cases, seeds `61000 + i *
  104729`, 120 ops each over materialize/set/get/resolve/
  retain/release/set-null/is-handle/get-present/
  release-fast, with per-op sorted upgraded-map dumps).
  Documents are 4/2/1/3-word stubs so resolve bounds
  failures occur in the stream; handles for never-
  materialized slots use packed ids 900+slot, pinning that
  upgrade get/set never consult the docs table. Generation
  ran twice byte-identical. `tests/tape_upgraded_oracle.rnx`
  recomputes every case; the gated direction
  (`RNX_10P_UPGRADED_DUMP_DIR`) diffed identical against
  the fixtures.
- Fd-map corpus: the oracle (`target/10p-out/
  fdmap_oracle.rs`) extracts the `StdioCache` region
  byte-identically (verified by diff against io.rs lines
  470-528) over the real `BTreeMap` behind `STDIO_HANDLES`.
  Corpus in `tests/stdio_fdmap_fixtures/` (16 cases, seeds
  `71000 + i * 104729`, 120 ops each over insert/remove/
  fd-of/stdin/from-handle/close-step/dup/cache-close with
  per-op sorted map dumps, including handle 0 and fd -1).
  `tests/stdio_fdmap_oracle.rnx` recomputes every case;
  gated (`RNX_10P_FDMAP_DUMP_DIR`) identical.
- Directed tests: `tests/tape_upgraded.rnx` (absent vs
  present-null, overwrite, bad-id gate with no lock,
  unknown-doc storage, resolve codes and nesting order,
  final-release single-root removal with stale entries
  under the dead id) and `tests/stdio_fdmap.rnx`
  (insert/overwrite/remove, null handle, negative fd,
  lock tokens, close-step ordering). There are no Rust
  upgraded tests to port; the directed sequences are read
  off the Rust source. Ported 1:1: `stdio_handles_
  parallel_balance` (8 workers x 400, per-worker code
  2800). Thread tests: `tests/tape_upgraded_threads.rnx`
  (4 barrier-released workers setting, reading and
  resolving their own entries plus one shared-key
  contention phase asserted as a set member).
- Perf (`tests/bench_tape_stdio.rnx`, 200,000 iterations
  each side, checksums equal: upgraded 650269, fdmap
  -66646): upgraded oracle 43-44 ms, rnx JIT about
  210-250 ms (about 5x; the rnx side materializes per
  iteration over list scans where Rust hits the by_ptr
  map). Fdmap oracle 5-7 ms, rnx JIT about 57-65 ms
  (about 10x; linear scans and rebuild removals against
  the BTreeMap).

### Item 3 finding: `Array.pop()` kills native code on heap-range scalars

Repro (bounded, `(ulimit -v 4194304; timeout 60 rnx run
...)`, programs kept under `target/10p-out/repro/` during
the slice): pushing 131941395333120 (0x780000000000) on an
`Array<Int>` and popping it segfaults (exit 139, core
dumped) on the Cranelift JIT and on `--backend llvm`, in
both bound and statement forms, and through a helper
return. Controls: pop of 42 works and returns 42; index
get of the same large value works; boxing the same value
as `Any` works; 18014398509481984 (2^54, heap-box range)
pops correctly; 0x780000000007 (low bits set) pops
correctly; the interpreter backend runs the repro cleanly
with the correct value. gdb on the Cranelift run stops in
`rnx_any_release` with its argument register holding the
raw popped word 0x780000000000, called from JIT code
before the next statement executes.

Root cause, two halves. First, the compiler side: pop
lowering (`compiler/lir/src/lower/calls/intrinsics.rs`
lines 1699-1716) calls `__rnx_array_pop` into an `Any`
temporary, boxes it into the element-typed destination,
and a native ownership pass then emits `rnx_any_release`
on the pre-box raw temporary (the exact emission site in
the temp_sweep/ARC family was not isolated; the call and
its raw argument are gdb-proven). Releasing a scalar that
was just consumed by boxing is meaningless but was
designed to be harmless: `rnx_any_release` is documented
to pass arbitrary scalars through untouched
(collections.rs lines 3422-3426). Second, the runtime
side breaks that contract: the release path consults
`heap_tracked`, which speculatively dereferences the word
at `any - 8` (collections.rs line 3748) for any value in
[2^40, 2^48) with low bits zero, before the registry
check. 0x780000000000 sits in that window and is unmapped,
hence the segfault; 42 is below the window, 2^54 is above
it, and the ...007 value fails the mask test, matching
the repro matrix exactly.

Why no fix lands here: the owning layers are LIR
lowering / temp_sweep (stop releasing the pre-box scalar
temporary for scalar-element pops) and `heap_tracked` in
the runtime. The runtime half alone cannot be gated
safely from this slice: the header-word read is the
primary tracking mechanism (the registry mirror is off by
default on 64-bit; `mark_tracked` stamps the header on
every tracked block), so skipping the deref breaks
tracked-object detection. A correct runtime gate needs a
membership-first redesign of `heap_tracked`. Both fixes
are compiler/runtime ownership work outside this slice's
dirs (`compiler/lir` is not sanctioned here; `compiler/
runtime` changes to `heap_tracked` are not small). Landed
instead: this record, the repro matrix, and the standing
port rule (rebuild-truncate, never `Array.pop()` on
handle-like values). A regression test cannot land with
the deferral: added to any native suite it crashes the
harness process. Recommended fix slice: (a) temp_sweep /
pop lowering stops emitting the release for the scalar
branch, with JIT tests on both backends popping the
2^40..2^48 window; or (b) `heap_tracked` membership-first
redesign. Either closes it; (a) matches the ownership
decision to the pass that made it.

### Item 4 finding: concurrent first touch of `static let`

Survey of the lowering (`compiler/lir/src/lower/stmt.rs`
`lower_stmt_var_static`, lines 758-814): load flag slot,
branch if nonzero to the load path, else evaluate the
initializer, retain, store value, store flag 1. There is
no lock, no compare-and-swap, and no fence on any path;
`threadlocal let` shares the shape per thread. The
interpreter mirrors the same slots.

Repro (bounded, same harness, 8 barrier-released workers
racing one `static let` whose initializer counts its own
runs through an `AtomicInt`): 6 of 6 runs raced, printing
2-6 initializations and distinct ids per worker (for
example `inits=3 id3 id1 id2 id3 id1 id3 id3 id1`), exit
0. So the 10o finding stands with a deterministic shape:
the race is in the lowering, not in any one backend, and
`TapeHandleTable.shared()` plus the new
`fdBalanceShared()` test helper both rely on the
main-thread-first-touch mitigation until it is fixed.

Why no fix lands here: once-initialization needs a
synchronized flag protocol in `lower_stmt_var_static`
(CAS 0 to in-progress with a spin/load wait, or a
per-slot lock builtin), mirrored in the interpreter and
carried through both backends and the CLI stream if a new
instruction is chosen. That is `compiler/lir` work,
outside this slice's sanctioned dirs, and it is not a
`compiler/cli` fix. No racy test lands with the deferral
(it would fail nondeterministically); the barrier repro
above is the regression shape to land with the fix.

Files: `lib.rnx` (+412/-13: upgraded side tables, locks
and resolve/release forms on `TapeHandleTable`,
`RtStdioFdMap` with `fileCloseStep`), `tests/
tape_upgraded.rnx` (134), `tests/tape_upgraded_threads.rnx`
(77), `tests/tape_upgraded_oracle.rnx` (181),
`tests/tape_upgraded_fixtures/` (16 files),
`tests/stdio_fdmap.rnx` (148), `tests/stdio_fdmap_oracle.rnx`
(154), `tests/stdio_fdmap_fixtures/` (16 files),
`tests/bench_tape_stdio.rnx` (76), `tests/tape_mutex.rnx`
(lock-log expectations updated to the nested sequences),
this README section. Suite: bounded `rnx test` in the
package passes 205 tests (189 prior + 16 new) three times
consecutively; `rnx fmt --check` clean on touched files.
No Rust or compiler sources touched, so no Rust tiers
apply. The four pre-existing `benches/*.rnx` tweaks and
the parallel agent's `rustdep/` work were left alone.

Recommended 10q: the two compiler-side ownership fixes
above as one LIR slice (pop release emission and
static-let once-initialization, each with its barrier /
window regression tests on both backends), then the
native JSON writer over upgraded maps in
`native/collections.rs` (`json_write_gmap` consumers of
`tape_upgrade_get`) over the registry landed here, or the
sync port proper.

## Slice 10q: pop release and static-let once-init fixes

Both deferred items from 10p are fixed in `compiler/lir`.
No runtime, backend, CLI, or interpreter source changed.

### Item 3 fix: scalar `Array.pop()` no longer releases the raw word

Root cause confirmed and refined. The 10p gdb evidence
(crash in `rnx_any_release` on the raw popped word) held,
but the killing release was not only the temp_sweep
insertion after `__rnx_any_box`. Two further emission
points release the same `Any`-typed pop temporary: the
ownership analysis behind `release_old_sites` (the
temporary stays `Owned` after boxing, so it lands in the
ever-owned set backends release at function exit), and
the backends' own owned tracking for the pop call. All
three treat the temporary as a heap reference because pop
lowering types it `Any`, while for scalar element arrays
it holds a raw scalar word that `heap_tracked` then
dereferences in the [2^40, 2^48) window.

Fix, at the layers that made the decision:

- Pop lowering (`lower/calls/intrinsics.rs`): after the
  box for a scalar element type (Int, Byte, UInt, Bool,
  Float, Float32), emit `__rnx_any_release_box` on the pop
  temporary. Release-box is membership-gated in the
  runtime, so it is a no-op on a raw scalar, balances the
  retain when the box passthrough retained a heap box,
  and clears the temporary from backend owned tracking
  on both backends (verified in cranelift and LLVM
  call lowering). Managed element types (String, class,
  Array, Any, Enum, Closure) emit no release-box: their
  popped temporary still owns a real reference that the
  existing paths release.
- temp_sweep (`temp_sweep.rs`): the sweep no longer
  inserts a `Release` for a scalar-pop temporary consumed
  by `__rnx_any_box`, and the ownership transfer marks
  such a temporary consumed at the box. The predicate is
  narrow: the local's only definitions are
  `__rnx_array_pop` calls (or `ArrayPop`) on arrays whose
  element type is scalar.

The runtime `heap_tracked` membership-first redesign
(option (b) in 10p) was not taken. The LIR emission was
the incorrect ownership claim (a raw scalar typed `Any`
and tracked as owned), and correcting it there keeps the
runtime header-word fast path intact. The runtime remains
unsafe to call with arbitrary scalars in the window, so
`rnx_any_release` must still never be handed a raw word;
generated code no longer does so for pops.

Regression coverage: `pop_scalar_temp_is_not_released`
and `pop_managed_temp_keeps_release_semantics` in
`compiler/lir/tests/temp_death.rs` (scalar pop temp is
consumed by release-box and absent from release sites;
class and String pop temps keep their semantics), plus
`jit_array_pop_scalar_and_managed` /
`llvm_array_pop_scalar_and_managed` covering the 10p
matrix (42, 2^54, the ...007 value, 2^40, 2^48-1, the
0x780000000000 killer in bound and statement forms, Bool
and Float pops) and managed pops (class, String, Any,
100-iteration loops). Before the fix the killer case
segfaulted (exit 139) on both native backends and ran
clean on the interpreter; after the fix all forms return
the correct values on both backends. A live-count check
on managed pops showed no leak.

Port rule update: `Array.pop()` is safe to use again in
the ported runtime, including on handle-like scalar
values in the old crash window. The rebuild-truncate
sites from 10o/10p stay as they are (behavior is the
same either way); revisiting them is optional cleanup,
not a correctness need.

### Item 4 fix: `static let` once-initialization

`lower_stmt_var_static` (`lower/stmt.rs`) now runs a
once protocol for non-threadlocal statics. Threadlocal
statics are unchanged (per-thread by construction).

Protocol, per static, using the existing
`__rnx_sync_atomic_get/cas/set` substrate (no new
runtime ABI, no new IR, so no CLI stream or backend
change):

- Fast path unchanged: plain flag cell set means the
  value cell is loaded directly.
- Slow path: the flag cell index derives a reserved
  atomic cell id (2^62 + flag slot, outside the byId
  range user code picks for `AtomicInt`). State 0 is
  unclaimed, 1 is in-progress, 2 is done. A thread CASes
  0 to 1 to become the initializer; losers spin on the
  atomic get. The winner runs the initializer, stores
  the value cell, stores the flag cell, then stores
  state 2 with a SeqCst atomic set. A thread that
  observes state 2 rechecks the flag cell before loading
  the value, so publication order does not depend on
  plain store visibility alone.
- Bounded waiting: no yield primitive exists in the
  substrate, so spinning is on atomic get calls.
  In-progress spins stop after 33,554,432 iterations and
  the waiter tries to abandon the claim (CAS back to 0)
  and retry; a state-2-with-flag-clear cell (a stale
  cell from an earlier compilation in the same process,
  or an initializer that died between the flag store
  and the state store) is reclaimed after 1,024
  rechecks. If the reclaim CAS fails and the cell still
  reads free with the flag clear, the thread initializes
  directly. That last fallback keeps single-threaded
  freestanding targets working, where the sync atomics
  are stubs that always fail CAS.

Semantics decisions:

- Exactly one initializer execution on substrates with
  working atomics, unless an initializer runs longer
  than the spin budget while another thread waits. In
  that pathological case the waiter abandons the claim
  and a second initialization can run; the last store
  wins. The budget (tens of millions of atomic gets,
  roughly seconds) is the documented bound.
- Initializer throws: the claim is abandoned in place
  (state stays 1, flag stays clear), exactly the flag
  state the old lowering left on a throw. The next touch
  spins out the budget, reclaims, and retries the
  initializer, matching the old retry-on-next-touch
  behavior. Verified with a flaky-initializer repro
  (first touch throws, caught by the caller; second
  touch returns the value, initializer ran twice).
- Recursive first touch (the initializer touching the
  same static) is not detected. The recursive touch
  waits out the budget, reclaims, and re-enters the
  initializer, which is the pre-fix recursion behavior
  plus a delay. Rust `OnceLock` panics on recursion;
  this lowering keeps the old semantics instead. Do not
  recurse into a first touch.
- Atomic cell ids are process-global, as with
  `AtomicInt.byId`. A second JIT compilation of the same
  source in one process reuses the slot-derived id and
  finds a stale state-2 cell; the flag recheck plus
  stale reclaim above makes that case initialize
  correctly (covered by the repeated-compile barrier
  test receipts below).

Interpreter divergence, unchanged from before this
slice: interpreter threads each run a fresh `Machine`
with fresh statics (`threads.rs` spawns construct a new
`Machine` per thread), so a `static let` first-touched
from interpreter threads initializes once per machine,
not once per process. The barrier repro prints 8
initializations under `--backend interpreter` before
and after this fix, while both native backends print
one initialization. Fixing that
needs shared statics in the interpreter machines, which
is outside this slice; native behavior is the reference.
Single-threaded interpreter use matches the new
semantics (the flaky-throw retry also works there).

Regression coverage:
`static_let_lowers_to_once_init_protocol` in
`compiler/lir/tests/lower.rs` (get/cas/set present, id
derives from the flag slot; threadlocal lowering emits
no sync atomics), plus
`jit_static_let_once_init_race` and
`llvm_static_let_once_init_race` (8 barrier-released
workers, initializer slows itself with a counted spin
loop so the race window is wide; asserts init count 1
and one identical instance id across workers; three
fresh compilations per test so the stale-cell path is
exercised too). Before the fix the repro raced 6 of 6
runs with 2 to 8 initializations; after, 1 of 1 each
run on both backends.

### Verification (10q)

- Repros bounded (`ulimit -v 4194304`, `timeout 60`,
  core dumps off): pop killer 139 before, exit 0 with
  the correct value after, cranelift and LLVM;
  interpreter exit 0 before and after. Static barrier
  repro: inits=8 distinct ids before, inits=1 identical
  id after, both backends, repeated runs.
- `package(lir)` (all kinds): 305 tests pass, including
  the temp_death and lower suites where ARC regressions
  from release elision would show.
- `binary(jit)` (cranelift and LLVM): 113 tests pass,
  including the four new tests above.
- Bounded `rnx test --project runtime` from
  `compiler/selfhost`: 205 passed, 0 failed (unchanged
  count; no runtime port changes were needed).
- `package(runtime) kind(lib)` was not run: no runtime
  source was touched.

Files: `compiler/lir/src/temp_sweep.rs`,
`compiler/lir/src/lower/calls/intrinsics.rs`,
`compiler/lir/src/lower/stmt.rs`,
`compiler/lir/tests/temp_death.rs`,
`compiler/lir/tests/lower.rs`,
`compiler/cranelift/tests/jit.rs`,
`compiler/llvm/tests/jit.rs`, this README section.

Recommended 10r: the native JSON writer over upgraded
maps, or the sync port proper. The port can now use
`Array.pop()` and concurrent first touch of shared
statics freely; the main-thread-first-touch mitigation
in the shared-table tests is no longer required (the
tests keep it harmlessly).

## Slice 10r boundary (recorded before coding)

Survey of the native JSON writer paths at HEAD 4d57e5a7.
Hosted copy in `compiler/runtime/src/native/collections.rs`
(freestanding copy at line 10957+ is the same logic with the
`core` spellings; the port targets the hosted shape once):

- Formatting core (lines 1404-1584): the `JsonSink` trait
  (`String` and `JsonBufSink`-byte-buffer impls),
  `json_push_int` (wrapping magnitude, i64::MIN safe),
  `json_escape_into` (only `"` `\` LF CR TAB BS FF get short
  escapes; other bytes below 0x20 become `\u00xx` lowercase
  hex; 0x7F and all bytes >= 0x20 pass through raw),
  `json_fmt_float_into` (non-finite prints `null`; finite
  integral prints Rust `{f:.1}`; otherwise Rust Display
  `{f}`, the shortest round-trip decimal with no exponent
  ever; an 8-entry TLS rendered-text memo keyed by bits is
  perf-only and invisible in output).
- `json_write_gmap` (1586-1618): snapshots the generic map
  first (snapshot retains every active key and value through
  `gkey_retain`/`gval_retain`: inline words and words below
  `MIN_HEAP_ADDR` (0x1000) are skipped, heap-box members are
  retained, other words are retained only when
  `heap_tracked`). It then writes `{`, skips pairs whose key
  is not an `ANY_BOX_STR` heap box or whose unboxed string
  pointer is null (skips do not touch the comma state), and
  writes each kept pair as escaped `native_str` key (lossy
  UTF-8 over the string bytes), `:`, and a recursive native
  write at depth+1. After `}` it releases every snapshot
  pair in snapshot order (`gkey_release`, then
  `gval_release` over the raw value word), kept or skipped.
- `json_write_tape_map` (1620-1646): the upgraded-map
  consultation point. Fast arm: `tape_resolve_fast` hits
  (TLS slot for the id, root in bounds), then
  `tape_upgrade_get(handle)`; a non-null upgraded map goes
  to `json_write_gmap`, otherwise `tape_write_doc` over the
  doc at the same depth. Slow arm: `tape_resolve` (locks
  DOCS, remembers into TLS before the bounds check, nests
  UPGRADED for the lookup; lock order DOCS before UPGRADED,
  the only nesting); `None` writes `null`, a non-null
  `upgraded` field goes to the gmap writer, otherwise the
  tape writer. A present-but-null upgraded entry reads as
  null in both arms and falls back to the tape writer.
- `json_write_native` (1648-1723), dispatch order:
  depth > 64 panics `json max depth exceeded`; inline-tag
  words (55-bit payload, check pattern) print bool or the
  payload as int (inline uint rides here, printed as
  signed); heap-box words dispatch on the low marker
  (int, bool `payload != 0`, float bits, and every other
  marker including a heap uint box falls into the string
  arm over `native_str(payload)`); word 0 prints `null`;
  a tape handle whose `tape_resolve_fast` hits goes to the
  tape-map writer; a `json_map_contains` word (registered
  generic map pointer; zero, inline, and box-marked words
  never match) goes to the gmap writer; any other word
  still reported by `tape_is_handle` goes to the slow
  tape-map writer; a heap-tracked elem-8 array whose dtor
  is `json_elem_dtor_addr` writes `[` elements `]` at
  depth+1; a heap-tracked proxy array (same shape, proxy
  dtor) of length 1 unwraps to its single element at
  depth+1 and of any other length falls through; everything
  else prints `null`. No retain or release happens on the
  scalar, tape, or array arms; releases happen only in the
  gmap writer, after the closing brace.
- Entry points (1742-1768): `rnx_json_stringify` writes
  into a reusable string buffer and returns a new string;
  `rnx_json_stringify_into` writes through `JsonBufSink`
  into a byte buffer at a clamped start offset, panicking
  `byte buffer out of bounds` on a null buffer, a negative
  position, or overflow past the buffer end (bytes written
  before the overflow stay written), and returns the
  written length.
- Tape-to-native materialization feeding the writer
  (1098-1402): `tape_to_any` (null word 0, boxed scalars
  through `rnx_any_box` so in-range ints and all bools
  inline-encode, strings through `json_box_str`, arrays as
  tracked elem-8 native arrays, objects as tape handles
  through materialize-fast-then-materialize),
  `tape_upgrade` (existing upgraded map wins; otherwise
  resolve or panic `null map handle`, create a generic map,
  register it in the json-map set, store it in
  `TAPE_UPGRADED` before filling, then set each pair and
  release the key box and the value (tape-element release
  for handles, any-release otherwise) per pair), and
  `rnx_json_parse` (proxy-wraps a root that is a registered
  map or a live tape handle), `rnx_json_unwrap` (map and
  handle words pass with a tape retain for handles; a
  length-1 proxy array unwraps with untrack and array
  release; anything else panics `json object expected`).
  `json_deep_free_map` (1306-1328) is the release cascade
  behind `rnx_gmap_free` on registered maps: unregister,
  take all entries, release each key, then recurse into
  registered-map values, tape-free handle values, or
  any-release the rest.
- Value-level surface (`machine/builtin_json.rs`, 189
  lines): `json_from_tape`, `typed_to_value`, `json_write`,
  `gmap_key`, retain/release-ref already landed in 10d as
  `RtJsonContext` (`jsonFromTape`/`typedToValue`/
  `jsonWrite`) over `RtValue`/`RtGMapState`. The machine
  writer differs from the native writer in depth-failure
  shape only (a `Fatal` error return where native panics)
  and in reaching maps through `json_maps` membership on
  `Pointer` values; its float and escape rendering is the
  same `json_fmt_float_into`/`json_escape_into` core. The
  10d deferred machine-coupled pieces (real `Machine`
  tables, `drop_value` cascades, the `__rnx_json_*` exec
  dispatch in `machine/builtin.rs`/`exec.rs`) stay
  deferred here.
- Rust tests over this surface: `escape_plain_passthrough`,
  `escape_table_exact`, `escape_mixed_runs`,
  `float_into_matches_fmt_float`,
  `float_cache_repeat_stable`, `push_int_exact` (the
  hedging test module at collections.rs 1770+), and
  `json_upgraded_map_repeated_get_free_cycles_do_not_drift`
  plus `json_maps_parallel_balance` (the common-adjacent
  test module at 2139+). No other direct writer tests exist;
  most coverage is through `rnx_json_stringify` in product
  tests.

Port shape, top-down: (1) `RtNativeJson` over an explicit
`RtNativeJsonContext` holding the 10p `TapeHandleTable`,
a generic-map store keyed by synthetic map addresses
(words stay raw `Int` bit patterns, as in Rust), the
json-map registry set, heap-box membership and payloads,
the string pool behind `native_str`, tracked native
arrays (elem/proxy/other dtors) over `RtNativeArray`
slots, and a retain/release event log. Word helpers
transcribe `any_inline_tag`/`any_inline_payload`,
`any_box_addr` membership (the inline threadlocal image
arm is unobservable on the writer paths: inline words
return earlier or fail the str-marker test),
`rust` any-box creation (inline encode when in range,
heap box otherwise), `gkey_of`/`gval_of` canonicalization
for map set/get/delete, and the retain/release decision
tables. The writer transcribes the dispatch order above;
depth failure returns an error result carrying the
partial text in place of the Rust panic-abort (the 10d
precedent), and a gmap whose nested write fails does not
run its post-write releases, matching abort semantics.
`stringifyInto` models `JsonBufSink` as write-then-copy
with the same prefix bytes and overflow error.
(2) `tapeToAny`, `tapeUpgrade`, `jsonParseNative`
(the proxy wrap) and `jsonUnwrap` transcribe the
materialization releases, so upgraded maps, dangling
handles, and proxies reach the writer in the same states
Rust produces; the round-trip corpus also runs the 10d
value-level `jsonFromTape` + `jsonWrite` on the same
documents and pins both texts. (3)
`TapeHandleTable.shared()` main-thread-first-touch
mitigation removal is attempted only if a bounded
barrier probe (8 workers racing the first `shared()`
call, no main-thread touch, in a fresh process) passes
repeatedly under the 10q once-init; the thread tests
change minimally (mitigation lines and comments only)
and only on that evidence.

## Slice 10r: native JSON writer over upgraded maps (landed)

Landed disposition, top-down from the boundary above:

1. Native writer core. `lib.rnx` gains
   `RtNativeJsonContext` (the explicit registry holder: tape
   table from 10p, box membership/payloads/counts, string
   pool, generic-map store keyed by synthetic addresses,
   json-map registry via the new `RtJsonMapRegistry`,
   heap-tracked arrays over `RtNativeArray` slots with
   elem/proxy/other dtors and refcounts, and a
   retain/release event log) plus `RtNativeJsonResult` /
   `RtNativeJsonWordResult` holders. Words stay raw `Int`
   bit patterns. Transcribed: `any_inline_tag` /
   `any_inline_payload` / inline encode (55-bit payload,
   check pattern), any-box creation (inline encode in
   range, heap box otherwise, pass-through for already
   boxed), `gkey_of` / `gval_of` canonicalization for map
   set/get/delete, the `gkey_retain` / `gval_retain` /
   `gkey_release` / `gval_release` decision tables, the
   `JsonSink` chunk semantics (see the sink finding
   below), `json_write_native` in Rust dispatch order,
   `json_write_gmap` over a retaining snapshot with
   post-write releases in snapshot order (skipped pairs
   included), and `json_write_tape_map` with the fast arm
   (`resolveFastRoot` + `upgradeGet`) before the slow arm
   (`resolveUpgraded`, DOCS before UPGRADED nesting through
   the 10p table). Depth failure returns an error result
   with partial bytes; a gmap frame whose nested write
   fails runs no post-write releases (abort semantics).
   A heap-tracked array release at refcount zero cascades
   through `jsonReleaseBits` per element, matching the
   `rnx_any_release` tracked cascade the writer's
   snapshot releases can trigger. `stringifyInto` models
   `JsonBufSink` with a chunk-checking sink limit.
2. Materialization and round trip. `tapeToAny` (parent
   array address reserved before children are converted,
   matching Rust allocation order), `tapeUpgrade`
   (register and store the map before filling, per-pair
   key/value releases, tape-element release for handle
   values), `jsonParseNative` (proxy wrap for map/handle
   roots), `jsonUnwrap`, `gmapGetAny` / `tapeRead` /
   `tapeKeyMatches` (the `rnx_gmap_get` tape fast path),
   and `gmapFree` with `jsonDeepFreeMap` (unregister, take
   all, per-entry key release then recurse / tape-free /
   any-release). The 10d value-level `jsonFromTape` +
   `jsonWrite` round trip runs in the corpus (`vround`
   ops) on valid-UTF-8 documents, where it is byte-equal
   to the tape writer; the invalid-UTF-8 divergence
   (lossy replacement versus `<invalid>`) is pinned by a
   directed test.
3. Mitigation removal. Landed on probe evidence: a fresh
   process with 8 barrier-released workers racing the
   first `TapeHandleTable.shared()` call (no main-thread
   touch) printed one shared serial and `same=8` in 11 of
   11 bounded runs (10 Cranelift JIT, 1 LLVM). The
   first-touch lines in `tape_shared_threads.rnx` are
   removed, the stale comment in
   `tape_upgraded_threads.rnx` is updated, and
   `sharedFirstTouchRaceIsOneInstance` pins one instance
   across barrier-released workers in-suite. The true
   first-touch race itself stays covered by the 10q LIR
   regression tests.

Equivalence evidence:

- The oracle (`target/10r-out/oracle.rs`, sources kept,
  binary and bench document removed) is a single-file
  rustc build (edition 2024) extracting verbatim: the
  `GenericMapState` region and gmap accessors (retains and
  releases included), `json_box_str` / `tape_box_tape_str`
  / `tape_to_any` / `tape_upgrade` / `tape_free_map`,
  `json_release_bits` / `tape_release_elem` /
  `json_deep_free_map`, `rnx_json_parse` /
  `rnx_json_unwrap`, the `JsonSink` formatting core, and
  `json_write_gmap` / `json_write_tape_map` /
  `json_write_native` / `rnx_json_stringify_into`, plus
  the whole `json_tape.rs` (registry and `tape_write_doc`)
  and `json_scanner.rs` in scaffold modules. Eleven
  documented transforms (T1-T11 in
  `target/10r-out/build_oracle.py`): single-set json-map
  registry, `heap_tracked` registry lookup, omitted
  inline box image, model substrate stubs with an event
  log, drop-to-model-removal, fresh stringify buffer,
  std `HashMap` for `IntHashMap`, a tape `refs_of`
  readout, omitted dtor slot readers, omitted
  `rnx_json_parse_err` (10b surface), and
  `extern "C"` to `extern "Rust"` so oracle panics
  unwind into the driver catch. One further transform
  landed during the oracle bring-up after the first
  build: box payload reads through `addr+8` become model
  lookups (T12 in the script header), because synthetic
  addresses are not mapped memory; the values read are
  identical.
- Corpus: 16 spec cases in
  `tests/json_writer_fixtures/` (32 files), interpreted by
  both the oracle and `tests/json_writer_oracle.rnx`:
  scalar words (inline/box/raw incl. tape-magic garbage),
  float edges (NaN payloads, signaling NaN, infinities,
  subnormals, negative zero, 1e20, max f64), strings
  (all controls, DEL, unicode, five invalid-UTF-8 shapes,
  marker 5/6/7 boxes, null payload), generic maps
  (unregistered map, skipped non-string and null keys,
  duplicate overwrite, delete), arrays (elem/proxy/other/
  untracked), tape objects (tape path, upgrade, mutation
  after upgrade, dangling handles after two-phase frees),
  nested upgrade, parsewrap/unwrap, depth chains at
  63/64/65/70 direct and through a tape offset, whole
  `stringify_into` surface, 25 cycles of the Rust drift
  test shape with refcount pins, shared subtrees and a
  cyclic map, invalid-UTF-8 tape strings, upgraded
  present-null and overwrite states, and tape scalars
  with duplicate keys. Per-op dumps pin the word, the
  output text hex (or error plus partial), and the
  retain/release event stream, so release ordering is
  compared, not just output. Generation ran twice with
  byte-identical output; the gated direction
  (`RNX_10R_DUMP_DIR`) diffed identical against the
  fixtures. Float rendering parity was verified case by
  case: finite values go through the same integral
  `{f:.1}` / Display split as Rust because rnx
  `Float.toString()` is the native `fmt_float` (probed
  directly on 20 values including 5e-324 and max f64
  before coding); non-finite values print `null` in both.
- Ported Rust tests 1:1 in `tests/json_writer.rnx`:
  `escape_plain_passthrough`, `escape_table_exact`,
  `escape_mixed_runs`, `float_into_matches_fmt_float`,
  `float_cache_repeat_stable`, `push_int_exact`,
  `json_maps_parallel_balance` (over
  `RtJsonMapRegistry`; the Rust test's per-iteration map
  allocation/drop is unobservable in the registry
  balance), and
  `json_upgraded_map_repeated_get_free_cycles_do_not_drift`
  (1000 iterations with a per-iteration refcount pin the
  Rust test does not assert). Directed additions pin the
  depth-error partial text, chunk-atomic overflow, the
  lossy value round trip, and the truncated-sequence
  bound below.
- Suite: bounded `rnx test --project runtime` passes 220
  tests (205 prior + 12 directed + oracle corpus + bench
  + shared first-touch race). One load/timing note: no
  reruns were needed for the final full pass; an earlier
  directed-test failure was a wrong negative-infinity bit
  literal in the new test itself, fixed and re-verified.

Perf: same op sequence on both sides (623,723-byte
document, 6,000 item objects under an `items` root; per
iteration parse, `tape_to_any`, `tape_upgrade`,
stringify of the upgraded map; checksums equal,
19378573 per iteration on both sides, 387571460 over
20). Rust oracle: 20 iterations in 179 ms. rnx bench
(`tests/bench_json_writer.rnx`, JIT): 3,769 ms, roughly
21x the oracle for the full pipeline. Phase breakdown
on this machine (single iteration): parse 144 ms,
upgrade 3 ms, stringify 46 ms. The parse share is the
known 10b cost; the writer share is dominated by
per-chunk byte-array pushes against in-place Rust
`String` pushes. An initial quadratic `arrayElemAt`
walk in `tapeToAny` (4.5 s per iteration) was replaced
with cursor walks in `tapeToAny` and `writeTapeInto`
before measuring; the landed 10d `jsonFromTape` keeps
its per-index walks (small documents only in its
corpus) and is noted as a follow-up, not changed here.

Deviations and new findings:

- Sink chunk atomicity (behavioral, found by c11):
  `JsonBufSink::write_bytes` checks the whole chunk
  before copying, so an overflowing `push_str` writes
  nothing (an overflowing int chunk leaves the buffer
  untouched, not partially filled). The first port
  draft copied the accepted prefix byte-wise and
  diverged; the landed sink checks per chunk with Rust
  chunk boundaries (int/float/literal texts whole, escape
  runs and escapes separate, single bytes single), and
  overflow wins over a later depth error exactly as the
  sink panic fires first in Rust.
- `validUtf8Bytes` off-by-one (pre-existing 10b helper,
  fixed here): the continuation bound read
  `i + need >= end + 1`, so a sequence truncated exactly
  at the slice end read one byte past the slice (panic
  on a whole-array input such as `[0xC3]`, wrong verdict
  possible on pooled tape strings). The bound is now
  `i + need >= end`. All prior corpora still pass (the
  full 220-test suite includes the 10b tape fixtures and
  the 10d value fixtures); no fixture changed.
- Allocation order in `tapeToAny`: Rust allocates the
  array before converting elements; the port reserves
  the parent address first. Observable only in modelled
  word dumps and in heap-address reuse order.
- Depth failure shape: error result with partial bytes
  (10d precedent) instead of panic-abort; gmap frames on
  the failing path skip post-write releases, matching
  abort semantics. The oracle catches the Rust panics
  and compares message plus partial text.
- Modelled substrate, named: box refcounts are explicit
  counters (retain/release at count zero frees and logs,
  including the string payload release event); tracked
  array refcounts likewise, with the cascade at zero.
  `any_box_addr` inline image arm omitted (T3, argued
  unobservable on writer paths). The 8-entry float memo
  is not ported (perf only). `rnx_json_release_elem` /
  proxy dtor slot readers are not ported (the writer
  never invokes dtors; their logic rides
  `jsonReleaseBits`). No Rust sources were touched and
  no minimal hook was needed.

Deferred, named: machine/exec JSON dispatch (the
`__rnx_json_*` wiring in `machine/builtin.rs` /
`exec.rs` stays Rust); reactor/async io; the sync port
proper; pretty/`PrettyCtx`; `rnx_json_parse_typed` over
native arrays (10d covers the value-level typed decode);
the `jsonFromTape` cursor-walk cleanup noted under
Perf; `Any`-box/`HEAP_TRACK` substrate proper (box set
growth, header-word tracking).

Files: `lib.rnx` (+1,585 lines: sink helpers,
`RtJsonMapRegistry`, `RtNativeJsonContext` with writer,
materialization and release cascades, `docOf` accessor,
the `validUtf8Bytes` bound fix), `tests/json_writer.rnx`
(300), `tests/json_writer_oracle.rnx` (512),
`tests/bench_json_writer.rnx` (65),
`tests/json_writer_fixtures/` (32 files),
`tests/tape_shared_threads.rnx` (mitigation lines
removed, first-touch race test added),
`tests/tape_upgraded_threads.rnx` (comment update), this
README section (boundary plus this section). Oracle
sources remain under `target/10r-out/` (`oracle.rs`,
`build_oracle.py`, `gen_specs.py`); the binary and bench
document were removed. Verification: bounded
`rnx test --project runtime` 220 passed (twice, before
and after `rnx fmt`), gated dumps identical,
`rnx fmt --check` clean on touched files, git status
shows only `compiler/selfhost/runtime/` changes from
this slice (the `benches/*.rnx` tweaks and the parallel
`rustdep/` work predate it and were left alone).

Recommended 10s: the sync port proper (the largest
remaining `native/` module over the 10m/10p lock
shapes), or the `jsonFromTape` cursor-walk cleanup plus
machine/exec JSON dispatch retirement once the exec
surface moves. The `validUtf8Bytes` fix wants a Rust-side
look only if the same bound pattern exists in the
freestanding tape copy's helpers.

## Slice 10s boundary (recorded before coding)

Survey of `compiler/runtime/src/native/sync.rs` (3,044 lines at HEAD
97e053a1) against the `@std/sync` layer above it
(`compiler/stdlib/src/sync/lib.rnx`, 970 lines). The stdlib layer is
handles only: `AtomicInt`, `Channel`, `Mutex`, `RwLock`, `Condvar`,
`Barrier` and `Thread` carry a registry id (Barrier also a party
count) and forward every operation to a `__rnx_*` foreign
declaration. It implements no state machine of its own; the one
stdlib-side decision is `Barrier.byId` rejecting a non-positive
party count and `Condvar.waitTimeout` documenting the negative
millis clamp the native side performs. The native module is
therefore the whole logic target, and it splits into:

- Atomic cell substrate and its table (lines 42-315): a sharded
  (16 shards, `sync_shard` by multiplicative hash top bits) slab
  allocator of `AtomicI64` cells (slabs of 64, free-list reuse,
  evict zeroes and frees the slot), a thread-local last-cell cache
  (`ATOMIC_LAST`, served without a registry lookup, stale entries
  included), the SeqCst get/set/fetch_add/cas entry points, and
  the raw pointer atomics (`rnx_ptr_atomic_*_i64` / `_i8`, with
  i8 results zero-extended from the byte).
- Channels (lines 109-214, 317-426): a registry of per-id queues
  (`Mutex<VecDeque<ChanItem>>` plus a `Condvar`), a thread-local
  channel cache capped at 1024 entries (cleared wholesale at the
  cap), send retaining the payload (raw words through
  `rnx_any_retain`, heap items through `rnx_retain`), `recv`
  boxing heap strings on delivery while other heap items and raw
  words pass through, `try_recv` popping any item and
  unbox/releasing it (no string special case), `drop` releasing
  every queued item in order, and `len`. Heap release kinds
  (string, object with size/dtor, array with elem size/dtor) ride
  in the queue item.
- Lock entries (lines 428-583, helpers in
  `native/collections.rs` lines 2823-2915): `MutexEntry`
  (a `bool` plus a `Condvar`) and `RwLockEntry` (`readers` count
  plus `writer` flag plus a `Condvar`), each behind last-entry and
  1024-cap thread-local caches and a `BTreeMap` registry. The
  admission rules are exactly the `while` conditions in the Rust:
  mutex waits while held; readers wait only while a writer holds
  (readers barge past queued writers); writers wait while a
  writer or any reader holds. Unlock of an unheld lock panics
  with the id in the message and no state change is observable
  (the process aborts). Wakeup choice among waiters is the Rust
  `Condvar`'s and is unspecified; the port models it FIFO and
  says so.
- Condvar and barrier entries (lines 585-770): `CondvarEntry` is a
  bare `std::sync::Condvar` behind last/cache/registry layers.
  `wait`/`wait_timeout` require the mutex held (else the same
  panic shape), release the mutex and notify one mutex waiter,
  park, then reacquire through the mutex entry loop;
  `wait_timeout` clamps negative millis to 0 and reports
  `!timed_out` (a spurious wakeup therefore reports as notified).
  `BarrierState` is `(count, threshold, generation)`: the first
  arrival of a generation fixes the threshold, the arrival that
  reaches it resets the count, bumps the generation, notifies
  all and returns true (the leader); earlier arrivals park on
  the generation. A non-positive threshold panics before any
  state is touched.
- Eviction (lines 456-472): `__rnx_sync_evict` always evicts the
  atomic cell (under a try-lock of its shard), evicts the mutex
  entry only when `SYNC_MUTEX_USED` was ever set, and the
  condvar entry only when `SYNC_CONDVAR_USED` was set and its
  registry try-lock succeeds. Rwlock, barrier and channel
  entries are never evicted. Thread-local caches are not
  consulted or cleared by eviction, so a cached entry can
  outlive its registry row. The defer stack (lines 7-24) is a
  per-thread `Vec<u64>` with `u64::MAX` on empty pop.

Deferred whole, named: the thread/pool/task substrate (lines
772-2080: shared pool, `ThreadPoolEntry`, thread slots and join
values, `TaskBox` stall handling, `rnx_thread_spawn*` /
`rnx_task_*` / pool submit paths), the heap root snapshot
(`heap_root_words_sync` and the live-task set), the stack check,
and the hosted asm/HW stub floor (lines 2955-3044). Real-thread
behavior of the modeled primitives is proven separately through
the `@std/sync` surface in tests (barrier-phased, bounded waits,
no sleeps), following the 10e/10o patterns; the port itself is a
single-threaded explicit-state model over named substrate calls,
the 10m precedent.

Port shape, top-down: (1) `RtSyncSim` holding the atomic table
(slots by index, free list, slab count, `ATOMIC_LAST`), the defer
stack, pointer-atomic cells by address and width, and the five
registries with their thread-local caches and last slots, with
FIFO waiter queues and per-entry state transcribed branch for
branch from the Rust conditions and panic messages. Blocking
forms return a `blocked` code and enqueue the tag; release forms
run the modeled FIFO promotion and report the promoted tags.
Timeout waits take the notify/timeout outcome as an explicit
scripted input, since a single-threaded model has no clock to
race one against. (2) The `jsonFromTape` cursor cleanup from 10r:
the array and object walks keep a running cursor index instead
of rewalking from the node start per element, with the 10d
fixtures byte-identical. No Rust sources are touched.

## Slice 10s: native/sync entry state machines (landed)

Landed disposition, top-down from the boundary above:

1. `RtSyncSim` in `lib.rnx` (+1,140 lines): the atomic table as 16
   per-shard `RtSyncAtomShard` tables (slab allocation, free-list
   reuse, `ATOMIC_LAST` stale hits included), the SeqCst
   get/set/fetchAdd/cas operations, pointer atomics by address and
   width with the i8 zero-extension rules, and the defer stack.
   The five registries (mutex, rwlock, condvar, barrier, channel)
   carry their thread-local caches and last-entry slots exactly,
   including the `SYNC_MUTEX_USED` / `SYNC_CONDVAR_USED` gates and
   the asymmetric `__rnx_sync_evict` (atomics always, mutex and
   condvar only when their used flag was set, the rest never).
   Admission conditions transcribe the Rust `while` guards branch
   for branch: readers barge past queued writers, writers wait
   for readers and writer, condvar waits release the mutex and
   reacquire through the modeled mutex queue, barrier threshold
   fixes at generation start, timeout millis clamp at 0, channel
   `tryRecv` has no string special case while modeled `recv`
   boxes heap strings. Panics record the exact Rust message and
   change no state.
2. The `jsonFromTape` cursor cleanup: the array walk keeps a
   running element cursor and the object walk a running key
   cursor (value at key+1, next key past the value's node words),
   replacing the per-index `arrayElemAt` / `objectKeyAt` rewalks.
   Same indices in the same order; the 10d fixtures and the full
   suite pass unchanged.

Modeled versus proven, explicitly: waiter wake order is FIFO in
the port and unspecified (OS condvar) in Rust, so contended
outcomes are decision-level equivalence under that stated
policy, following the 10m precedent. Condvar notify applies the
waiter's reacquire at notify time in the model; Rust reacquires
when the woken thread runs. `waitTimeout` takes the
notify-versus-timeout outcome as a scripted input (a spurious
wakeup reports as notified, exactly `!timed_out` in Rust).
Eviction's condvar try-lock is modeled as always succeeding
(single-threaded model). The 1024-entry cache-clear branches are
transcribed but unreachable at corpus pool sizes.

Equivalence evidence:

- The oracle (`target/10s-out/`, sources kept, binary and dumps
  removed) extracts verbatim from sync.rs at 97e053a1: the defer
  stack, `SyncAtomicTable` and `sync_shard`, `ATOMIC_LAST` and
  `atomic_cell`, `sync_channel` and the channel operations, the
  mutex/rwlock entries and operations, `__rnx_sync_evict`, the
  condvar/barrier entries with `sync_condvar`/`sync_barrier`,
  plus `sync_mutex`/`sync_rwlock`/`lock_state` from
  collections.rs. Transforms: extern "C" dropped so panic stubs
  unwind (T1), `IntHashMap` to std `HashMap` (T2, iteration
  never dumps unsorted), Any/heap substrate stubs logging
  retain/unbox/release/box events (T3; corpus heap values are
  synthetic addresses and scalar values are unboxed), and the
  condvar/barrier waits replaced by modeled queues over the real
  entry state (T4, the 10m T2 shape: the driver calls a real
  blocking op only when the real state permits immediate
  completion, and decides from real probes). Generation ran
  twice byte-identical.
- Corpus: `tests/syncsim_fixtures/` (12 cases, seeds
  `81000 + i * 104729`, 120 seeded ops each over all 36 op kinds:
  atomics, defer, mutex/rwlock try and modeled-blocking forms,
  condvar wait/timeout/notify, barrier arrivals, channel
  send/tryRecv/recv/len/drop, sync evict, pointer atomics i64
  and i8). Every op line pins the result, the event stream and
  the full state dump (registries sorted, caches, last slots,
  shard tables). Coverage across the corpus: 120 panics, 94
  blocked, 114 true, 77 noop notifies, 45 unlocks, 14 parks, 5
  barrier leaders, timeouts at every clamped millis value.
  `tests/syncsim_oracle.rnx` recomputes all 12 cases; the gated
  direction (`RNX_10S_SIM_DUMP_DIR`) diffed identical against
  the fixtures and against a fresh oracle generation.
- Ported Rust tests 1:1 in `tests/sync_core.rnx` (20 tests):
  `atomic_ops`, `channel_send_recv_try_len`,
  `mutex_lock_unlock_balanced`,
  `rwlock_readers_share_writer_excludes`, plus modeled
  FIFO-promotion, panic-text, condvar, barrier, channel-event,
  defer, pointer-atomic, shard-value and eviction pins.
  Real-thread counterparts in `tests/sync_threads.rnx` (6
  tests) run the deterministic Rust scenarios against the
  `@std/sync` substrate: mutex increments (4x500 = 2000),
  tryLock-fails-while-held, barrier single leader over 3
  generations, channel-blocks-until-send, condvar
  waitTimeout-wakes-on-notify (mutex-phased, 10 s bound), and
  rwlock exclusion probes. No sleeps anywhere.

Perf: same op pattern on both sides with equal checksums
(50,000 iterations of atomic fetchAdd/cas/get, solo barrier,
defer push/pop, pointer fetchAdd, mutex lock/unlock and rwlock
tryRead/readUnlock; checksum `-1379164001967614614` both
sides). Rust oracle bench mode: 49-70 ms. rnx bench
(`tests/bench_sync.rnx`, JIT): about 107 ms harness time,
roughly 2x the oracle. The gap is per-op entry resolution and
queue rebuilds in the model against in-place Rust state.

Deviations and findings:

- Pool-thread semantics needed no new handling: no thread
  identity is modeled (holders are scripted tags), and the
  real-thread tests assert outcomes only.
- The oracle dump originally probed entries through the
  cache-resolving accessors, which updated the thread-local
  last slots during the dump itself (visible at op 28 of case
  0). The dump now reads registries directly. The port's dump
  has no such side effect to fix.
- Atomic cell identity is per-shard in Rust; an early
  single-table sim draft was refactored to per-shard tables
  before the corpus was generated, since slab/free-list state
  is per shard and dumps would otherwise diverge.
- No Rust sources were touched and no minimal hook was needed.

Deferred, named: the thread/pool/task substrate (shared pool,
thread slots, TaskBox stall handling, spawn/join values), the
heap root snapshot, the stack check, and the hosted asm/HW
stub floor; real condvar/barrier parking (the substrate the
model abstracts, still Rust std underneath `@std/sync`).

Files: `lib.rnx` (+1,140 sync port, cursor rewrite in
`jsonFromTape`), `tests/sync_core.rnx` (20 tests),
`tests/sync_threads.rnx` (6), `tests/syncsim_oracle.rnx`,
`tests/bench_sync.rnx`, `tests/syncsim_fixtures/` (12 files),
this README section. Suite: bounded `rnx test` in the package
passes 248 tests (220 prior + 28 new), `rnx fmt --check` clean
on touched files. No Rust tiers were needed (no Rust touched).

Recommended 10t: the thread/pool/task substrate pocket of
sync.rs (thread slot allocation, join value/error take
semantics, live-task set) over the modeled queues landed here,
or the heap root snapshot over those registries. The
`TapeHandleTable.shared()` story is closed; the remaining
large native modules are `native/io` file/process substrate
and the collections representation layers already deferred.

## Slice 10t boundary (recorded before coding)

Survey of `compiler/runtime/src/native/sync.rs` lines 772-2080 at
HEAD 294dc3ee, plus the heap-root snapshot chain it feeds
(`heap_root_words_sync` at sync.rs:1853, `heap_root_words_same_file`
and `heap_root_words_all` at collections.rs:4007/4046,
`heap_root_words_scheduler` at scheduler.rs:469,
`heap_root_words_futures` at futures.rs:81,
`heap_root_words_error` at error.rs:171, and the trial-marking
consumer `heap_cycle_suspects_dry_run_with_roots` at
collections.rs:3869). The pocket map:

- Thread slots (sync.rs:1517-1649): `THREAD_NEXT_ID` starts at 1
  and only grows (`thread_alloc` fetch-adds, inserts into the
  sharded `THREAD_SLOTS` BTreeMap keyed by id; ids are never
  reused). `thread_drop` removes the registry row only.
  `thread_complete` sets the slot state only when still `None`
  (first completion wins), then unconditionally inserts
  `(value, err)` into the sharded `THREAD_VALUES` cache, evicting
  the smallest key in the shard while the shard holds more than
  512 entries, and removes the slot from `THREAD_SLOTS`.
  `thread_take` removes the registry slot when present; on a
  cache hit it removes the cache entry and synthesizes a fresh
  completed slot. `thread_await` blocks on the slot condvar for
  up to 30s, helping the shared pool once per loop while in a
  pool worker, and returns `None` on timeout.
- Join surface (sync.rs:1449-1515, 1662-1774): spawn failures
  return `-id` after `thread_drop` (closure spawn with a null
  box returns -1 before any allocation). `rnx_thread_join`
  returns 0 for missing handles and on timeout, the value
  otherwise, and records no outcome. `rnx_thread_join_val`
  records into `THREAD_OUTCOMES` keyed by the handle as usize:
  `Some(spawn_failed_msg())` for negative handles, the slot
  error (possibly `None`) on completion, or
  `thread <handle> join timed out after 30s` on timeout; a
  missing handle records nothing. `rnx_thread_join_err` removes
  the outcome row and returns its message or an empty string.
- Live tasks and TaskBox (sync.rs:1776-1843, 1940-2025;
  collections.rs:2906-2927): `LIVE_TASKS` is 16 sharded
  `BTreeSet<usize>` of TaskBox pointers. `task_box_handle`
  clones the Arc into raw, inserts the pointer, and hands it
  out. `task_complete` overwrites tag, payload and error and
  sets done (the stored tag is replaced, not kept).
  `rnx_task_await_val` on a non-live handle returns 0; on a
  done box it retains the payload (boxing first when it is not
  already a heap box); on a stall timeout (5s default,
  `RNX_TASK_STALL_MS` in tests) it stores the stall message
  into the slot error and returns 0 with done still false.
  `rnx_task_await_err` reads `(err, payload)`, or
  `("dead task", 0)` when not live, then when the live row
  removes it drops the handle Arc and releases the payload.
  `rnx_task_tag` returns the stored tag, or `TAG_NULL` (6) when
  not live. `rnx_pool_new` draws ids from `NEXT_POOL_ID`
  starting at 1,000,000.
- Pool registry and queues (sync.rs:943-1445):
  `SYNC_THREAD_POOLS` is 16 BTreeMap shards keyed by pool id.
  `rnx_thread_pool_init` is idempotent for a live pool at the
  same size and resets (stopping the old pool outside the lock)
  at a different size or after shutdown. `pool_push_task`
  increments `active` before enqueueing and notifies one
  worker; `pool_run_task` clears the defer stack, completes the
  result box on success or with `pool task panicked` on
  unwind, then decrements `active`, notifying all when it
  reaches zero. Range calls never complete a result box;
  closure range calls release the box and return before any
  completion. The shared pool is lazy: workers spawn on demand
  up to `want = min(active + 1, size)` (size is
  `clamp(available_parallelism * 2, 8, 64)`), capped spawns
  still complete through `shared_pool_help_once`.
- Heap-root snapshot (sync.rs:1845-1938): `heap_root_words_sync`
  collects, in order, SYNC_CHANNELS item words (Raw values and
  Heap addrs, FIFO per channel), done THREAD_SLOTS outcome
  values, THREAD_VALUES cache values, then per pool (registry
  shards in order, shared pool last) queued closure bboxes,
  Once has-arg args, and result TaskBox payloads, then
  LIVE_TASKS TaskBox payloads. The result is sorted and deduped
  with no zero or inline filtering. `heap_root_words_same_file`
  collects the PENDING_ERROR word (`^1` when `error_is_object`,
  i.e. low bit set) plus active JSON_MAPS entry key/value words,
  skipping zeros and inline-tagged words; it sorts but does not
  dedup. `heap_root_words_all` unions the five sources (the
  futures and error sources are always empty), sorts, and
  dedups. The trial consumer marks nodes reachable from roots
  through `trial_edge_target` (zero and inline words are not
  edges; a direct tracked hit wins; a GenRef borrow yields no
  edge; an any-box word edges to its payload when tracked) and
  reports nodes whose trial refcount hit zero, whose real count
  is positive and not IMMORTAL, and which are not live-marked.

Port shape, top-down: (1) `RtThreadSim` as an explicit-state
model: thread slot allocation/drop/complete/take with the
512-per-shard value cache transcribed (the cap value is a
sim-settable field defaulting to 512 so the eviction rule is
directed-testable without 8k completions), the join-val/join
forms and outcome rows, and `RtTaskBoxSim` entries behind
synthetic sequential handles with the LIVE_TASKS set, complete,
await-val (stall duration text scripted, the modeled clock),
await-err (live removal plus payload release event), and tag.
(2) The pool registry pocket over modeled queues: init/keep/
reset, push, run-one with scripted payload/panic outcomes,
wait-idle as an `active == 0` decision, shutdown, parallel
chunk splitting, the lazy shared pool demand rule, and
`rnx_pool_new` id draws. OS thread creation and task execution
stay Rust substrate (OUT per brief); pool worker identity is
proven only through the real `@std/sync` thread tests, never
through spawn counts. (3) `heapRootWordsSync(sim)` over the
10s channel registries plus the pocket registries,
`heapRootWordsSameFile(ctx, pending)` over the landed
`RtNativeJsonContext`, `heapRootWordsAll` as the sorted deduped
union (scheduler words are a caller-supplied list; the futures
and error sources contribute empty lists as in Rust), and the
trial-marking walk over the context heap arrays with
`trialEdgeTarget` transcribed (the GenRef borrow arm is modeled
as empty; HEAP_BOX capture walks stay with the deferred
HEAP_TRACK substrate). Modeled versus proven: `thread_await`
and pool execution are decision-level only (a join of an
incomplete slot is the modeled 30s timeout; the corpus completes
slots before joining), wake order is FIFO where Rust condvars
are unspecified, and the snapshot is sequential per source, not
an atomic cross-registry view, exactly as in Rust.

## Slice 10t: thread-slot/join/live-task pocket and heap-root snapshot (landed)

Landed disposition, top-down from the boundary above:

1. `RtThreadSim` in `lib.rnx` (+1,390 lines with item 2):
   thread slot allocation (ids from 1, never reused), drop,
   complete (slot state first-wins, value cache overwrites,
   shard eviction smallest-first over the transcribed 512 cap,
   registry removal), and take (registry slot, then cache
   synthesis). Join forms transcribe
   `rnx_thread_join`/`rnx_thread_join_val`/`rnx_thread_join_err`
   including the negative-handle spawn-failure outcome, the
   missing-handle no-outcome case, and the 30s timeout outcome
   text. `RtTaskBoxSim` entries sit behind synthetic sequential
   handles (base 7600000000000, step 16) with the LIVE_TASKS
   set: complete overwrites tag/payload/error, await-val
   retains or boxes per the modeled box rule and records the
   stall message on timeout (duration text scripted), await-err
   reclaims the live row and releases the payload, tag falls
   back to 6 (`TAG_NULL`) when dead.
2. Heap-root snapshot. `heapRootWordsSync(sim)` enumerates the
   10s channel items, done registry slot values, value-cache
   values, queued pool closure bboxes and Once has-arg args,
   result-box payloads, shared-pool queue words, and live-task
   payloads, then sorts unsigned and dedups, with no zero or
   inline filtering, matching `heap_root_words_sync`.
   `RtHeapRoots.heapRootWordsSameFile(ctx, pending)` transcribes
   the pending-word object-bit strip and the registered-map
   entry scan (sorted unsigned, no dedup, as in Rust).
   `heapRootWordsAll(sameFile, schedulerWords, syncWords)`
   unions the five sources (futures and error contribute the
   empty lists Rust returns) sorted unsigned and deduped;
   scheduler words are a caller-supplied list because the
   scheduler proper is out of scope.
   `trialEdgeTarget` and `heapCycleSuspects` transcribe the
   dry-run marking over the `RtNativeJsonContext` heap arrays:
   direct tracked hits, box payload edges, saturating trial
   decrements per edge occurrence, IMMORTAL exclusion, and
   stack marking from roots. Object, enum, and closure-box
   edge sources and the GenRef borrow arm stay deferred with
   the HEAP_TRACK substrate.
3. Pool pocket. The sharded pool registry decisions are
   modeled over explicit queues: init keep/new/reset with the
   old pool stopped outside the lock, push incrementing
   `active`, run-one with scripted payload/error/panic
   outcomes (range calls never complete a box; closure range
   releases the box; a panic completes with
   `pool task panicked`), wait-idle as the `active == 0`
   decision, shutdown as registry removal, parallel chunk
   splitting, `rnx_pool_new` id draws from 1000000, and the
   lazy shared pool demand rule (`want = min(active + 1,
   size)`, spawn failure scripted). OS thread creation and
   task execution stay Rust substrate.

Modeled versus proven, explicitly: `thread_await` is
decision-level (an incomplete join reports the modeled 30s
timeout outcome; pool-worker helping is exercised only through
the scripted run-one outcomes), pool execution payloads are
scripted inputs, pool stop drops queued tasks in the model
where Rust workers drain them before joining, the shared-pool
worker count is a modeled counter (identity is proven only by
the real-thread tests through handle ids), and the task stall
duration is a scripted text parameter. Wake order is FIFO
where Rust condvars are unspecified. The snapshot is
sequential per source, not an atomic cross-registry view, as
in Rust.

Equivalence evidence:

- The oracle (`target/10t-out/`, sources kept, binary removed)
  extracts verbatim from sync.rs at 294dc3ee: the channel
  registry and queue types, `PoolTarget`/`PoolCall`/`PoolTask`
  (minus the residency field, T4), `ThreadPoolEntry`, the pool
  registry and `pool_push_task`/`pool_check`, the thread slot
  and value registries with `thread_alloc`/`thread_drop`/
  `thread_complete`/`thread_take`, the outcome registry and
  the join-val/join-err bodies, TaskBox/liveness,
  `heap_root_words_sync`, the task await trio, and
  `NEXT_POOL_ID`/`rnx_pool_new`; from collections.rs:
  `task_live`/`task_box_of`/`task_complete`, `any_inline_tag`,
  `error_is_object`, `heap_root_words_same_file`, and
  `heap_root_words_all`. Transforms: modeled non-blocking
  `thread_await` (T2), Any-box substrate stubs with an event
  log (T3), residency field dropped and pool execution
  modeled by the driver over the real queue and active
  counters (T4), `extern "C"` to `extern "Rust"` (T5),
  same-file gmap/json-map registries stubbed in their real
  shape (T6), and driver-supplied scheduler words (T7).
  Generation ran twice byte-identical (the second run after
  the live-address dump mapping preferring live arcs, since a
  freed TaskBox address can be reused by a later box).
- Corpus: `tests/threadtask_fixtures/` (12 cases, seeds
  `91000 + i * 104729`, 120 seeded ops each over 25 kinds:
  task new/handle/complete/await/tag, live insert/remove/
  contains, thread alloc/complete/take/join forms/drop, pool
  init/push/run/wait/shutdown/new, shared submit, task drop,
  and channel send/recv). Every op line pins the result, the
  event stream, the full pocket dump, and the sync,
  same-file, and all root lists. Across the corpus: 148 panic
  results (missing pools), 55 dead-task reads, 25 spawn-failure
  joins, 17 timeout joins, 25 pool stops, 11 shared-job
  errors, and 3 stalls. The same-file preload (one registered
  map with active, zero, inactive, and inline entries, one
  unregistered map) and the per-case pending word (zero, plain,
  object-encoded, inline) are part of every dump.
  `tests/threadtask_oracle.rnx` recomputes all 12 cases; the
  gated direction (`RNX_10T_SIM_DUMP_DIR`) diffed identical
  against the fixtures and against a fresh oracle generation.
- Ported Rust tests 1:1 in `tests/thread_task.rnx` (15 tests):
  `spawn_join_roundtrip`, the pocket sequences of
  `sharded_registries_parallel_balance` (live-task
  insert/contains/remove, alloc/take identity, negative
  join-val/err, pool check lifecycle), and
  `root_words_snapshot_sync_registries` (channel word, thread
  value, outcome not a root, pool bbox/arg/payload roots with
  range and native entries excluded, live payload root with
  the task address itself excluded). Directed additions pin
  first-complete-wins state versus cache overwrite, the
  modeled timeout outcome, the per-shard cache cap eviction
  (sim-settable cap), stall-then-complete, pool init
  keep/reset and chunk spans, panic completion, shared-pool
  demand, the same-file and all-union root orders, and the
  cycle-suspect walk over shared and cyclic arrays with a
  box-payload edge and an IMMORTAL node. Real-thread
  counterparts in `tests/thread_task_threads.rnx` (2 tests)
  run the deterministic Rust scenarios against `@std/sync`:
  four spawned workers joining to 42 with distinct positive
  slot ids, and nested spawn/join inside a worker. No sleeps.
- Two oracle-side findings worth keeping: inserting address
  0 into LIVE_TASKS and then awaiting it makes the real
  `rnx_task_await_err` drop `Arc::from_raw(null)` (UB), so the
  corpus never inserts 0; and a dropped TaskBox address is
  legitimately reused by the allocator for a later box, which
  the dump mapping must prefer live arcs for.

Perf: same op pattern on both sides with equal checksums
(20 rounds x 1,000 iterations of thread alloc/complete/take
and task new/handle/complete/awaitErr; checksum
`-2952096237413523776` both sides). Rust oracle bench mode:
17 ms. rnx bench (`tests/bench_thread_task.rnx`, JIT):
about 951 ms harness time, roughly 56x the oracle. The gap
is the model's linear slot, cache, and task scans (the
1000-entry lists per round) against in-place Rust BTreeMap
and shard operations; the 10s sim decisions measured about
2x because their registries stay small.

Files: `lib.rnx` (+1,390 lines pocket, snapshot, and walk),
`tests/thread_task.rnx` (345), `tests/threadtask_oracle.rnx`
(649), `tests/thread_task_threads.rnx` (43),
`tests/bench_thread_task.rnx` (32),
`tests/threadtask_fixtures/` (12 files), this README section
(boundary plus landed). Suite: bounded `rnx test --project
runtime` passes 267 tests (248 prior + 19 new),
`rnx fmt --check` clean on touched files. No Rust sources
were touched.

Deferred, named: real thread creation and the pool worker
substrate (OS threads stay Rust), scheduler proper (its root
words enter the union as a caller-supplied list), reactor and
async, stack-check machinery, the asm/HW floor, machine and
exec glue, HEAP_TRACK object/enum/box edge walks and the
GenRef borrow arm of `trial_edge_target`, and pool-stop
draining by execution.

Recommended 10u: the scheduler root-word pocket over the
modeled queues (tasks/ready/timers enumeration behind
`heapRootWordsAll`), or the heap-cycle marking completion
over the HEAP_TRACK edge sources once that substrate lands.
The shared pool's modeled worker counter wants the @std/sync
mutex substrate for per-pool queue locks before any
concurrent caller leans on `RtThreadSim` directly.

## Slice 10u boundary (recorded before coding)

Survey of `compiler/runtime/src/scheduler.rs` (1,509 lines at HEAD
edcd9df0) and the root-word union site it feeds
(`heap_root_words_scheduler` at scheduler.rs:469, called by
`heap_root_words_all` at collections.rs:4046 alongside the
same-file, sync, futures, and error sources). The module is the
`__rnx_sched_*` task/timer substrate (9 exports; the Rust suite
at lines 897-1509 has 26 tests, two of them the pure
`ReadyQueue` unit tests). It splits into:

- Pure bookkeeping, the pocket: `Pending` tasks
  (task id -> closure box pointer plus arity3 flag), the
  `ReadyQueue` (per-owner FIFO queues plus an id->owner index;
  `push` stamps a global sequence number, `popFrontAny` picks
  the owner whose front has the smallest sequence,
  `takeFor`/`removeFrom`/`removeId` keep the other owners
  queued, `moveOwner` re-inserts by sequence so global order
  survives an owner change), `Timer` sleep registrations
  (timer id -> task id, sequence, value, err) behind a
  `BinaryHeap<Reverse<(deadline, seq, timerId)>>` deadline
  heap, the owners map (task id -> owner thread id), and the
  `State` shards (4 shards, `shardIndex` by multiplicative
  hash top bits; single-task ops lock one shard, global-order
  ops lock all in index order). Operations transcribed:
  register (box 0 returns -1 before the retain; ids and
  sequences come from `NEXT_ID`/`NEXT_SEQ` starting at 1 and
  skipping non-positive draws), signal / signalInt /
  signalError (first signal wins because the pending row is
  removed; signal and signalError retain the value through
  `retain_value`, signalInt stores a raw int), `after`
  (timer only for a still-pending task, deadline from a
  clamped non-negative delay), cancel (owner row, timer rows
  in every shard, pending box, and ready call are removed;
  releases run outside the locks in timer, pending,
  ready-box, ready-value order; cancelling a task leaves its
  timers orphaned), `takeNativeCalls` /
  `takeNativeCallsFor` (promote due timers first, then take
  by global sequence or by owner front sequence; stale timer
  values release after the take), `promoteDue` (due heap
  entries gathered across shards, sorted by deadline then
  sequence then id, stale entries released as values, live
  dues pushed to ready under the task owner recorded in the
  owners map), `setTaskOwner`, and the pending queries
  `ownerHasPending` / `readyWorkPendingFor` /
  `nextTimerDelay`.
- Root words (scheduler.rs:469-489): under all shard locks in
  index order, `tasks[].box_ptr`, then per ready call its
  `box_ptr` plus its `value` when `raw_int` is false, then
  `timers[].value`; the concatenation is sorted and deduped
  with no zero or inline filtering. A task's box sits in
  tasks XOR ready at any instant.
- Execution and OS substrate, stays Rust: `__rnx_sched_drain`
  (closure invocation, box release, delivered-value release,
  and the reentrant-callback loop), `pokeOwner` /
  `pokeActivity` and the wake-slot condvar table,
  `__rnx_sched_waitActivity` (reactor inline polling, owner
  binding, generation waits), `schedOwner` thread-local owner
  allocation, and the reactor poke hooks. The model therefore
  takes the owner id and the clock reading as explicit
  scripted parameters (register owner, `after` now,
  promote/take now) and records poke decisions not at all.

Port shape, top-down: (1) `RtSchedSim` in `lib.rnx` as an
explicit-state model over the same structures: four
`RtSchedShardSim` shards, each with pending tasks, timers, a
deadline heap list, per-owner ready queues with their
id->owner index, and the owners map, with the 10t
event-log style for retain/release decisions
(`retain_value` transcribed: unsigned below 4096 or at or
above 2^62 is a no-op, a box-marked word takes the any
retain, anything else the plain retain). Heap order in the
model is the (deadline, seq, id) tuple order Rust's
`Reverse` heap pops in; sequence numbers are globally
unique, so cross-shard and cross-owner order is total.
(2) `RtHeapRoots.heapRootWordsAll` takes the pocket sim in
place of the caller-supplied scheduler word list and unions
`sched.heapRootWordsScheduler()` exactly where Rust puts
`heap_root_words_scheduler()`; the 10t corpora are re-seeded
with pocket tasks carrying the same artificial words so
their dumps stay byte-identical. (3) Trial-walk edges where
they fall out: the modeled heap nodes gain obj (kind 3,
words from offset 16), enum (kind 4, words from offset 24),
and closure-box (kind 5, capture tag/word pairs, GenRef
captures skipped, only obj/array/closure/str/ptr tags
visited) edge sources over the words the tests register,
and `trialEdgeTarget` gains the GenRef borrow arm as an
explicit modeled borrowed set on the context (empty unless
a test scripts a borrowed word), checked after the direct
tracked hit and before the box payload arm, exactly as
Rust orders it.

Deferred, named: the drain execution loop and closure
invocation/release cascade, wake slots and condvars, the
wait-activity reactor loop, thread-local owner allocation,
real clock reads (`Instant::now` stays the caller's scripted
input), the GenRef slot table proper, and the real
`HEAP_TRACK` registry substrate (the modeled heap arrays on
`RtNativeJsonContext` remain the trial-walk node store).
Modeled versus proven: wake order is not modeled at all
(the substrate is out), timer firing is decision-level
against the scripted clock (a due timer at exactly its
deadline promotes, `deadline <= now`), and snapshot
enumeration is sequential per shard, not atomic, exactly as
in Rust.

## Slice 10u: scheduler root-word pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtSchedSim` in `lib.rnx`: four `RtSchedShardSim` shards
   carrying the Rust structures (pending tasks, timers, the
   deadline heap list in (deadline, seq, id) pop order,
   per-owner ready queues with the id-to-owner index by-id
   table, and the owners map), a global id/sequence pair
   from 1, and the transcribed operations: register (box 0
   returns -1 before the retain event), signal, signalInt,
   and signalError (first signal wins; signalInt stores a
   raw int with no retain; the value retain classification
   transcribes `retain_value`, including the 4096 and 2^62
   unsigned bounds), `after` (scripted now, clamped delay,
   timer only for a pending task), cancel (owner row, timer
   rows in all shards, pending and ready rows, releases in
   Rust order: timer values, pending box, ready box, ready
   value, with the orphan-timer behavior kept), `promoteDue`
   (due entries gathered across shards and sorted by
   deadline, sequence, id, then shard index; stale timer
   values collected and released by the take ops after their
   loop, as in Rust), `takeNativeCalls` /
   `takeNativeCallsFor` by global sequence or owner front
   sequence, `setTaskOwner` through the sequence-preserving
   `moveOwner`, and the pending queries. `drainCalls` is the
   modeled take-level form of the execution loop: it takes
   for one owner and invokes nothing (named in Deferred).
2. Root wiring. `heapRootWordsScheduler` collects, per
   shard in index order, task boxes, ready boxes and
   non-raw values, and timer values, then sorts unsigned
   and dedups with no zero or inline filtering, matching
   `heap_root_words_scheduler`. `RtHeapRoots.heapRootWordsAll`
   now takes the pocket sim in place of the caller-supplied
   scheduler word list and unions its words where Rust
   unions `heap_root_words_scheduler()`. The two 10t call
   sites seed a sim with pocket tasks carrying the same
   artificial box words the 10t corpus used as supplied
   words, so the 10t gated dumps are byte-identical
   (re-verified below).
3. Trial-walk edges. `RtNativeJsonContext` gains
   `trackWords`/`registerWordsAddr` (obj kind 3 and enum
   kind 4 word lists), `trackBoxCaptures` (kind 5 tag/word
   pairs), and a modeled `genBorrowed` word set.
   `heapCycleSuspects` now walks array (kind 1) plus obj
   and enum words, and closure-box captures skipping GenRef
   captures (native tag 9) and visiting only obj (7),
   array (8), closure (5), str (3), and ptr (4) tags, as in
   Rust. `trialEdgeTarget` gains the GenRef borrow arm
   between the direct tracked hit and the box payload arm,
   over the modeled borrowed set (empty by default, so all
   prior corpora are unchanged); the GenRef slot table
   proper stays deferred.

Modeled versus proven, explicitly: the owner id and every
clock reading are scripted parameters (Rust reads
`Instant::now` and a thread-local owner; both stay
substrate), wake/poke decisions are not modeled (the
condvar and reactor substrate is out), `drainCalls` proves
take ordering only, never closure invocation or its
release cascade, timer firing is exact-deadline decision
logic against the scripted clock, and id/sequence overflow
past i64 is unreachable in the model (Rust skips
non-positive draws; the model counters start at 1 and the
corpora stay far from wrap).

Equivalence evidence:

- The oracle (`target/10u-out/`, sources kept, binary and
  generated dumps removed) extracts scheduler.rs lines
  1-896 verbatim with transforms: scaffold `IntHashMap`
  over std `HashMap` (T1; every dump sorts), Any/closure
  substrate stubs logging retain/release events (T2),
  reactor stub (T3), `Instant::now()` replaced by the
  scripted clock (T4), driver wrappers inside the
  scheduler module for the private promote/query helpers
  and the state dump (T5), and a test-reset that also
  restores `NEXT_ID`/`NEXT_SEQ` so each case starts at 1
  (T6). The oracle register path uses the real
  `sched_owner` (= 1 on the driver thread) plus
  `setTaskOwner` for scripted owners, identical final
  state to the model's explicit owner parameter.
  Generation ran twice byte-identical.
- Corpus: `tests/schedsim_fixtures/` (12 cases, seeds
  `92000 + i * 104729`, 120 seeded ops each over 12 kinds:
  register, signal, signalInt, signalError, after, cancel,
  take-any, take-for, promote, set-owner, clock advance,
  and the pending queries). Every op line pins the result,
  the retain/release event stream, the full four-shard
  dump, and the scheduler root list. Across the corpus:
  1,440 ops, 40 nonempty takes, 43 closure releases, 14
  any-release events (stale timers and cancels), and
  boundary values at 4096, 4097, 2^62, and -5. Clock
  advances and exact-deadline promotions are scripted ops,
  never wall-clock reads. `tests/schedsim_oracle.rnx`
  recomputes all 12 cases; the gated direction
  (`RNX_10U_SIM_DUMP_DIR`) diffed identical against the
  fixtures and against a fresh oracle generation.
- Ported Rust tests 1:1 (bookkeeping surface) in
  `tests/scheduler.rnx` (27 tests): the four `ReadyQueue`
  unit tests over shard 0, `ready_queue_is_fifo_by_signal_order`,
  `error_signal_delivers_handle_as_third_argument`,
  `first_signal_wins`, `timers_use_deadline_then_insertion_order`,
  `timer_for_signalled_task_is_skipped`,
  `cancel_blocks_later_signals`,
  `owner_filtered_take_only_delivers_that_owner`,
  `cancel_removes_queued_call`,
  `global_take_is_signal_order_across_shards_and_owners`,
  `timer_promotion_keeps_deadline_then_insertion_order_across_shards`,
  `owner_move_after_signal_moves_queued_call`,
  `cancel_by_timer_id_blocks_promotion`,
  `cancel_after_signal_suppresses_only_cancelled_call`,
  `empty_takes_stay_empty_and_huge_max_is_bounded`,
  and `root_words_snapshot_tracks_task_ready_and_timer_words`
  (orphan timer value included), plus modeled forms of
  `drain_is_reentrant` and
  `drain_only_runs_registering_thread_tasks` at the take
  level, a sequential form of
  `root_words_snapshot_during_concurrent_insert_remove`,
  and directed pins for the exact-deadline boundary, the
  pending queries, the `heapRootWordsAll` wiring, and the
  obj/enum/box trial edges with the GenRef borrow arm.
  Deferred from the Rust suite, named: the two
  wait-activity poke tests, the reentrant-destructor
  cancel and stale-timer tests, and the concurrent
  snapshot test proper (thread and condvar substrate).
- Regression: bounded `rnx test --project runtime` passes
  296 tests (267 prior + 27 directed + schedsim oracle +
  bench). The 10t gated dumps (`RNX_10T_SIM_DUMP_DIR`)
  diffed byte-identical against the committed
  `threadtask_fixtures/` after the signature change. One
  rerun note: the first gated attempt ran from the wrong
  directory (repository root instead of the package) and
  exited 1 with no dumps; the rerun from the package
  directory passed in full, both runs recorded here.

Perf: same op sequence on both sides with equal checksums
(20 rounds on a fresh state per round: 1,000 register +
signal ops over 4 owners, one take-all, then 500 timer
registrations promoted by a second take-all at a scripted
clock; checksum `-2449368819613550640` both sides). Rust
oracle bench mode: 12 ms (two runs). rnx bench
(`tests/bench_sched.rnx`, JIT): about 394 ms harness time,
roughly 33x the oracle. The gap is the model's linear
per-shard scans and queue rebuilds on the 1,000-entry
ready lists in `takeNativeCalls` against in-place Rust
queues, the same shape as the 10t 56x note; queue order
itself uses Rust's own sequence-stamped per-owner queues,
so the modeled structure matches where order matters.

Files: `lib.rnx` (sched pocket, heap-track word/capture
registration, trial edges, root wiring), `tests/scheduler.rnx`,
`tests/schedsim_oracle.rnx`, `tests/bench_sched.rnx`,
`tests/schedsim_fixtures/` (12 files), the two 10t call-site
updates, this README section (boundary plus landed).
Verification: bounded `rnx test` in the package (296
passed), gated 10t and 10u dumps identical, `rnx fmt
--check` clean on touched files. No Rust sources were
touched.

Deferred, named: the drain execution loop proper (closure
invocation, delivered-value and box releases, reentrant
callback effects), wake slots, condvars and the
wait-activity reactor loop, thread-local owner allocation,
real clock reads, the GenRef slot table proper, and the
real `HEAP_TRACK` registry substrate behind the modeled
heap arrays.

Recommended 10v: the reactor request-table pocket (the
bookkeeping inside `reactor.rs` over the still-Rust mio
driver), or the heap-cycle marking completion over real
`HEAP_TRACK` registration once the collections
representation substrate lands. The scheduler execution
loop proper wants the drain invocation surface threaded
through modeled closures before it can move.

## Slice 10v boundary (recorded before coding)

Survey of `compiler/runtime/src/reactor.rs` (3,377 lines at HEAD
dd349c8d, 28 tests, 8 `__rnx_reactor_bind_*` exports) and
`reactor_wasm.rs` (337 lines). The wasm module is the stub
boundary only: every reactor/scheduler bind returns -1, poll and
poke helpers are no-ops, and `net_error_text`/`dns_lookup_error`
return fixed unsupported strings. Nothing in it is ported here
beyond noting that the hosted pocket below is the surface the
wasm stubs replace.

The hosted module splits into pure request-table bookkeeping
(the pocket) and the mio driver substrate (stays Rust):

- Pocket, ported in 10v: `OpSlot` (`complete` first-wins,
  `cancel` marks and settles to -4 without signaling,
  `bind_task` late-signals a done non-cancelled slot, result
  starts at -1), the `Request`/`Op` records (8 ops in Rust
  declaration order), `TokenIndex` verbatim (by-token slots,
  per-handle reverse index, LIFO free-list reuse, `insert`
  overwrite unindexing, `retain` with handle rewrite,
  `rewrite_handle` merge order, `clear_handle` sorted-token
  freeing, `recycle_unused` once-only), `PendingQueues`
  (`push` stamps the handle order queue only when its queue
  was empty, `take_handle` = by-handle queue then waiting,
  `take_all_for` appends parked accepts, `take_all` drains by
  the order queue only), the parked-slot index
  (`parked_slots` plus `parked_by_handle`, insert moves a slot
  to a new handle), the deadline bookkeeping
  (`BinaryHeap<Reverse<(deadline, seq)>>` plus `deadline_ops`,
  `poll_timeout` pruning stale heads, `expire_due` in heap-pop
  order completing -3 with the per-op timeout text,
  `register_deadline` scrub at 1024 inserts when half the ops
  are stale candidates, `deadline_from_timeout_ms`), the
  request lifecycle (`submit_op_bound` registering the
  deadline before `bind_task` before enqueue, with the
  direct-tried/wake decision; `submit_op` parking),
  `process_pending` (single Read/Write/Connect fast path,
  otherwise accepts first, then TLS, then streams, with
  completions held until the touched handles are flushed in
  sorted order and kept requests requeued to waiting only
  when `keep_after_retry` holds), `try_request` decisions
  (done/cancelled/tombstoned short circuits returning the
  stored result or -4, closed/missing entry -1, Connect via
  `take_error`/`peer_addr`, Read cap `min(max, 65536)` floored
  at 1 or the caller-buffer bounds branch, Write capped by
  the 65536 write-buffer space), `flush_entry_write` outcomes,
  the close paths (`net_close`: table row removed first,
  flush, queued requests completed -1 in take-all order, then
  the entry token cleared; `net_listener_close`: queued
  requests then parked slots completed -1, entry token
  cleared), `cancel_task_on` (tombstone insert, parked/DNS/
  deadline slot matches cancelled, stale deadline rows pruned,
  queued matches cancelled, wake), the parked accept surface
  (`net_listener_accept_start` returning `-slotId`, slot ids
  start at 2 so the encoding never collides with -1,
  `parked_wait`, `bind_slot_task` by `abs(slot_id)`),
  `__rnx_reactor_bind_accept` (bind before the immediate
  `try_accept`, park on WouldBlock), `tls_close_cleanup`
  (parked-for-handle plus `clear_handle` in one lock),
  `poll_step` ordering (timeout choice capped at 100ms with
  `poll_at` stamped, queued work and inline wake force a zero
  timeout, the queue drains before scripted events, wake
  token and non-ready events skipped, each ready token
  retries its handle, expiry last), handle/slot reference
  packing (`pack_ref` shift 32 with the local mask,
  `ref_reactor_id` over `unsigned_abs`, counters starting at
  handle 1 and slot 2), and the DNS/pending-DNS rows
  (`pending_dns` None-vs-message, `dns` entries completing
  0/-1, get/error removing the row).
- Substrate, stays Rust (OUT): the mio `Poll`/`Registry`/
  `Waker` and every `register`/`reregister`/`deregister`/
  `poll` syscall, `TcpStream`/`TcpListener` reads, writes,
  accepts, `take_error` and `peer_addr`, thread creation
  (reactor thread, DNS worker), `Instant::now`, condvar
  parking in `park_timeout`, scheduler signaling
  (`signal_task` becomes a logged `sig:` event at the 10u
  boundary), TLS sessions and `retry_tls` internals (no
  session modeled: TLS ops complete -1, matching the Rust
  no-session arm), `direct_send_buf_code`'s real buffer
  pointer (whole-buffer registry ids stand in), and the
  event batch itself (mio caps one poll at the 1024-event
  `Events` buffer; the model consumes the scripted batch it
  is handed, see below).

Port shape, top-down: (1) `RtReactorSim` in `lib.rnx` as an
explicit-state model over the same structures: slot records
behind sequential indices, a presence-encoded token index
(token handle 0 is a real value, absence is a flag, never a
sentinel handle), socket/listener rows with scripted stream
outcomes (read availability and error, write budget and
error, connect outcome kind, accept pending count and error)
standing in for the mio stream calls, per-handle request
queues with the order/waiting/parked-accept split, the
deadline heap list in `(deadline, seq)` pop order with the
1024-insert scrub, tombstones, and the scripted clock (all
deadlines and timeouts are Int milliseconds; the 10u
scheduler timers are a separate structure and are reused by
nobody here, the reactor deadlines stay reactor-local exactly
as in Rust). (2) `pollStep` takes one scripted event batch
(token plus readable/writable/read-closed/write-closed/error
flags per event) and runs the Rust ordering over it. The
oracle consumes the identical batch. (3) Completion and
signal order are the observable: `sig:<task>:<result>` events
in completion order, flush outcomes logged per call, and a
full sorted state dump per operation.

Modeled versus proven, explicitly: real poll outcomes and
their order are OS-dependent in Rust, so every equivalence
corpus scripts its event batches as inputs and both sides
consume the identical sequence; wake order inside one batch
is therefore scripted, never proven. `park_timeout` returns
the stored result without waiting (sequential model); the
re-wait loop and the 5s park timeout are Rust-only and named,
with blocked waits proven only through outcomes. The
`take_all` HashMap-drain remainder is unreachable through
`push` (every queue creation stamps the order queue) and is
modeled in insertion order; corpora never reach it either.
`cancel_task_on` collects matches from hash-indexed rows in
Rust, so its per-slot cancel order is unspecified there; the
model cancels in row order, and the observable pinned by the
corpora is the resulting state plus the count of slots that
changed state, which is order-independent. `set_write_watch`
records the interest flag only (reregister success is
scripted always-true). The 1024-event mio batch cap is a
substrate bound on one real poll; the model processes the
whole scripted batch, and corpora keep batches far below the
cap, so the cap itself is deferred with the driver.

## Slice 10v: reactor request-table pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtReactorSim` in `lib.rnx` (+2,588 lines after fmt): the
   `OpSlot` state machine (complete first-wins, cancel settles
   -4 without signaling, late bind signals a done
   non-cancelled slot), the presence-encoded token index
   (handle 0 is a value, absence is a flag; insert overwrite,
   retain with rewrite, clear-handle sorted freeing, LIFO
   reuse, recycle-once all transcribed), socket and listener
   rows with scripted stream outcomes (read availability and
   error, write budget and error, connect outcome kind, accept
   pending count, register-ok and accept error), the three
   pending queues with the Rust order/waiting/parked-accepts
   split and take semantics, the parked-slot index, the
   deadline heap and ops with the scrub rule and per-op
   timeout texts, tombstones, pending-DNS and DNS rows, and
   the whole-buffer registry standing in for caller buffers.
   Operations transcribed: `tryRequest` branch for branch
   (done/cancelled/tombstoned short circuits, Connect outcomes,
   buffered and caller-buffer reads, capped writes),
   `processPending` (single-request fast path, accepts then
   TLS-stub then streams, touched-handle flush in sorted order
   before completions, keep-after-retry requeue to waiting),
   `pollStep` over one scripted event batch (drain, ready
   retries in batch order, expiry last) and `pollStepTimeout`
   (100ms cap, poll_at stamp, queued-work and inline-wake
   zeroing), `submitOpBound` wake decisions, `submitOp`,
   `cancelTaskOn` with its stale-deadline pruning, close paths
   for sockets and listeners, the parked-accept surface,
   `tlsCloseCleanup`, reference packing, and the
   `bindSendBuf`/`bindRecvBuf` constructions including the
   direct-send -2 fallback. Signal and flush decisions are the
   logged events (`sig:<task>:<result>`, `flush:<handle>:<outcome>`,
   `wake`); the full state dump pins every table per operation.
2. Scripted event sources as explicit parameters, per the 10n/
   10s modeling precedents: poll batches, stream outcomes, the
   clock (Int milliseconds), idle/thread flags, DNS job
   outcomes and host-parse results are all driver inputs. The
   reactor deadlines stay reactor-local; the 10u scheduler
   timers are not reused, matching Rust, where the two timer
   structures are independent and only meet at `signal_task`.

Modeled versus proven, explicitly: real poll order and batch
contents are OS-dependent, so equivalence is over identical
scripted batches only; the 1024-event mio batch cap and the
condvar park in `park_timeout`/`parked_wait` (modeled as the
stored result) stay substrate. TLS ops complete -1 (the Rust
no-session arm); sessions stay deferred with `tls.rs`.
`set_write_watch` records the flag only. Multi-reactor poke
routing is modeled for the current reactor only; handle and
slot counters are shared across reactor ids in the model (the
oracle uses one inner), which no corpus op can observe except
through the packed values themselves. `cancelTaskOn` match
collection order over hash rows is unspecified in Rust; the
pinned observable is the resulting state plus the count of
slots that changed state.

Equivalence evidence:

- The oracle (`target/10v-out/`, sources kept, binary and
  generated dumps removed) extracts reactor.rs at dd349c8d
  verbatim with transforms: `mio::Token` to a local tuple
  struct and `mio::net::TcpStream` to a scripted stream stub
  implementing `Read`/`Write` with budget and error scripts
  (T1); the Connect outcome block reading the script tuple
  instead of `take_error`/`peer_addr` (T2, code and message
  construction lines unchanged); the caller-buffer read block
  over a buffer-id registry instead of raw pointers (T3,
  bounds and cap lines unchanged); `set_write_watch` without
  the registry call (T4); `try_accept` over listener script
  fields with register success scripted (T5); TLS retry as
  the no-session complete(-1) (T6); `Instant` deadlines as
  scripted-clock i64 milliseconds (T7); waker wakes as log
  events (T8); `poll_step` replaced by the scripted-batch
  driver preserving its drain/retries/expire ordering (T9);
  `parked_wait` modeled at the result (T10). Generation ran
  twice byte-identical.
- Corpus: `tests/reactorsim_fixtures/` (12 cases, seeds
  `93000 + i * 104729`, 120 seeded ops each over 32 kinds:
  socket/listener registration, stream scripting, bounded and
  blocking submits, slot complete/cancel/bind, scripted poll
  batches, drain/retry/expire, poll-timeout queries, deadline
  registration and bursts, cancel-task, closes, token-index
  ops, accept parking, DNS lifecycle, error text and buffer
  reads, pending-DNS rows, send/recv buffer binds). Every op
  line pins the result, the event stream, and the full dump.
  Across the corpus: 105 signal events, 25 wakes, flush events
  pinned by the directed tests below. `tests/reactorsim_oracle.rnx`
  recomputes all 12 cases; the gated direction
  (`RNX_10V_SIM_DUMP_DIR`) diffed identical against the fixtures
  and against a fresh oracle generation.
- Ported Rust tests 1:1 in `tests/reactor.rnx` (30 tests): the
  four token-index tests plus a handle-0 presence pin,
  `op_slot_flags_match_locked_state`,
  `parked_by_handle_index_tracks_insert_remove_and_take`,
  `process_pending_completes_unknown_and_drops_done_accepts`,
  `process_pending_requeues_stream_until_data_ready`,
  `drain_and_retry_wrappers_delegate_to_process_pending`,
  both `tls_close_cleanup` tests in modeled form,
  `blocked_accept_parks_until_listener_readable` (scripted
  pend count), `process_pending_spills_touched_past_stack_buffer`,
  `no_deadlines_poll_stays_unbounded`,
  `deadline_scrub_removes_done_ops_and_rebuilds_heap`,
  `register_deadline_scrubs_completed_ops_under_load`,
  modeled forms of `deadline_completes_idle_op`,
  `recv_buf_lands_in_caller_buffer`,
  `cancelled_op_does_not_execute_or_signal`,
  `send_buf_bounded_by_write_buf_under_backpressure`,
  `cancel_task_prunes_done_deadline_entries`,
  `listener_accept_round_trip`, plus directed pins for the
  close completion order, poll-step ordering, poll-timeout
  cap and zeroing, submit wake decisions, reference packing,
  connect outcome kinds, and the DNS entry lifecycle.
  Deferred from the Rust suite, named: the real-socket and
  real-thread tests (`idle_socket_sleeps_without_spurious_wakeups`,
  `listener_accept_parked_wakes_on_connect`, `burst_100_bare_connects`,
  `readiness_round_trip`, `park_timeout_rewaits_past_deadline`,
  concurrent DNS lookups) — their decision-level cores are the
  modeled forms above; the polling itself is substrate.

Perf: same op pattern on both sides with equal checksums
(20 rounds on a fresh state per round: 1,000 socket
registrations with a fed byte and a queued read each, one
drain, then 500 deadline registrations expired at a scripted
clock; checksum `4199026259951211536` both sides). Rust
oracle bench mode: 17-20 ms. rnx bench
(`tests/bench_reactor.rnx`, JIT): about 1,273 ms test time,
roughly 65x the oracle. The gap is the model's linear scans
(socket, queue, token and slot lookups over insertion-order
lists at 1,000-entry scale) against in-place Rust hash tables
and queues, the same shape as the 10t 56x note; queue and
token-reuse order itself follows the Rust structures where
order is observable.

Deviations and findings:

- The first corpus generation diverged on every deadline
  value: the oracle models read `now_ms()` from a global the
  driver only advanced inside poll steps, while the rnx side
  passes its scripted clock explicitly. Setting the oracle
  clock at the four affected op kinds made all 12 cases
  byte-identical with no rnx change; the scripted-clock-as-
  parameter shape is the rnx truth and the oracle now mirrors
  it at those sites.
- `tokenRetain` needed an explicit has-flag for the dropped
  handle: with handle 0 as a legitimate drop target, a 0
  sentinel silently kept handle-0 tokens. The corpus handle
  pool includes 0, which is what surfaced it.
- `slot.recvData` (the caller-buffer bytes a directed test
  asserts on) is a model-only field and is excluded from the
  dump; the buffer registry contents are dumped instead and
  are the cross-checked surface.
- No Rust sources were touched and no minimal hook was needed.

Files: `lib.rnx` (+2,588 lines pocket), `tests/reactor.rnx`
(628), `tests/reactorsim_oracle.rnx` (669),
`tests/bench_reactor.rnx` (52), `tests/reactorsim_fixtures/`
(12 files), this README section (boundary plus landed).
Verification: bounded `rnx test` in the package passes 328
tests (296 prior + 30 directed + oracle corpus + bench),
gated 10v dumps identical, `rnx fmt --check` clean on touched
files. No Rust tiers were needed (no Rust touched).

Deferred, named: the mio driver proper (poll, registry,
waker, fd syscalls, the 1024-event batch cap), real socket
and listener streams, TLS sessions and the tls retry
internals, condvar parking, multi-reactor poke routing and
thread-local current-reactor allocation, the reactor thread
and DNS worker threads, `direct_send_buf_code` over real
buffers, HEAP_TRACK registration completion, and the real
`park_timeout` re-wait loop.

Recommended 10w: the heap-cycle marking completion over real
`HEAP_TRACK` registration once the collections representation
substrate lands, or the futures pocket (`native/futures.rs`)
over the landed scheduler and reactor sims, since its
poll/cancel bridging now has both modeled substrates under
it. The mio driver proper wants the Stage B foreign-declaration
surface (epoll/kqueue wrappers) before it can move.

## Slice 10w boundary (recorded before coding)

Survey of `compiler/runtime/src/native/futures.rs` (504 lines at HEAD
b352dfe3, 8 tests, 3 `__rnx_future_*` exports) and its two substrate
contact points. The module is the future state machine proper; the
503-line file splits into pure bookkeeping (the pocket) and two
substrate edges that stay Rust:

- Pocket, ported in 10w: the future table (16 shards,
  `reg_shard(key) = (key.wrapping_mul(0x9E3779B97F4A7C15) >> 60)`,
  `BTreeMap` per shard), id allocation (`NEXT_ID` from 1, skipping
  non-positive draws), `FutureEntry` bookkeeping (`future` ptr,
  `poll_task`/`done_task`, `live` flag, `dropped` flag claimed by
  `claim_drop` swap-once), and the three operations transcribed
  branch for branch. `__rnx_future_start` validates all five
  arguments positive before drawing an id (a rejected start consumes
  no id), inserts the entry, polls once, and returns the id even
  when that first poll already completed and removed the entry.
  `poll_entry` returns -1 without invoking `poll_fn` when `dropped`
  is already claimed; flag 0 (pending) returns 0 and keeps the
  entry; a flag other than 0/1/2 returns -1 and keeps the entry
  live and undropped (no live-off, no drop, no removal, no signal);
  flag 1 (ready) / 2 (error) sets `live` false, drops the future
  exactly once under the claim, drops the per-entry lock, removes
  the table row, cancels the poll task, then signals the done task
  (`signal` with err 0 for flag 1, `signal_error` with err 1 and the
  error word for flag 2) and returns 1. `__rnx_future_poll` is a
  table lookup plus `poll_entry` (-1 on a miss).
  `__rnx_future_cancel` removes the row first (-1 on a miss), sets
  `live` false, drops the future once under the poll lock and the
  claim, then cancels both the poll and the done task and returns
  0; it never signals done.
- Waker, ported where separable: `TaskWaker{id, poll_task, live}`
  is created once per future; `wake_by_ref` is a live check plus
  `signal_int(poll_task, id, 0)`, and `wake(self)` is the consuming
  form of the same. Clone/drop counting is `Arc` strong counting in
  Rust with no `Drop` side effect on `TaskWaker`, so the count
  itself is unobservable there beyond handle lifetime; the model
  counts handles explicitly (entry base, the clone a future saves
  on its first poll, driver clones) and pins wake-after-drop and
  the destroy-at-zero point in directed tests, while the corpus
  pins the observable wake outcomes. Wake coalescing is not
  futures logic: it falls out of the scheduler's first-signal-wins
  (`signal_int` on an already-ready task returns -1), inherited by
  delegating to `RtSchedSim`.
- Heap roots: `heap_root_words_futures()` returns an empty vector
  unconditionally, with the reason recorded in the Rust comment
  (the outcome word is a `poll_entry` stack local signalled to the
  done task, and the future pointer is opaque, not a tracked heap
  word). Item 3 of the slice therefore falls out as the empty
  snapshot over pending, cancelled, and completed entries; there
  is no separable `HEAP_TRACK` registration pocket in this module,
  and the substrate tracking stays Rust.
- Substrate, stays Rust (OUT): the `poll_fn`/`drop_fn` C pointers
  and the opaque future allocation they operate on (the model
  takes the poll outcome script, the during-poll wake count, and
  the first-poll waker save as explicit per-future parameters,
  the 10v scripted-completion precedent), the per-entry
  `poll_lock` serialization against a concurrent drop (a
  single-threaded model has no concurrent poll/drop interleaving
  to serialize), real executor threads and OS wake delivery (a
  helper-thread wake is modeled as a scripted saved-waker wake),
  the scheduler execution loop that turns a ready poll task back
  into a poll (the `poll_cb` bridge; the model driver performs
  the same take-then-poll step explicitly), and the
  machine/exec `Promise` dispatch wiring that originates futures
  in the interpreter.

Port shape, top-down: (1) `RtFutureSim` in `lib.rnx` over a held
`RtSchedSim`: tombstone-retained entry records (the table holds
live rows only, as in Rust; tombstones keep polls/drops/live/
dropped observable after removal), the 16-shard index, the
scripted poll plan per entry (flag/value/error/wakes per poll
number, first-poll save flag), and scheduler calls delegated to
the held sim (`signalInt` for wakes, `signal`/`signalError` for
completion, `cancel` for poll/done cancellation) with the call
and its return logged as the completion/wake event stream.
(2) Waker handles as an explicit table over the same records:
base/saved/driver-clone handles with alive flags and a refcount,
`wakeWaker` returning the `signalInt` result when live, -2 when
the future is no longer live, and -1 for a dead or unknown
handle. (3) `heapRootWordsFutures()` returning the empty list,
matching `RtHeapRoots.futuresWords()`.

Modeled versus proven, explicitly: equivalence is over identical
scripted poll-outcome and wake sequences only; real executor
scheduling order, concurrent poll/drop serialization, and OS
wake timing are substrate and are never exercised. The outcome
script stands in for the `poll_fn` body, so a poll that wakes
during the poll is modeled as wakes-then-outcome in that order,
matching the Rust test futures the oracle encodes. Id overflow
past i64 is unreachable in the model (the corpora stay far from
wrap, as in 10u).

## Slice 10w: native futures pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtFutureSim` in `lib.rnx` (+509 lines after fmt) over a held
   `RtSchedSim`: tombstone-retained entry records with the Rust
   fields (id from 1 skipping non-positive draws, synthetic ptr,
   poll/done tasks, `live`, `dropped`, table membership, poll and
   drop counts), the 16-shard index by the verbatim
   multiplicative-hash top nibble, and the three operations
   branch for branch: `futureStart`/`startScripted`/`startPlanned`
   (all-positive validation before the id draw, insert, one poll,
   id returned even when that poll completes), `futurePoll`
   (table miss -1, dropped -1 without invoking the script, flag 0
   returns 0 and stays, any other flag than 1/2 returns -1 and
   stays live in the table, flags 1/2 set live false, claim-drop
   once, remove the row, cancel the poll task, then signal or
   signal-error the done task and return 1), and `futureCancel`
   (remove first, live false, claim-drop once, cancel poll then
   done, return 0, never signals done). Scheduler calls delegate
   to the held sim and are logged with their returns as the event
   stream (`sigInt:`, `sig:`, `sigErr:`, `cancelSched:`, `drop:`).
   The per-entry poll script (flag/value/error/wakes per poll
   number, first-poll waker save) is an explicit parameter
   standing in for the `poll_fn` body; `startPlanned` builds one
   from the Rust test future's wake-first/ready-at shape.
2. Waker handles as an explicit table: one base handle per entry
   (dropped when the row leaves the table), the saved clone a
   future takes on its first poll, and driver clones from
   `cloneWakerFor` (saved clone if present, else the entry waker
   while in the table). `wakeWaker`/`wakeSaved`/`wakeEntry`
   return the held sim's `signalInt` result when the future is
   live, -2 when it is not, and -1 for a dead or unknown handle;
   the consuming form drops its handle after waking, as Rust
   `Wake::wake(self)` does. `wakerRefCount` counts alive handles
   per future (the model's counterpart to the Rust `Arc` count,
   which has no `Drop` side effect and is otherwise unobservable).
   Wake coalescing is inherited from the scheduler sim: the
   first wake consumes the poll task's pending row, later wakes
   return -1 until the task is re-registered.
3. Heap roots: `heapRootWordsFutures()` returns the empty list
   for pending, cancelled, and completed entries alike, matching
   `heap_root_words_futures()` and the existing
   `RtHeapRoots.futuresWords()` union source. No `HEAP_TRACK`
   registration pocket exists in this module to port; the
   substrate tracking stays Rust.

Modeled versus proven, explicitly: equivalence is over identical
scripted poll-outcome and wake sequences only (12 scripted kinds
below); real executor scheduling order, the `poll_lock`
serialization of concurrent poll against drop, helper-thread and
OS wake delivery, and the machine/exec `Promise` dispatch that
originates futures stay Rust substrate. The drain step that
turns a ready poll task back into a poll (the Rust `poll_cb`
bridge) is performed explicitly by test drivers over
`takeNativeCallsFor`, not by the pocket.

Equivalence evidence:

- The oracle (`target/10w-out/`, sources kept, binary and
  generated dumps removed) extracts futures.rs lines 1-195
  verbatim with transforms: scheduler calls retargeted to a stub
  module implementing the 10u signal/cancel/take semantics over
  pending/ready lists (T1; `with_error` carries the pending
  task's arity3 exactly as Rust sets it), scripted `poll_fn`/
  `drop_fn` stubs keyed by the synthetic ptr implementing the
  TestFuture shape (poll count, first-poll saved-waker clone,
  during-poll wakes, scripted outcome slot) and the drop counter
  (T2), and driver wrappers inside the module for the shard
  index, entry flags/waker, and a per-case reset of `NEXT_ID`
  and the shards (T3). Generation ran twice byte-identical.
- Corpus: `tests/futuresim_fixtures/` (12 cases, seeds
  `94000 + i * 104729`, 120 seeded ops each over 12 kinds:
  scripted start, poll, cancel, saved-wake, entry-wake, clone,
  handle wake, consuming wake, handle drop, drain-poll, root
  query, and shard query). Every op line pins the result, the
  event stream, the full future/handle dump, and the scheduler
  pending/ready lists. Across the corpus: 82 `sigInt` events, 27
  scheduler cancels, 21 future drops, and 5 error signals.
  `tests/futuresim_oracle.rnx` recomputes all 12 cases; the
  gated direction (`RNX_10W_SIM_DUMP_DIR`) and a fresh oracle
  generation both diffed identical against the fixtures.
- Ported Rust tests 1:1 in `tests/futures.rnx` (20 tests):
  `start_polls_once_and_ready_drops_future`,
  `wake_from_poll_schedules_another_poll`, `first_wake_wins`,
  `cancel_drops_future_and_blocks_later_wakes`, and
  `root_words_snapshot_is_empty_for_pending_and_cancelled_futures`
  directly; modeled sequential forms of
  `helper_thread_wake_resumes_suspended_future` (scripted saved
  wake), `sharded_futures_parallel_balance` (200 sequential
  start/poll/wake/cancel rounds plus the 16 shard pins), and
  `root_words_snapshot_during_concurrent_start_cancel` (100
  sequential start/cancel rounds). Deferred from the Rust
  suite, named: the real helper thread, the 8-thread parallel
  balance, and the concurrent snapshot loop (thread substrate).
  Directed pins beyond the Rust suite: the invalid-flag branch
  (entry stays live and queued), the error flag (done receives
  err 1 and the error word), the start validation matrix (no id
  consumed), completion cancelling a queued during-poll wake,
  the single-shot poll task (a post-drain wake signals -1), and
  waker clone/drop counting including clone-from-saved after
  completion.

Perf: same op sequence on both sides with equal checksums
(20 rounds on a fresh state per round: 1,000 futures started
with a during-poll wake, drained to a second poll, woken from
the saved waker, and polled to ready; checksum
`-3514750795628412272` both sides). Rust oracle bench mode:
8 ms. rnx bench (`tests/bench_futures.rnx`, JIT): about
1,080 ms harness time, roughly 135x the oracle. The gap is the
model's linear tombstone and handle scans (`entryIndex` over
every started future per op) against the Rust sharded
`BTreeMap`s, the same shape as the 10v 65x note; shard choice
and scheduler ready order themselves follow the Rust structures
where order is observable.

Deviations and findings:

- The first corpus generation was byte-identical but vacuous:
  no start ever succeeded, because the driver's LCG picks modulo
  12 locked the kind sequence away from the start kind (the
  per-op draw counts were too uniform to break the low-bit
  cycle). Inspection of the generated fixtures caught it before
  landing; all driver picks now take bits 16 and up
  (`(draw() >> 16) % n`) on both sides, and the regenerated
  corpus has the event counts above. Worth remembering for
  future sim drivers with near-uniform draw counts.
- The oracle stub initially set `with_error` true on
  signal-error ready calls; the real scheduler sets it from the
  pending task's arity3, which the 10u model already follows.
  The stub now carries arity3 (false for every registration the
  futures drivers make), and the corpora agree.
- `guard` is a banned identifier in stage-0 rnx; the during-poll
  wake loop counter is named `guardCount`, following the
  existing lib.rnx precedent.
- No Rust sources were touched and no minimal hook was needed.

Files: `lib.rnx` (+509 lines pocket), `tests/futures.rnx`
(334), `tests/futuresim_oracle.rnx` (399),
`tests/bench_futures.rnx` (47), `tests/futuresim_fixtures/`
(12 files), this README section (boundary plus landed).
Verification: bounded `rnx test` in the package passes 350
tests (328 prior + 20 directed + oracle corpus + bench),
gated 10w dumps identical, `rnx fmt --check` clean on touched
files. No Rust tiers were needed (no Rust touched).

Deferred, named: the executor execution loop proper (the
`poll_cb` drain-and-invoke bridge over modeled closures), the
per-entry poll lock against concurrent poll/drop, real
executor/helper threads and OS wake delivery, the machine/exec
`Promise` dispatch wiring that originates futures, and the
real `HEAP_TRACK` substrate (the futures snapshot is empty by
Rust design, so nothing here registers).

Recommended 10x: the scheduler drain execution-loop pocket
(closure invocation and its release cascade over modeled
closures) over the landed `RtSchedSim` and `RtFutureSim`, since
the futures `poll_cb` bridge now has both modeled substrates
under it; the machine/exec `Promise` dispatch wiring follows
once invocation can move.

## Slice 10x boundary (recorded before coding)

Survey of `compiler/runtime/src/scheduler.rs` at HEAD a66e5034
(1,509 lines; the 896-line non-test body is byte-identical to
the 10u extract apart from that extract's scripted-clock
transform) and its two execution partners.

Drain execution loop, transcribed from
`__rnx_sched_drain` (scheduler.rs:812-841) and its take path:

- The loop is batch-shaped, not one-call-at-a-time.
  `count` starts at 0; while `count < max`, one batch is taken
  with `take_native_calls_for(max - count, owner)` (promote due
  timers, then per-owner sequence order, owners row removed per
  call), an empty batch breaks the loop, and only then is each
  call in the batch invoked in batch order. Work registered or
  signalled during an invocation therefore joins the NEXT batch,
  never the current one, and runs only while `count < max`
  still holds (the `drain_is_reentrant` Rust test, and its
  max-exhaustion edge). There is no fairness rotation and no
  step cap beyond `max` itself; owner filtering is the only
  selection rule (a task runs only on its registered owner
  thread), and timer promotion re-reads the clock on every
  batch take.
- Per call, in order: `delivered` is a fresh `rnx_any_box`
  of TAG_INT when `raw_int`, else the stored value word;
  `argc` is 3 with `[delivered, err, error]` when the pending
  task was registered arity3 (`with_error` rides the Ready row
  from register time, not from the signal kind), else 2 with
  `[delivered, err, 0]`; `rnx_closure_invoke_many` runs (its
  return value is discarded by drain); then
  `rnx_closure_release(box)`, then `rnx_any_release(delivered)`;
  only then does `count` increment. The release cascade inside
  the box release runs capture releases in capture-index order
  (`rnx_closure_dtor`, collections.rs:5245), and capture
  destructors may re-enter the scheduler before the delivered
  release runs (the reentrant-capture Rust test).
- Stale timer values are released by the take itself, after
  the batch is selected and before any invocation in it, and
  their destructors may likewise re-enter (the stale-timer
  Rust test). `promote_due` order (deadline, seq, id, then
  shard) is already modeled in 10u.
- Invocation failure modes in `rnx_closure_invoke_many`
  (collections.rs:5061): a decay-dead GenRef-capture box
  returns 0 without invoking; `ncaps + argc > 8` panics before
  the call; an unknown fid or a bad box panics. A panic in the
  callback reaches `rnx_panic` and aborts the process: drain
  never returns, the panicking call's two releases never run,
  and the rest of the already-taken batch is dropped untracked.
- Nested drain is legal in Rust (all shard locks are released
  between take and invoke), so a callback that drains gets the
  next batch depth-first, before the outer batch's remaining
  calls. The model allows bounded nesting through the same
  script.

Poll callback loop, from `native/futures.rs` (the 10w deferral):
`poll_cb(value, err)` asserts the delivered word is a boxed
`TAG_INT`, unboxes it as the future id, calls
`__rnx_future_poll(id)`, and returns 0. It is the closure
registered for the future's poll task, so it runs only when
drain invokes that task: wakers signal the poll task
(`signal_int`, raw int), drain boxes the id, `poll_cb` polls,
and a ready/error poll signals the done task in turn, whose
continuation the same drain picks up in its next batch while
budget remains. A non-raw delivery to a poll task fails the
tag assert and aborts (panic path above). Reactor completions
enter the same loop through `signal_int` (`signal_task`,
reactor.rs:1596), which is exactly the scheduler primitive;
the 10v reactor sim logs those as `sig:` events and the bridge
to a held `RtSchedSim` stays driver-mediated, as in Rust the
two structures only meet at the signal call.

Port shape, top-down: (1) `RtDrainSim` in `lib.rnx` over a
held `RtSchedSim` + `RtFutureSim` pair: `schedDrain(max,
owner, now)` transcribes the batch loop branch for branch
(max <= 0 returns 0 without a take; per batch, stale timer
releases are applied first, invoking nothing yet). Modeled
closures are script tables keyed by box word and invocation
ordinal: invoke-time effects (return a value, panic with a
message code, register+signal a fresh task, signal /
signalInt / signalError a pending task, cancel, explicit
poll, saved-waker wake, register-only, `after`, nested drain),
release-time effects run at the box-release point (the capture
destructor re-entry shape), per-box capture lists released in
index order with recursive closure-capture cascade, poll-box
marks standing in for the `poll_cb` fid, and stale-value
effects applied between take and invoke. Release order per
call is pinned in the scheduler event stream: `closureRelease`
(with capture lines and release effects interleaved) before
`releaseBox` (raw int) or `releaseAny` (stored value). A
scripted panic, a bad-tag poll delivery, or the
`ncaps + argc > 8` check aborts the drain at that call: no
credits, no releases, `leak:` lines for the panicking call and
the batch remainder in batch order, and later drains return
-99. Non-drain operations after an abort keep executing
against the model state on both sides (a driver-modeled
continuation, not process-dead semantics; the corpus poll
tasks are signalled non-raw often enough that freezing would
waste whole cases). `RtSchedSim` gains a
`lastStale` record set by its take operations so the drain can
apply stale effects after the take; this is not dumped and
changes no 10u corpus line. (2) The poll loop above falls out
of the poll-box mark plus `RtFutureSim.futurePoll`; done-task
continuations are ordinary drained calls, so completion
propagation into a second invocation in the same drain is
covered by the same loop.

Deferred, named: real closure invocation (the script stands in
for the closure body, exactly as the 10w poll script stood in
for `poll_fn`), the decay-dead GenRef capture check in
`invoke_many` (GenRef slot table proper, already deferred),
wake slots/condvars and `wait_activity` (substrate, already
deferred), thread-local owner allocation (owner stays a
scripted parameter), real clock reads (one scripted `now` per
drain call; Rust re-reads per batch), OS-thread execution,
the direct `RtReactorSim`-to-scheduler bridge beyond the
`signalInt` primitive both sides share, machine/exec
`Promise` dispatch, and stack checks. HEAP_TRACK registration
(item 3 of the slice): nothing in the drain or poll paths
registers a new heap word; taken calls leave the scheduler
root set at take time (already pinned in 10u), the futures
snapshot stays empty by Rust design (10w), and a box being
invoked sits on no enumerable root list. Registration
therefore does not fall out of 1-2 and remains deferred named
with the collections substrate.

Modeled versus proven, explicitly: equivalence is over
identical seeded op sequences with identical closure scripts
only; real callback bodies, scheduling timing, and thread
identity are never exercised. Panic/abort is modeled as the
state above rather than a process exit, so post-abort drains
pin -99 instead of a crash while other modeled ops continue.
The batch-iteration guard (1,000,000)
is a model safety bound Rust does not have; corpora stay far
below it. Id/sequence wrap stays unreachable, as in 10u.

## Slice 10x: scheduler drain execution-loop pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtDrainSim` in `lib.rnx` (+420 lines of pocket code
   including the sched host hook below) over a held
   `RtSchedSim` + `RtFutureSim` pair. `schedDrain(max, owner,
   now)` transcribes the Rust batch loop branch for branch:
   `max <= 0` returns 0 without a take; each batch is one
   `takeNativeCallsFor(max - count, owner, now)`; stale timer
   effects apply inside that take, before the batch invokes;
   per call the order is `invoke:` (box, value, raw bit, err,
   argc 2 or 3, error word), scripted body, `cret:` (the
   invoke return drain discards), the release cascade (below),
   then `releaseBox:` for a raw-int delivery or `releaseAny:`
   for a stored value in the scheduler event stream. Reentrant
   registrations join the next batch only, and only while
   `count < max` (both edges pinned directed). Modeled
   closures are script tables keyed by box word and invocation
   ordinal: invoke effects (return value, panic code,
   register+signal, signal, signalInt, signalError, cancel,
   poll, saved-wake, register-only, `after`, nested drain),
   release effects run at the box-release point (the capture
   destructor re-entry shape), capture lists released in index
   order with recursive closure-capture cascade, poll-box
   marks standing in for the `poll_cb` fid, and stale-value
   effects. A scripted panic, a bad-tag poll delivery, or
   `ncaps + argc > 8` aborts at that call: `panic:` line, then
   `leak:` lines for the panicking call and the batch remainder
   in batch order, no credits and no releases for any of them,
   and later drains return -99. Nested drain is depth-first
   (the outer batch keeps its taken calls) and restores the
   outer invocation's return slot and panic state. The batch
   loop carries the named 1,000,000 guard (`guardStop`), which
   no corpus reaches.
2. Poll loop (item 2) falls out of the poll-box mark: a raw-int
   delivery to a poll box unboxes to the future id and calls
   `RtFutureSim.futurePoll` at the invoke point (`poll:` line
   with its return); ready/error completions signal the done
   task through the held sim, and the same drain invokes the
   done continuation in its next batch (argc 3 when the done
   task was registered arity3, error flag err 1). A non-raw
   delivery to a poll box takes the bad-tag panic path. The
   10w `poll_cb` deferral is closed; the direct
   `RtReactorSim` bridge stays driver-mediated through
   `signalInt`, the exact primitive Rust `signal_task` calls.
3. Release cascades on the non-drain paths fall out of one
   host hook: `RtSchedSim` gained a `lastStale` record and an
   optional `RtDrainSim` host (set by `RtDrainSim.init`,
   unset for every pre-10x caller, so no 10u/10w corpus line
   moves). With a host linked, cancel runs the released box's
   capture cascade and release effects between its
   `closureRelease:` line and the ready-value release, exactly
   where Rust's `rnx_closure_release` dtor runs, and takes run
   stale-value effects immediately after each stale
   `releaseAny:`. Without a host both hooks are inert.

Modeled versus proven, explicitly: equivalence is over
identical seeded op sequences with identical closure scripts
only (14 kinds: register, signal, signalInt, signalError,
after, cancel, clock advance, drain, set-owner, future start,
future poll, saved wake, future cancel, take-for). Real
callback bodies, thread identity, and timing are never
exercised; one scripted `now` covers a whole drain call where
Rust re-reads per batch (the corpus clock only moves between
ops, so this cannot diverge there). Post-abort non-drain ops
keep executing against the model state (named in the
boundary; the corpus poll tasks are signalled non-raw often
enough that freezing would waste whole cases). Two panic
corners are modeled past what the oracle can show: a panic
inside a stale-release effect aborts at the batch with `panic:
0:0:<code>` (the oracle's take-side panic is uncatchable at
that site and no corpus or directed case scripts it), and a
poll delivery is bad-tag exactly when non-raw (Rust checks the
any-tag word, so a coincidental boxed-int word would pass).

Equivalence evidence:

- The oracle (`target/10x-out/`, sources kept, binary and
  generated dumps removed) extracts scheduler.rs lines 1-896
  (the 10u extract, byte-identical to HEAD apart from the
  scripted-clock transform) and native/futures.rs lines 1-195
  verbatim, with transforms: scaffold `IntHashMap` and
  substrate stubs as in 10u (T1-T5, including synthetic
  `rnx_any_box` addresses so raw deliveries round-trip); the
  futures scheduler calls retargeted to a wrapper that calls
  the real scheduler and logs the 10w-style fut events (T6);
  drain instrumentation wrapping each call's
  invoke+release block in `catch_unwind` (panic payloads log
  the modeled panic/leak lines and set the aborted flag; later
  drains return -99) and routing takes' stale releases
  through a stale-effect stub (T7); and an invoke/release stub
  pair executing the same script tables the rnx driver
  installs (poll boxes run the real `__rnx_future_poll`).
  Generation ran twice byte-identical.
- Corpus: `tests/drainsim_fixtures/` (12 cases, seeds
  `95000 + i * 104729`, 120 seeded ops each over 14 kinds).
  Every op line pins the result, the drain stream, the
  scheduler stream, the fut stream, both state dumps, and the
  scheduler root list. Coverage across the corpus, counted
  from the fixtures (and asserted in the oracle test for the
  load-bearing ones): every kind fires 86-119 times (drain
  96), 32 closure invocations, 28 scripted fx executions
  across kinds 0/2/3/4/5/6/8, 5 nested drains, 8 release
  effects, 2 stale effects, 4 poll_cb polls, 7 bad-tag panics
  (in 7 of 12 cases, each followed by leak lines and -99
  drains), and 9 leak lines. `tests/drainsim_oracle.rnx`
  recomputes all 12 cases; the gated direction
  (`RNX_10X_SIM_DUMP_DIR`) diffed identical against the
  fixtures and against a fresh oracle generation. The first
  corpus generation in this slice was discarded by the same
  inspection: it had 28 invocations but zero nested drains
  (the nested fx was scripted on a box the corpus never
  invoked), so the nested row moved to a box that fires.
- Ported Rust tests 1:1 in `tests/drain.rnx` (26 tests):
  `ready_queue_is_fifo_by_signal_order`,
  `error_signal_delivers_handle_as_third_argument`,
  `first_signal_wins`, `drain_is_reentrant` (next-batch form),
  `timers_use_deadline_then_insertion_order`,
  `timer_for_signalled_task_is_skipped` (stale release pinned
  before the invoke releases), `cancel_blocks_later_signals`,
  `cancel_removes_queued_call`,
  `drain_only_runs_registering_thread_tasks`,
  `timer_promotion_keeps_deadline_then_insertion_order_across_shards`,
  plus directed pins with no Rust-suite counterpart: the
  partial-batch shapes under `max` (reentrant work waits when
  the budget is spent, queued behind already-signalled work
  otherwise), the stale-release destructor cancelling a dummy
  task during the take, the capture-release cascade order
  with a nested closure capture and its cancelling release
  effect, a release-time cancel missing a batch-resident call
  (taken calls cannot be recalled), raw-int `releaseBox` vs
  stored-value `releaseAny`, scripted panic abort with leak
  order and -99 afterwards, the too-many-args panic, nested
  drain depth-first order, `max <= 0` taking nothing, the
  futures `wake_from_poll_schedules_another_poll`,
  error-flag argc3 done delivery, bad-tag poll panic, and
  wakeSaved/`after` as invoke-time effects. Deferred from
  the Rust suite, named: the two wait-activity poke tests and
  the real-thread forms (condvar/thread substrate, already
  deferred in 10u).
- Regression: bounded `rnx test` in the package passes 378
  tests (350 prior + 26 directed + oracle corpus + bench).
  Gated 10u and 10w dumps (`RNX_10U_SIM_DUMP_DIR`,
  `RNX_10W_SIM_DUMP_DIR`) diffed byte-identical against their
  committed fixtures after the `RtSchedSim` host-hook change.
  One flake on record: a gated full-suite run under the
  parallel agent's load reported 377 passed / 1 failed; the
  immediate rerun with the same env passed 378 with no change,
  and the clean 378 run above stands.

Perf: same op sequence on both sides with equal checksums
(20 rounds on a fresh state per round: 1,000 register+signal
ops, one `drain(100000)`, then 500 timer registrations
promoted by a second drain; checksum `-1342742182763676592`
both sides). Rust oracle bench mode: 19 ms. rnx bench
(`tests/bench_drain.rnx`, JIT, single-test harness time):
about 530 ms, roughly 28x the oracle. The gap is the model's
per-call event-string building and linear script-table scans
against in-place Rust queues, the same shape as the 10u 33x
and 10w 135x notes; batch selection, release order, and poll
propagation themselves follow the Rust structures where
order is observable.

Deviations and findings:

- The cancel-path cascade was the last piece of the drain
  release order hiding outside drain: Rust runs capture
  destructors for every `rnx_closure_release`, including the
  ones `__rnx_sched_cancel` performs, so the modeled cancel
  needed the host hook rather than the drain loop alone. The
  hook is inert without a linked drain, which keeps every
  prior corpus byte-identical (verified above).
- A nested drain clobbered the outer invocation's scripted
  return value in the model (the nested batch's last invoke
  reset it); the corpus caught it (cret 0 vs 7), and the
  nested exec now saves and restores it, matching the oracle
  stub, which keeps the return slot per invocation frame.
- `guard` remains a banned identifier; the corpus coverage
  counter follows the `guardCount` precedent. No Rust sources
  were touched and no minimal hook was needed.

Files: `lib.rnx` (+420 lines: `RtDrainSim`, `RtSchedSim`
`lastStale` + host hook), `tests/drain.rnx` (394),
`tests/drainsim_oracle.rnx` (443), `tests/bench_drain.rnx`
(45), `tests/drainsim_fixtures/` (12 files), this README
section (boundary plus landed).
Verification: bounded `rnx test` in the package (378
passed), gated 10u/10w/10x dumps identical, `rnx fmt --check`
clean on touched files. No Rust tiers were needed (no Rust
touched).

Deferred, named: real closure invocation and the decay-dead
GenRef capture check, wake slots/condvars and the
wait-activity loop, thread-local owner allocation and real
clock reads, OS-thread execution and pool driving, the direct
`RtReactorSim`-to-scheduler bridge beyond the shared
`signalInt` primitive, machine/exec `Promise` dispatch, stack
checks, and HEAP_TRACK registration (nothing in the drain or
poll paths registers a new heap word; taken calls leave the
root set at take time, already pinned in 10u, and the futures
snapshot stays empty by Rust design).

Recommended 10y: the machine/exec `Promise` dispatch wiring
that originates futures (the interpreter-side bridge that
registers poll/done tasks and drives drain from
`machine/builtin.rs`), since invocation over modeled closures
now exists for it to dispatch into; or the heap-cycle marking
completion over real `HEAP_TRACK` registration once the
collections representation substrate lands.

## Slice 10y boundary (recorded before coding)

Survey at HEAD fa1b265d. The deferred "machine/exec Promise
dispatch" name resolves to three concrete Rust sites, none of
them in `machine/exec.rs` (the 1,837-line exec loop has no
Promise, poll, or future handling at all; its only drain is
`drain_defers`):

- `compiler/runtime/src/machine/builtin.rs` lines 1-212 and
  the matching dispatch arms (3085-3092, 3828-4037). This is
  the interpreter bridge: four global tables (`SCHED_TASKS`
  box to (task, closure Value, owner), `SCHED_BY_ID`,
  `SCHED_VALUE_TOKENS` token to (task, owner),
  `SCHED_VALUES` token to stored Value), the token mint
  (`0x4000000000000000 | (n << 3)`, n from 1, with a machine
  retain), the owner cell (`sched_owner` lazy, `begin_sched_job`
  fresh per job), `cleanup_sched_owner` (the job-end sweep:
  take and discard the owner's ready calls releasing their
  stored values, cancel the owner's pending tasks forgetting
  their value tokens, then forget any tokens left for the
  owner), and `sched_value_from_raw` (the fallback decode of
  a word no token owns: 0 is Null, TAG_BOOL/TAG_FLOAT/TAG_STR
  decode by payload, anything else is Int). The arms are
  shape-driven: `__rnx_future_start/poll/cancel` and
  `__rnx_sched_register/register3/signal/signal_error/after/
  cancel/drain` return Int(-1) on a pattern miss (start and
  signal family store the value and register or drop the
  token bookkeeping by the native result; register creates a
  native box with `rnx_closure_new(0, 0)`, registers it,
  releases it at once, retains the closure's captures into
  the machine via `shared`, and only then records the rows;
  `__rnx_async_reject` resolves the handle, sets the pending
  error, and returns 1 even on a pattern miss).
- `compiler/runtime/src/native/futures.rs` lines 98-195
  (10w pocket): the entry points the bridge arms forward to.
  Poll/done tasks themselves are registered by the callers
  of `__rnx_future_start`, never by futures.rs: the RustDep
  bridge (`frontend/src/rustdep/bridge.rs`, the poll
  trampoline closure registered as `RNX_FUTURE_POLL_FID`)
  registers the poll task, the generated starter registers
  the done task arity3, and completion routes
  `poll_entry` -> cancel poll task -> signal/signal_error
  the done task. That registration pairing is dispatch
  shape; the trampoline registration machinery is rustdep's
  (out of bounds here).
- Drain-driving decisions. Generated code pumps
  `__rnx_sched_drain(64)` (the async transform's entry pump
  in `frontend/src/async_expand.rs`, and stdlib
  `Promise.wait`'s loop with `wait_activity(1)` between
  pumps). Inside the interpreter the drain arm reimplements
  the loop one call at a time: while `count < max`, take
  exactly one call for the current owner, forget its value
  token and recover the stored Value (or decode the raw
  word by the fallback), invoke the recorded closure with
  `[value, err]` plus the error word when `with_error` plus
  captures, drop the retained clone, release the box (and
  the any word when not raw), count. This differs from the
  native batch drain modeled in 10x: a callback that
  cancels a still-queued sibling prevents its invocation
  here, where the native batch has already taken it.
  `__rnx_sched_poke` always returns 1; `wait_activity` is
  the condvar substrate.

Dispatch logic (the pocket) versus substrate (stays Rust):
pocket is the four tables and their insert/remove/drop
order, the token mint, owner/job bookkeeping including the
job-end sweep, the arm shape checks and return values, the
poll/done pairing as recorded rows plus the future start/
poll/cancel forwarding, completion routing order (take,
recover, invoke, drop retained, release), the
unhandled-rejection pending slot (`set_pending_error`:
reason word stored when the allocation is non-null, handle
always stored; `resolve_error_handle`: positive passes
through, else the last-error handle), and the pump decision
(drain(64), check settled, wait, repeat; bounded in the
model). Substrate is the exec loop and `run_fn_public`
invocation itself (invoke bodies are scripts, as in 10x),
`Value` manipulation (`retain_value`/`drop_value`/`shared`
become explicit sink events over an explicit value-id
table; values are modeled, never machine Values), the
native closure box and any-word allocation, `alloc_str` for
the pending reason, real clock reads, condvar waits
(scripted returns), and OS thread execution. HEAP_TRACK
(item 3): nothing in this pocket registers a heap word;
stored values are machine Values behind synthetic tokens,
and the retain/drop sinks are accounting only, so
registration stays deferred named with the collections
substrate (the futures snapshot remains empty by Rust
design, 10w).

Port shape, top-down: (1) `RtDispatchSim` in `lib.rnx` over
held `RtSchedSim` + `RtFutureSim` (+ the 10x `RtDrainSim`
host linked for stale/cancel script hooks, no native-drain
scripts installed): an explicit value table (kind word/text/
func/captures), the four tables as parallel arrays in
insertion order (box keys are synthetic and increasing, so
insertion order matches the Rust `BTreeMap` iteration the
sweep observes), the nine arms transcribed branch for
branch, the take-one machine drain, the job sweep, the
pending-error slot, and scripted invoke bodies keyed by
closure func and ordinal (the poll trampoline func forwards
its Int argv0 to `RtFutureSim.futurePoll`). (2) The pump
decision as a bounded helper over the machine drain.

Modeled versus proven, explicitly: equivalence is over
identical seeded op sequences with identical value tables,
invoke scripts, and wait scripts only; executor order,
real threads, clock reads, and condvar timing are substrate
and never exercised. One scripted `now` per drain op (Rust
re-reads per batch; the corpus clock moves only between
ops). The model safety bounds (pump rounds, sweep passes)
are named in code; corpora stay far below them.

## Slice 10y: machine Promise dispatch pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtDispatchSim` in `lib.rnx` (+933 lines) over held
   `RtSchedSim` + `RtFutureSim` (with the 10x `RtDrainSim`
   host linked, no native-drain scripts installed). An
   explicit value table (Int/Str/Bool/Float-bits/Null/
   Closure with capture ids) stands in for machine `Value`;
   retain/drop/shared are sink events over it. The four
   Rust tables port as parallel arrays in insertion order
   (synthetic boxes and tokens are minted in increasing
   order, so insertion order matches the `BTreeMap`
   iteration the job sweep observes), with the token mint
   `4611686018427387904 | (n << 3)`, the lazy/from-1 owner
   cells, `beginJob`/`endJob`, and the arms branch for
   branch: `machRegister` (non-closure and null-box both
   return -1 with no row; immediate box release; captures
   shared before the row insert), `machSignal`/
   `machSignalError`/`machAfter` (store first, token
   recorded only on the native success result, stored
   value dropped on failure), `machCancel` (rows removed
   before the token sweep, then the native cancel),
   `machPoke` (always 1), `machWaitActivity` (scripted
   substrate returns), `machFutureStart`/`Poll`/`Cancel`
   (all-Int shape checks forwarding to `RtFutureSim` with
   per-ptr poll scripts), and `machAsyncReject` (the
   pending slot: positive handle passes through, zero
   resolves to the scripted last-error handle, shape miss
   still returns 1). Poll/trampoline closures (func -777)
   forward their Int argv0 to `futurePoll` at the invoke
   point; other invoke bodies are scripts keyed by func
   and ordinal (signal, signalError, after, cancel,
   futurePoll, wakeSaved, nested drain, register, settle).
2. Drain-driving hookup (item 2) falls out as the
   transcribed machine drain: take exactly one call per
   iteration for the current owner (the divergence from
   the native batch drain is pinned directed: a sibling
   cancelled by an earlier invoke never runs), recover the
   stored value or decode the raw word by the fallback
   (bool/float/str/int, 0 is Null), drop the retained
   clone after the invoke, then box and any releases.
   `pumpWait(rounds)` transcribes the generated
   `drain(64)` + settled-check + `wait_activity(10)` loop
   with the named round bound. The job-end sweep
   (`cleanupOwner`) transcribes branch for branch over the
   same tables.
3. HEAP_TRACK registration (item 3) does not fall out:
   stored values sit behind synthetic tokens, not heap
   words, and the futures snapshot stays empty by Rust
   design (10w). Registration remains deferred named with
   the collections substrate.

Modeled versus proven, explicitly: equivalence is over
identical seeded op sequences with identical value tables,
poll scripts, invoke scripts, and wait scripts only (20
kinds: makeValue, register, signal, signalError, after,
cancel, drain, rawSignal, futureStart, futurePoll,
futureCancel, asyncReject, job begin/end, cleanup, poke/
wait, pumpWait, clock, register+signal, poll/done pair,
pair+drain). Real closure bodies (the interpreter invoke),
executor order, thread identity, clock reads, and condvar
timing are never exercised. The oracle's native owner is
synced to the machine owner at register (transform T9 in
the oracle header): the real arm relies on both
thread-locals coinciding, which the single-threaded model
cannot diverge on.

Equivalence evidence:

- The oracle (`target/10y-out/`, sources kept, binary and
  generated dumps removed) reuses the 10x scaffold (real
  scheduler and futures extracts) and adds: `mach_extract.rs`,
  builtin.rs lines 1-212 verbatim with transforms T8
  (`Machine<'_>` renamed to the scaffold `MiniMachine`, the
  `super::*` import dropped, `Float`/`Str` payload shapes
  adjusted to the modeled value enum, two visibility
  widenings); the dispatch arms transcribed as free
  functions over `MiniMachine` (T9); retain/drop/shared
  sink logging and scripted `run_fn_public` (T10); and
  synthetic box/any-tag/wait-queue stubs (T11). Generation
  ran twice byte-identical.
- Corpus: `tests/dispatchsim_fixtures/` (12 cases, seeds
  `96000 + i * 104729`, 120 seeded ops each over 20 kinds).
  Every op line pins the result, the machine/scheduler/
  future event streams, and all three state dumps.
  Coverage across the corpus, counted from the fixtures
  (and asserted in the oracle test for the load-bearing
  ones): every kind fires 59-96 times, 43 handler
  invocations, 4 poll-trampoline polls, 35 pending-slot
  writes, 56 error completions, 80 stored-value drops, and
  1 invoke-time cancel (the remaining invoke scripts are
  pinned directed below). `tests/dispatchsim_oracle.rnx`
  recomputes all 12 cases; the gated direction
  (`RNX_10Y_SIM_DUMP_DIR`) diffed identical against the
  fixtures and against a fresh oracle generation.
- Directed tests in `tests/dispatch.rnx` (20 tests): the
  machine/mod.rs worker-job shapes (`signalOnly` with job
  cleanup discarding ready work, `signalAndDrain`,
  `registerOnly` then native cancel -1), the futures
  poll/done pairings through dispatch registration
  (wake-from-poll completes in one drain budget loop,
  error flag routes err 1 with the error word, cancel
  blocks the queued wake), arm shape checks, token
  lifecycle on signal/signalError/after failure, the
  take-one cancel-sibling divergence, all six raw-word
  fallback kinds, the job sweep, pumpWait settle, nested
  drain, chained signal in one drain, owner filtering,
  null-box registration, and the wait script.
- Regression: bounded `rnx test` in the package passes
  401 tests (378 prior + 20 directed + oracle corpus +
  bench). Gated 10u, 10w, and 10x dumps diffed
  byte-identical against their committed fixtures.

Perf: same op sequence on both sides with equal checksums
(20 rounds on a fresh state per round: 1,000
register+signal ops, one take-one drain, then 500 timer
registrations promoted by a second drain; checksum
`-1342742182763676592` both sides). Rust oracle bench mode:
40 ms wall including process startup. rnx bench
(`tests/bench_dispatch.rnx`, JIT, single-test harness
time): about 2,200 ms, roughly 55x the oracle wall time.
The gap is the model's linear table scans and per-op
event-string building against the Rust `BTreeMap` tables,
the same shape as the 10x 28x note; token minting, sweep
order, and take-one routing themselves follow the Rust
structures where order is observable.

Deviations and findings:

- The first corpus generation was byte-identical but
  weak: uniform picks rarely aligned register, signal,
  and drain, giving 5 invocations and no poll or pending
  writes (the 10x inspection lesson again). The driver
  now biases task/owner/reason picks toward live rows and
  adds three composite kinds (register+signal, poll/done
  pair, pair+drain); the regenerated corpus has the
  counts above.
- Poll scripts keyed by synthetic ptr collide when one
  ptr starts a second future: the real `poll_fn` state is
  per-future, so the stub advanced the first future's
  script. Starts now use a fresh ptr per attempt with the
  script installed at start time on both sides.
- The cleanup sweep logs nothing on the Rust side when it
  cancels pending tasks; an invented `can:` event in the
  model was removed rather than kept as a model-only
  trace.
- `machDrain` counts every taken call, including calls
  with no recorded closure row, exactly as the Rust arm
  does (the count increments outside the entry branch).
- No Rust sources were touched and no minimal hook was
  needed.

Files: `lib.rnx` (+933 lines: `RtDispatchSim`),
`tests/dispatch.rnx` (342), `tests/dispatchsim_oracle.rnx`
(415), `tests/bench_dispatch.rnx` (47),
`tests/dispatchsim_fixtures/` (12 files), this README
section (boundary plus landed).
Verification: bounded `rnx test` in the package (401
passed), gated 10u/10w/10x/10y dumps identical,
`rnx fmt --check` clean on touched files. No Rust tiers
were needed (no Rust touched).

Deferred, named: the interpreter exec loop and real
closure invocation (`run_fn_public` bodies are scripts),
machine `Value` retain/drop internals (sink events only),
`alloc_str` for the pending reason, real clock reads and
condvar waits (scripted returns), OS-thread execution and
job driving (`begin_sched_job` callers in `threads.rs`),
the rustdep poll-trampoline registration machinery, and
HEAP_TRACK registration (nothing in the dispatch paths
registers a heap word; tokens are synthetic).

Recommended 10z: the heap-cycle marking completion over
real `HEAP_TRACK` registration once the collections
representation substrate lands; or the `threads.rs` job
driver pocket (spawn/join over the dispatch tables) since
the owner/job bookkeeping it drives now has a model.

## Slice 10z boundary (recorded before coding)

Survey of `compiler/runtime/src/threads.rs` (589 lines, 2 tests)
at HEAD 5ab4116f, plus its call sites. One correction to the
10y recommendation text above: `threads.rs` never registers a
row in the 10y SCHED tables. `spawn_with` and
`spawn_closure_with` allocate a slot (`NEXT` from 1, `SLOTS`
BTreeMap token to slot) and submit one job to the shared pool
(`submit_shared_job` in `native/sync.rs`, the 10t substrate);
on submit failure the job is dropped, the slot registry row
is removed, and `-token` is returned (wasm32 returns -1
before any allocation). The job body (`thread_run` for plain
spawn, the closure `run` for closure spawn) builds a fresh
interpreter machine over shared heaps and runs one function;
plain spawn maps any `ExecError` to `Value::Null` with no
error, closure spawn maps `Fatal` to its message and `Throw`
to `uncaught <display>`, drops the retained captures, and
prints a worker-err line when an error is present; a panic
in either body completes the slot with `Thread panicked` and
empty output. `complete_slot` is first-wins and notifies
unconditionally. `join` rejects negative tokens with the
spawn-failure text, removes the registry row up front (a
second join is `join of dead thread <token>`), awaits, stores
the output in `OUTPUTS`, and surfaces a stored error as
`Fatal`. `join_value` takes the slot path when a row is
present (value and output returned directly, error recorded
in `OUTCOME_ERRS` even when absent) and otherwise falls back
through `join` plus `take_output`, converting a `Fatal` or
`Throw` there into `(Null, output)` with the error recorded.
`await_slot` is the only driver loop: in a shared-pool worker
it helps the pool once per iteration, then polls the reactor
inline in 2 ms slices; otherwise it polls inline in 1 ms
slices and waits on the condvar only when the poll made no
progress; the deadline is 30 s. `pool_interp_run` and
`run_closure_task` are the pool-task bodies: range calls loop
`run(Some(i))` per index (closure range stops at the first
error and never completes the result box), single calls
complete the result `TaskBox` through `outcome_of` on success
or with the error message at `TAG_INT`, `box_captures` decodes
a closure box (over 64 captures is bad, tag fallback is Int),
and `closure_box_of` builds a box from a closure value
(Null captures become `(TAG_INT, 0)`, an unsupported capture
releases the box and errors). `store_value` is the
`Thread.spawn` transport form of the same tag conversion.

The pocket therefore splits three ways. Ported here:
`RtThreadJobSim` over a held `RtDispatchSim` value table and a
held `RtThreadSim` (10t shared-pool queue and TaskBox
substrate, extended not duplicated): slot
alloc/register/complete/drop, spawn plain/closure with
scripted submit failure and scripted machine outcomes
(ok/fatal/throw/panic, output lines), the `await_slot` loop
as decision steps (help-once in a worker, poll-inline script,
wait slice, 30 s deadline as a step outcome), `join`,
`join_value` both paths, `take_output`, `join_error_text`,
`outcome_of`, `store_value`, `closure_box_of`,
`box_captures`, `pool_interp_run`, and `run_closure_task`.
The dispatch contact is the interp-worker boundary in
`machine/mod.rs` (`begin_sched_job`/`end_sched_job` around
`call_inner`): a scripted job body may begin a dispatch job,
signal/drain through the held `RtDispatchSim`, and end it
(the 10y cleanup sweep discards leftovers), pinned directed
because the oracle carries no dispatch tables. Substrate,
stays Rust: OS thread creation and the shared-pool workers,
condvar waits and reactor polling (scripted returns), the
interpreter machine and `run_fn_public` bodies (scripts),
heap sharing and capture drops (sink events), string
allocation addresses (synthetic sequential), and closure
box memory. Modeled versus proven, explicitly: equivalence
is over identical seeded op sequences with identical scripted
outcomes only; real scheduling, wake order, and thread
identity are never exercised, and the modeled await loop is
step-capped at every test.

HEAP_TRACK registration (item 3) does not fall out: nothing
in `threads.rs` registers a heap word, slot outcomes hold
machine values behind tokens, and pool result boxes are the
10t TaskBox substrate. Registration remains deferred named
with the collections substrate, as in 10t/10w/10x/10y. The
`threads.rs` slot registry (`NEXT`/`SLOTS`) is a different
registry from the 10t sync.rs thread slots (`THREAD_NEXT_ID`/
`THREAD_SLOTS`, different statics, different join surface);
the port keeps them separate and says so in code.

## Slice 10z: threads.rs spawn/join job-driver pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtThreadJobSim` in `lib.rnx` (+1,162 lines including a
   kind-6 heap branch in `RtDispatchSim.valDump`, unused by
   the 10y corpus) over a held `RtDispatchSim` (values are
   dispatch value ids; `valDump` is the display) and a held
   `RtThreadSim` (the 10t shared-pool queue and TaskBox
   substrate: spawns submit through `submitSharedJob` with
   the job token written into the queued entry, completions
   land through `taskComplete`). Slot alloc/drop/complete
   transcribed: tokens from 1 never reused, first completion
   wins, spawn-failure drop makes the record uncompletable
   (the job was dropped with its slot Arc), `join` removes
   the registry row before awaiting (a timed-out join
   consumes the handle; the later `join_value` falls back to
   Null plus the dead-thread outcome), `join_value` takes
   its direct slot path with the outcome row recorded even
   when empty, outputs move through the `OUTPUTS` map only
   on the `join` path. `awaitSlot` is the transcribed loop
   as decision steps (worker help-once, poll-inline script
   consumption, wait slices as returned step kinds) with a
   caller-supplied step cap; the 30 s deadline is the modeled
   timeout outcome text, never a sleep. Job bodies are
   explicit spawn parameters (plain or closure, result value
   id, ok/fatal/throw/panic kind, output lines): plain spawn
   maps errors to Null with no error (the panic path still
   records `Thread panicked` with empty output), closure
   spawn maps Fatal and `uncaught <display>`, records the
   capture-drop and worker-err events, and a scripted
   dispatch flag wraps the body in the 10y
   `beginJob`/`machSignal`/`endJob` boundary.
2. Pool bodies over the same value table:
   `outcomeOf`/`storeValueTok` tag matrices with synthetic
   sequential string addresses, `closureBoxOf` (Null capture
   becomes `(TAG_INT, 0)`, heap capture releases the box and
   errors, null box is out of memory), `boxCaptures` over a
   modeled box table (over-64 and bad nested boxes are bad;
   tag fallback decodes as Int), `poolInterpRun` and
   `runClosureTask` with scripted machine outcomes keyed by
   (func, ordinal): range loops, closure range stopping at
   the first error without completing, the no-result early
   return before any run, bad-box completion at `TAG_INT`,
   and the always-release closure guard.
3. HEAP_TRACK registration (item 3) does not fall out:
   nothing here registers a heap word. Deferred named with
   the collections substrate.

Modeled versus proven, explicitly: equivalence is over
identical seeded op sequences with identical scripted job
outcomes, poll scripts, and submit-failure flags only (18
kinds: spawn plain/closure, run-next, help-once, poll-step,
join, join-value, join-err-text, take-output, direct
complete, outcome-of, store-value, closure-box-of,
box-captures, pool once, pool range, pool closure task,
join-with-poll). The dispatch wrap inside job bodies is
pinned directed only (the oracle carries no dispatch
tables; composition of two verified pockets). Real thread
scheduling, wake order, condvar waits, and reactor polling
are substrate and never exercised; a direct complete on a
join-removed slot lands in the model because the Rust job
closure holds the slot Arc, and the oracle driver retains
the same Arcs to prove it.

Equivalence evidence:

- The oracle (`target/10z-out/`, sources kept, binary and
  generated dumps removed) includes the real `threads.rs`
  verbatim with two transforms: the join deadline shortened
  to 50 ms (texts unchanged, so timeout joins terminate in
  the oracle; outcomes are identical because completion
  sources are finite scripts), and `box_captures` reading
  the stub box table instead of raw memory. Machine and
  native stubs are scripted (per-token spawn outcomes
  installed at job execution, the shared (func, ordinal)
  pool outcome pattern, synthetic string/box addresses,
  the shared-pool submit/help/poll queue). Generation ran
  twice byte-identical.
- Corpus: `tests/threadsjob_fixtures/` (12 cases, seeds
  `97000 + i * 104729`, 120 seeded ops each over 18 kinds).
  Every op line pins the result, the job/thread/dispatch
  event streams, and the full pocket dump (slots, outputs,
  outcome rows, job scripts, boxes, shared queue, task
  results). Coverage counted from the fixtures and asserted
  in the oracle test for the load-bearing counts: every
  kind fires 69-94 times; 148 slot completions, 32 duplicate
  completions, 32 closure worker errors, 29 panicked jobs,
  239 pool task completions, 42 worker helps, 53 productive
  polls, 8 modeled timeout joins, and 3 submit-failure
  spawns (the spawn-failure path is pinned directed as
  well). `tests/threadsjob_oracle.rnx` recomputes all 12
  cases; the gated direction (`RNX_10Z_SIM_DUMP_DIR`) diffed
  identical against the fixtures and a fresh generation.
- Directed tests in `tests/threads_job.rnx` (18 tests): the
  two Rust `thread_negative_tests` 1:1, spawn/run/join
  roundtrip with outputs through both join forms, the
  timed-out-join-consumes-handle sequence, plain-spawn
  error-to-Null, closure Fatal/Throw with capture drop,
  panic completion, submit failure consuming a token,
  worker-help and poll completion of queued jobs,
  first-completion-wins against later job completion, the
  outcome/store tag matrices, closure box roundtrip and
  bad shapes, pool once/range and closure-task bad-box and
  no-result paths, the dispatch job wrap, and the wasm
  spawn text. No real threads in the directed tests: the
  deterministic Rust thread scenarios for this surface are
  absence-of-sleep spawn/join roundtrips already proven
  over `@std/sync` in 10t, and the substrate here is
  scripted by construction.
- Regression: bounded `rnx test` in the package passes 422
  tests (401 prior + 18 directed + oracle corpus and gated
  + bench). The always-on oracle suites for the prior
  slices compare the same dumps to their fixtures, so the
  `valDump` kind-6 branch and the appended class change no
  prior output.

Perf: same op sequence on both sides with equal checksums
(20 rounds on a fresh state per round: 300 plain spawns,
run-to-empty, then take-output plus join-value per token;
checksum `3005442018983652480` both sides). Rust oracle
bench mode: 7 ms. rnx bench (`tests/bench_threads_job.rnx`,
JIT): about 59 ms single-test time, roughly 8x the oracle.
The gap is the model's linear slot/job scans and per-op
event strings against the Rust BTreeMap tables, the same
shape as the 10t/10x notes; queue order and first-wins
completion follow the Rust structures where observable.

Deviations and findings:

- The brief expected spawn registration into the 10y SCHED
  tables; the survey found none (see the boundary). The
  dispatch contact is the interp-worker job boundary only.
- A timed-out Rust `join` consumes the handle: the value a
  later job completion delivers is unreachable through
  `join_value` (Null plus the dead-thread outcome). Pinned
  directed and in the corpus; worth knowing before anyone
  retries a timed-out join expecting the value.
- `await_slot` in the oracle needed the shortened deadline
  transform because the real loop sleeps in millisecond
  slices up to 30 s per timeout; the model never sleeps.
- No Rust sources were touched and no minimal hook was
  needed.

Files: `lib.rnx` (+1,162 lines: `RtThreadJobSim`),
`tests/threads_job.rnx` (237), `tests/threadsjob_oracle.rnx`
(365), `tests/bench_threads_job.rnx` (60),
`tests/threadsjob_fixtures/` (12 files), this README
section (boundary plus landed).
Verification: bounded `rnx test` in the package (422
passed), gated 10z dumps identical, `rnx fmt --check`
clean on touched files. No Rust tiers were needed (no
Rust touched).

Deferred, named: real OS thread creation and shared-pool
worker execution, condvar waits and reactor polling inside
`await_slot` (scripted steps), the interpreter machine and
real closure invocation in job bodies (scripted outcomes),
heap sharing and capture drops (sink events), native
closure-box memory (modeled table), `alloc_str` addresses
(synthetic), machine/exec Promise dispatch beyond the 10y
pocket, and HEAP_TRACK registration (nothing in this pocket
registers a heap word).

Recommended 11a: the collections representation substrate
(`BoxSet`/`HEAP_TRACK` registration over real heap words),
since the heap-cycle marking completion and this slice's
registration item both wait on it; or the `native/sync` dep
stack completion if the shared-pool modeled counter needs
its mutex before concurrent callers lean on the sims.

## Slice 10aa boundary (recorded before coding)

Survey of `HEAP_TRACK` and `BoxSet` in hosted
`compiler/runtime/src/native/collections.rs` (plus `mark_tracked`
in `native/common.rs`) at HEAD 4aad206c. Two registries, different
jobs. `Any` scalar boxes live in `ANY_BOXES`: 64 `RwLock<BoxSet>`
shards chosen by `box_hash(addr) & 63`. A `BoxSet` is open
addressing over a power-of-two table starting at 16 slots, empty
0, tombstone `usize::MAX`; linear probing; `insert` grows
(doubling, reinsertion in old slot order) before `insert_raw`
whenever `(len + tomb) * 4 >= cap * 3`, which keeps at least one
empty slot alive because tombstones count toward the load;
`insert_raw` takes the first tombstone or empty slot and stops
on a duplicate; `contains`/`remove` stop only on empty or a
match (0 and the tombstone value are never members). Membership
in this set is the whole soundness argument for the `Any` path:
`any_box_addr` only dereferences addresses the set contains, so
arbitrary scalars are never dereferenced (the comment at the
mask constants says exactly this).

Heap-tracked native objects live in `HEAP_TRACK`: 64
`RwLock<HashMap<usize, TrackInfo, SplitMixBuild>>` shards, same
`box_hash` shard choice (the splitmix64 finalizer over
`addr >> 4` with the fixed golden seed, so shard choice is
deterministic; hash iteration order surfaces nowhere because
the cycle pass sorts its nodes by address). `TrackInfo` is
`(kind, aux1, aux2)` with kinds array 1, str 2, obj 3, enum 4,
closure box 5. Registration (`rnx_heap_track`) is two writes:
`mark_tracked` unconditionally stamps the allocation header
word at `ptr - 8` (tracked bit 63, kind in bits 56..59 masked
to four bits, size in the low 48 bits, align exponent at
48..55) and the aux words at `ptr - 24` and `ptr - 16`; then,
only when the registry is enabled, it inserts into the shard
map. `heap_tracked(any)` is therefore header first: after the
inline, below-`MIN_HEAP_ADDR` (0x1000), low-three-bits, and
(top-bits and, on 64-bit hosted targets, below-2^40) guards, it
reads the header word at `any - 8` - for any aligned scalar in
the accepted range, real Rust dereferences whatever is there -
and returns the header info when the tracked bit is set, the
kind is 1..=5, the align exponent is 3..=10, and the size is at
least 16; otherwise it falls through to the registry map, which
stores the full unmasked kind. Registry enablement: a test
override atomic wins once set; otherwise a lazily computed
default that is on off-64-bit unconditionally and on 64-bit
only when `RNX_HEAP_TRACK` is `1` or case-insensitive `true`.
On the 64-bit host the registry is off by default and the
header word carries the decision; the map exists for the
targets where headers cannot be trusted. `heap_untrack`
removes the registry row only when enabled (a stale row
survives a later disable), asks whether the header or the
removed row was an array (the pretty-printing untrack side
effect), and clears the tracked bit and kind bits (aux words
stay). `rnx_free` untracks only header-tracked blocks. The
freestanding copy is a different shape: one `SpinMutex<BTreeMap>`
keyed by address, no header path and no enable gate in
`heap_tracked`, registration always inserts, iteration is
address order.

Registration sites. In the Rust runtime itself:
`tape_to_any` and `tape_upgrade` register json arrays
(`HEAP_ARRAY`, aux1 8, aux2 the element or proxy dtor) and the
json proxy array. In compiled products, both backends call
`rnx_heap_track` at allocation: cranelift `lower_obj_new`
(`HEAP_OBJ`, class dtor, instance size), enum creation
(`HEAP_ENUM`, enum dtor, enum size), closure creation
(`HEAP_BOX`, 0, 0), array creation and array literals
(`HEAP_ARRAY`, element size, element dtor), with the same
sites in LLVM; `ObjNewArena` does not heap-track (it uses
`rnx_arena_alloc` plus the generation-scoped `rnx_arena_track`
in `common.rs`, a separate registry). String creation never
registers in these paths; `HEAP_STR` appears in tests and in
the freestanding mirror. The interpreter tables from 10d
(`value.rs` `Arena`/`ArrayTable` behind `Shared<T>`) never call
`rnx_heap_track`: there is no registration to wire into
`RtArena` or `RtArrayTable`, and inventing one there would
change behavior. The 10l `RtNativeArray` creation path
(`rnx_array_new`) likewise does not register; registration
over native arrays happens at the codegen and json sites
above. Consumers that consult the registry: `rnx_any_retain` /
`rnx_any_release` (the tracked arms, both membership gated:
release requires a tracked/relevant hit before it decrements,
untracks, and destroys by kind), `gval_*`/`gkey_*`
retain/release (box-or-tracked gated), `rnx_json_unwrap` (the
proxy-array test), and the 10q release-box path (box membership
in `ANY_BOXES` gates the decrement and removal).

Trial walks. `heap_cycle_suspects_dry_run_with_roots` iterates
only the registry shards (every shard locked in index order,
nodes collected then sorted by address, immortal-refcount and
below-minimum nodes filtered), builds edges per kind (array
elements only when aux1 is 8, object words from offset 16 to
aux2, enum payload words from offset 24, closure captures as
tag/word pairs skipping the GenRef tag and admitting only the
obj/array/closure/str/ptr tags), decrements a trial count per
edge with saturation, marks live nodes reachable from the
supplied roots, and reports nodes whose trial count reached
zero while the real count is positive and that are not live.
`trial_edge_target` resolves a word in order: zero and inline
words are not edges; a word that is itself a registered node
is; a word whose GenRef borrow resolves (`genref_get_borrowed`
non-null) is not (the weak edge does not save a suspect); a
boxed word whose box payload is a registered node is. The
10t/10u models already carry this shape over the ad-hoc heap
lists in `RtNativeJsonContext` (registration as list append,
no shards, no header cells, no aux validation, kinds recorded
but edges scanned uniformly); those corpora stay untouched
and the models are not reworked here.

Modeling boundary for this slice, stated plainly. Real Rust
tracks real addresses: the header word lives at `ptr - 8` in
real allocation memory, and `heap_tracked` dereferences it for
any in-range aligned scalar. The port cannot and does not
reproduce that dereference. Instead, modeled allocations get
explicit header cells (size, align exponent, kind bits,
tracked flag, aux pair) keyed by synthetic address, assigned
deterministically in allocation order from 2^40 upward in
4096 steps (which also passes the hosted below-2^40 guard the
way real heap addresses do). A header hit is possible only at
an address with a modeled header cell; an in-range scalar with
no cell is a registry candidate only, where real Rust would
read unrelated memory. Equivalence is therefore at the
decision and dump level (10d/10p precedent): identical seeded
op sequences over identical synthetic addresses must give
identical membership answers, registry contents, box-table
layouts, and suspect sets. The header-versus-registry
precedence, the four-bit header kind mask against the full
registry kind, the enable gate and its override, the stale-row
survival across a disable, and the `BoxSet` probing/growth
mechanics all port as decision logic. Deferred, named: the
real pointer registry and header memory (Rust substrate), the
GenRef slot table proper (only the borrowed-or-not decision
the trial walk consumes is modeled, as an explicit borrowed
word set), `heap_destroy` freeing and dtor execution (modeled
as destroy log events), `pretty_untrack` (sink event),
concurrent shard locking (shard choice is modeled; contention
is not observable in dumps), the freestanding cycle pass
beyond parity of its registry shape, and machine/exec
integration.

Plan, top-down: (1) `RtBoxSet` transcribed branch for branch
and `RtAnyBoxRegistry` over 64 shards; `RtHeapTrack` with
header cells, sharded registry, enable/override state, and
`track`/`untrack`/`heapTracked`/`markTracked`/`clearTracked`
decisions for both hosted and freestanding shapes. (2)
`RtHeapModel`, the modeled allocation pocket: creation helpers
mirroring the codegen/json registration sites (obj, enum,
array, str, closure box, any-box), refcount retain/release
decisions, `anyRetainWord`/`anyReleaseWord` membership-gated
arms over both registries, a sync helper that registers a
snapshot of a 10l `RtNativeArray` the way the json array sites
register theirs, and the cycle-suspect pass over the
registered set with the trial-edge rules above. `RtArena` and
`RtArrayTable` are intentionally not extended (no Rust
registration exists there; see the survey). (3) Equivalence:
a Rust oracle under `target/10aa-out/` extracting `BoxSet`,
the shard maps, and the suspect pass verbatim with the header
and modeled-memory dereferences replaced by the explicit cell
table (each transform named in the oracle), seeded
register/unregister/query/suspect corpora interleaved with
creation, retain/release, and box operations, byte-identical
dumps with coverage counts asserted, the deterministic Rust
tests (`insert_remove_cycles_keep_an_empty_slot`,
`heap_track_parallel_balance` reduced to its sequential
decision sequence, the cycle-suspect scenarios) ported 1:1
where deterministic, and a throughput comparison.

## Slice 10aa: HEAP_TRACK registration and BoxSet substrate (landed)

Landed disposition, top-down from the boundary above:

1. `RtBoxSet` in `lib.rnx` transcribed branch for branch (16
   slots, empty 0, tombstone `usize::MAX` as the signed word
   -1, probing bounded at one full table cycle where Rust
   loops only on a full table the growth rule already
   prevents), `splitmix64`-identical `rtHeapBoxHash` (logical
   shifts, wrapping multiplies), and `RtAnyBoxRegistry` over
   the 64 hash shards. `RtHeapTrack` carries explicit header
   cells (size, align exponent, four-bit kind bits, tracked
   flag, aux pair), the 64-shard registry, enable/override
   state with the exact env default (`registryDefault`:
   non-64-bit on, else `RNX_HEAP_TRACK` is `1` or
   case-insensitive `true`), and `track`/`untrack`/
   `heapTracked`/`markTracked`/`clearTracked` decisions for
   both shapes: hosted header-first with registry fallback
   (kind 1..=5, align exponent 3..=10, size at least 16, the
   below-minimum, masked, 2^48, and below-2^40 guards), the
   registry storing the full unmasked kind, stale rows
   surviving a disable because `untrack` removes only when
   enabled, and the freestanding shape (always-registering
   map, no header path, no range guards). The array untrack
   side effect is the `prettyUntrack:` sink event.
2. `RtHeapModel`, the modeled allocation pocket, wires
   registration at the sites Rust wires it: object, enum,
   array, string, and closure-box creation helpers mirroring
   the codegen and json registration calls (kinds, aux pairs,
   and size formulas from those sites), modeled refcounts
   with the `release_count` ladder (immortal stays, zero is
   the modeled panic text, never a negative wrap),
   membership-gated `anyRetainWord`/`anyReleaseWord`/
   `anyBoxNative`/`releaseBoxWord` arms over both registries
   (the 10q release-box semantics: box membership gates the
   decrement, removal, and str-payload release), and
   `syncNativeArray`, which registers a snapshot of a 10l
   `RtNativeArray` element words the way the json array sites
   register theirs. `RtArena` and `RtArrayTable` are not
   extended, per the survey: Rust registers nothing there,
   and the directed `arenaStaysUnregistered` test pins that
   the 10d forms behave exactly as before. Destroys are log
   events (`destroyArr:` and friends) naming the kind and aux
   pair `heap_destroy` would dispatch on; dtor execution and
   freeing stay substrate.
3. Heap-cycle completion over the registered set:
   `RtHeapModel.cycleSuspects` transcribes
   `heap_cycle_suspects_dry_run_with_roots` over registry
   nodes only (sorted by address, immortal filtered, trial
   decrements saturating at zero, per-kind edge sources:
   array elements only at aux1 8, object words bounded by
   aux2 from offset 16, enum payloads from offset 24,
   closure captures as tag/word pairs skipping the GenRef
   tag and admitting obj/array/closure/str/ptr tags), with
   `RtHeapRoots.heapCycleSuspectsTracked` and
   `trialEdgeTargetTracked` as the entry points.
   `trialEdgeTarget` keeps the Rust order (node, then the
   GenRef-borrowed exclusion, then the box-payload arm); the
   borrowed decision is an explicit modeled word set and the
   GenRef slot table proper remains deferred named. The 10t/
   10u `RtNativeJsonContext` heap lists and their corpora are
   untouched.

Modeled versus proven, explicitly: equivalence is over
identical seeded op sequences driving identical synthetic
addresses (base 2^40, 4096 steps, allocation order) on both
sides. A header hit exists only at a modeled header cell; an
in-range scalar with no cell reads as untracked-registry
only, where real Rust dereferences `any - 8`. Real pointer
registration, header memory, shard contention, dtor calls,
and the pretty-printing untrack body stay Rust. One oracle
bug found and fixed during bring-up is worth recording:
trial counts in Rust are `u32`, so saturation is at zero; an
`i64` transcription decremented below zero and hid suspects
with multiple incoming edges. The port's `if trial > 0`
decrement is the u32 semantics.

Equivalence evidence:

- The oracle (`target/10aa-out/`, sources kept, binary and
  generated dumps removed) extracts `BoxSet`, `box_hash`,
  the splitmix hasher and shard maps, the inline encoders,
  and the suspect pass verbatim from `collections.rs`, with
  the named modeled-memory transforms at the header load,
  `mark_tracked`/`clear_tracked`, refcount reads, cell word
  reads, box payloads, and the GenRef borrowed check.
  Generation ran twice byte-identical.
- Corpus: `tests/heaptrack_fixtures/` (12 cases, seeds
  `108000 + i * 104729`, 120 seeded ops each over 16 kinds:
  five creation kinds mirroring the registration sites,
  raw track, untrack, header-only mark, query, set-word,
  any-retain, any-release, any-box, GenRef-borrowed add,
  cycle suspects, registry toggle; every other case enables
  the registry by default). Every op line pins the result
  and the full dump (registry rows with shard indices,
  header cells, box tables with slot layout, modeled cells
  with counts and words, any-box cells, borrowed set, panic
  text, both event streams). Coverage counted from the
  fixtures and asserted in the oracle test: every kind
  fires 71-112 times; 33 tracked queries hit and 41 miss;
  27 pretty-untracks, 33 tracked destroys (10 array, 10 str,
  4 obj, 4 enum, 5 box), 47 retains, 3 box frees, 7 string
  box retains, 31 nonempty suspect ops with 86 suspect
  incidences, and
  58 enable / 50 disable toggles. `tests/heaptrack_oracle.rnx`
  recomputes all 12 cases; the gated direction
  (`RNX_10AA_SIM_DUMP_DIR`) diffed identical against the
  committed fixtures and a fresh oracle generation.
- Directed tests in `tests/heaptrack.rnx` (18 tests): the
  Rust `insert_remove_cycles_keep_an_empty_slot` 1:1, the
  `heap_track_parallel_balance` body reduced to its
  sequential register/query/untrack decision sequence (the
  parallel churn itself is substrate), header-versus-
  registry precedence including the four-bit kind mask
  (kind 17 reads back as header kind 1, and only an invalid
  header falls through to the unmasked registry kind),
  guard rejections, enable/override/stale-row semantics,
  the freestanding shape, and the cycle-suspect scenarios
  (`two_object_cycle`, `acyclic_chain`, `self_cycle`,
  GenRef weak edge, boxed string payload, array and closure
  edges, enum payload edge, rooted exclusion, 64-ring)
  rebuilt over modeled cells with the Rust retain/release
  counts. The Rust 512-object ring runs at 64 modeled
  objects; the shape is identical.
- Regression: bounded `rnx test` in the package passes 443
  tests (422 prior + 18 directed + oracle corpus and gated
  + bench). Gated 10t (`RNX_10T_SIM_DUMP_DIR`) and 10u
  (`RNX_10U_SIM_DUMP_DIR`) dumps diffed identical against
  their committed fixtures; the always-on 10b/10d oracle
  suites pass unchanged in the full run.

Perf: same op sequence on both sides with equal checksums
(5 rounds on one continuing model: 1000 obj+array pairs per
round with link, retain, release, per-round cycle suspects,
then releasing every kept word; checksum
`10995321057280000` both sides). Rust oracle bench mode:
156-171 ms. rnx bench (`tests/bench_heaptrack.rnx`, JIT):
about 5.4 s single-test time, roughly 33x the oracle. The
gap is the model's linear cell/registry scans and per-op
dump-free event strings against in-place Rust tables; the
registration decisions and trial walk are identical work,
and suspect order follows the Rust sorted-node order.

Deviations and findings:

- Kinds above 15 mask to four bits in the header word, so a
  `track` with kind 17 is indistinguishable from kind 1 on
  the header path; the full kind only surfaces when the
  header fails validation. Transcribed, not special-cased.
- `heap_tracked` on hosted 64-bit reads the header word at
  `any - 8` for every aligned in-range scalar before ever
  consulting the registry; the modeled form only answers
  from modeled header cells. Any Rust caller relying on
  header words written by non-registration paths is outside
  the modeled boundary and stated as such above.
- `RtArena`/`RtArrayTable` registration does not exist in
  Rust and was not invented here, reversing the brief's
  example list on survey evidence (see the boundary).
- No Rust sources were touched and no minimal hook was
  needed.

Files: `lib.rnx` (+1,285 lines: `RtTrackInfo`, `RtBoxSet`,
`RtAnyBoxRegistry`, `RtHeapTrack`, `RtHeapModel`, two
`RtHeapRoots` delegators), `tests/heaptrack.rnx` (390),
`tests/heaptrack_oracle.rnx` (358), `tests/bench_heaptrack.rnx`
(45), `tests/heaptrack_fixtures/` (12 files), this README
section (boundary plus landed).
Verification: bounded `rnx test` in the package (443
passed), gated 10aa/10t/10u dumps identical, `rnx fmt
--check` clean on touched files. No Rust tiers were needed
(no Rust touched).

Deferred, named: the real pointer registry and header
memory, `heap_destroy` execution (modeled as log events),
the GenRef slot table proper beyond the borrowed decision,
shard locking and parallel balance under real threads,
`pretty_untrack` body, immortal-refcount nodes in the
corpus (the filter is transcribed and exercised by the
existing 10u model shape, reachable here only through
retains past 2^32), and machine/exec integration of the
tracked release cascade.

Recommended 10ab: the `Any` box/unbox decode surface over
`RtAnyBoxRegistry` (`rnx_any_box`/`unbox`/`unbox_heap`/
`tag` decision tables and the gval/gkey retain-release
gates over both registries), since the box membership this
slice lands is the gate those entries consult; or the
`native/collections` closure capture descriptor pocket
(`CLOSURE_DESCS`) if the capture-release cascade is the
nearer consumer.

## Slice 10ab boundary (recorded before coding)

Survey of the `Any` decode and generic-map gate decisions in
hosted `compiler/runtime/src/native/collections.rs` at HEAD
98176300, against what 10aa already landed (`RtHeapTrack`,
`RtAnyBoxRegistry`, `RtHeapModel` in `lib.rnx`):

- Constants (transcribed, never rounded): box mask `0b111`
  with markers int 1, bool 2, float 3, str 4, uint 5,
  box size 16; inline subtypes at bits 63..61 (int
  `0b111`, bool `0b110`, uint `0b101`), check `0b101` at
  bits 60..58, payload mask `(1 << 55) - 1`, int range
  `[-2^54, 2^54 - 1]`, uint max `2^55 - 1`; `MIN_HEAP_ADDR`
  is `0x1000`; tags int 0, bool 1, float 2, str 3, ptr 4,
  uint 10 (in `native/common.rs`); gkey kinds int 1,
  float 2, bool 3, str 4, obj 5. The rnx inline helpers
  (`rtJsonInlineTag`/`rtJsonInlinePayload`/
  `rtJsonInlineEncode`, landed with the 10p json writer)
  already state these; 10ab reuses them and maps their
  result codes to the Rust tag values (uint inline code 2
  maps to tag 10, the one place the code spaces differ).
- `any_inline_tag`: check bits must be `0b101`, then the
  (subtype, low marker) pair must match exactly. Payload:
  int sign-extends from bit 54 of the 55-bit field, bool
  is bit 3, anything else is the raw 55-bit field.
- `any_box_addr`: below `MIN_HEAP_ADDR` (unsigned) or
  low bits zero means none; an inline word returns the
  thread-local scratch image address with the payload
  word at image+8 (modeled here as the `-2` sentinel
  `RtHeapModel.boxAddrOf` already returns, with the
  payload taken from `any_inline_payload`; no Rust caller
  frees or retains through that address, and every
  retain/release entry checks the inline arm first, so
  the sentinel is unobservable except as presence);
  otherwise the address is the word with low bits cleared
  and membership in `ANY_BOXES` decides. Already landed
  as `RtHeapModel.boxAddrOf` over the modeled registry.
- `rnx_any_box`: inline passthrough when the payload's
  inline subtype equals the requested tag; heap-box
  passthrough (retain and return) when the payload is a
  registered box; marker zero returns the payload raw;
  inline encode when in range; otherwise allocate a
  16-byte box `[count=1][payload]`, retaining a non-null
  8-aligned string payload first, register the address,
  and return `addr | marker`. Already landed as
  `RtHeapModel.anyBoxNative` in 10aa (allocation failure
  keeps the Rust raw-payload fallback there; the modeled
  allocator never fails, named). The 10p
  `RtNativeJsonContext.anyBox` runs over its own parallel
  lists and stays untouched.
- `rnx_any_unbox`: inline payload, else box payload word,
  else the word itself.
- `rnx_any_unbox_heap`: inline words return themselves;
  a registered str-marker box returns its payload word,
  anything else returns the word; then a non-null
  8-aligned result takes `retain_count`. Modeled as a
  modeled-cell retain (no cell, no effect, matching the
  10aa boundary for dereferences).
- `rnx_any_tag`: inline tag, else registered-box marker
  dispatch (1 int, 2 bool, 3 float, 5 uint, anything else
  str, so markers 6 and 7 read as str), else ptr. The
  separate `any_box_tag` helper returns none for markers
  6 and 7; both are ported, the divergence is the point.
- `gkey_of` / `gval_of` (the 10d `RtGMapState` list logic
  takes pre-classified `RtGMapKey`s from `RtValue`s; the
  word-level classification here is the remaining Rust
  decision): inline int/bool classify by payload, other
  inline words are obj by value with the whole word as
  bits; words with low bits zero are obj by value (the
  box set is not consulted, which is also the fast path
  for scalar keys forwarded straight to the native map);
  a registered box classifies by marker: int payload,
  bool payload masked to one bit, float payload through
  NaN canonicalization, anything else str with bits the
  FNV-1a hash (`0xCBF29CE484222325`, prime
  `0x100000001B3`, over the modeled string bytes at the
  payload word) and the text carried. `gval_of` carries
  the whole word as bits in every arm and classifies
  1/2/3/4(str)/5 by the same dispatch, with inline uint
  reading obj.
- Gates: `gval_is_box` (nonzero, not inline, registered
  box); `gval_retain`/`gval_release` and
  `gkey_retain`/`gkey_release` all run the same ladder:
  inline returns, below `MIN_HEAP_ADDR` (unsigned)
  returns, then a registered box retains/releases via
  `rnx_any_*` and returns, then a nonzero heap-tracked
  word (`heap_tracked` from 10aa: header cell first,
  registry fallback, the `>>48` and below-2^40 guards)
  retains/releases. Gval gates read only `bits`; the
  `kind` field never participates. These wire into the
  10aa `anyRetainWord`/`anyReleaseWord` arms; no new
  retain logic is added.
- Out: real heap words and box allocation (Rust substrate,
  modeled ids and cells per 10aa), the GenRef slot table
  proper (the borrowed decision stays the 10aa modeled
  set; nothing in the decode/gate surface consults it),
  machine/exec `Any` integration, the pretty and json
  native readers that also dispatch on these words (they
  consume the decode decisions but are separate slices),
  and the freestanding copies beyond parity (the hosted
  decisions above are the port target; the freestanding
  `heap_tracked` shape already landed in 10aa).

Port shape: one new facade, `RtAnyDecode`, wrapping a
`RtHeapModel` (composition, so `RtHeapModel.dumpText` and
the 10aa fixtures stay byte-identical) plus a modeled
string pool keyed by modeled string addresses (the
`allocStr` cells from 10aa, given byte contents for the
gkey str arm). Decode methods delegate box creation,
membership, tracking, and retain/release to the model;
the new logic is only the inline/tag/mask dispatch, the
unbox arms, the gkey/gval classification, the float
canonicalization, the FNV-1a, and the four gate ladders.
Equivalence: a Rust oracle under `target/10ab-out/`
extending the 10aa extraction with the verbatim decode
and gate functions over modeled cells, seeded corpora
spanning every mask and range boundary, coverage counts
asserted in the oracle test, and a decode/gate
throughput bench on both sides.

## Slice 10ab: Any decode decisions and gval/gkey gates (landed)

Landed disposition, top-down from the boundary above:

1. `RtAnyDecode` in `lib.rnx` (+431 lines) wraps a
   `RtHeapModel` by composition and adds only the decode
   and gate decisions: `inlineTagOf`/`inlinePayloadOf`
   over the existing `rtJsonInline*` helpers (mapping the
   uint inline code to tag 10), `anyUnbox`,
   `anyUnboxHeap` (with the modeled `retainCountWord`),
   `anyTag` (marker 6/7 fall to str) and `anyBoxTag`
   (marker 6/7 are none), `boxPayloadOfWord` (inline
   payload, box payload, else 0), `anyBox` delegating to
   the 10aa `anyBoxNative`, and `dumpText` appending a
   `STRPOOL` section so `RtHeapModel.dumpText` and the
   10aa fixtures are byte-identical. The inline scratch
   image address (`any_box_addr` on an inline word)
   stays the 10aa `-2` sentinel: presence and payload are
   observable, the image address itself is never freed or
   retained through by any Rust caller.
2. `gkeyOf`/`gvalOf` classify words branch for branch
   over the modeled registries, returning `RtGKeyWord`
   (kind, bits, modeled text bytes, hasText) and
   `RtGValWord` (kind, bits = the whole word in every
   arm). The str arm reads modeled string bytes at the
   box payload (pool miss reads empty, the modeled
   boundary for a payload that is not a modeled string)
   and hashes them with `rtAnyFnv1a`, the verbatim
   `fnv1a_bytes`. Float payloads pass
   `gkeyCanonFloat` (any NaN pattern canonicalizes to
   `f64::NAN` bits). Two Rust traps are pinned by
   directed tests: a heap-boxed uint (marker 5) reads
   str in both `gkey_of` and `gval_of` dispatch clauses
   even though `rnx_any_tag` returns TAG_UINT for it,
   and markers 6/7 read str in `rnx_any_tag` but none in
   `any_box_tag`.
3. The four gate ladders (`gkeyRetainWord`,
   `gkeyReleaseWord`, `gvalRetainWord`,
   `gvalReleaseWord`, plus the `RtGValWord` forms and
   `gvalIsBoxWord`) transcribe the Rust order exactly
   (inline, below-minimum unsigned, registered box,
   then nonzero heap-tracked) and delegate every
   retain/release to the 10aa `anyRetainWord`/
   `anyReleaseWord` arms. No new retain logic exists in
   this slice. The GenRef slot table proper did not
   fall out: no decode or gate decision consults it (the
   trial walk in 10aa already models borrowed-or-not),
   so it stays deferred named as recorded.

Equivalence evidence:

- The oracle (`target/10ab-out/oracle.rs`, sources kept,
  binary and generated dumps removed) extends the 10aa
  extraction with verbatim `any_inline_payload`,
  `fnv1a_bytes`, `gkey_canon_float`, and the
  `rnx_any_unbox`/`unbox_heap`/`tag`/`any_box_tag`/
  `gkey_of`/`gval_of`/gate decision text over the same
  modeled cells; the named transforms are the modeled
  string pool for `native_str` and the modeled-cell
  `retain_count`. Generation ran twice byte-identical.
- Corpus: `tests/anydecode_fixtures/` (12 cases, seeds
  `112000 + i * 104729`, 120 seeded ops each over 18
  kinds: object/str-bytes/array creation, track,
  untrack, header-only mark, any-box, unbox,
  unbox-heap, tag, box-tag, gkey, gval, the four gates,
  and box-address decode). The scalar pool spans the
  boundary words: 0, 4095/4096/4097, 2^40-4096, 2^40,
  2^40+1, 2^48-8/2^48/2^48+8, -1, i64 min/max, the
  inline int/bool/uint bounds, four near-inline
  mutations (check bit, marker, zero marker, subtype),
  NaN bit patterns, and the int/uint range edges
  (2^54, 2^55). Coverage counted from the fixtures and
  asserted in the oracle test: every kind fires 67-102
  times; gkey classifications read int 4, float 6, bool
  1, str 4, obj 56; gval reads int 3, float 1, bool 2,
  str 6, obj 62 with 10 box detections; 46 any-tag ptr
  fallbacks, 57 box-tag nones, 13 inline-image
  presences, 7 string box retains, 11 box frees.
  `tests/any_decode_oracle.rnx` recomputes all 12 cases
  byte for byte; the gated direction
  (`RNX_10AB_SIM_DUMP_DIR`) diffed identical against the
  committed fixtures and a fresh oracle generation.
- Directed tests in `tests/any_decode.rnx` (20 tests):
  the deterministic Rust `any_box_tests` surface
  (`scalar_roundtrip`, `inline_int_bounds_and_box_fallback`,
  `inline_bool_and_uint`,
  `float_stays_boxed_and_preserves_bits`,
  `string_stays_boxed`,
  `inline_scalars_do_not_allocate_in_a_loop`,
  `rebox_of_inline_word_is_idempotent`,
  `passthrough_is_identity`,
  `heap_unbox_retains_string_payload`,
  `heap_unbox_retains_raw_string`) ported 1:1 over
  modeled cells, plus pins for the gkey/gval kind
  matrix, NaN canonicalization (signaling and negative
  NaN, negative zero untouched), the boxed-uint str
  trap, markers 6/7, near-inline mutations decoding as
  ptr, the full gate ladder (inline, below-minimum,
  untracked masked, tracked, box, stale box), and the
  tracked range guards at 2^40 and 2^48. The
  json/pretty decode assertions in the Rust suite stay
  with the 10p writer suite that already covers them.
- Regression: bounded `rnx test --project runtime`
  passes 466 tests (443 prior + 20 directed + oracle
  corpus and gated + bench). Gated 10aa
  (`RNX_10AA_SIM_DUMP_DIR`), 10t and 10u dumps diffed
  identical against their committed fixtures.

Perf: same op sequence on both sides with equal
checksums (100,000 rounds over a fixed 27-word list:
inline bounds, heap boxes including a signaling-NaN
float box and an out-of-range uint box, a tracked
object, and danger-zone scalars; per word: unbox, tag,
box-tag, gkey, gval, unbox-heap, and both gate pairs;
checksum `7237791870170390624` both sides). Rust oracle
bench mode: 307-331 ms. rnx bench
(`tests/bench_any_decode.rnx`, JIT): about 6.8-8.6 s
single-test time, roughly 22x the oracle. The gap is
the model's linear registry/cell scans and per-op
allocations against in-place Rust tables; the decode
and gate decisions are identical work.

Deviations and findings:

- A heap-boxed uint reads as str in `gkey_of` and
  `gval_of` (their dispatch clauses list only markers
  1/2/3 before the str arm) while `rnx_any_tag` returns
  TAG_UINT. Transcribed and pinned; worth a Rust-side
  look only if a caller ever keys boxed uints.
- `gkey_of` on a str box whose payload is not a modeled
  string reads empty text here; real Rust dereferences
  the payload as a string pointer. Same modeled-memory
  boundary as 10aa's header cells, stated in the
  boundary section.
- `rnx_any_box` allocation failure (raw payload
  fallback) is not modeled: the modeled allocator never
  fails, per the 10aa precedent.
- No Rust sources were touched and no minimal hook was
  needed.

Files: `lib.rnx` (+431 lines: `RtGKeyWord`,
`RtGValWord`, `RtAnyDecode`, `rtAnyFnv1a`, gate/kind
constants), `tests/any_decode.rnx` (484),
`tests/any_decode_oracle.rnx` (363),
`tests/bench_any_decode.rnx` (54),
`tests/anydecode_fixtures/` (12 files), this README
section (boundary plus landed).
Verification: bounded `rnx test --project runtime`
(466 passed), gated 10aa/10t/10u/10ab dumps identical,
`rnx fmt --check` clean on touched files. No Rust
tiers were needed (no Rust touched).

Deferred, named: the real heap-word substrate (real
box allocation and string pointers), the GenRef slot
table proper, machine/exec `Any` integration, and the
pretty/json native readers over these decode decisions
(the 10p writer covers the json reader over its own
lists; the pretty reader over `RtHeapModel` remains).

Recommended 10ac: the `any_box_addr` inline scratch
image consumers outside collections (`pretty` plain
decoding over `RtAnyDecode`), or the closure capture
descriptor pocket (`CLOSURE_DESCS`) whose capture
release cascade consumes the same decode surface.

## Slice 10ac boundary (recorded before coding)

Survey of the two Rust pretty surfaces at HEAD 4fe15542. There are
two, and they are twins with different inputs; the 10d deferral
named the first, this slice ports both plain paths.

- `value.rs` `Value::pretty` over a `PrettyCtx` (module, arena,
  array table, generic map table, color): the interpreter side.
  Scalars paint through the same dec helpers and `fmt_float_into`
  as the native side. `PRETTY_MAX_DEPTH` is 3 in both files.
  Depth cuts composite entry (`...`), the cycle check runs after
  the depth check, and the cycle stack pops on every exit, so a
  shared subtree off the current path reprints in full (no
  memoization). Cycle identities: array id, obj slot+epoch, and
  for struct/enum a digest of the value itself (`PrettyId::Struct`
  / `PrettyId::Enum` carry `value_digest(self, 0)`), so two equal
  structs nested inside themselves read as a cycle even when
  they are distinct allocations; that false-positive shape is
  transcribed, not fixed. Strings print raw (no quotes, no
  escaping; `str_tok` only paints). The descriptor-dependent
  arms are: obj/struct class name and field names from the
  module, enum variant name from the module (falling back to the
  name carried in the enum value), namespace exports, and the
  Map/Set special cases keyed by short class name with the
  `handle`/`inner` field positions from the class descriptor.
  Every other arm (scalars, range, error message, module text,
  pointer/stack tokens, vec4, closure `<fn>`, genref delegation
  at the same depth, unknown array id `<unknown>`, dead obj/fields
  `null`) is descriptor-free.
- `native/pretty.rs` `Walker` over raw heap words: the native
  side. Entry `fmt_any`: word 0 is `null`; a registered Any box
  (or the inline scratch image) decodes by marker (int/uint/bool/
  float bits, else string payload or `null` for a zero payload);
  a heap-tracked kind dispatches str (lossy UTF-8, raw)/array/
  obj/enum/`<fn>`; then the noted array-kind word, then the enum
  instance word (bit 63), then class index 0 reads as a string,
  a noted class renders as an object, anything else is
  `<unknown>`. Element rendering by noted kind (`KIND_*` 1/2/3/4/
  5/6/7/8/10, anything else falls back to `fmt_any`), a zero word
  under str/array/obj/enum kinds is `null`, scalars ignore depth,
  and composites cut at depth 3 then cycle by pointer identity.
  Descriptor-dependent arms: class fields (`CLASS_FIELDS`, parsed
  `name:kinds` pairs, first note wins), enum schema
  (`ENUM_SCHEMA`, `Name:kind,kind` per variant), namespaces
  (`NAMESPACES`, `alias|name:kind,...` with the `\\p \\s \\c \\m \\e \\\\`
  unescape set), type names for obj rendering and the Map/Set
  short-name specials, and the generic-map snapshot behind a
  `handle` field. The noted array-kind word (magic `0x4B4E` at
  bits 48+, kind byte, aux) is a memory word in Rust; here it is
  an explicit per-address note, the same modeled-cell boundary
  as 10aa/10ab.

Port shape, top-down:

1. `RtPrettyPlain` in `lib.rnx` over `RtAnyDecode` (composition,
   so the 10aa/10ab fixtures stay byte-identical): dec helpers,
   `shortName`, `parsePairs`, `fieldKindOf`, kind-word pack/
   unpack, the three note registries (first note wins, exactly
   as the Rust maps), explicit type-name and modeled generic-map
   snapshot tables, and the Walker transcription with color off
   (`prettyAnyPlain`, `prettyScalarTagged`). String bytes come
   from the modeled pool and pass the 10d lossy conversion
   before printing, matching `from_utf8_lossy(str_bytes(..))`.
   Object/array/enum cell words come from `RtHeapModel` cells.
   The modeled gmap snapshot replaces `gmap_state(live).snapshot()`
   plus its retain/release side effects (named: releases are
   substrate accounting, not text decisions).
2. `RtValuePretty` in `lib.rnx` over an explicit context
   (`RtArena`, `RtArrayTable`, `RtGenericMapTable` plus name
   tables in the `RtValues.typeTag` precedent): class full names
   and field names per class, enum variant names per enum,
   namespace rows keyed by class full name. Missing descriptors
   follow the Rust fallbacks (`Unknown`, `?`, the enum value's
   carried name). Floats reuse the 10d display machinery
   (`rtDisplayFloat`); the hosted `fmt_float_into` and the Rust
   `Display` float arm are the same rule (integral finite values
   take one decimal), and freestanding `fmt_float_into` is the
   plain Rust spelling, named as a divergence if the corpus
   ever targets the freestanding build. Struct/enum cycle
   identity uses the landed `RtValues.digest`.
3. Closure capture descriptors do not fall out of either walker
   (both print `<fn>` without reading captures); deferred to
   their own slice as before.

Out: color rendering and its env/tty profile substrate
(`pretty_any_colored`, `rnx_io_pretty`; the plain walker is the
landed surface and the Rust color tests for dec/short-name are
ported without the paint arms), machine/exec dispatch wiring,
the `pretty_untrack` write (Rust substrate; the modeled
untrack event already exists in 10aa), and any Rust edit.

Equivalence: a Rust oracle under `target/10ac-out/` includes
the real `native/pretty.rs` walker decisions and the real
`value.rs` pretty decisions over modeled backing tables (the
10aa/10ab extraction method), generating corpora over scalar
edges, float bit patterns, string bytes (control, unicode,
invalid UTF-8), nested arrays/objects past depth 3, shared and
cyclic subtrees (pointer cycles native-side, id/digest cycles
value-side), noted-kind element rendering including unknown
kinds and zero words, enum schema hit/miss, namespace exports
of every kind, Map/Set shapes, and missing-descriptor fallbacks.
Coverage counts are asserted in-test; the Rust `#[cfg(test)]`
suites port 1:1 for the plain surface (dec helpers, short name,
boxed scalar edges, key-color test reduced to its plain half is
noted where it happens).

## Slice 10ac: pretty plain decoding (landed)

Landed disposition, top-down from the boundary above:

1. `RtPrettyPlain` in `lib.rnx` (+1,713 lines with item 2) wraps
   `RtAnyDecode` by composition and transcribes the native
   `Walker` with color off: `prettyAnyPlain` (the unit word, a
   registered or inline-scratch Any box by marker, heap-tracked
   kind dispatch, noted array-kind word, enum instance word,
   class-index fallbacks), `prettyScalarTagged`, and the noted
   element kinds (`KIND_*` 1/2/3/4/5/6/7/8/10, anything else back
   to `fmt_any`). Depth cuts composite entry at 3 before the
   cycle check, the pointer stack pops on every exit (shared
   subtrees reprint), scalars ignore depth, and zero words under
   str/array/obj/enum kinds read `null`. Strings print raw after
   the 10d lossy conversion (no quotes, no escaping anywhere in
   either Rust walker). The three note registries transcribe
   with first-note-wins over the Rust maps (`rnx_note_fields`,
   `rnx_note_enum`, `rnx_note_namespace`, including the
   `split_escaped`/`unescape` pair and the `int=`/`bool=`/
   `float=`/`str=` export kinds), plus explicit modeled tables
   for the noted array-kind word, obj class index, type names,
   enum instance words, and generic-map snapshots. The modeled
   gmap/set snapshot replaces `gmap_state(live).snapshot()` and
   drops the per-pair `rnx_any_release` calls (substrate
   accounting, not text decisions).
2. `RtValuePretty` over `RtPrettyCtx` (the landed `RtArena`,
   `RtArrayTable`, `RtGenericMapTable` plus explicit descriptor
   tables in the `typeTag` precedent: class presence/names/field
   names, enum variant names, namespace rows keyed by class
   index with const values held as `RtValue`s) transcribes the
   `value.rs` pretty arms: scalars through the 10d display
   machinery (hosted `fmt_float_into` and the Rust float display
   arm are the same rule, verified in the corpus), arrays from
   the table with `<unknown>` for a dead id, struct/enum cycle
   identity by the landed `RtValues.digest`, obj rendering with
   the Rust fallbacks (`Unknown`, `?`, dead slot or fields as
   `null`), Map/Set through the `handle`/`inner` field positions,
   genref delegation at the same depth, and the descriptor-free
   arms (range, pointer/stack tokens, vec4, error message,
   module text, closure `<fn>`) byte-identical to their display
   formulas. Color stays off on both sides.
3. Closure capture descriptors did not fall out: both walkers
   print `<fn>` without reading captures. Deferred unchanged.

Equivalence evidence:

- The oracle (`target/10ac-out/oracle.rs`, sources kept,
  binary and generated dumps removed) transcribes both Rust
  walkers over modeled backing tables and executes script
  fixtures (`tests/pretty_fixtures/`, 9 scripts + 9 dumps,
  156 queries). `tests/pretty_oracle.rnx` interprets the same
  scripts over `RtPrettyPlain`/`RtValuePretty`: native scalars
  and boxes (inline bounds, u64 max, float bit patterns
  including signaling NaN patterns and subnormal 5e-324
  bits), string lossy edges (control bytes, euro sign, each
  maximal-subpart failure shape), every noted element kind
  plus unknown-kind fallback, depth chains cutting at exactly
  3 with scalars still printing at depth 3, self and mutual
  pointer cycles, a cycle hidden behind the depth cap reading
  `...`, shared-subtree reprints, obj/enum/namespace/Map/Set
  descriptor hits and misses, first-note-wins registries, and
  every value-side arm including digest-cycle shapes, dead
  slots by slot and by epoch, and all gmap key kinds. All 156
  dumps match byte for byte; coverage markers (`<cycle>`,
  `...`, `<unknown>`, `Unknown`, `[Module `, `<fn>`, `null`,
  `NaN`, `inf`, `Set{...}`, u64 max, i64 min) are counted from
  the decoded dumps and asserted in-test. The gated direction
  (`RNX_10AC_DUMP_DIR`) diffed identical against the fixtures.
- Directed tests in `tests/pretty.rnx` (23 tests): the Rust
  plain-surface tests ported 1:1 (`dec_helpers_match_to_string`
  as int/uint element arrays at the i64/u64 edges,
  `short_name_takes_suffix_without_allocating`,
  `plain_scalars_have_no_escapes`, `pretty_boxed_int_edges`,
  `pretty_boxed_float_edges` including the
  `pretty_scalar_tagged` float pins), plus pins for the lossy
  string shapes, depth and cycle edges on both sides, element
  kind rendering, descriptor fallbacks, registry parsers
  (`parsePairs`, `fieldKindOf` including the invalid `enum:`
  aux sentinel, kind-word pack/unpack and the below-2^40
  array-kind guard), and the value-side tables for arrays,
  objects, maps, sets and namespaces. The color-only Rust
  tests (profile rules, tty caches, walker key paint) stay
  Rust-side; their plain halves are the plain walker tests.
- Regression: bounded `rnx test --project runtime` passes 493
  tests (466 prior + 23 directed + oracle corpus and gated +
  2 bench), from both the package directory and
  `compiler/selfhost`. The 10b/10d oracle suites pass unchanged
  in the full run, so the shared display/digest paths are
  untouched.

Perf: same constructions and query counts on both sides with
equal dump checksums. Native: 10 queries over a
10-mid/50-leaf/50-int tree (250,000 element visits per query);
Rust oracle bench mode (build plus queries) 31 ms, rnx bench
(`tests/bench_pretty.rnx`, JIT) about 3.5 s single-test time,
checksum `109478045` both sides. Value: 2,000 queries over a
depth-6 binary struct tree (digest recomputed per struct
node); Rust oracle 16 ms, rnx about 165 ms, checksum
`26900720` both sides. The native gap is dominated by
per-element part pushes and the final join (the oracle bench
at the original 20x100x100 scale took 494 ms in Rust and did
not finish in 180 s in rnx, which is why the landed bench uses
the smaller tree); the decisions and output bytes are
identical either way.

Deviations and findings:

- Strings are never escaped by either Rust walker: control
  bytes, braces, commas and quotes print raw inside the
  surrounding structural punctuation. The corpus pins this;
  any caller needing quoted output does not get it from
  pretty in Rust today either.
- Struct/enum cycle identity is `value_digest(self, 0)`, so
  the cycle arm can only fire on a digest collision between a
  value and a strict subterm: equal sibling structs reprint
  (stack pops), and a struct nested in itself reprints at
  every level until the depth cap. Transcribed and pinned in
  both corpora; the arm is effectively dead code in Rust too.
- The depth check runs before the cycle check, so a cycle
  that first reappears at depth 3 prints `...`, not
  `<cycle>`. Pinned.
- A tracked object with a noted class but no noted fields
  prints `Name{...}` (native) while the same shape through
  `fmt_any` on an untracked word prints `<unknown>`; both
  shapes are pinned separately.
- Nested array literals as constructor arguments for nested
  tables corrupted the heap in this slice's first test draft
  (`rnx_free size mismatch` at exit, empty field names on
  readback). Building the tables with pushes fixed it; worth
  a separate look at nested literal typing for
  `Array<Array<String>>` parameters. The landed tests build
  all nested tables by pushes.
- Freestanding `fmt_float_into` is the plain Rust spelling
  (no forced one-decimal form); the port follows the hosted
  rule through the 10d machinery, matching the hosted build
  both corpora target. Named boundary, not a divergence in
  the landed surface.
- No Rust sources were touched and no minimal hook was
  needed.

Files: `lib.rnx` (+1,713 lines: `RtPrettyPlain`,
`RtValuePretty`, `RtPrettyCtx`, registry holders, parsers),
`tests/pretty.rnx` (471), `tests/pretty_oracle.rnx` (633),
`tests/bench_pretty.rnx` (105), `tests/pretty_fixtures/`
(18 files), this README section (boundary plus landed).
Verification: bounded `rnx test --project runtime` (493
passed, both invocation forms), gated 10ac dumps identical,
`rnx fmt --check` clean on touched files. No Rust tiers were
needed (no Rust touched).

Deferred, named: color rendering (`pretty_any_colored`,
`rnx_io_pretty`, env profile and tty caches), the
`pretty_untrack` memory write (the modeled untrack event from
10aa stands), machine/exec dispatch wiring for both walkers,
the closure capture descriptor pocket (`CLOSURE_DESCS`; the
capture-release cascade still waits on it), and the
freestanding float spelling noted above.

Recommended 10ad: the closure capture descriptor pocket
(`CLOSURE_DESCS` capture/release cascade over the 10ab decode
surface), now that both pretty readers that consult capture
shapes only to print `<fn>` are landed; or the `pretty.rs`
color profile substrate if a consumer needs `rnx_io_pretty`
parity first.

## Slice 10ad boundary (recorded before coding)

Survey of the closure capture descriptor pocket in
`compiler/runtime/src/native/collections.rs` at HEAD 38a5c3d2,
plus the nested-array-literal corruption from 10ac. The two
Rust trees store descriptors differently, and the port keeps
both shapes observable:

- Box layout (common.rs comment, both trees): `[count u32]
  [pad][fid][ncaps][tag,val] * ncaps [box_id]`. Box ids come
  from `NEXT_CLOSURE_ID` (hosted `AtomicU64` from 1, fetching
  0 skips one) or `next_closure_id` (freestanding spinlock
  counter from 1, 0 skipped on wrap). Ids are never reused.
  Tags: int/bool/float/str scalars, closure 5, null 6, obj 7,
  array 8, genref 9.
- Hosted (`host_items`): descriptors are inline in the box,
  after the captures: 32 bytes per capture
  `[size][dtor][elem_size][elem_dtor]`, box size
  `32 + 48 * ncaps`, id trailer at `24 + 48 * ncaps`.
  `rnx_closure_set` reads the old inline descriptor when the
  old tag is obj/array and releases through it, then writes
  tag/val, then writes the new inline descriptor only for
  obj/array tags. The destructor does not read descriptors:
  str releases the string, closure releases recursively,
  obj/array go through `rnx_any_release`, in capture index
  order.
- Freestanding: box size `32 + 16 * ncaps`, id trailer at
  `24 + 16 * ncaps`, and `CLOSURE_DESCS_FS` is a
  `BTreeMap<(box_id, idx), CaptureDesc>` behind a spin mutex.
  `rnx_closure_set` removes the old entry on obj/array
  overwrite (releasing only when an entry existed), inserts
  only for obj/array tags, and the destructor removes each
  obj/array entry just before its `rnx_any_release`.
- `release_capture(tag, val, desc)` (both trees, transcribed
  once): null val returns; obj calls
  `rnx_release(val, size, dtor_fn)`; array calls
  `rnx_release_array(val, elem_size, elem_dtor_fn)`; closure
  calls `rnx_closure_release(val)` (desc ignored). The
  overwrite path in `rnx_closure_set` releases an old closure
  capture before the obj/array arm, in that order.
- Consultation points outside `rnx_closure_set` and the
  destructor: none read descriptors. `heap_destroy` on a
  `HEAP_BOX` runs the destructor then frees with the tree's
  box size. The cycle-suspect walk reads tags/vals only
  (skips genref, edges for obj/array/closure/str/ptr). Both
  pretty walkers print `<fn>` without reading captures
  (10ac). `closure_decay_dead` reads only the last capture's
  genref word. Callers of `rnx_closure_set` outside the
  backend lowering (scheduler test helper with a real obj
  descriptor, `threads::closure_box_of` with zero
  descriptors for scalar/str/closure captures) pass zeros
  for non-obj/array tags, matching the write gate.
- Rust tests for this surface (hosted, lines 2046-2112):
  `closure_capture_releases_a_captured_closure`,
  `closure_genref_capture_is_not_released`,
  `closure_descs_parallel_churn_unique_ids` (id uniqueness
  under churn; the modeled counter pins uniqueness without
  threads).

Nested-array-literal investigation (bounded repros under
`target/10ad-out/repro/`, all bounded runs): plain nested
literals (`[["a","b"],["c"]]` as a local, as a function
argument, as a constructor argument, returned, reassigned,
looped 200x, 5x5 tables) pass on Cranelift, LLVM, and the
interpreter at HEAD. The corrupting shape is a leading empty
inner literal: `Array<Array<String>> = [[], ["gammaField"]]`
aborts with `rnx panic: rnx_free size mismatch` (exit 134)
on Cranelift and LLVM, and the `Array<Array<Int>>` twin
`[[], [7]]` reads garbage for `t[1][0]`; the interpreter
prints correctly. Trailing-empty and all-empty shapes pass.
Root cause in LIR lowering (`lower_array_elems`,
`compiler/lir/src/lower/expr.rs`): the first element pins
the outer element type. An empty inner literal lowers as
`Array<Any>`, so the outer literal's `elem_ty` becomes
`Array<Any>` and later concrete inner arrays (`Array<String>`)
are pushed through the Any-boxing coercion; the declared-type
copy then erases/unboxes along the wrong shape and frees
with a mismatched size. The fix merges element types
instead of first-wins: `Any` yields to the concrete type and
`Array<Any>` yields recursively to `Array<concrete>`, first
concrete type still wins over later differing types. That
keeps bare `[]` as `Array<Any>` (the 10x-era dynamic test)
and fixes the leading-empty shape at the owning layer.

Port shape, top-down:

1. `RtClosureDescs` in `lib.rnx` over `RtHeapModel` by
   composition (the `RtAnyDecode` precedent, so the 10aa/10ab
   fixtures stay byte-identical): modeled box ids from a
   counter starting at 1 with the hosted skip-0 rule, box
   records keyed by modeled address holding fid, ncaps,
   per-capture tag/val, and per-capture descriptors. Hosted
   mode stores descriptors inline per box (zero slots read
   on obj/array overwrite); freestanding mode stores them in
   a `(id, idx)` registry removed on overwrite and in the
   destructor, with the freestanding box size. `closureSet`
   transcribes the Rust order literally (old closure release,
   old obj/array descriptor release, write tag/val, write or
   insert descriptor for obj/array only). `closureRelease`
   transcribes the destructor walk (index order; str, closure,
   obj/array via the modeled any-release; freestanding
   registry removal before each obj/array release) gated by
   the modeled refcount step, recursing into nested closure
   captures. Release events go to the facade's own list and
   count steps/dtor firings go through `RtHeapModel` cells,
   so cascade order is observable byte for byte.
2. Cascade integration is limited to where Rust consults
   descriptors: the `closureSet` overwrite release and the
   destructor walk above. The 10x drain cascade and the 10p
   upgraded registry consult closure boxes by address only
   in Rust (`rnx_closure_release` calls); their modeled
   event streams already record those calls, and this slice
   does not perturb them (gated 10t/10u/10x/10aa fixtures
   must stay identical). The descriptor-driven release order
   is exercised against the modeled heap cells the drain
   records stand in for.
3. The nested-array fix lands in `compiler/lir` with a
   lowering regression test and bounded before/after repro
   evidence per backend. No `compiler/runtime` edit is
   expected; if the repro survives the LIR fix, item 3
   defers with the repro documented instead.

Out: pretty color paths, machine/exec closure invocation,
the GenRef slot table proper, real closure boxes (Rust
substrate; modeled ids only), and any Rust edit beyond the
item-3 fix if it proved necessary.

Equivalence: a Rust oracle under `target/10ad-out/` includes
the verbatim hosted and freestanding `rnx_closure_set` /
destructor / `release_capture` decision text over modeled
cells, seeded corpora (closure creation with varied capture
shapes, descriptor lookups, overwrite and release cascades)
with coverage counts asserted in-test, the three Rust tests
above ported 1:1 where deterministic (the parallel churn
test ports as sequential id uniqueness), and a descriptor-op
throughput bench on both sides with equal checksums.

## Slice 10ad: closure capture descriptors and the nested-array fix (landed)

Landed disposition, top-down from the boundary above:

1. `RtClosureDescs` in `lib.rnx` (+373 lines with the dump fix)
   wraps `RtHeapModel` by composition and transcribes both
   Rust trees: `newBox` mints ids from 1 with the hosted
   skip-0 rule and the tree's box size; `closureSet` runs the
   Rust order literally (old closure release, old obj/array
   descriptor release through `releaseCapture`, tag/val write,
   descriptor write or registry insert for obj/array only);
   `closureRelease` runs the destructor walk in capture index
   order (str via modeled string release, closure recursive,
   obj/array via `anyReleaseWord`, freestanding registry
   removal before each obj/array release) gated by the modeled
   refcount step. Hosted descriptors are inline slots (zero
   unless written); freestanding descriptors live in the
   `(box_id, idx)` registry the dump prints in id order.
   `descOf` mirrors the two lookup shapes (hosted always
   answers with the slot, freestanding answers absent outside
   the registry). One Rust dead arm is transcribed but
   unreachable: `release_capture`'s closure branch, since its
   only caller passes the old obj/array tag. Named here so a
   future reader does not chase it.
2. Cascade integration stays at the two Rust consultation
   points: the `closureSet` overwrite release and the
   destructor walk. The 10x drain cascade and the 10p upgraded
   registry call `rnx_closure_release` by address in Rust and
   already record those calls in their modeled event streams;
   nothing in their paths was changed, and the gated
   regression below proves their fixtures byte-identical.
3. The nested-array corruption is fixed in
   `compiler/lir/src/lower/expr.rs` (+25 lines): array literal
   element types merge (`Any` yields, `Array<Any>` yields
   recursively to `Array<concrete>`, first concrete type wins)
   instead of first-element-wins pinning, in both the plain
   and spread element paths. Evidence, all bounded runs
   (`ulimit -v 4194304`, timeout): before the fix,
   `Array<Array<String>> = [[], ["gammaField"]]` aborted with
   `rnx_free size mismatch` (exit 134) on Cranelift and LLVM
   and `[[], [7]]` read garbage for `t[1][0]`, interpreter
   correct; after the fix both print correctly on all three
   backends (exit 0), as do the plain nested shapes (locals,
   arguments, constructor arguments, returns, loops, 5x5
   tables) that already passed. Repros live under
   `target/10ad-out/repro/` (`ei1.rnx` String twin, `ei4.rnx`
   Int twin). Regression tests: `nested_literal_leading_empty_keeps_concrete_elem_ty`
   in `compiler/lir/tests/lower.rs` (2 and 3 levels) and
   `jit_nested_literal_leading_empty` /
   `llvm_nested_literal_leading_empty` execution tests in
   both JIT suites. No `compiler/runtime` edit was needed.
   Note on process: one intermediate verification run against
   a just-relinked `target/ci-test/rnx` still showed the old
   failure while a parallel agent's build was relinking the
   same binary; hashing the binary and rerunning after the
   relink settled showed the fix in effect. The parallel
   build race is a property of the shared target directory,
   not of the fix.

Equivalence evidence:

- The oracle (`target/10ad-out/oracle.rs`, sources kept,
  binary and generated dumps removed) transcribes both Rust
  trees over modeled cells mirroring the `RtHeapModel` dump,
  and generates `tests/closuredesc_fixtures/` (12 cases,
  seeds `113000 + i * 104729`, 140 seeded ops each over 12
  kinds: box creation, obj/array/str allocation, closureSet
  with varied capture shapes, release, descriptor lookup,
  id/size query, retain, genref-borrowed mark, any-release,
  and an overwrite sweep that forces descriptor releases).
  Cases 0-5 are hosted, 6-11 freestanding. Coverage counted
  from the fixtures and asserted in-test: every kind fires
  121-175 times; 123 box creations, 312 descriptor writes,
  118 obj capture releases, 179 array capture releases,
  105 element-dtor firings, 38 obj dtor firings (code 777),
  54 box frees, 167 registry removals, 20 descriptor hits,
  108 descriptor misses, 2 nested-closure destructor
  captures. `tests/closuredesc_oracle.rnx` recomputes all 12
  cases byte for byte; the gated direction
  (`RNX_10AD_SIM_DUMP_DIR`) diffed identical against the
  fixtures and a fresh oracle generation.
- Directed tests in `tests/closure_desc.rnx` (14 tests): the
  three Rust tests (churn reduced to 200 sequential unique
  nonzero ids with capture release checks), box sizes per
  tree (32/80/176 hosted, 32/48/80 freestanding at 0/1/3
  captures), descriptor written only for obj/array in both
  modes, overwrite release ordering (release step, dtor,
  then write) for obj and array (element dtor per element),
  retained captures skipping the dtor, closure overwrite
  releasing the inner box first, null captures silent,
  destructor index order across str/closure/obj/array,
  double release a no-op, null box no-ops, unknown-box
  descriptor misses.
- Regression: bounded `rnx test` in the package passes 510
  tests (493 prior + 14 directed + oracle corpus and gated +
  bench), and `--project runtime` from `compiler/selfhost`
  passes the corpus test. Gated 10t (`threadtask_fixtures`),
  10u (`schedsim_fixtures`), 10x (`drainsim_fixtures`) and
  10aa (`heaptrack_fixtures`) dumps regenerated and diffed
  identical. Rust tiers for the LIR fix: `package(lir) and
  kind(lib)` (155), `package(lir) and binary(lower)` (123,
  including the new test), both JIT binaries (115, including
  both new execution tests) all pass.

Perf: same op sequence on both sides (2,000 rounds: alloc
obj/array/str, box with obj/array/str captures and
descriptors, descriptor lookup, release cascade). Rust
oracle bench mode: 34-35 ms, checksum `25604000`. rnx bench
(`tests/bench_closure_desc.rnx`, JIT): about 3.0-3.7 s
single-test time, roughly 90x the oracle; the checksum is
the same fold over the same op sequence (the corpus above
byte-verifies the identical operations). The gap is the
modeled linear scans (box/cell lookup and per-release cell
rebuilds) against in-place Rust tables. An earlier
20,000-round version took 180 s in rnx and was scaled down
to match the oracle at 2,000 rounds, the 10ac precedent.

Deviations and findings:

- The `release_capture` closure arm is dead in Rust (its
  only caller passes obj/array tags). Transcribed, named,
  not exercised by the corpus.
- Hosted overwrite of an obj/array capture whose descriptor
  was never written reads the zero inline slot and still
  releases with size 0; freestanding releases only when a
  registry entry existed. The state is unreachable through
  `closureSet` (setting obj/array always writes the
  descriptor), so the corpus cannot separate the trees
  there; both shapes are transcribed anyway.
- `closureRelease` on an already-freed modeled box records
  the release step and touches nothing (the Rust double
  release is UB on a dangling pointer). Named boundary.
- The nested-array fix changes literal typing only where an
  `Any`-shaped element type preceded a concrete one; bare
  `[]` stays `Array<Any>` (`untyped_empty_array_element_call_stays_dynamic`
  passes unchanged), and the full runtime suite plus both
  JIT binaries pass with it.
- No `compiler/runtime`, `rustdep/`, `linker/` or `cli/`
  sources were touched by this slice (the `rustdep/` changes
  in the working tree belong to the parallel Cat3 agent).

Files: `lib.rnx` (+373 lines: `RtClosureDescs`, `RtClosureDesc`,
native tag constants), `tests/closure_desc.rnx` (263),
`tests/closuredesc_oracle.rnx` (361),
`tests/bench_closure_desc.rnx` (37),
`tests/closuredesc_fixtures/` (12 files),
`compiler/lir/src/lower/expr.rs` (+25: `merge_array_elem_ty`
and its two call sites), regression tests in
`compiler/lir/tests/lower.rs` (+27),
`compiler/cranelift/tests/jit.rs` (+9) and
`compiler/llvm/tests/jit.rs` (+10), this README section
(boundary plus landed).
Verification: bounded `rnx test` (510 passed),
`rnx fmt --check` clean on touched rnx files, gated
10t/10u/10x/10aa/10ad dumps identical, Rust tiers above.
The canonical full gate is the parent's pre-push job.

Deferred, named: pretty color paths (`pretty_any_colored`,
`rnx_io_pretty`), machine/exec closure invocation (the
descriptor cascade here is modeled; wiring `closureSet`/
`closureRelease` into the drain paths that call
`rnx_closure_release` by address is exec work), the GenRef
slot table proper, real closure boxes (Rust substrate),
and `closure_decay_dead` (reads the last capture only; its
genref-borrowed decision already exists in `RtHeapModel`).

Recommended 10ae: machine/exec closure invocation wiring
over `RtClosureDescs` (the scheduler drain and thread-task
paths that release boxes by address), or the pretty color
profile substrate if a consumer needs `rnx_io_pretty`
parity first.

## Slice 10ae boundary (recorded before coding)

Survey of the GenRef slot table in hosted
`compiler/runtime/src/native/collections.rs` (lines 2223-2419,
2926-3203 at HEAD 9f635c2a), its freestanding twin (lines
7819-8083), and the machine/exec closure-invocation contacts.

Slot table decision map (hosted; freestanding divergences named
after). 16 shards (`GENREF_SHARDS`), shard for a target pointer
is `((addr * 0x9E3779B97F4A7C15) wrapping >> 60) % 16` (the
modulus is a no-op on a 4-bit shift). Each shard is a
`SlotTable`: chunks of 1024 `GenSlot`s (`SLOT_POOL`, max 256
chunks), `slot_count` starting at 1024 with the first chunk
published, and a free list prefilled `0..1024` reversed, so
`pop` hands out 0, 1, 2, ... in order. When the free list is
empty, `create` takes `idx = slot_count`, pushes a new chunk
when `idx / 1024 == chunks.len()` (returning 0 at 256 chunks),
and increments `slot_count`. Reuse is LIFO: `invalidate`
pushes freed indices in by-target list order (creation order
for that target), so the last slot freed for a target is the
first reused shard-wide.

A `GenSlot` is `(seq, target, epoch, pins)`, all zero at chunk
creation. `write` adds 2 to the wrapping u32 `seq` around the
target/epoch stores (seqlock). `create` reads the current
epoch/target relaxed: a fresh slot (epoch 0 and target 0)
takes the object's epoch word (`u32` at `ptr + 4`) verbatim,
even 0; any other slot takes
`max(cur_epoch.wrapping_add(1), obj_epoch, 1)` in u32, so a
wrap to 0 is raised to at least 1 and a larger object epoch
wins over the bump. The slot then records the target, the
index is appended to `by_target[target]`, and the packed
handle is `((idx * 16 + shard + 1) << 32) | epoch |
(0x47 << 56)`. `invalidate(ptr)` removes the by-target entry
and, for each index whose slot target still equals the
pointer, writes `(0, max(epoch.wrapping_add(1), 1))`, waits
for pins to drain, and pushes the index on the free list;
the count freed is returned. The C wrapper keeps a global
`GENREF_ACTIVE`: create increments before taking the shard
lock and decrements on lock failure or a 0 packed result;
invalidate returns early on a null pointer or a zero active
count and decrements by the freed count.

Reads. `genref_slot_ptr` extracts
`sid = (packed >> 32) & 0xFFFFFF`, returns none for sid 0,
and resolves `local = (sid - 1) / 16` in shard
`(sid - 1) % 16` (the 0x47 tag byte is not checked); a local
at or past the shard `slot_count`, or in an unpublished
chunk, is none. `read_matching` (the borrowed read) returns
the target when it is nonzero and the slot epoch equals the
packed low 32 bits, else null, with no retain.
`genref_get_retained` (the upgrade read) additionally pins
the slot, revalidates the seqlock snapshot, retains the
target refcount, revalidates, and undoes the retain (unless
immortal) when the snapshot moved; single-threaded, the
decision collapses to epoch-and-target match plus one
retain. `u64::MAX` as a packed handle resolves to a local
past `slot_count` and reads null on both paths.

Freestanding divergences, transcribed as a mode, not
special-cased away: the packed handle has no 0x47 tag byte;
sid extraction is unmasked (`(packed >> 32) as u32`), so a
hosted handle read through the freestanding table resolves
to a huge local and misses; `slot_count` starts at 0 and the
pool is ensured lazily on first create per shard, so reads
before any create all miss; there is no active counter and
no early return on it; `by_target` is a `BTreeMap` there
(unobservable: invalidate removes exactly one key).

Consultation points where Rust reads the table:

- `trial_edge_target` (hosted line 3848): after the
  registered-node test, a word whose borrowed read is
  non-null is not an edge (the weak edge does not save a
  suspect); the 10aa port models exactly this decision as
  the `genBorrowed` word set on `RtHeapModel`.
- `closure_args` (line 4946): a capture tagged genref is
  replaced by its borrowed read (possibly null) in the
  argument vector; no retain.
- `closure_decay_dead` (line 5147): null box and zero
  captures are not dead; otherwise dead exactly when the
  last capture is genref-tagged and its borrowed read is
  null. Every `rnx_closure_invoke*` entry checks it first
  and returns 0 when dead, without calling or releasing
  anything.
- `heap_destroy` does not consult the table (no invalidate
  call anywhere in the release cascades; invalidation is
  driven by the callers that free objects, through
  `rnx_genref_invalidate` from compiled code and tests).
- Interpreter side (`machine/exec.rs`): `GenRefOf` and
  `decay_this` closure creation snapshot
  `(slot, epoch)` pairs validated against the interpreter
  arena, `value_call` returns null without invoking when a
  decayed last capture is an empty or dead genref, and
  `GenRef.get` retains the arena object on a live read.
  That is a second, arena-indexed genref representation
  over `value.rs` `Arena` epochs, not the native slot
  table; the 10d `RtValue` genref arm already models its
  shape. This slice ports the native table and the
  native invocation contacts; the interpreter arena form
  stays with the machine port.

Invocation release behaviour, pinned before coding so the
port does not invent it: `rnx_closure_invoke0/1/many` and
`closure_args` release nothing at invocation exit. The box
refcount, capture refcounts, and (freestanding) descriptor
registry are untouched by a call; genref captures resolve
borrowed, never retained. Capture release happens only at
`rnx_closure_set` overwrite and at `rnx_closure_release`
(the 10ad surface), by box address.

Modeling boundary, stated plainly. Real slots are atomics in
chunk memory keyed by real pointer identity; the port
models targets as explicit integers (the `RtHeapModel`
synthetic addresses, plus scalar pool words), slot fields as
plain integer arrays per shard, and the object epoch word
as an explicit create parameter (the value Rust reads at
`ptr + 4`). The seqlock/pin retry loops collapse to their
single-threaded decision (seq is even between operations,
pins are zero between operations); concurrent
get/invalidate contention stays Rust substrate, as in
10aa/10m. Equivalence is at the decision and dump level
over identical seeded op sequences: identical packed
handles (shard, local index, epoch), slot contents,
free-list contents and reuse order, by-target lists,
borrowed/upgrade outcomes, and modeled refcount effects.

Port shape, top-down:

1. `RtGenTableState` in `lib.rnx`: 16 shard tables (slot
   fields, free stacks, by-target lists, slot counts, chunk
   counts) with the hosted/freestanding mode switch above,
   the real constants (pool 1024, max chunks 256) as
   instance fields, and a named sim-only `withLimits`
   constructor so the max-chunk denial is testable without
   262k operations (the 10m state-injection precedent; the
   decision text is identical, only the limits differ).
   Methods transcribe `create`/`invalidate`/`slotPtr`/
   `readMatching` branch for branch and return the packed
   handle as a signed word (bit patterns ride in `Int`, as
   since 10b).
2. Wiring where Rust consults the table: `RtHeapModel`
   gains an opt-in table state (disabled by default, so
   the 10aa corpus and its `GEN[]` dump stay byte-identical
   and the legacy borrowed set remains the fallback
   decision). With the table enabled,
   `trialEdgeTarget` resolves the borrowed arm through the
   table — the real consultation replacing the modeled
   set — and `RtHeapRoots.trialEdgeTargetTracked` inherits
   it unchanged. Upgrade reads retain through the modeled
   cells (`retainAddr`, immortal-aware, as in 10aa).
3. Closure-invocation contacts on `RtClosureDescs` (10ad),
   extending its landed paths without duplicating them:
   `decayDead(addr)` transcribes `closure_decay_dead` over
   the modeled captures and the table borrowed read, and
   `resolvedCaps(addr)` transcribes `closure_args`
   capture resolution (genref captures borrowed, others
   raw) and mutates nothing, pinning the no-release-at-
   invocation rule. The interpreter `value_call` decay
   check is the arena-form twin and stays named with the
   machine port; it reduces to the same last-capture
   borrowed decision over a different substrate.

Out: real pointer cells and chunk memory, seqlock/pin
concurrency, the interpreter arena genref form, pretty
color paths, drain/exec wiring beyond the two contacts
above, and any Rust edit (none is expected: the table is
instance-shaped in Rust, so the oracle extracts it
verbatim behind a per-case driver).

Equivalence: a Rust oracle under `target/10ae-out/`
extracts the hosted `GenSlot`/`SlotTable`/`GenrefShard`
and the freestanding `SlotTable` verbatim, with named
transforms (per-case shard vec and active counter in place
of the statics, explicit object-epoch parameter, modeled
refcount map for the retain arm, insertion-ordered
by-target dump in place of hash-map iteration). Seeded
corpora over slot alloc/free/borrow/upgrade churn
including generation wraparound edges (object epoch
`u32::MAX` fresh, invalidate wrap to 1), interleaved
trial-edge decisions over genref words, and closure
decay/resolved-capture queries, with coverage counts
asserted in-test. The deterministic Rust `genref_tests`
surface and the `genref_weak_edge_does_not_save_a_suspect`
scenario port 1:1; the concurrent test ports as its
sequential decision sequence only. Perf: slot-op
throughput on an identical churn sequence, checksum equal
on both sides.

## Slice 10ae: GenRef slot table and closure-invocation contacts (landed)

Landed disposition, top-down from the boundary above:

1. `RtGenTableState` in `lib.rnx` (+533 lines with the wiring):
   16 shard tables over explicit integer slot fields
   (`seq`/`target`/`epoch`/`pins`), LIFO free stacks
   prefilled reversed (first pop is slot 0), chunk growth at
   the 1024 pool boundary, the fresh/reused epoch rule
   (`obj_epoch` verbatim on a fresh slot, otherwise
   `max(cur_epoch.wrapping_add(1), obj_epoch, 1)` in u32),
   invalidation in by-target creation order with the
   `max(epoch.wrapping_add(1), 1)` write, and both packed
   shapes (hosted tag byte `0x47` with masked sid,
   freestanding untagged with unmasked sid and lazy pool).
   `GENREF_ACTIVE` is modeled in hosted mode only, including
   the decrement on a max-chunk denial. SlotCount/chunk
   publication starts at one full pool hosted, zero
   freestanding, exactly as in Rust. `RtGenRefs` wraps a
   `RtHeapModel` by composition (the `RtAnyDecode`
   precedent) and transcribes the C wrappers: create with
   the active-counter arms, the upgrade read collapsing to
   the borrowed decision plus the modeled retain, the
   borrowed read with no retain, and invalidate with the
   active-zero gate. Free lists dump run-length encoded
   (`1023..5` style) so the corpus stays at precedent
   fixture sizes while pinning every stack element.
2. Wiring where Rust consults the table: `RtHeapModel`
   gains an opt-in table (disabled by default; enablement
   is explicit because every 10aa fixture must stay
   byte-identical). `genrefBorrowedOf` resolves through the
   table when enabled and through the legacy 10aa borrowed
   set when not, and `trialEdgeTarget` now consults it, so
   `RtHeapRoots.trialEdgeTargetTracked` inherits the real
   consultation unchanged. `heap_destroy` consults nothing
   in Rust and was not given an invalidation here.
3. Closure-invocation contacts on `RtClosureDescs`, extending
   the 10ad paths: `decayDead` transcribes
   `closure_decay_dead` (null box and zero captures false,
   otherwise last-capture genref borrowed-or-null), and
   `resolvedCaps` transcribes `closure_args` resolution
   (genref captures borrowed, others raw) while mutating
   nothing, pinning the Rust rule that invocation releases
   no captures. Both consult the same table state through
   `RtHeapModel.genrefBorrowedOf`; no logic is duplicated.

Modeled versus proven, explicitly: equivalence is over
identical seeded op sequences driving identical explicit
targets (modeled addresses plus a scalar pool including
negative and `2^48` words). The seqlock and pin loops
collapse to their single-threaded decision; the retained
read's undo arm is unreachable single-threaded and is
named, not modeled. `decayDead` on an unknown modeled box
answers false where Rust would read the memory at the
pointer (the 10ad unknown-box precedent).

Equivalence evidence:

- The oracle (`target/10ae-out/oracle.rs`, sources kept,
  binary and generated dumps removed) extracts the hosted
  `GenSlot`/`SlotTable`/`GenrefShard` and shard helpers and
  the freestanding `GenSlot`/`SlotTable` and shard helpers
  verbatim from `collections.rs` by anchor (extract.py),
  assembled by assemble.py behind six named transforms
  (per-case drivers for the statics, `IntHashMap` alias to
  std `HashMap` for the lookup-only by-target map with an
  insertion-ordered dump mirror, freestanding lock wrapper
  dropped, explicit object-epoch parameter, retained-loop
  collapse, freestanding freed-count computation). Regeneration
  of the corpus is byte-identical, verified twice.
- Corpus: `tests/genref_fixtures/` (12 cases, seeds
  `115000 + i * 104729`, 140 seeded ops each over 12 kinds:
  obj/str allocation, genref create with drawn object
  epochs, upgrade read, borrowed read, invalidate, modeled
  retain/release, trial-edge decision, closure box creation,
  genref capture set, decay/resolved-capture query; cases
  0-5 hosted, 6-11 freestanding). Coverage counted from the
  fixtures and asserted in the oracle test: every kind
  fires 124-161 times; 130 creates, 156 upgrade reads, 134
  borrowed reads, 124 invalidates (27 freeing a positive
  count); object epochs 0 (18), `u32::MAX` (27),
  `u32::MAX-1` (15), `2^31` (14); 14 trial-edge node hits;
  decay answers dead 1, live 55, resolved-capture queries
  91. `tests/genref_oracle.rnx` recomputes all 12 cases;
  the gated direction (`RNX_10AE_SIM_DUMP_DIR`) diffed
  identical against the committed fixtures and a fresh
  oracle generation.
- Directed tests in `tests/genref.rnx` (18 tests): the
  deterministic Rust `genref_tests` surface 1:1
  (`create_get_roundtrip`, `null_inputs_stay_null`,
  `invalidate_clears_all_matches`,
  `reused_slot_rejects_stale_epoch`, `get_retains_the_object`,
  `recycled_slot_epochs_reject_all_stale_handles`,
  `invalidate_after_free_is_a_noop`; each run in both modes
  where the shape allows), plus pins for LIFO reuse order
  (slots 0,1,2 out, 2,1,0 back in), epoch dominance and the
  `u32::MAX` invalidate wrap to 1, the fresh epoch-0 handle
  still borrowing, shard pins for the first modeled
  addresses (4, 12, 3), the hosted/freestanding packed
  cross-reads (hosted handle misses freestanding on the
  unmasked sid; freestanding handle resolves hosted because
  the sid mask ignores the tag byte), chunk growth at the
  real 1024 pool boundary, max-chunk denial through the
  sim-limits constructor, bogus packed words, the
  `genref_weak_edge_does_not_save_a_suspect` scenario over
  `cycleSuspects`, the trial-edge table consultation with
  its legacy fallback, and the closure contacts
  (`decayDead` matrix in both modes, `resolvedCaps` with
  no retain and no box release, genref capture release
  leaving the target untouched in both modes).
- Regression: bounded `rnx test` in the package passes 531
  tests (510 prior + 18 directed + oracle corpus and gated
  + bench). Gated 10t, 10u, 10x, 10aa, 10ab, 10ad and 10ae
  dumps diffed identical against their committed fixtures.

Perf: same op sequence on both sides with the checksum
asserted equal in the rnx bench (16,000 iterations: two
creates, two borrowed reads, one invalidate over a
512-target cycle; checksum signed `-6374951931551677178`,
freed 32000, active drained, on both sides). Rust oracle
bench mode: the whole process runs in about 7 ms wall.
rnx bench (`tests/bench_genref.rnx`, JIT): about 88 ms
single-test time, roughly 12x the oracle process time; the
gap is the model's per-shard list scans and event strings
against in-place Rust tables.

Deviations and findings:

- A fresh slot created with object epoch 0 packs epoch 0,
  and the handle still borrows and upgrades (target nonzero
  and epoch equal). Transcribed and pinned; the generation
  therefore does not start at 1.
- The create-side epoch wrap (`cur_epoch` at `u32::MAX` with
  target 0) is unreachable through the public API today:
  invalidation always writes `max(wrapped + 1, 1)`, so a
  zero-target slot never holds `u32::MAX`. The reachable
  wrap is invalidate-side (max epoch object invalidated
  writes epoch 1), pinned in the directed tests.
- Hosted packed handles carry a tag byte the reader never
  checks; freestanding handles carry none and its reader
  does not mask the sid. The cross-mode asymmetry is
  transcribed and pinned in both directions.
- The first directed-test draft hit the 10m precedence
  trap (`a & mask == 3` without parentheses): LIR reported
  the bitwise E108 at the `scanTail` lines in `lib.rnx`,
  exactly the misattribution 10m recorded. Parenthesized;
  no walker change was needed or made.
- Two oracle-side printing bugs were found and fixed during
  bring-up (borrowed results printed unsigned for negative
  targets; the trial-edge coverage assert miscounted its
  own marker). Both were oracle-driver text, not fixture
  drift: regeneration after the fixes is byte-identical.
- No Rust sources were touched and no minimal hook was
  needed.

Files: `lib.rnx` (+533 lines: `RtGenTableState`,
`RtGenRefs`, heap-model wiring, closure contacts),
`tests/genref.rnx` (377), `tests/genref_oracle.rnx` (329),
`tests/bench_genref.rnx` (40), `tests/genref_fixtures/`
(12 files), this README section (boundary plus landed).
Verification: bounded `rnx test` in the package (531
passed), gated 10t/10u/10x/10aa/10ab/10ad/10ae dumps
identical, `rnx fmt --check` clean on touched files. No
Rust tiers were needed (no Rust touched).

Deferred, named: real pointer cells and chunk memory,
seqlock/pin concurrency (`concurrent_get_and_invalidate`
stays Rust-only beyond its sequential decision sequences),
the interpreter arena genref form (`machine/exec.rs`
`GenRefOf`/`value_call` decay check over `Arena` epochs;
reduces to the same last-capture borrowed decision over a
different substrate), the invoke call dispatch itself
(`rnx_closure_invoke*` code pointers; the decay and
capture-resolution decisions before it are landed), drain
and exec wiring that releases boxes by address, the
poisoned-lock create-failure arm, pretty color paths, and
the freestanding `heap_tracked` interplay beyond the
hosted track shape the corpus drives.

Recommended 10af: machine/exec closure-invocation wiring
over `RtClosureDescs` (the `decayDead`/`resolvedCaps`
contacts landed here are the decisions the drain paths
will consume), or the interpreter arena-form genref
decision table over the 10d `RtArena` epochs if the
machine port resumes first.

## Slice 10af boundary (recorded before coding)

Survey of the machine/exec closure-invocation wiring in
`compiler/runtime/src/native/collections.rs` (hosted invoke
family lines 4946-5096, freestanding twin lines 7549-7723;
the two trees are decision-identical), `machine/exec.rs`
(`value_call` line 1505, `ClosureNew`/`GenRefOf` snapshot
lines 847-897, `GenRef.get` in `dyn_call` line 1616),
`scheduler.rs` (`__rnx_sched_drain` line 812),
`native/sync.rs` (`exec_pool_task` closure arms line 876),
and `threads.rs` (`pool_interp_run`/`run_closure_task`
line 406). Invocation decision map, transcribed in Rust
order:

1. `closure_decay_dead` first, in every
   `rnx_closure_invoke*` entry: null box and zero captures
   are not dead; otherwise dead exactly when the last
   capture is genref-tagged and its borrowed read is null.
   Dead returns word 0 without calling or releasing
   anything. Precedence consequence: a box with more than
   8 captures whose last capture is a dead genref still
   returns 0 silently, because the decay check reads the
   last capture before `closure_args` rejects the count.
2. `closure_args` second: null box or `ncaps > 8` is the
   `bad closure` panic. Otherwise captures resolve in
   index order, genref captures replaced by their borrowed
   read (possibly null), all others raw; nothing is
   retained or released (10ae pinned this).
3. `closure_code(fid)` third (`CLOSURE_CODE` map filled by
   `rnx_closure_register`, insert-overwrite; the 1024-entry
   threadlocal cache clear is unobservable and stays
   substrate): a miss is the `unknown closure` panic.
4. Argument marshalling fourth, per entry form:
   invoke0 passes the resolved captures as-is.
   invoke1 prepends its argument, copying captures into
   slots `1..=ncaps` of a fixed 8-word array: at
   `ncaps == 8` that slice panics before any call (a Rust
   slice panic, not an `rnx_panic` message; the modeled
   text is named as a transform). invoke_many checks
   `ncaps + argc > 8` first (`callback has too many
   arguments and captures`), then a null argv with
   `argc > 0` (`callback argument pointer is null`), then
   copies argv followed by the resolved captures. The
   combined-failure order (decay over bad, bad over
   unknown, unknown over too-many and over the invoke1
   slice panic, too-many over null-argv) is the parity
   risk this slice tests explicitly.
5. `closure_call(code, caps)` itself (transmuted code
   pointer, arity 0-7 named arms plus the 8-wide default
   arm) is real dispatch and stays Rust substrate. The
   port models the decision handed to it: the code
   address and the final marshalled word vector. Every
   dispatch that can reach it here has at most 8 words,
   because the gates above bound it, so the default arm
   and the 8-count arm coincide.

By-address wiring where Rust actually wires invocation
outcomes into landed modeled paths:

- Scheduler drain (`__rnx_sched_drain`): per call,
  `invoke_many(box, [delivered, err]` plus the error word
  when `with_error`, argc 2 or 3), then unconditionally
  `rnx_closure_release(box)` and `rnx_any_release(
  delivered)`, then count it. A decayed box therefore
  still releases and counts; a panicking invoke aborts
  before either release. The 10x `RtDrainSim` already
  scripts this shape over scripted box integers (panic
  code 3 is its too-many arm), but its boxes are scheduler
  integers, not `RtClosureDescs` boxes, so unifying box
  identity inside `RtDrainSim` would perturb its fixtures
  for no decision gain. This slice lands the drain-step
  decision (`invokeMany` outcome plus release/count flags
  as data) on `RtClosureDescs` and names the box-identity
  unification inside the 10x sim as deferred.
- Pool closure task (`exec_pool_task`, `PoolTarget::
  Closure`): Once runs invoke1 (with arg) or invoke0,
  then finishes the result task, then releases the box;
  Range runs invoke1 per index, then releases the box
  once and returns without finishing. The 10z sim scripts
  outcomes the same way over its own box integers; this
  slice lands the equivalent per-call decision pair on
  `RtClosureDescs` for the same reason as drain.
- Pool interpreter closure (`pool_interp_run` ->
  `run_closure_task` in `threads.rs`): a distinct path
  with no decay gate and no genref resolution
  (`box_captures` maps bool/float/str/closure captures
  and passes every other tag, genref included, through
  as a plain int; `ncaps > 64` or a bad nested closure
  makes the whole box bad). It is already modeled by the
  10z `runClosureTask` over the dispatch sim's own box
  shape; this slice does not re-model it over
  `RtClosureDescs` and names that as deferred (the
  capture-type conversion table is the only new decision
  there, and it belongs with the dispatch-sim boxes).

Interpreter arena twin (item 3, falls out cleanly):
`value_call` over `RtValue` closures decides, before any
execution: non-closure is the fatal error `call of
non-function`; with `decay_this`, a last capture that is
`GenRef{None}` or `GenRef{Some}` whose arena slot is dead
returns `Null` without invoking; marshalling appends the
captures after the call arguments, converting exactly the
last capture from a live `GenRef{Some}` to `Obj{slot,
epoch}` when `decay_this` is set (other captures pass
through, genref captures included). The creation-side
snapshots that feed it: `GenRefOf` and the `ClosureNew`
decay-this last capture both map a live `Obj` to
`GenRef{Some(slot), epoch}` and a dead `Obj` to
`GenRef{None, epoch}` (epoch preserved), and `GenRef.get`
retains the arena object on a live read and answers
`Null` otherwise. All of this is pure bookkeeping over
`RtArena.slotLive`/`retain` and ports as an explicit
decision table; `run_fn_drained` execution stays
substrate, as with native dispatch.

Port shape, top-down:

1. Invocation decision pocket on `RtClosureDescs`: a
   modeled code registry (`registerClosureCode`/
   `closureCodeOf`, insert-overwrite, presence tracked
   separately from the address so a registered address 0
   is a hit, exactly as the Rust map answers), and
   `invoke0`/`invoke1`/`invokeMany` returning an explicit
   `RtInvokeDecision` (outcome kind, fid, ncaps, code
   hit/address, final marshalled words, panic message).
   The methods mutate nothing: no box or capture release,
   no retain, no events. That purity is the 10ae
   no-release-at-invocation rule made structural.
   `resolvedCaps`/`decayDead` keep their landed shapes
   and answers for every input they already answered
   (the invoke pocket applies its own `>8` gate at the
   `closure_args` step without changing them).
2. Drain/pool step decisions as compositions over the
   pocket: `drainStep` (invoke outcome plus
   release-box/release-delivered/count flags in Rust
   drain order) and `poolStep` (invoke outcome plus
   finish/release flags for the Once shape; Range is the
   repeated invoke1 decision with one release, modeled
   by the caller loop as in Rust). No edits to
   `RtDrainSim` or `RtThreadJobSim`.
3. Interpreter arena decisions: `RtInterpInvoke` over a
   `RtArena` with `valueCall`, `genRefOfValue`,
   `decaySnapshot`, and `genRefGet` transcribing the
   exec.rs decisions above, returning an explicit
   `RtInterpDecision` (dispatch-with-argv / skip-null /
   fatal-non-function). Execution stays substrate.

Out: actual closure code execution (native `closure_call`
transmutation and interpreter `run_fn_drained`), the
`CLOSURE_CODE` threadlocal cache, real pointer substrate,
box-identity unification inside the 10x/10z sims, the
`box_captures` conversion table over `RtClosureDescs`
boxes, pretty color paths, and any Rust edit (none is
expected).

Equivalence: a Rust oracle under `target/10af-out/`
extracts the hosted slot-table modules from the 10ae
oracle verbatim and transcribes the invoke/drain/pool and
interpreter decision text over modeled cells (named
transforms: modeled box memory as capture pairs, modeled
code registry as an insertion-ordered vector dumped in
insertion order, argv memory beyond the modeled array as
zero words, the invoke1 slice-panic message as a named
modeled string, `Arena.get` as a live-slot map).
Seeded corpora (invoke over live/dead/genref-borrowed
closures, capture shapes including the 10ad descriptor
modes through the shared heap model, interleaved
decay/invalidate churn, combined-failure cases) with
coverage counts asserted in-test, byte-identical dumps,
the deterministic Rust invoke/decay surface ported 1:1
where it exists, and an invoke-decision throughput bench
on both sides with equal checksums.

## Slice 10af: closure invocation decisions (landed)

Landed disposition, top-down from the boundary above:

1. Invocation decision pocket on `RtClosureDescs`
   (+461 lines in `lib.rnx` with items 2 and 3): a modeled
   code registry (`registerClosureCode` insert-overwrite,
   `closureCodeKnown`/`closureCodeOf` with presence tracked
   separately so a registered address 0 is a hit), and
   pure decision methods `invoke0`/`invoke1`/`invokeMany`
   returning `RtInvokeDecision` (outcome kind, fid, ncaps,
   code hit/address, final marshalled words, panic
   message). The Rust order is transcribed literally:
   decay gate first (dead returns word 0, and beats both
   the over-eight bad gate and unknown/too-many), then
   the `closure_args` gate (null, unknown modeled box, or
   `ncaps > 8` is `bad closure`), capture resolution in
   index order through the 10ae table, code lookup
   (`unknown closure`), then per-form marshalling:
   invoke1's prepend with the eight-capture slice panic,
   invoke_many's too-many check before its null-argv
   check, argv words before captures. The methods mutate
   nothing (no events, no counts), which makes the 10ae
   no-release-at-invocation rule structural; a directed
   test pins counts and the event list across all forms.
   `decayDead`/`resolvedCaps` answers are unchanged,
   including the nine-capture `resolvedCaps` result the
   invoke gate then rejects.
2. Drain/pool step decisions as data compositions over
   the pocket: `drainStep` transcribes the per-call
   `__rnx_sched_drain` sequence (invoke_many over
   `[delivered, err]` plus the error word, then
   release-box/release-delivered/count flags; decay still
   releases and counts, a panic outcome aborts before
   either release), and `poolStep` transcribes the
   `exec_pool_task` Closure Once shape (invoke1/invoke0,
   finish flag when a result slot exists, release flag;
   Range is the caller repeating the invoke1 decision and
   releasing once, as in Rust). `RtDrainSim` and
   `RtThreadJobSim` were not edited: their boxes are
   scripted scheduler integers, not `RtClosureDescs`
   boxes, so box-identity unification inside those sims
   stays deferred (named in the boundary).
3. Interpreter arena twin over `RtArena`:
   `RtInterpInvoke.valueCall` (non-closure fatal
   `call of non-function`; `decay_this` with an empty or
   dead last genref skips to `Null`; marshalling appends
   captures after the arguments and converts exactly a
   live last `GenRef{Some}` to `Obj`, leaving other
   captures, genref captures included, untouched),
   `genRefOfValue`/`decaySnapshot` (live `Obj` to
   `GenRef{Some}`, dead `Obj` to `GenRef{None}` with the
   epoch preserved, non-`Obj` to the empty genref for
   `GenRefOf` and unchanged for the decay snapshot), and
   `genRefGet` (arena retain plus `Obj` on a live read,
   `Null` otherwise). Execution (`closure_call`
   transmutation and `run_fn_drained`) stays substrate.

Equivalence evidence:

- The oracle (`target/10af-out/oracle.rs`, sources kept,
  binary and generated dumps removed) extracts the hosted
  and freestanding slot-table modules from the 10ae
  oracle verbatim and transcribes the invoke family, the
  drain/pool steps, and the interpreter decisions over
  modeled cells behind the five named transforms in the
  driver header. It generated `tests/
  closureinvoke_fixtures/` (12 cases, seeds
  `117000 + i * 104729`, 160 seeded ops each over 17
  kinds: heap/genref churn from the 10ae driver, box
  creation over 0..9 captures, code registration,
  capture sets, invoke0/1/many, drain and pool steps,
  and interpreter arena ops; cases 0-5 hosted, 6-11
  freestanding). Coverage counted from the fixtures and
  asserted in-test: every kind fires 97-126 times;
  invoke outcomes dispatch 131, decay 29, bad 209,
  unknown 184, too-many 11, null-argv 4, slice8 2;
  interpreter dispatch 22, skip 2, plus 17 genref
  snapshots and 26 genref gets. `tests/
  closureinvoke_oracle.rnx` recomputes all 12 cases byte
  for byte; the gated direction (`RNX_10AF_SIM_DUMP_DIR`)
  diffed identical against the fixtures and a fresh
  oracle generation.
- Directed tests in `tests/closure_invoke.rnx` (16
  tests): dispatch resolution order and no-retain, decay
  precedence over bad/unknown/too-many including the
  nine-capture dead box, bad-closure shapes, unknown
  precedence over slice and too-many, invoke1 marshalling
  and the eight-capture slice panic, invoke_many
  marshalling with too-many before null-argv, registry
  overwrite and the registered-zero hit, the
  releases-nothing pin, drain release/count flags per
  outcome (decay counts, panic does not), pool
  finish/release flags, the legacy large-box
  `resolvedCaps` answer, and the interpreter table
  (fatal, skip/convert, non-last capture passthrough,
  snapshots with preserved epochs, get-retains-live).
  The invoke1 slice message is the verified std text for
  the only reachable case (`range end index 8 out of
  range for slice of length 8`, probed with a bounded
  rustc snippet during the slice).
- Regression: bounded `rnx test --project runtime`
  passes 550 tests (531 prior + 16 directed + corpus +
  gated + bench). Gated 10t, 10u, 10x, 10aa, 10ab, 10ad
  and 10ae dumps regenerated and diffed identical; no
  Rust sources were touched, so no Rust tiers were
  needed. One full-suite attempt under heavy parallel
  load (load average 33) exceeded its 120 s bound with no
  output; the rerun with no other change already covered
  by the filtered runs above passed in 31 s of test time.

Perf: same op sequence on both sides (2,000 rounds: two
genref creates over a 512-target cycle, a three-capture
box, periodic invalidation, rotating invoke0/1/many,
checksum folded over kind/fid/ncaps/code/marshalled
words/message length). Rust oracle bench mode: about
8 ms wall for the whole process, checksum
`-7505105817125935778`. rnx bench (`tests/
bench_closure_invoke.rnx`, JIT): about 198 ms single-test
time, roughly 25x the oracle process time, checksum
identical. The gap is the model's linear box/code scans
and decision allocation against in-place Rust tables.

Deviations and findings:

- Invoke on an already-released modeled box still answers
  from the retained modeled captures (the 10ad
  unknown-box precedent); Rust would read freed memory.
  Named boundary, unchanged from `decayDead`/
  `resolvedCaps`.
- Modeled argv memory beyond the array length reads as
  zero, and a negative argc takes the too-many arm (Rust
  `usize` wording; the wrapping-sum corner is not
  modeled). Both are oracle transforms T2/T4; the corpus
  only drives reads inside the modeled array.
- The drain/pool wiring lands as step decisions, not
  inside the 10x/10z sims, for the box-identity reason
  named in the boundary. Their scripted outcome streams
  are unchanged and their fixtures byte-identical.
- The `threads.rs` `box_captures` conversion (bool/float/
  str/closure mapping, 64-capture cap, no decay gate) is
  not re-modeled over `RtClosureDescs` here; the 10z sim
  already models it over its own box shape.

Files: `lib.rnx` (+461 lines: code registry, invoke
pocket, drain/pool steps, `RtInterpInvoke`),
`tests/closure_invoke.rnx` (367), `tests/
closureinvoke_oracle.rnx` (566), `tests/
bench_closure_invoke.rnx` (67), `tests/
closureinvoke_fixtures/` (12 files), this README section
(boundary plus landed).
Verification: bounded `rnx test --project runtime` (550
passed), gated 10t/10u/10x/10aa/10ab/10ad/10ae/10af dumps
identical, `rnx fmt --check` clean on touched files.

Deferred, named: actual closure code execution (native
`closure_call` and interpreter `run_fn_drained`), the
`CLOSURE_CODE` threadlocal cache and poisoned-lock
recoveries, box-identity unification inside the 10x
drain and 10z thread-job sims (their scripted boxes are
not `RtClosureDescs` boxes), the `threads.rs`
`box_captures` conversion table over modeled boxes
(64-cap, no decay gate, genref-as-int), pretty color
paths, and real pointer substrate.

Recommended 10ag: the `box_captures` pool-interpreter
decision table over `RtClosureDescs` boxes (the last
unmodeled closure-shape conversion), or pretty color
paths if a consumer needs `rnx_io_pretty` parity first.

## Slice 10ag boundary (recorded before coding)

Survey of `box_captures` and `closure_box_of` in
`compiler/runtime/src/threads.rs` (lines 374-497 at HEAD
31dac089), the 10z `RtThreadJobSim` sim, and the
10ad/10af `RtClosureDescs` substrates. `box_captures`
decision map, transcribed in Rust order:

1. Null box pointer is `None`. Otherwise the box is read
   at fixed offsets: fid at +8, ncaps at +16, then
   `ncaps` capture pairs of 16 bytes at +24 (tag word,
   value word). `ncaps > 64` is `None`, checked before
   any capture is read; the cap binds nested boxes too,
   because the closure arm recurses through the same
   function.
2. Capture conversion in index order: tag bool (1) is
   `Bool(val != 0)`; tag float (2) is
   `Float(from_bits(val), Strict)`; tag str (3) is
   `Str(native_str(val))` (a null string pointer reads
   as the empty string through `str_bytes`); tag
   closure (5) recurses and rebuilds a closure value
   with `decay` and `decay_this` both false, and a
   `None` inner result makes the whole box `None`.
   Every other tag (int 0, ptr 4, null 6, obj 7, array
   8, genref 9, uint 10, and any other word) falls
   through to `Int(val as i64)`. There is no decay
   gate, no genref resolution, no code registry lookup,
   and no 8-capture limit on this path: a dead genref
   last capture converts to the packed word as a plain
   int, unlike `closure_args` (10af).
3. Failure is all-or-nothing: null, over-64, or a bad
   nested closure anywhere discards the whole result.
   Reading a non-box address or a truncated capture
   run is undefined in Rust (raw reads); over-64 is
   the only malformed shape Rust itself checks.

`closure_box_of` (the construction side, survey only
because item 3 below takes it only if it falls out):
non-closure input is `expected a closure`; a null
allocation is `out of memory`; captures convert in
index order (int/bool/float/str words, Null becomes
`(TAG_INT, 0)`, nested closures recurse), and a direct
heap capture releases the partially built box and
errors with `closures cannot capture <actual_name>`.
One asymmetry the 10z sim does not transcribe: a
*nested* failure propagates with `?` and does not
release the outer box (the outer box leaks, captures
written so far stay in it); only the direct heap arm
releases. The 10z sim releases the outer box on both
arms.

Where the 10z sim diverges from Rust, by necessity or
by choice:

- Box identity: the sim's boxes are its own modeled
  table (`boxAddr`/`capBox`), not `RtClosureDescs`
  boxes. Unifying identity inside `RtThreadJobSim`
  would re-key its scripted dump (addresses, events)
  and perturb the gated 10z fixtures, for no decision
  gain: both tables answer the same conversion
  questions. This slice therefore lands the conversion
  over `RtClosureDescs` boxes as a composition and
  defers identity unification inside the 10z sim,
  named with its exact divergence (separate modeled
  address spaces; the sim's nested-failure release
  above; the sim's depth cap below).
- Depth: Rust recurses without a bound (a cyclic box
  recurses until the stack gives out). The sim caps
  nesting at depth 16 (`none` beyond). The conversion
  here caps at the `RtClosureDescs` release-walk
  precedent (depth past 64 answers `none`); both caps
  are modeled bounds, named, and the corpus nests far
  shallower than either.
- Strings: real string memory stays Rust substrate.
  The sim carries capture text beside the word; the
  conversion here carries modeled native-str bytes on
  `RtClosureDescs` (registered per address, null and
  unknown addresses read empty, the `RtAnyDecode`
  precedent). Rust would read the header at an unknown
  pointer; that read is the named transform.
- Unknown and released boxes: Rust reads whatever
  memory the pointer names. The sim answers `none`
  for an unknown address and still answers for a
  released one (its table retains the record); the
  conversion here does the same over modeled boxes
  (the 10ad/10af unknown-box precedent).

Port shape, top-down:

1. `boxCaptures` over `RtClosureDescs`: a modeled
   native-str byte table on the facade
   (`allocStrBytes`/`registerStrBytes`, mirroring
   `RtAnyDecode`), and a pure conversion returning an
   explicit `RtBoxCapturesDecision` (ok flag, fid,
   converted `RtValue` captures; `none` carries no
   fid). Capture order, the 64 cap at every nesting
   level, kind classification per word (bool/float/
   str/closure arms, Int fallthrough for every other
   tag including genref live or dead), and nested
   failure discarding the whole result transcribe the
   Rust text. No events, no counts, no decay gate.
2. Box-identity unification inside the 10z sim only
   where Rust shares identity without perturbing
   gated fixtures. It does not: the sim's dumps pin
   its own addresses and events. Deferred named,
   with the divergences above.
3. `closureBoxOfValue` construction-side decisions
   over `RtClosureDescs`, because they fall out of
   item 1 trivially (the same str table allocates
   string captures): non-closure, scripted
   out-of-memory (the 10z `boxFail` precedent as a
   facade flag), Null to `(TAG_INT, 0)`, direct heap
   capture releases the box and errors, nested
   failure propagates without releasing the outer
   box (the Rust `?` arm the 10z sim diverges on).
   Returns an explicit decision (ok, outer box
   address or -1, error text) so the leak is
   observable.

Out: interpreter body execution (`run_closure_task`
machine runs stay scripted substrate, as in 10z),
pretty color paths, real pointer substrate, the
`run_fn_public` argument prepend for range/once pool
shapes (already scripted in the 10z sim), box-identity
unification inside the 10x/10z sims, and any Rust edit
(none is expected).

Equivalence: a Rust oracle under `target/10ag-out/`
extracts `box_captures` and `closure_box_of` from
`threads.rs` by anchor with the 10z named transforms
(modeled box table reads in place of raw memory,
modeled native-str table, modeled closure
alloc/set/release over synthetic addresses from the
same `RtHeapModel` counter). Seeded corpora (capture
counts 0..65 including the 64/65 boundary, every tag
kind, genref words live and dead as words, malformed
and null boxes, nested closures good and bad, and
construction-side roundtrips including the
nested-failure leak) with coverage counts asserted
in-test, byte-identical dumps, and a conversion
throughput bench on both sides with equal checksums.

## Slice 10ag: box_captures conversion pocket (landed)

Landed disposition, top-down from the boundary above:

1. `boxCaptures` over `RtClosureDescs` (+229 lines in
   `lib.rnx` with items 2 and 3): a modeled native-str
   byte table on the facade (`allocStrBytes` /
   `registerStrBytes` / `nativeStrBytesOf`, mirroring
   `RtAnyDecode`: null and unknown addresses read
   empty), and a pure conversion returning
   `RtBoxCapturesDecision` (ok flag, fid, converted
   `RtValue` captures). The Rust order is transcribed
   literally: null and unknown modeled boxes are
   `none`; `ncaps > 64` is `none` before any capture
   reads, at every nesting level; captures convert in
   index order with bool via `val != 0`, float bits at
   strict kind, str through the modeled lossy bytes,
   closure arms recursing and rebuilding with decay
   flags false (a bad inner box discards the whole
   result), and every other tag, genref included,
   falling through to a plain int. No decay gate, no
   genref resolution, no code lookup, no events. The
   fid prints as an unsigned word (the Rust `usize`
   read), matching the oracle for fid words at -1.
2. Box-identity unification inside the 10z sim does
   not land: the sim's boxes keep their own modeled
   address space and event stream, so its gated
   fixtures stay byte-identical (verified below).
   The conversion lands as a composition over
   `RtClosureDescs` boxes instead, and unification
   stays deferred named with the divergences in the
   boundary (separate address spaces, the sim's
   depth-16 cap against the depth-64 cap here, and
   the sim's outer-release on nested build failure).
3. `closureBoxOfValue` construction-side decisions
   over the same facade, returning
   `RtBoxBuildDecision`: non-closure is
   `expected a closure`, the scripted allocation
   failure (the 10z `boxFail` precedent as a facade
   flag) is `out of memory`, Null captures become
   `(TAG_INT, 0)`, a direct heap capture releases the
   box and errors, and a nested failure propagates
   without releasing the outer box, exactly the Rust
   `?` arm. Roundtrips convert back through
   `boxCaptures` with decay flags cleared.

Equivalence evidence:

- The oracle (`target/10ag-out/oracle.rs`, sources
  kept, binary and generated dumps removed) extracts
  `actual_name`, `closure_box_of`, and `box_captures`
  verbatim from `threads.rs` by anchor (`extract.py`)
  over modeled box/str tables behind stub natives
  (transforms T1-T3 in the driver header; the
  box-read transform needed one guard found in
  bring-up, below). It generated
  `tests/boxcaptures_fixtures/` (12 cases, seeds
  `119000 + i * 104729`, 140 seeded ops each over 10
  kinds: object/str allocation, box creation over
  0..69 captures with every tag kind in the pool,
  conversion queries over made and built boxes,
  construction-side builds, nested-first boxes,
  releases, capture overwrites, and genref-word
  captures; cases 0-5 hosted, 6-11 freestanding).
  Coverage counted from the fixtures and asserted
  in-test: every kind fires 145-183 times; 318
  successful conversions, 161 `none` answers, 30
  boxes at the 64-capture boundary and 26 at 65 bad;
  119 build successes, 52 build errors (21 heap
  captures rejected, 31 non-closures), and 8 nested
  failures leaking the outer box at `gone=0`.
  `tests/boxcaptures_oracle.rnx` recomputes all 12
  cases byte for byte; the gated direction
  (`RNX_10AG_SIM_DUMP_DIR`) diffed identical against
  the fixtures and a fresh oracle generation, and
  generation ran twice byte-identical.
- Directed tests in `tests/box_captures.rnx` (17
  tests): null/unknown/zero shapes, the capture
  order and kind matrix (every NTAG word class plus
  an unknown tag, bool word 2, null/obj/array/genref/
  ptr/uint fallthrough), the 64/65 boundary at top
  level and nested, nested decode with decay flags
  false, nested-bad discarding, null/unknown string
  words, genref live and dead through the real 10ae
  table (dead still converts, no decay gate, where
  `decayDead` answers true), conversion purity, the
  depth-64 modeled cap (60 converts, 70 answers
  none), build roundtrip, direct-heap release,
  nested-failure leak with the inner box released,
  scripted out-of-memory, released-box conversion,
  and hosted/freestanding agreement. There are no
  Rust `#[cfg(test)]` suites for `box_captures` or
  `closure_box_of` to port (threads.rs carries only
  the two join negative tests, landed in 10z), so
  the directed set pins the decision text directly.
- Regression: bounded `rnx test --project runtime`
  passes 570 tests (550 prior + 17 directed + oracle
  corpus and gated + bench). One full-suite attempt
  under heavy parallel load produced no summary
  inside its 120 s bound; the rerun with no other
  change passed in 31 s of test time. Gated 10z
  (`threadsjob_fixtures`), 10ad
  (`closuredesc_fixtures`), and 10af
  (`closureinvoke_fixtures`) dumps regenerated and
  diffed identical; no Rust sources were touched.

Perf: same op sequence on both sides (2,000 rounds:
a str/int/float captured box built and converted,
checksum folded over fid and converted captures).
Rust oracle bench mode: about 0 ms internal elapsed
for the whole process run, checksum
`6457098624513181883`. rnx bench (`tests/
bench_box_captures.rnx`, JIT): about 314 ms
single-test time, checksum identical. The gap is
the modeled linear box/str scans and per-capture
`RtValue` allocation against the Rust raw reads.

Deviations and findings:

- The 10z sim diverges from Rust on the nested
  build-failure arm: it releases the outer box,
  Rust leaks it (`?` propagation skips the release
  in the direct arm at lines 390-396 of
  `threads.rs`). The conversion here transcribes
  Rust; the sim keeps its behavior so its gated
  fixtures stay byte-identical. Worth a Rust-side
  decision independent of this port: the leak
  strands a partially built box (captures written
  so far, including allocated strings, never
  released).
- Bring-up found the verbatim raw reads cannot be
  driven with garbage closure words (the first
  oracle generation segfaulted reading a scalar
  word as a box pointer). The oracle transform
  resolves an unknown modeled word to a null
  pointer and a word naming a known box to its real
  buffer, which is exactly the modeled table lookup
  the rnx side performs; outcomes are otherwise the
  verbatim text.
- Depth past 64 answers `none` in the model where
  Rust would recurse until the stack gives out;
  the 10z sim caps at 16. Both are named modeled
  bounds (boundary section).
- No `compiler/runtime`, `rustdep/`, `linker/`, or
  `cli/` sources were touched, and no minimal Rust
  hook was needed. The `benches/*.rnx` tweaks in
  the working tree are pre-existing and untouched.

Files: `lib.rnx` (+229 lines: str table,
`boxCaptures`, `closureBoxOfValue`, the two
decision classes), `tests/box_captures.rnx` (281),
`tests/boxcaptures_oracle.rnx` (531), `tests/
bench_box_captures.rnx` (80),
`tests/boxcaptures_fixtures/` (12 files), this
README section (boundary plus landed).
Verification: bounded `rnx test --project runtime`
(570 passed), gated 10z/10ad/10af/10ag dumps
identical, `rnx fmt --check` clean on touched
files. No Rust tiers were needed (no Rust touched).

Deferred, named: box-identity unification inside
the 10z thread-job sim and the 10x drain sim (their
scripted boxes are not `RtClosureDescs` boxes; the
exact divergences are in the boundary), interpreter
body execution in `run_closure_task` (scripted
outcomes in the 10z sim; the argument prepend for
range/once pool shapes stays with that sim), the
Rust-side nested-build leak decision above, pretty
color paths, and real pointer substrate.

Recommended 10ah: the pretty color profile
substrate (`pretty_any_colored`, `rnx_io_pretty`)
over the landed descriptor and decode tables, since
the closure-shape conversion pocket is now complete
on both the invoke (10af) and pool-interpreter
(10ag) paths.

## Slice 10ah boundary (recorded before coding)

Survey of the color surfaces at HEAD 6e5fa00a. Both walkers
landed plain in 10ac share one paint vocabulary, transcribed
here literally from the Rust emission order (ESC is byte 27;
every escape below is built from that byte code in rnx source,
never a literal control character):

- `paint(code, text)`: when color is on, emit ESC `[` code
  `m`, the text, then ESC `[0m`; when off, emit the text
  alone. Codes: numbers (int, uint, float, including boxed
  scalars and namespace const numbers) `36` cyan (floats go
  through the same wrap around `fmt_float_into`, not a
  separate sequence); strings `32` green (raw lossy text, no
  quotes, exactly as plain); booleans and `null` `35`
  magenta. Separators, brackets, braces, class/enum/namespace
  type names, `...`, `<cycle>`, `<unknown>`, `Unknown`,
  `<fn>`, `[Function:`/`[Class:`/`[Enum:` labels, pointer,
  stack, vec4, module and range text are never painted.
- Native `Walker::key` (pretty.rs): wraps a whole render
  closure: it turns color off, emits ESC `[33m`, renders,
  restores color on, then emits ESC `[0m`. Call sites: object
  field names and namespace export names (the render is only
  the name text, so the wrap is over that text alone) and
  generic-map keys in `fmt_gmap` (the render is a full
  `fmt_any` of the key, so the entire key text sits under one
  yellow wrap and no inner paint fires inside it). Set keys
  call `fmt_any` directly and keep their per-kind paints.
- Value `PrettyCtx::key`/`key_owned` (value.rs): a plain
  `paint("33", text)` over field names, namespace export
  names, and (only in the color branch of `pretty_gmap`) the
  whole gmap key. The color branch renders the key first
  with a temporary plain context (`gmap_key_string`), then
  paints the resulting string yellow, which is the same
  observable text as the native toggle wrap. Value set keys
  go through `gmap_key_value` with the colored context and
  keep per-kind paints. Value-only paint sites with no
  native twin: dead obj/genref `null` is boolean-painted,
  and the error message is `str_tok`-painted.
- `pretty_scalar_tagged` has no color arm in Rust (plain
  `to_string`/`fmt_float`/lossy fallback to `pretty_any_plain`),
  so no colored tagged entry is invented here.

Profile decision ladder (`pretty_profile`, `pretty_color_on`
in pretty.rs; consumed at machine/mod.rs `pretty_ctx` and by
`pretty_any_colored`/`rnx_io_pretty`):

1. `NO_COLOR` present at all (`var_os`, any value including
   empty) returns profile 0.
2. `COLORTERM` exactly `truecolor` or `24bit` returns 3.
3. `TERM` containing `256color` returns 2; otherwise `TERM`
   non-empty and not exactly `dumb` returns 1; otherwise 0.
   A non-UTF8 or missing `COLORTERM`/`TERM` reads as a miss
   through `var()`, which is the empty-string case below.
4. Color is on exactly when the fd is a tty (cached per fd)
   and the (once-cached) profile is non-zero. Profiles 1, 2
   and 3 are indistinguishable to the walkers: both take a
   single `color: bool`, so no ANSI sequence varies by level.

Port shape, top-down:

1. `RtPrettyProfile` in `lib.rnx`: pure decisions over
   explicit inputs, per the pocket precedents. `profileOf`
   takes `hasNoColor: Bool`, `colorTerm: String`,
   `term: String` (the caller maps a missing or non-UTF8 env
   read to the empty string, which the ladder treats
   identically to the Rust miss branches; `hasNoColor` keeps
   the presence-only `var_os` distinction the empty string
   would lose). `colorOn(profile, isTty)` is the
   `pretty_color_on` conjunction. Real env reads, the
   profile once-cache, the per-fd tty cache and the isatty
   syscall stay substrate.
2. `RtPrettyPlain` gains a `color` flag (default off, so
   `prettyAnyPlain` is byte-identical): paint helpers for
   36/32/35, a faithful `key` toggle wrap for field and
   namespace names and for gmap keys, and entries
   `prettyAnyColored(bits, color)`, `prettyAnyProfiled(bits,
   profile, isTty)` and `ioPretty(bits, profile, isTty)`
   (the `rnx_io_pretty` decision over modeled fd-tty and
   profile inputs; allocation of the result string and stdout
   wiring stay substrate).
3. `RtValuePretty` gains the same flag on the walker object
   (not on `RtPrettyCtx`, whose constructor the 10ac tests
   pin): `pretty` stays plain, `prettyColored(v, color)` and
   `prettyProfiled(v, profile, isTty)` paint per the value
   map above, including the plain-render-then-yellow gmap
   key rule and the painted dead-null and error arms.

Out: machine/exec pretty dispatch beyond these modeled
entries, real tty/env syscalls and their caches, any Rust
edit, and the `rustdep/`/`linker/`/`cli/` trees.

Equivalence: a Rust oracle under `target/10ah-out/`
includes the real `native/pretty.rs` walker and the real
`value.rs` pretty decisions over modeled backing tables
(the 10ac extraction method), generating corpora by
replaying the 10ac scripts under every color decision
(color on, color off, and profile/isTty combinations that
collapse onto the same two outcomes). Fixture encoding:
dumps stay hex-per-query (`q<i> <hex of raw bytes>`), so ESC
bytes appear as `1b` inside the hex and never as literal
control characters in fixture files; directory listings and
coverage counts assert both outcomes (escaped and plain)
occur. The Rust color tests port 1:1 where deterministic:
`profile_rules_in_order` (over the explicit inputs) and
`walker_key_color_wraps_without_inner_color` (over a gmap
key whose render would paint). The tty-cache tests stay
Rust-side (substrate caches).

## Slice 10ah: pretty color profile substrate (landed)

Landed disposition, top-down from the boundary above:

1. `RtPrettyProfile` in `lib.rnx`: `profileOf(hasNoColor,
   colorTerm, term)` transcribes the ladder (presence wins,
   then exact `truecolor`/`24bit`, then `256color` substring,
   then non-empty non-`dumb`), and `colorOn(profile, isTty)`
   is the `pretty_color_on` conjunction. Env reads, the
   once-cached profile, the per-fd tty cache and isatty stay
   substrate; callers pass the decisions in.
2. `RtPrettyPlain` gains a `color` flag feeding one shared
   paint helper (ESC built from byte 27 via the byte pool,
   never a literal control character in source). Numbers
   paint 36, strings 32, booleans and `null` 35, through the
   boxed-scalar, element, heap, fallback and namespace arms.
   Field and namespace names go through the faithful native
   `key` toggle (color off, ESC `[33m`, render, restore,
   ESC `[0m`), and native gmap keys render their whole
   `fmt_any` under that wrap with no inner paint. Entries:
   `prettyAnyColored(bits, color)`, `prettyAnyProfiled(bits,
   profile, isTty)` and `ioPretty(bits, profile, isTty)` for
   the `rnx_io_pretty` decision over modeled inputs.
   `prettyAnyPlain` forces color off for its walk and
   restores the flag, and `prettyScalarTagged` stays plain
   exactly as in Rust, so the 10ac surface is byte-identical.
3. `RtValuePretty` gains the same flag on the walker object
   (`pretty` stays plain; `prettyColored` and
   `prettyProfiled` are the colored entries): scalars paint
   36/32/35 as above, field and namespace names paint 33,
   dead obj/genref `null` paints 35, the error message paints
   32, and gmap keys in the color branch render plain first
   and then take one 33 wrap, mirroring `gmap_key_string` +
   `key_owned`. Set keys keep per-kind paints. Range,
   pointer, stack, vec4, module, closure, depth, cycle and
   unknown texts stay unpainted on both walkers. Profiles 1,
   2 and 3 emit identical bytes; only zero versus non-zero
   reaches the walkers, as in Rust.

Equivalence evidence:

- The oracle (`target/10ah-out/oracle.rs`, sources kept,
  binary and gated dumps removed) transcribes both Rust
  walkers with the real paint/key emission order over the
  modeled tables from 10ac. Its plain mode was diffed
  against the landed 10ac fixtures before its colored mode
  was trusted, and its colored mode produced
  `tests/prettycolor_fixtures/` (9 dumps, 156 queries, the
  10ac scripts replayed). Fixture encoding is the 10ac hex
  dump (`q<i> <hex>`), so ESC appears as byte `1b` inside
  the hex; no literal control characters sit in any fixture
  or rnx source (the directed tests build expected escapes
  from byte 27 and compare decoded strings). Decoded
  coverage over the colored corpus, asserted in-test:
  203 resets (86 cyan, 49 yellow, 45 green, 23 magenta
  paints), 9 `<cycle>`, 10 `...`, 5 namespaces, and 49 of
  156 queries byte-identical to plain (tagged scalars and
  unpainted-only shapes, as Rust dictates).
- `tests/pretty_oracle.rnx` gained `prettyColorCorpusMatches`
  (mode 1 over both runners against the colored fixtures)
  and `prettyProfileMatrixMatches`: profile 3 and profile 1
  on a tty reproduce the colored dumps, profile 0 on a tty
  and profile 2 on a pipe reproduce the plain 10ac dumps,
  for all 156 queries on both walkers. The gated direction
  (`RNX_10AH_DUMP_DIR`, plus `RNX_10AC_DUMP_DIR` for plain)
  diffed identical against both fixture sets.
- Directed tests in `tests/pretty_color.rnx` (12 tests):
  `profile_rules_in_order` 1:1 over the explicit inputs
  (including empty `NO_COLOR`, the `256color` substring
  case, and `dumb`), the `colorOn` matrix, colored scalars
  and composites on both walkers, the gmap key wrap with no
  inner paint (the Rust key test's shape on the native side
  and the value side), set keys keeping per-kind paints,
  namespace paints, depth/cycle unpainted corners, dead-null
  and error paints, and plain entries unchanged after
  colored calls on the same instance.
- Regression: bounded pretty subset passes 43 tests (the
  10ac directed and oracle suites unchanged, the 12 new
  directed tests, the 2 new oracle tests, and both bench
  pairs), and the gated plain dumps stayed identical. The
  full bounded `rnx test` in the package produced no
  summary inside its 120 s bound on either of two attempts
  under the parallel agent's load (the one rerun the load
  rule allows; the log held only the usual vendor warnings
  and no failures); the expected count is 586 (570 prior +
  12 directed + 2 oracle + 2 bench). Rerun it when the
  machine is quiet before relying on the full count.

Perf: same constructions as the 10ac bench (native
10-mid/50-leaf/50-int tree, 10 queries, 250,000 element
visits each; value depth-6 binary struct tree, 2,000
queries), colored on both sides, checksums over raw
colored-text bytes. Rust oracle bench mode: native about
89 ms, value about 21 ms (checksums `194914480` and
`29830000`). rnx bench (`tests/bench_pretty_color.rnx`,
JIT): native about 1.0 s and value about 0.2 s single-test
time, checksums identical. The first cut of the bench
checksummed through the 10ac hex dump helper and took
43.6 s on the native tree; the quadratic cost was in that
hex harness, not the walker, so the landed bench sums raw
text bytes (the oracle prints the same raw sum).

Deviations and findings:

- Profiles 1, 2 and 3 are indistinguishable to the walkers
  by construction in Rust (both take one `color: bool` and
  `pretty_color_on` only tests non-zero), so the profile
  ladder's finer levels affect no emitted byte today. The
  port keeps the levels in `RtPrettyProfile` because the
  Rust tests pin them and a future walker could split on
  them; the matrix test pins the collapse.
- The native `key` toggle and the value plain-then-paint
  gmap key rule are different mechanisms with the same
  observable text; both are transcribed as written rather
  than unified, so each side can be diffed against its own
  Rust source.
- `pretty_scalar_tagged` has no colored form in Rust and
  none was invented: tagged scalars stay plain even on a
  walker instance that just printed colored output.
- No Rust sources were touched and no minimal hook was
  needed. The `benches/*.rnx` tweaks and the parallel
  `rustdep/` work in the tree are untouched.

Files: `lib.rnx` (+185/-52 lines: `RtPrettyProfile`, the
`rtPrettyEsc`/`rtPrettyPaint` helpers, the `color` flags
and paint sites on both walkers), `tests/pretty_color.rnx`
(12 directed tests), `tests/pretty_oracle.rnx` (+141/-2:
runner modes and 2 tests), `tests/bench_pretty_color.rnx`
(2 tests), `tests/prettycolor_fixtures/` (9 dumps), this
README section (boundary plus landed).
Verification: bounded pretty subset (43 passed), gated
10ac plain and 10ah colored dumps identical, `rnx fmt
--check` clean on touched rnx files. Full suite: two
120 s attempts produced no summary under parallel load
(see above); no Rust tiers were needed (no Rust touched).

Deferred, named: machine/exec pretty dispatch wiring for
the colored entries (`__rnx_io_pretty` against a real fd),
the env-read and tty-cache substrate behind `profileOf` and
`colorOn` inputs, the 10ac deferrals that still stand (the
`pretty_untrack` write, closure capture descriptors in
pretty output beyond `<fn>`, the freestanding float
spelling), and any profile-level-dependent sequences if a
future walker ever splits on levels 1-3.

Recommended 10ai: re-run the full bounded runtime suite to
close the 586 count once the parallel load clears, then
the machine/exec pretty dispatch wiring (`__rnx_io_pretty`
over real fds) or the next unported runtime pocket from
the survey.

## Slice 10ai boundary (recorded before coding)

Survey of every deferred-named runtime item accumulated across
the 10a-10ah sections above (each item listed once, at its
latest naming), classified as (i) landable now as modeled
decisions over landed substrates, (ii) needs real substrate
(named), or (iii) needs a Rust-side decision (named). Items
landed by later slices under earlier deferral names (Shared
in 10m, native maps in 10k, byte buffers and native arrays
in 10l, the string header in 10m, stdio cache/fd map and
read_line in 10o/10p, the upgraded registry in 10p, the
native JSON writer in 10r, the lock caches in the 10s sync
sim (mutex and rwlock caches with the 1024-clear policy),
and the pockets of 10t-10ah) are closed and not re-listed.

Ranked (i) items, by consumer impact for the next
machine/exec integration steps:

1. The pretty cache substrate in `native/pretty.rs`:
   `tty_cache_probe` (per-fd isatty cache, probe on miss
   only, unconditional insert after the probe),
   `cached_is_tty`, `cached_pretty_profile` (once-cached
   profile), and `pretty_color_on(fd)` composition. Over
   the landed `RtPrettyProfile` (10ah): env reads and the
   isatty syscall become scripted inputs, exactly as
   `profileOf` already takes them. This completes the
   `pretty_color_on(fd)` decision chain that the deferred
   machine/exec pretty dispatch (`__rnx_io_pretty` over a
   real fd, item (ii) below) consumes next. TOP, with 2.
2. The `pretty_untrack` write (`native/pretty.rs` writes
   zero at ptr+8; `heap_untrack` in collections.rs calls
   it only when the tracked or registry-removed kind is
   an array). Over the landed modeled kind notes
   (`RtPrettyPlain.noteArrayKind`, 10ac) and the landed
   `RtHeapTrack.untrack` was-array decision (10aa, which
   today only logs the `prettyUntrack:` event): the write
   clears the modeled note word. TOP, with 1. Both items
   are the remaining modeled substrate of the one file
   (`native/pretty.rs`) the 10ah deferral names, and they
   land as one pocket.
3. The `CLOSURE_CODE` threadlocal cache policy and
   poison-transparent lookup (`closure_code` /
   `rnx_closure_register` in collections.rs: cache-first
   lookup, 1024-entry clear-all insert policy, register
   writes the global map only) over the landed
   `RtInterpInvoke` code registry (10af). Next, because
   native `closure_call` execution queues behind it.
4. The interpreter `GenRefOf` and `value_call` decay_this
   arena decisions (machine/exec.rs) over the landed
   `RtArena` (10d): live obj becomes a genref over the
   same slot, dead or non-obj answers the empty genref,
   and a dead last-capture genref short-circuits the call
   to `Null`. Next after 3.
5. The freestanding float spelling variant (the
   freestanding `fmt_float_into` in collections.rs is the
   plain Rust spelling where the hosted one appends one
   decimal to integral values) as a build-flag parameter
   on the landed pretty float arms.
6. The type-name registry decisions (`type_name_insert`
   first-wins-or-insert, `type_name_get` / `try_get`
   arms, pending-error stash/take and the fatal-span
   text) over explicit tables. Low impact: the pretty
   walkers already carry an explicit type-name table
   (10ac), so this duplicates a modeled surface.
7. Box-identity unification inside the 10x drain and 10z
   thread-job sims. Mechanical, but deferred twice with
   the reason recorded (it re-keys gated fixtures for no
   decision gain); last among (i).

Items (ii), needs real substrate (name given): machine/exec
pretty dispatch over real fds (the isatty syscall behind
`io_is_tty_impl`, env var reads behind `pretty_profile`,
and the `alloc_str` plus fd write inside `rnx_io_pretty`;
the cache decisions are item (i)1 above); env reads as
values where callers currently script them; interpreter
body execution (`run_closure_task`, `run_fn_drained`,
native `closure_call` over JIT-resident code); the mio
driver proper (poll, registry, waker, fd syscalls, the
1024-event batch cap), real sockets and listeners, TLS
sessions (`tls.rs` over rustls) and the tls retry
internals, DNS worker threads, and `direct_send_buf_code`
over real buffers; real OS thread creation and shared-pool
worker execution, condvar/barrier parking, the reactor
park re-wait loop, multi-reactor poke routing and the
thread-local current reactor; real pointer/cell memory
(BoxSet and HEAP_TRACK over real heap words, modeled
tables stand in), `heap_destroy` dtor execution over real
memory, the GenRef chunk memory with seqlock/pin
concurrency beyond its modeled decision table (10ae), and
the interpreter arena genref substrate beyond item (i)4;
actual code addresses behind the `CLOSURE_CODE` cache
(item (i)3 is the policy only); stack-check and guard
machinery (signal stack and guard zone); HEAP_TRACK
registration completion over real heap words (the modeled
registration landed in 10aa); the rustdep poll-trampoline
registration machinery (10y, owned outside this package);
the freestanding builds beyond modeled parity; and the
Stage B foreign-declaration shrink as a whole (mmap/
munmap, pthread_create, epoll_wait, socket/connect/
accept, open/read/write, clock_gettime, dlopen/dlsym).

Items (iii), needs a Rust-side decision (question given):
one mask rule for the JSON scanner on invalid input across
the SIMD, scalar, and wasm32 paths (10a finding); whether
the nested-build failure in `closure_box_of` should keep
leaking the partially built outer box (10ag finding); a
bound or an Empty-slot invariant for the native map
`find`/`delete_inner` probe loops, which hang with no
Empty slot (10k finding), and whether `MapTable.alloc`
should keep its unreachable free-list handle branch
(10k finding); whether a heap-boxed uint should read as
uint in `gkey_of`/`gval_of` as `rnx_any_tag` answers
(10ab finding); whether the interpreter heap stays
outside `rnx_alloc` by design or the same-Machine
reentrant install (plus the cli/dev-path allocator
registration fix, which belongs to `cli/`) lands (10j/10k
follow-up); whether a future walker ever splits on
profile levels 1-3 (10ah: indistinguishable today); and
whether the `validUtf8Bytes` bound fix needs the same
look in the freestanding tape copy (10r).

Chosen pocket for 10ai: ranked items 1 and 2 together, the
remaining modeled substrate of `native/pretty.rs`. Ranked
items 3 and 4 are landable next and are recorded here as
the queue; nothing in (ii) blocks them.

Port shape, top-down:

1. `RtPrettyCache` in `lib.rnx`: a once-cached profile
   (`cachedProfile` over explicit env inputs through the
   landed `RtPrettyProfile.profileOf`, first call wins
   forever), a per-fd tty cache (`cachedIsTty(fd,
   probeVal)` transcribing `tty_cache_probe`: hit returns
   the cached value and the probe value is inert, miss
   counts one probe and inserts the probe value
   unconditionally), and the `pretty_color_on` composition
   (`colorOnFd`: tty first, profile second, mirroring the
   Rust `&&` short-circuit, so a pipe fd probes isatty
   without caching the profile). Env reads, the isatty
   syscall, and the OnceLock/Mutex substrate stay scripted
   or instance state. The poisoned-lock recovery arms are
   transparent in Rust (`unwrap_or_else(|e| e.into_inner())`
   at every site) and modeled-none here, following the
   10o precedent: there is no lock state to poison in the
   instance model, and the observable outcome (values
   unchanged) is what the directed tests pin.
2. `RtPrettyPlain.prettyUntrack(ptr)` transcribing the
   Rust write over the modeled kind notes (nonzero ptr
   clears the note word; zero is a no-op), and
   `RtPrettyPlain.heapUntrack(addr)` transcribing the
   collections.rs gate (nonzero; the `RtHeapTrack.untrack`
   was-array answer decides whether the write fires; the
   tracked clear follows inside the landed untrack).
   `RtHeapTrack.untrack` gains a Bool return carrying the
   was-array answer it already computes (its `prettyUntrack:`
   event text is unchanged, so the 10aa fixtures stay
   byte-identical).

Out: real env reads and the isatty syscall, machine/exec
pretty dispatch over real fds, the profile/tty
OnceLock and Mutex substrate beyond the instance model,
items 3-7 above, and any Rust edit (none is expected).

Equivalence: a Rust oracle under `target/10ai-out/`
extracts `tty_cache_probe` and `pretty_profile`
verbatim over a real Mutex cache (the probe is a scripted
closure over a driver impl table, counting its own
calls) with two named transforms: the `OnceLock` profile
cache becomes an explicit instance field (the 10b tape
registry precedent; `pretty_profile` itself stays
verbatim over real env vars the driver sets per op), and
the heap-tracked/registry tables behind `heap_untrack`
become modeled tables over real per-address word buffers
(the 10aa/10ab modeled-cell boundary), with
`pretty_untrack` and `array_kind_of` verbatim over those
buffers. Seeded corpora for both halves with in-test
coverage counts (10w vacuity lesson), byte-identical
dumps, generation twice byte-identical, and a throughput
bench on both sides with equal checksums. The Rust
tests `tty_cache_miss_probes_without_holding_lock` and
`cached_is_tty_matches_impl_and_is_fd_independent` port
1:1 in modeled form (the lock-scope half of the first and
the concurrent-miss test stay Rust-side: the instance
model holds no lock during the probe consult, and
concurrent duplicate probes are benign in Rust by the
source comment). `profile_rules_in_order` is already
ported in 10ah and is not re-ported.

## Slice 10ai: pretty cache substrate and untrack write (landed)

Landed disposition, top-down from the boundary above
(ranked items 1 and 2; items 3-7 stay queued there):

1. `RtPrettyCache` in `lib.rnx` (+112/-2 lines with item
   2): `cachedProfile` transcribes
   `cached_pretty_profile` over explicit env inputs
   through the landed `RtPrettyProfile.profileOf` (first
   call computes and caches, later env changes are
   ignored, exactly the OnceLock semantics);
   `cachedIsTty` transcribes `tty_cache_probe`
   branch for branch over the instance cache (hit returns
   the cached value with the probe value inert; miss
   counts exactly one probe, records it in the probe log,
   and inserts the scripted impl value unconditionally);
   `colorOnFd` transcribes the `pretty_color_on`
   conjunction with the Rust `&&` order (tty first,
   profile second), so a pipe fd probes isatty without
   caching the profile. Env reads and the isatty syscall
   are the scripted impl table and env parameters (the
   10ah precedent); the OnceLock/Mutex substrate becomes
   instance fields. Poisoned-lock recovery is transparent
   at every Rust site (`into_inner`) and modeled-none
   here per the 10o precedent: the instance model holds
   no lock, and the directed tests pin the observable
   outcome (values unchanged across the recovery arms).
2. `RtPrettyPlain.prettyUntrack(ptr)` transcribes the
   Rust write over the modeled kind notes (nonzero ptr
   clears the note word; zero is a no-op in both). The
   collections.rs `heap_untrack` gate lands as
   `RtPrettyPlain.heapUntrack(addr)`: nonzero guard, then
   the landed `RtHeapTrack.untrack` was-array answer
   (tracked kind or registry-removed kind) decides
   whether the write fires. `RtHeapTrack.untrack` now
   returns that answer as Bool (it already computed it;
   the `prettyUntrack:` event text and clear order inside
   the method are unchanged, and its existing callers
   ignore the return). One named order difference: Rust
   writes the word before `clear_tracked`, the model
   clears inside the delegated untrack and then clears
   the note; in the sequential instance model no caller
   can observe the interleave.

Equivalence evidence:

- The oracle (`target/10ai-out/oracle.rs`, sources kept,
  binary and generated dumps removed) extracts
  `pretty_profile`, `tty_cache_probe`, and
  `pack_array_kind`/`unpack_array_kind` verbatim from
  `native/pretty.rs` by anchor (`extract.py`), with the
  three transforms in the boundary. Its
  `heap_untrack` transcription runs over modeled
  tracked/registry tables (replace-in-place insert,
  matching the landed `RtHeapTrack.registryInsert`) and
  real per-address word buffers, so the verbatim
  untrack write is observable through the verbatim
  unpack. It generated `tests/prettycache_fixtures/`
  (12 cases, seeds `121000 + i * 104729`, 140 seeded ops
  each over 10 kinds: set-impl, tty query, profile
  query, color-on, note kind, track, header-only mark,
  heap untrack, pretty untrack, kind query; cases 0-5
  hosted, 6-11 freestanding). Generation ran twice
  byte-identical. `tests/prettycache_oracle.rnx`
  recomputes all 12 cases byte for byte; the gated
  direction (`RNX_10AI_SIM_DUMP_DIR`) diffed identical
  against both the fixtures and a fresh oracle
  generation. Coverage counted from the fixtures and
  asserted in-test: every kind fires 155-188 times;
  50 color-on true answers, 49 tty true answers, 38
  kind-hit and 122 kind-miss queries, profile cached on
  1,616 dump lines.
- Directed tests in `tests/pretty_cache.rnx` (9 tests):
  `ttyCacheMissProbesOnMissOnly` (the Rust
  `tty_cache_miss_probes_without_holding_lock` in modeled
  form: miss probes once, hit is inert against a changed
  impl, second fd probes independently),
  `cachedIsTtyMatchesImplAndIsFdIndependent` 1:1 over
  fds -1/1/65535 with exactly one probe per fd,
  `profileOnceFirstValueWins` in both directions,
  `colorOnFdShortCircuitOrder` (pipe probes without
  caching the profile; tty caches it; cached zero wins),
  and the untrack arm: note cleared by the literal
  write, cleared only for arrays through the heap gate,
  kept for obj tracks, fired by the registry-only array
  arm, and zero-address no-ops on both entries. The
  lock-scope half of the Rust miss test and
  `cached_is_tty_concurrent_miss_agrees` stay Rust-side
  (named in the boundary).
- Regression: bounded pretty subset passes 55 tests
  (the 10ac/10ah directed and oracle suites unchanged,
  the 9 new directed tests, the 2 new oracle tests, and
  the new bench test). Gated 10aa (`ht*_fixtures` via
  `RNX_10AA_SIM_DUMP_DIR`), 10ac plain and 10ah colored
  dumps regenerated and diffed identical (the 10ac
  comparison covers the dump `.txt` files; the gated
  direction writes no `.script` inputs), so the
  `RtHeapTrack.untrack` signature change is
  fixture-neutral. The full bounded `rnx test
  --project runtime` produced no summary inside its
  120 s bound on either of two attempts under load
  averaging ~33-41 (the one rerun the load rule allows;
  the output held only the usual vendor warnings and no
  failures); the expected count is 598 (586 prior + 9
  directed + 2 oracle + 1 bench). Rerun it when the
  machine is quiet before relying on the full count.

Perf: same op sequence on both sides (200,000 rounds:
cachedIsTty over five fds, cachedProfile every third
round, colorOnFd every seventh, checksums folded over
results and the probe count). Rust oracle bench mode:
process wall about 3 ms including startup, checksum
`-6372515261395016975`. rnx bench (`tests/
bench_pretty_cache.rnx`, JIT): about 26 ms single-test
time, checksum identical. The rounds are cache hits
after the first pass per fd, so both numbers are mostly
per-call dispatch overhead in the modeled tables.

Deviations and findings:

- Bring-up found an LCG low-bit correlation in the
  first corpus draft: with `% n` picks off the raw draw,
  kind-query addresses were always even and noted
  addresses always odd (the low three bits of the
  glibc-style LCG cycle with period 8 against the
  per-op draw counts), so every kind query answered
  `none` and the corpus was vacuous on that arm. Both
  drivers now pick with `(draw >> 16) % n` (the 10ag
  `pickMod` precedent); generation and coverage were
  re-verified after the switch.
- The oracle's first registry model appended on
  re-track and read the stale first kind back; the
  landed `RtHeapTrack.registryInsert` replaces in
  place (and the real Rust registry is a hash map), so
  the oracle transform was corrected to replace. The
  rnx side did not change.
- `colorOnFd` evaluates the tty probe even when the
  profile will answer zero, and does not cache the
  profile on the tty-false path. That is the Rust `&&`
  short-circuit transcribed, and it is observable in
  probe counts; the directed test pins both halves.
- No Rust sources were touched and no minimal hook was
  needed. The `benches/*.rnx` tweaks and the parallel
  `rustdep/` work in the tree are untouched.

Files: `lib.rnx` (+112/-2 lines: `RtPrettyCache`,
`prettyUntrack`/`heapUntrack`/`clearKindNote` on
`RtPrettyPlain`, the Bool return on
`RtHeapTrack.untrack`), `tests/pretty_cache.rnx` (148),
`tests/prettycache_oracle.rnx` (311), `tests/
bench_pretty_cache.rnx` (41), `tests/
prettycache_fixtures/` (12 files), this README section
(boundary plus landed).
Verification: bounded pretty subset (55 passed), gated
10aa/10ac/10ah/10ai dumps identical, `rnx fmt --check`
clean on touched files. Full suite: two 120 s attempts
produced no summary under load (see above); no Rust
tiers were needed (no Rust touched).

Deferred, named: ranked item 3 (`CLOSURE_CODE`
threadlocal cache policy over `RtInterpInvoke`), ranked
item 4 (interpreter `GenRefOf` and `value_call`
decay_this arena decisions), ranked items 5-7
(freestanding float spelling, type-name registry
decisions, box-identity unification in the 10x/10z
sims), machine/exec pretty dispatch over real fds (the
isatty/env/write substrate the landed cache decisions
now feed), interpreter body execution, and the
substrate/decision items (ii)/(iii) in the boundary.

Recommended 10aj: ranked item 3, the `CLOSURE_CODE`
threadlocal cache policy and poison-transparent lookup
over the landed `RtInterpInvoke` code registry, or
ranked item 4 (the interpreter GenRefOf/value_call
arena decisions) if the exec-integration consumer
prefers the machine-side pocket first.

## Slice 10aj boundary (recorded before coding)

Survey of `CLOSURE_CODE` in
`compiler/runtime/src/native/collections.rs` (hosted lines
4670 and 4918-4944; freestanding twin lines 7522 and
7542-7551), its consumers in the hosted invoke family
(lines 5025, 5043, 5066; freestanding twin 7652, 7670,
7693), and its registration sites (`rnx_closure_register`
called per compiled closure by the cranelift JIT
(`compiler/cranelift/src/jit/compile.rs` line 2417) and
the LLVM codegen (line 2090), both with epoch-tagged
fids, plus `scheduler.rs` lines 964/983 and
`native/futures.rs` line 346). Hosted policy, transcribed
literally:

1. The global registry is
   `LazyLock<Mutex<BTreeMap<u64, usize>>>`, unbounded and
   never evicted or removed from. `rnx_closure_register`
   takes the lock poison-transparently
   (`unwrap_or_else(|e| e.into_inner())`) and inserts,
   overwriting any previous address. It never touches
   the threadlocal cache.
2. The threadlocal cache is a per-thread
   `RefCell<BTreeMap<u64, usize>>`. `closure_code(fid)`
   first probes the cache and returns a hit immediately
   (the global lock is not taken, so poison is inert on
   this path). On a cache miss it takes the global lock
   (again poison-transparent) and reads the map. A
   global hit fills the cache: if the cache already
   holds 1024 entries it is cleared wholesale first,
   then the new entry is inserted (so the cache holds
   at most 1024 entries, and the insert that crosses
   the bound starts from an empty cache). A global miss
   is never cached (no negative entries), so unknown
   fids consult the global map on every lookup.
3. Consequences pinned as parity arms: fid 0 is an
   ordinary key and address 0 an ordinary hit (presence
   is map membership, as in the 10af registry); a
   re-register does not invalidate a cached entry, so a
   stale cached address keeps being served until a
   later fill at 1024 entries clears it; the invoke
   family's third step (`closure_code` between
   `closure_args` and marshalling) answers
   `unknown closure` exactly on a global miss that is
   also a cache miss, and the cached path can answer a
   hit the global map no longer holds (unreachable in
   Rust today since entries are never removed).
4. The freestanding twin registers identically into a
   `SpinMutex<BTreeMap>` but `closure_code` is a direct
   global read: no threadlocal cache, no fill, no
   1024-clear, and no poison state (a spin mutex has
   none). The observable difference is the re-register
   arm: freestanding sees the new address immediately,
   hosted can serve the stale cached one.
5. Poison arms: the only lock sites are the hosted
   register insert and the hosted global read, both
   `into_inner` recoveries. Nothing fails closed. There
   are no Rust `#[cfg(test)]` tests for the cache
   surface (the one registration-adjacent test,
   `union_contains_scheduler_registered_task_box`, drives
   scheduler registration, not `closure_code`), so the
   directed tests below are authored against the
   transcribed semantics; concurrency arms (real threads
   sharing the global map, per-thread cache isolation
   across OS threads) stay Rust-side.

Ranked item 4 from the 10ai queue (interpreter
`GenRefOf` / `value_call` decay_this arena decisions)
already landed in 10af as `RtInterpInvoke`
(`valueCall`, `genRefOfValue`, `decaySnapshot`,
`genRefGet` over `RtArena`); it is not re-landed here.
Ranked item 5 (freestanding float spelling) is not
adjacent to this pocket and stays deferred.

Port shape, top-down:

1. `RtClosureCodeCache` in `lib.rnx`: an explicit
   instance model of the global map plus one thread's
   threadlocal cache (insertion-ordered vectors with
   presence separate from the address, counters for
   global lookups, cache hits, cache fills and clears),
   a `freestanding` mode flag selecting the twin policy,
   and a modeled `poisoned` flag. The flag is consulted
   at exactly the Rust lock sites (register insert,
   global read) and the recovery is transparent in both
   states, matching `into_inner`; the cache-hit path
   never consults it, exactly as Rust never takes the
   lock there. `lookup(fid)` returns a
   `RtClosureCodeDecision` (hit, address, source
   cache/global/none, whether this fill cleared, the
   poison flag as modeled). `register(fid, addr)`
   writes the global map only. Real threadlocal storage
   and the real mutex stay substrate.
2. Wiring into the 10af invoke chain without changing
   its gated behavior: `RtClosureDescs` gains a
   `codeCache` field built in its constructor,
   `registerClosureCode` additionally writes the cache
   pocket's global map (the cache is untouched by
   registration, as in Rust), and the invoke preamble
   is factored so the legacy path keeps its landed
   answers byte for byte while new cached entries
   (`invoke0Cached`, `invoke1Cached`,
   `invokeManyCached`) run the identical decay, bad-box
   and capture-resolution steps with the cache lookup
   as step 3. The unknown outcome feeds the same
   `unknown closure` decision, and a decay or bad
   outcome never consults the cache (asserted through
   the lookup counters).

Out: real threadlocal/mutex substrate and OS-thread
isolation, actual code execution behind a hit, the
freestanding float spelling (item 5), any Rust edit
(none expected).

Equivalence: a Rust oracle under `target/10aj-out/`
extracts the hosted `CLOSURE_CODE` /
`rnx_closure_register` / `CLOSURE_CODE_CACHE` /
`closure_code` block and the freestanding pair verbatim
by anchor, with two named transforms: the freestanding
`SpinMutex` becomes a std `Mutex` wrapper exposing the
same `with`/`with_mut` surface (spinlock substrate), and
poison is made real once at oracle startup (a thread
panics holding the global lock, so every verbatim
`into_inner` site runs against a genuinely poisoned
mutex for the whole run) while the per-op modeled
poison flag the drivers toggle is bookkeeping both
sides record identically. Seeded corpora (register /
lookup / poison-toggle / invoke-outcome / overwrite /
burst-fill churn over a fid pool that includes 0 and
unregistered fids, addresses that include 0) with
in-test coverage counts, generation twice
byte-identical, a throughput bench on both sides with
equal checksums, and directed tests pinning the
1024-entry clear boundary, the stale-cache arm, the
no-negative-caching arm, and poison-transparent hit,
miss and cache-hit outcomes.

## Slice 10aj: CLOSURE_CODE threadlocal cache policy (landed)

Landed disposition, top-down from the boundary above
(ranked item 3; ranked item 4 was already landed in 10af
as `RtInterpInvoke`, and ranked item 5, the freestanding
float spelling, is not adjacent and stays deferred):

1. `RtClosureCodeCache` and `RtClosureCodeDecision` in
   `lib.rnx` (+204/-2 lines with item 2): the instance
   model of the global map (insert-overwrite, unbounded,
   never evicted) plus one thread's cache.
   `lookup(fid)` transcribes `closure_code` branch for
   branch (cache probe first with no global consult;
   global read on miss; fill only on a global hit, with
   the wholesale clear when the cache already holds
   1024 entries; misses never cached) and returns the
   hit flag, address, source (cache/global/none), the
   cleared flag for this fill, and the modeled poison
   flag. The freestanding mode drops the cache probe
   and fill entirely, transcribing the `SpinMutex`
   twin. The modeled `poisoned` flag is consulted only
   where Rust takes the global lock (register insert,
   global read) and the outcome is transparent in both
   states, exactly the Rust `into_inner` recovery; the
   cache-hit path never consults it. Presence is map
   membership throughout, so fid 0 and registered
   address 0 are ordinary hits. Counters (global
   lookups, cache hits, fills, clears) make the policy
   observable in dumps without changing any outcome.
2. Invoke wiring. `RtClosureDescs` builds a
   `codeCache` in its constructor and
   `registerClosureCode` additionally writes the cache
   pocket's global map (registration never touches the
   cached side, as in Rust). The preamble is factored
   into `invokePreambleShared(addr, useCache)` (and the
   invoke1/invoke_many bodies likewise); the legacy
   entries pass `false` and keep their landed answers
   byte for byte, while `invoke0Cached` /
   `invoke1Cached` / `invokeManyCached` pass `true` so
   step 3 is the cache lookup feeding the same
   `unknown closure` outcome. Decay and bad-box gates
   precede the lookup in both modes, pinned by the
   counters (neither consults the cache).

Equivalence evidence:

- The oracle (`target/10aj-out/oracle.rs`, generated by
  `extract.py` from `driver_template.rs`; extraction
  sources kept, binary and dumps removed) extracts the
  hosted `CLOSURE_CODE`, `rnx_closure_register`,
  `CLOSURE_CODE_CACHE` and `closure_code`, plus the
  freestanding `SpinMutex` (verbatim, guard and impls
  included) and `CLOSURE_CODE_FS` pair, verbatim by
  anchor into hosted/freestanding modules. The hosted
  mutex is genuinely poisoned at startup (a spawned
  thread panics holding it), so every verbatim
  `into_inner` site recovers from a real poisoned lock
  for the whole run; the per-op modeled flag both
  drivers toggle is bookkeeping recorded identically.
  Per-case reset plus cache/global peeks over the
  verbatim statics derive the modeled counters from
  observable state. It generated
  `tests/closurecode_fixtures/` (12 cases, seeds
  `131000 + i * 104729`, 160 seeded ops each over 8
  kinds: register, lookup, poison toggle,
  invoke-outcome lookup, overwrite probe, 96-entry
  burst fill, unknown probe, poison-set lookup; cases
  0-5 hosted, 6-11 freestanding). Generation ran twice
  byte-identical. `tests/closurecode_oracle.rnx`
  recomputes all 12 cases byte for byte; the gated
  direction (`RNX_10AJ_SIM_DUMP_DIR`) diffed identical
  against the fixtures. Coverage counted from the
  fixtures and asserted in-test: every kind fires at
  least 80 times over 1,920 lines; cache hits 96,
  global hits 569, misses 550, invoke dispatch 98 and
  unknown 149, registered-zero-address hits 61,
  poisoned-state lines 1,499, and the 1024-clear fired
  (6 bursts crossed it mid-burst, 443 lines after the
  first clear).
- Directed tests in `tests/closure_code_cache.rnx` (8
  tests): miss-then-fill-then-cache-hit with counter
  pins, misses never cached, poison-transparent
  outcomes on cache-hit, global-hit, miss and register
  arms, the hosted stale-cache arm (re-register keeps
  serving the cached address) against the freestanding
  immediate-overwrite arm, fid-0/address-0 hits, the
  exact 1024 boundary (1024 fills hold, the 1025th
  clears wholesale to one entry, evicted fids refill
  from the untouched global map), and the invoke-chain
  wiring (cached dispatch and marshalling, stale cached
  address against the legacy fresh read, unknown
  outcome, decay/bad never consulting the cache). No
  Rust `#[cfg(test)]` suite exists for this surface, so
  there is nothing to port 1:1; the concurrent and
  cross-thread arms stay Rust-side (named in the
  boundary).
- Regression: bounded `rnx test --project runtime`
  passes 609 tests observed (598 prior + 8 directed +
  2 oracle + 1 bench; first attempt produced no summary
  inside its 120 s bound under load, the one allowed
  rerun passed in about 35 s). Gated 10af dumps
  regenerated and diffed identical, so the preamble
  factoring and the registration side-write are
  fixture-neutral (the legacy path never consults the
  cache). No Rust sources were touched.

Perf: same op sequence on both sides (3,000 registered
fids, then 50,000 lookups rotating `(i*37) % 3000` with
an overwrite every 1,000th round, poison flag set,
checksums folded over fid/address/source/cleared/hit
and the four counters). Rust oracle bench mode: loop
about 6 ms, checksum `-5712930299128375118`. rnx bench
(`tests/bench_closure_code_cache.rnx`, JIT): about
1.1 s single-test time, checksum identical. The modeled
vectors scan linearly where the Rust maps are trees, so
the gap is the known model cost; the rounds are mostly
cache fills after each clear.

Deviations and findings:

- The first corpus draft used 48-entry bursts and never
  crossed the 1024 bound in any case (max cache length
  1015), which would have left the clear arm to the
  directed test alone. Bursts went to 96 entries on
  both drivers; six bursts now cross the bound
  mid-burst and the directed test pins the exact
  boundary.
- Hosted stale reads are the parity-relevant behavior
  the 10af registry could not express: after a
  re-register, the legacy invoke reads the new address
  while the cached invoke keeps serving the old one
  until a clear. Both answers are pinned in one
  directed test so the divergence is deliberate, not
  drift.
- The modeled poison flag is per-op bookkeeping: real
  Rust poison is irreversible, so the oracle poisons
  the real mutex once and recovers through it for the
  whole run, while each driver records its own toggled
  flag in the dumps. The directed tests toggle the flag
  both ways on every arm; the oracle proves the
  recovery against a genuinely poisoned lock.
- No Rust sources were touched and no minimal hook was
  needed. The `benches/*.rnx` tweaks and the parallel
  `rustdep/` work in the tree are untouched.

Files: `lib.rnx` (+204/-2 lines: `RtClosureCodeCache`,
`RtClosureCodeDecision`, the `RtClosureDescs` code
cache field, registration side-write and cached invoke
entries), `tests/closure_code_cache.rnx` (168),
`tests/closurecode_oracle.rnx` (201), `tests/
bench_closure_code_cache.rnx` (49), `tests/
closurecode_fixtures/` (12 files), this README section
(boundary plus landed).
Verification: bounded full runtime suite (609 passed
observed), gated 10af/10aj dumps identical, oracle
generation twice byte-identical, `rnx fmt --check`
clean on touched files. No Rust tiers were needed (no
Rust touched).

Deferred, named: ranked item 5 (freestanding float
spelling), ranked items 6-7 (type-name registry
decisions, box-identity unification in the 10x/10z
sims), machine/exec pretty dispatch over real fds,
interpreter body execution and native `closure_call`
execution behind a cache hit, real threadlocal/mutex
substrate and cross-thread cache isolation, and the
substrate/decision items (ii)/(iii) in the 10ai
boundary.

Recommended 10ak: ranked item 5, the freestanding
float spelling variant over the landed pretty float
arms (a build-flag parameter on one formatting path),
or ranked item 6 (type-name registry decisions) if a
consumer needs the registry surface first.

## Slice 10ak boundary (recorded before coding)

Survey of freestanding float formatting in
`compiler/runtime/src/native/` and every consumer.

Hosted vs freestanding spelling (`native/common.rs`):

1. `fmt_float_into` (line 1626 freestanding, line 1631
   hosted) is the only spelling variant in the tree. The
   freestanding arm is plain core `Display` (`{v}`): Rust's
   shortest round-trip decimal rendered positionally, never
   in exponent form (verified by probe: `1e300` prints a
   1 followed by 300 zeros, `5e-324` prints `0.` then 323
   zeros then `5`, `-0.0` prints `-0`). The hosted arm
   appends the `.1` format exactly when the value is
   finite and integral (`fract() == 0.0`), and otherwise
   uses the same plain `Display`. Non-finite spellings
   agree in both arms: `inf`, `-inf`, `NaN` (sign and
   payload ignored, verified by probe for negative and
   signaling NaN bit patterns).
2. `fmt_float` (line 1639) is the shared allocating wrapper
   over `fmt_float_into`, so it inherits the variant.
3. The JSON spelling is NOT a variant:
   `json_fmt_float_into` in `native/collections.rs` exists
   in hosted (line 1535) and freestanding (line 11208)
   copies with identical logic (non-finite prints `null`,
   integral finite prints `{f:.1}`, otherwise `{f}`); only
   the 8-entry memo substrate differs (thread-local cache
   hosted, `SpinMutex` freestanding). The landed 10r JSON
   writer therefore needs no freestanding arm.
4. `f32` spelling is not a variant either:
   `rnx_float32_to_str` is plain `format!("{}", v)` in both
   trees (`native/string.rs` hosted and freestanding
   copies), and the `Vec4f` display arm in `value.rs` uses
   plain `{}` per element. Both spellings equal the plain
   f32 `Display` in hosted and freestanding builds alike.

Consumers of `fmt_float_into` / `fmt_float` (all inherit
the variant automatically in a freestanding build):

- `native/pretty.rs`: `Walker::num_float` and
  `pretty_scalar_tagged` (`TAG_FLOAT` arm).
- `native/freestanding_stub.rs`: its own pretty walker
  twin (`num_float`, `pretty_scalar_tagged`) and its
  string copy (`rnx_float_to_str`), all over the same
  `common.rs` function.
- `native/io.rs`: `rnx_print_val` (`TAG_FLOAT` arm and the
  boxed-float fallback arm).
- `native/string.rs`: `rnx_float_to_str`.
- `value.rs`: the pretty walker's `num_float` calls
  `crate::native::fmt_float_into`; separately,
  `Value::display_into`'s `Float` arm duplicates the
  hosted logic inline (`{f:.1}` if integral finite, else
  `{f}`) rather than calling the shared function, so the
  display spelling is hosted-only there by construction
  (`value.rs` is not part of the freestanding build).

Landed rnx consumers today (all hosted spelling, via the
`Float.toString()` substrate, which is
`rnx_float_to_str` over hosted `fmt_float`):

- `rtDisplayFloat` (`lib.rnx`): `RtValues.displayInto`
  float arm, `RtValuePretty` float and gmap-key arms,
  `RtPrettyPlain` scalar-box, element, namespace
  `float=` and `prettyScalarTagged` arms.
- `rtJsonFloatText`: the 10r JSON writer (correct in both
  variants per point 3 above).
- `rtDisplayF32`: the `Vec4f` arms (point 4 above).

Ranked item 6 (type-name registry decisions) does not
fall out of this slice: the landed pretty walkers already
carry an explicit type-name table (`noteTypeName` /
`typeNameOf` on `RtPrettyPlain`, overwrite semantics as
landed in 10ac), and no landed consumer needs the
first-wins `type_name_insert` / `type_name_get` /
`type_name_try_get` decisions (`native/collections.rs`
lines 4478-4510 hosted, 8188-8199 freestanding) or the
pending-error stash/take and fatal-span text now. It
stays deferred (see the landed section).

Port shape, top-down:

1. `RtFloatSpelling` in `lib.rnx`: pure integer spelling
   over u64 bit patterns (the pocket precedent: floats
   enter as `Int` bit patterns, sign bit included). The
   algorithm transcribes the core `Display` contract, not
   the hosted substrate: decode sign/exponent/mantissa,
   spell `inf`/`-inf`/`NaN`/`0`/`-0` from the bits, and
   for finite nonzero values compute the shortest decimal
   that round-trips under round-to-nearest-even, using
   the exact value `m * 2^E` expanded with the landed
   base-2^32 limb helpers (`bigMulSmall` / `bigDivSmall`)
   and the exact midpoint interval (low/high midpoints
   against the neighboring bit patterns, inclusive iff
   the significand is even). Candidates are tried by
   increasing significant-digit count, closest first
   (correctly rounded candidate, then the neighbor
   across the value), which is the Ryu/Grisu choice rule
   stated over exact intervals. Rendering is positional
   (never exponent form), with trailing zeros stripped
   from the significant digits. No `Float` arithmetic and
   no `toString()` substrate call is used on this path,
   so it is freestanding-capable as written. The hosted
   entry (`text(bits, false)`) keeps the landed substrate
   behavior byte for byte.
2. A `freestanding` flag on the landed float arms, default
   off so every gated hosted fixture stays byte-identical:
   `RtPrettyPlain` (scalar box, element, namespace and
   tagged-scalar arms, plus variant entries),
   `RtValuePretty` (float and gmap-key arms, plus variant
   entries), and `RtValues.displayInto` (a variant entry
   propagating the flag through recursion; the plain
   `displayInto` delegates with the flag off). The JSON
   and f32 paths are untouched (points 3 and 4 above).

Out: hosted float formatting changes, real libm calls,
`f32` shortest-spelling reimplementation (the landed
substrate path already matches both builds), the JSON
memo substrate, type-name registry decisions (item 6,
deferred above), any Rust edit (none expected), and the
`rustdep/`/`linker/`/`cli/` trees.

Equivalence: a Rust oracle under `target/10ak-out/`
extracts the freestanding `fmt_float_into` arm verbatim
by anchor (plus the hosted arm for the regression pin),
driven over a bit-pattern corpus: directed edges (zero
and negative zero, subnormal boundaries, binade
boundaries at every exponent, `±1` ulp neighbors,
precision-rollover values, exponent-format thresholds,
NaN payloads including signaling and negative, infinities,
max/min finite), decimal-string spellings parsed to bits
(shortest-repr boundaries and exact halfway cases), and a
seeded random sweep. Every corpus line is
`<16 hex bit digits> <text>`; the rnx oracle test
recomputes each line and asserts branch-coverage counts
(10w vacuity lesson) over the same classification. The
Rust `fmt_float` tests port 1:1 in freestanding form
(`fmt_float_into_matches_old_oracle` over its value list
with the freestanding oracle; the hosted edge-spellings
test pins the hosted entry unchanged). A throughput
bench runs the same corpus render on both sides.

## Slice 10ak: freestanding float spelling (landed)

Landed disposition, top-down from the boundary above
(ranked item 5; ranked item 6 does not fall out, see
below):

1. `RtFloatSpelling` in `lib.rnx` (+452/-9 lines with
   items 2-3): `freestandingText(bits)` takes an u64 bit
   pattern as `Int` and spells it exactly as the
   freestanding Rust arm does, with integer arithmetic
   only. Non-finite and zero spellings come straight from
   the bits (`inf`, `-inf`, `NaN` with sign and payload
   ignored, `0`, `-0`). Finite nonzero values decode to
   `m * 2^E`; the exact decimal expansion of `m * 2^E`
   (and of both binary midpoints against the neighboring
   bit patterns) is computed with the landed base-2^32
   limb helpers scaled in chunks (`5^13` and `2^30`
   multiplications, `10^9` divisions). Significant-digit
   counts increase from 1; per count the correctly
   rounded candidate is tried first, then the neighbor
   across the value; a candidate wins when it lies in
   the midpoint interval (inclusive iff the significand
   is even, the round-to-nearest-even rule). Rendering
   is positional (never exponent form) with significant
   trailing zeros stripped. The hosted entry
   (`text(bits, false)` / `hostedText(bits)`) keeps the
   landed substrate behavior (`Float.toString()` over
   hosted `fmt_float`) byte for byte.
2. `RtPrettyPlain` gains a `freestanding` flag (default
   off) feeding `floatTextOf` at the scalar-box, element,
   namespace `float=` and tagged-scalar arms, plus
   `prettyAnyVariant`, `prettyAnyColoredVariant` and
   `prettyScalarTaggedVariant` entries that set and
   restore it. `RtValuePretty` gains the same flag
   feeding its float and gmap-key arms, plus
   `prettyVariant` and `prettyColoredVariant`.
   `RtValues.displayInto` is factored into
   `displayIntoMode(v, parts, freestanding)` (the plain
   entry delegates with the flag off) with
   `displayVariant` / `displayIntoVariant` entries; the
   flag propagates through the recursive arms. The JSON
   writer and the f32 (`Vec4f`) arms are untouched, per
   boundary points 3 and 4.
3. Ranked item 6 (type-name registry decisions) is
   deferred named, per the boundary consumer analysis:
   no landed consumer needs the first-wins insert or the
   get/try-get arms now (the pretty walkers already carry
   the landed explicit table from 10ac), and nothing in
   the float spelling touches type names.

Equivalence evidence:

- The oracle (`target/10ak-out/oracle.rs`, generated by
  `extract.py` by anchor from
  `native/common.rs`; extraction sources kept, binary
  and dumps removed) extracts the freestanding and
  hosted `fmt_float_into` arms verbatim by anchor. It
  generated `tests/floatspelling_fixtures/fs_corpus.txt`
  (4,908 lines, `<16 hex bits> <text>`): directed edges
  (zero/negative zero, subnormal and binade boundaries
  at every exponent step, `±1` ulp neighbors, NaN
  payloads signaling/quiet/negative, infinities,
  max/min finite), 629 `1e<k>` / `9.999...e<k>` /
  `1.0000000000000002e<k>` decimal spellings for
  k in -320..308, exact dyadic values `m * 2^-n`
  (m odd up to 127, n to 40), an exponent sweep with
  mantissa patterns, and 1,300 seeded splitmix patterns.
  Generation ran twice byte-identical.
  `tests/floatspelling_oracle.rnx` recomputes all 4,908
  lines byte for byte; the gated direction
  (`RNX_10AK_DUMP_DIR`) diffed identical. Coverage is
  classified from the bits in-test and asserted exactly:
  4,866 normal (233 powers of two, 213 frac-max, 2 in
  the minimum binade), 31 subnormal, 1 zero, 1 negative
  zero, 1 `inf`, 1 `-inf`, 7 NaN. Of the 4,908 lines,
  1,973 differ between the freestanding and hosted
  spellings; only 55 of those are a pure trailing `.0`
  append, because hosted `{:.1}` on large integral
  values prints the exact integer digits (for example
  the `1e23` bits spell `100000000000000000000000`
  freestanding and `99999999999999991611392.0` hosted).
- Directed tests in `tests/float_spelling.rnx` (7):
  `fmt_float_into_matches_old_oracle` 1:1 over its value
  list in freestanding form (with the hosted entry
  pinned against the hosted oracle on the same list),
  the hosted edge-spellings properties (subnormal ends
  in `5`, no exponent) on the hosted entry and the exact
  326-character spelling on the freestanding entry,
  non-finite/sign-payload arms, shortest boundaries
  (`1.0 ± 1ulp`, the `1e23` bits), and the pretty-plain,
  value-pretty and display variant arms (nested float
  payloads included, hosted entries restored after each
  variant call).
- Regression: bounded float subset passes 13 tests
  (the 7 directed, 2 oracle, 1 bench, the any-decode
  float test and both 10r JSON float tests); bounded
  pretty subset passes 56 (10ac plain and 10ah colored
  corpora byte-identical, gated dumps diffed identical
  file by file); bounded `value_oracle` subset passes 5
  (10d dumps unchanged); bounded `json_writer` subset
  passes 14 (10r writer unchanged). The full bounded
  `rnx test --project runtime` (and once from the
  package directory) produced no summary inside its
  120 s bound on three attempts under load averaging
  19-67 (the first attempt empty through the pipe, the
  other two logging only the usual vendor warnings
  before the bound, no failures recorded); the
  expected count is 619 (609 prior + 7 directed + 2
  oracle + 1 bench). Rerun it when the machine is
  quiet before relying on the full count.

Perf: same corpus render on both sides (4,908 patterns,
2 repetitions, checksum folded over text bytes plus
length). Rust oracle bench mode: about 4 ms process
wall, checksum `7897746417504132772`. rnx bench
(`tests/bench_float_spelling.rnx`, JIT): about 0.78 s
single-test time, checksum identical. The rnx cost is
the exact bignum expansion per value; the memoization
the JSON writer carries (10r) is not applied here
because the spelling pocket is the decision surface,
not a hot path yet.

Deviations and findings:

- The first cut rounded exact decimal halfway ties to
  even; the corpus caught 53 mismatches, every one an
  exact dyadic halfway case (expected `...563`, got
  `...562`). Rust's core shortest formatting rounds the
  decimal tie up in magnitude (away from zero), which
  is a different tie rule from the binary
  round-to-nearest-even the interval inclusivity
  encodes. The port now rounds decimal ties up; the
  full corpus is byte-identical after the change. No
  other branch moved.
- Hosted `{:.1}` is not freestanding text plus `.0`:
  for integral values beyond the shortest digits it
  prints the full exact integer expansion (see the
  `1e23` example above), so no strip-the-suffix
  shortcut can reproduce either spelling from the
  other. Both entries are therefore kept on their own
  paths (exact algorithm freestanding, landed substrate
  hosted).
- The `1e23` bits are the canonical precision-rollover
  shape: the shortest spelling `100000000000000000000000`
  sits exactly on the interval edge the dyadic corpus
  family exercises at other scales.
- No Rust sources were touched and no minimal hook was
  needed. The `benches/*.rnx` tweaks and the parallel
  `rustdep/` work in the tree are untouched.

Files: `lib.rnx` (+452/-9 lines: `RtFloatSpelling` with
its decode/scale/midpoint/compare helpers, the
`freestanding` flags and variant entries on
`RtPrettyPlain` and `RtValuePretty`, the
`displayIntoMode` factoring), `tests/float_spelling.rnx`
(165), `tests/floatspelling_oracle.rnx` (148),
`tests/bench_float_spelling.rnx` (88),
`tests/floatspelling_fixtures/` (1 file, 4,908 lines),
this README section (boundary plus landed).
Verification: bounded float subset (13 passed), pretty
subset (56 passed, gated 10ac/10ah dumps identical),
`value_oracle` subset (5 passed), `json_writer` subset
(14 passed), oracle generation twice byte-identical,
gated 10ak dump identical, `rnx fmt --check` clean on
touched rnx files. Full suite: three 120 s attempts
produced no summary under load (see above); no Rust
tiers were needed (no Rust touched).

Deferred, named: ranked item 6 (type-name registry
decisions: first-wins `type_name_insert`,
`type_name_get` / `type_name_try_get`, with the
pending-error stash/take and fatal-span text from
`native/collections.rs` lines 4231-4578), ranked item 7
(box-identity unification in the 10x/10z sims), the
freestanding `f32` shortest spelling as an owned
algorithm (the landed substrate path already matches
both builds' plain `Display`, and no freestanding
consumer in the tree spells `f32` through the variant),
the JSON float memo substrate (TLS vs spinlock cache
behind the identical landed spelling), machine/exec
pretty dispatch over real fds, and the substrate/
decision items (ii)/(iii) in the 10ai boundary.

Recommended 10al: rerun the full bounded runtime suite
to close the 619 count once the parallel load clears,
then ranked item 6 (type-name registry decisions) if a
consumer needs the registry surface, or ranked item 7
(box-identity unification in the 10x/10z sims).

## Slice 10al boundary: Stage B substrate inventory (recorded before coding)

Stage A (10a-10ak) landed modeled decision pockets over a
frozen `__rnx_*` ABI with the Rust substrate underneath.
Stage B shrinks that substrate to libc/kernel foreign
declarations plus a trampoline. Stage C (optional RootASM
`_start`) is out of scope here. This inventory maps every
modeled substrate seam in `lib.rnx` to its Rust substrate
function(s) in `compiler/runtime/src/native/**` (plus
`reactor.rs`, `scheduler.rs`, `tls.rs`, `guard.rs`,
`machine/exec.rs`), the real operation underneath, and the
foreign declaration Stage B needs. Symbol spellings are
copied verbatim from Rust `extern` sites and
`compiler/runtime/host_exports.txt` (452 names); no symbol
is invented. Classes: B1 foreign-decl-able now (declaration
plus signature fully determined), B2 needs a compiler
intrinsic or trampoline beyond declarations, B3 pure logic
still modeled-scripted (port candidate instead), B4 needs a
Rust-side decision first.

| Seam (landed pocket) | Rust substrate | Real operation | Foreign declaration needed | Class |
|---|---|---|---|---|
| Arena/freelist allocation decisions (`RtArena`, `RtFreelist*`, `RtBumpArena`, 10d/10h) | `native/common.rs` `rnx_arena_*`, `rnx_freelist_*` | allocator (`malloc` family under the landed `#[GlobalAllocator]`, 10g) plus pure chain logic | none named in Rust text; allocator intrinsic already landed | B3 landed decisions; B2 allocator entry |
| Native map/array/bytes/gmap tables (`RtNativeMap`, `RtNativeArray`, `RtByteBuffer`, `RtGenericMapTable`, 10k-10m) | `native/collections.rs` map/array/bytes impls | pure logic over modeled cells | none | B3 landed; real cell memory B2 |
| Shared/native string header (`RtShared`, `RtNativeStr`, 10m) | `native/common.rs` shared header, `native/string.rs` `rnx_string_*` | pure header logic; string memory alloc/free | none named in Rust text | B3 landed; memory B2 |
| Stdio cache, fd map, read_line loop (`RtStdioCache`, `RtStdioFdMap`, 10o/10p) | `native/io.rs` stdio serial cache, `read_line_impl` -> `read_stdin_chunk` | `libc::read(0, ...)` at io.rs:721 under a std stdin lock | `read` (signature verified in `/usr/include/unistd.h:371`) | B1, landed as declaration data in 10al (below) |
| Print/file/clock/env/tty/winsize/raw io (`RtIoLogic` text arms; substrate under every pocket) | `native/io.rs` `rnx_print_*`, `rnx_file_open/close`, `rnx_clock_*`, `rnx_sleep_nanos`, `rnx_env_*`, `rnx_io_is_tty/winsize/set_raw` | `libc::isatty` io.rs:1134, `libc::ioctl(TIOCGWINSZ)` io.rs:1155, `libc::tcgetattr/tcsetattr/atexit` in `io_set_raw_unix`, `std::fs`/`std::time`/`std::env` elsewhere | `isatty`, `ioctl`, `tcgetattr`, `tcsetattr`, `atexit` (headers verified on this machine) | B1, landed as declaration data in 10al |
| Pretty profile and tty cache (`RtPrettyProfile` 10ah, `RtPrettyCache` 10ai) | `native/pretty.rs` `pretty_profile`, `tty_cache_probe`, `cached_is_tty`, `rnx_io_pretty` (pretty.rs:876) | env reads via `std::env`, isatty syscall via `io_is_tty_impl` | `isatty` plus env read (`std::env` in Rust text; `getenv` itself is not named) | B3 landed decisions; execution B1 data (10al cluster), fd write B2 |
| Pretty plain/colored decode, untrack write (`RtPrettyPlain`, `RtValuePretty`, 10ac/10ai) | `native/pretty.rs`, `native/collections.rs` `heap_untrack` | pure logic over modeled kind notes | none | B3 landed; real pointer memory B2 |
| Sync entry state machines (`RtSyncSim`, 10s) | `native/sync.rs` `rnx_mutex_*`, `rnx_rwlock_*`, `rnx_condvar_*`, `rnx_barrier_wait`, channel send/recv over `std::sync` | `pthread_mutex_*`/futex internals inside std; no `libc::pthread_mutex_*` call site in Rust text | `pthread_mutex_lock` family is header-determinable but not Rust-named | B2 trampoline over std sync substrate; decisions B3 landed |
| Thread spawn/pool/job execution (`RtThreadSim`, `RtThreadPoolSim`, `RtThreadJobSim`, 10t/10z) | `native/sync.rs` `rnx_thread_spawn*`, `rnx_thread_pool_*` over `std::thread::spawn`; `libc::pthread_*` only in the stack-size helper (sync.rs:2044) | `clone`/`pthread_create` inside std | `pthread_create` (header) | B1 declaration data determinable; execution B2 |
| Scheduler root-word pocket (`RtSchedSim`, 10u) | `scheduler.rs` `__rnx_sched_*` | pure root-word decisions; waker/driver loop | none direct | B3 landed decisions; driver B2 |
| Reactor request table (`RtReactorSim`, 10v) | `reactor.rs` mio `Poll`, `TcpStream`/`TcpListener`; `libc::socket` reactor.rs:2099, `libc::listen/bind/setsockopt` | kernel readiness (`epoll_wait` inside mio), socket syscalls | `epoll_create1`, `epoll_ctl`, `epoll_wait`, `socket`, `connect`, `accept`, `bind`, `listen` (headers; mio hides the epoll shape) | B1 declaration data determinable; B2 the mio driver proper blocks execution wiring |
| Futures/waker sim (`RtFutureSim`, 10w) | `native/futures.rs`, `scheduler.rs` | pure state machines | none | B3 landed |
| Drain and dispatch sims (`RtDrainSim` 10x, `RtDispatchSim` 10y) | `machine/exec.rs` `run_fn_drained`, Promise dispatch | JIT/interpreter body execution; rustdep poll-trampoline registration (owned outside this package, parallel work) | none | B2 body execution; B4 poll-trampoline ownership sits in `rustdep/` |
| Heap track/BoxSet (`RtHeapTrack`, `RtBoxSet`, `RtHeapModel`, 10aa) | `native/collections.rs` `HEAP_TRACK`, BoxSet | real heap words (modeled cells stand in), dtor execution | none | B3 landed modeled; B2 real memory and dtors |
| Any decode / gval / gkey (`RtAnyDecode`, 10ab) | `native/collections.rs` `rnx_any_tag`, `gkey_of`, `gval_of` | pure logic | none (`rnx_any_tag` is host_exports.txt:58) | B3 landed; B4 heap-boxed uint arm question from 10ai (iii) |
| Closure descriptors/captures/invoke/code cache (`RtClosureDescs` 10ad, `RtInterpInvoke` 10af, `RtBoxCaptures*` 10ag, `RtClosureCodeCache` 10aj) | `native/collections.rs` `closure_box_of`, `rnx_closure_register`; `machine/exec.rs` interpreter invoke | pure decisions; real code addresses behind the cache | none | B3 landed; code addresses B2; B4 nested-build leak question from 10ag |
| GenRef slot table (`RtGenRefs`, 10ae) | `native/collections.rs` genref chunks | chunk memory with seqlock/pin concurrency | none | B3 landed decisions; B2 chunk memory |
| Float spelling (`RtFloatSpelling`, 10ak) | `native/common.rs` `fmt_float_into` hosted/freestanding arms | hosted `Float.toString()` substrate; freestanding owned algorithm | none | B3 landed; hosted path B2 |
| JSON writer/scanner (10a/10r) | `native/collections.rs` JSON writer, scanner | pure logic | none | B3 landed; B4 one invalid-input mask rule across SIMD/scalar/wasm32 paths (10ai (iii)) |
| Type-name registry (ranked item 6, no landed consumer) | `native/collections.rs` lines 4231-4578 `type_name_insert/get/try_get`; export `rnx_type_name` (host_exports.txt:450) | pure logic (first-wins insert, pending-error stash) | declaration is the existing `rnx_type_name` export itself | B3 port candidate, deferred: pretty walkers already carry the explicit 10ac table, so no consumer needs it yet |
| Box identity inside 10x/10z sims (ranked item 7) | drain/thread-job sims | scripted modeled boxes | none | B3 deferred: unification re-keys gated fixtures for no decision gain |
| Filesystem operations with no pocket yet | `native/fs.rs` over `std::fs::*` (`read_dir`, `canonicalize`, `copy`, `rename`, `OpenOptions`, ...) | `open/read/write/stat/mkdir/rename/unlink` inside std | those names are header-determinable, not Rust-named | B1 declaration data determinable; execution B2. Next B1 cluster candidate after 10al |
| Filesystem mmap (no pocket) | `native/fs.rs` `rnx_fs_mmap*` over `memmap2::Mmap/MmapMut::map_anon` | `mmap/munmap/msync` inside the memmap2 crate | `mmap`, `munmap`, `msync` from `sys/mman.h`; memmap2 does not name them in Rust text here | B1 via headers; B2 handle tracking |
| Net/TLS/DNS (`RtReactorSim` records only) | `native/net.rs` wrappers over `reactor.rs`; `tls.rs` over rustls | socket syscalls; rustls sessions (no libc TLS) | `socket/connect/accept/send/recv` (headers) | B1 socket declaration data; B2 TLS/DNS worker execution |
| Crypto, regex (no pocket) | `native/crypto.rs` over `ring` (AES-GCM, ed25519), `native/regex.rs` over the regex crate | crate-internal computation | none at libc level | B2/B3 port candidates; not B1 |
| Process spawn/kill (partial in `RtIoLogic`) | `native/io.rs` `std::process::Command`; `kill` declared verbatim in io.rs:1988 extern block (`fn kill(pid: i32, sig: i32) -> i32;`) | fork/exec/wait inside std; `kill` direct | `kill` verbatim from the Rust extern block | B1 ready-made for `kill`; process execution B2 |
| Dynamic loading (no pocket) | `native/io.rs` `libc::dlopen/dlsym/dlclose` (io.rs:3350), Windows `LoadLibraryA/GetProcAddress` extern block io.rs:3387 | `RTLD_NOW\|RTLD_LOCAL` load and lookup | `dlopen`, `dlsym`, `dlclose` (headers) | B1 declaration data; B2 handle management |
| Panic/longjmp path (no pocket) | `native/export.rs`:131-138 extern blocks `fn longjmp(env: *mut u8, val: i32) -> !;` and `fn _longjmp(...)` | libc `setjmp/longjmp` | `longjmp`, `_longjmp` verbatim from Rust extern blocks | B1 ready-made, small cluster; future slice |
| Signal guard/stack check | `guard.rs` `libc::sigaltstack/sigaction` (guard.rs:64,93), `native/sync.rs` stack helper | signal stack and guard zone | `sigaction`, `sigaltstack`, `raise` (headers) | B1 declaration data; B2 machinery |
| Freestanding/interrupt/ISR stubs | `native/freestanding_stub.rs`, `native/interrupt.rs`, `native/isr_stubs.rs` (inline asm, ports, MSR, vectors; `rnx_a64_vectors` extern static interrupt.rs:787) | bare-metal kernel operations | n/a at libc level | B2 Stage C material (RootASM), not a Stage B entry |

Chosen first Stage B pocket: the io/clock/env/print cluster
of `native/io.rs` (`rnx_print_str`, `rnx_print_i64`,
`rnx_print_val`, `rnx_io_read_line`, `rnx_io_is_tty`,
`rnx_io_winsize`, `rnx_io_set_raw`, `rnx_io_pretty`,
`rnx_clock_monotonic_nanos`, `rnx_clock_wall_ms`,
`rnx_sleep_nanos`, `rnx_file_open`, `rnx_file_close`,
`rnx_env_get`, `rnx_env_has`). It is the highest-consumer
B1 cluster: the pretty tty probe (10ai item 1), the
read_line loop (10o), the stdio cache (10o/10p) and print
output under every pocket all script their substrate
inputs against these symbols, and it is the only B1
cluster whose underlying libc calls appear verbatim as
`libc::` call sites in Rust (`isatty`, `ioctl`,
`tcgetattr`, `tcsetattr`, `atexit`, `read`, `flock`).
The mmap cluster is second in line but its Rust text
names no libc symbol (memmap2 hides `mmap/munmap/msync`),
so its declaration corpus cannot be diffed against
Rust-extracted text byte for byte.

Landing shape (declarations-as-data, per the prompt): no
call-site rewiring into landed pockets and no Rust edits.
`RtForeignDecls` in `lib.rnx` records, per symbol, the
verbatim Rust signature line (trailing body brace
dropped), the underlying real operation token, and
lookup helpers. Equivalence is a fixture corpus under
`tests/foreigndecl_fixtures/` generated by an oracle
extractor (`target/10al-out/extract.py`, kept out of git)
that anchors on each `pub extern "C" fn` line in
`native/io.rs`/`native/pretty.rs`, plus a differential
oracle test recomputing the corpus from `RtForeignDecls`
with in-test coverage counts. One signature subtlety is
pinned on purpose: `rnx_print_i64` is `pub extern "C"
fn` while the rest of the cluster is `pub unsafe extern
"C" fn`, exactly as Rust spells them. The two
`rnx_clock_*` symbols each have two cfg-gated Rust
definitions (wasm32 and native) with identical signature
text; the native line is used.

Out: actual linking or execution against foreign
symbols, Rust substrate edits, machine/exec rewiring,
any `rustdep/`, `linker/` or `cli/` change, and invented
ABI names. Execution wiring later needs a trampoline
that maps each recorded `rnx_*` signature onto its
underlying operation (the `std::*` arms become direct
`libc` calls such as `isatty`/`read`/`ioctl`); the
recorded underlying tokens name that mapping per symbol.

## Slice 10al: Stage B inventory and first foreign-declaration pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtForeignDecl` and `RtForeignDecls` in `lib.rnx`
   (+89 lines, additive at end of file): declaration
   records for the 15-symbol io/clock/env/print cluster.
   Each record carries the symbol verbatim, the verbatim
   Rust signature line with the trailing body brace
   dropped (`pub unsafe extern "C" fn ...`), and the
   underlying-operation token (`libc:isatty`,
   `libc:read`, `libc:ioctl`,
   `libc:isatty,tcgetattr,tcsetattr,atexit`, `std-io-*`,
   `std-fs-*`, `std-env-*`, `std-time-*`, `std-thread-*`,
   `pretty-profile-isatty-env`). Lookup surface:
   `count`, `indexOfSymbol`, `signatureOf`,
   `underlyingOf`, `isUnsafe`, `dumpText` (parts-buffer
   join, trailing newline). One deliberate pin:
   `rnx_print_i64` records the safe spelling
   `pub extern "C" fn` while the other 14 record
   `pub unsafe extern "C" fn`, exactly as Rust spells
   them. No landed pocket was rewired; the records are
   data for the future trampoline.
2. No Rust source was touched and no minimal hook was
   needed. The parallel `rustdep/` work and the
   `benches/*.rnx` tweaks in the tree are untouched.

Equivalence evidence:

- The oracle (`target/10al-out/extract.py`, kept out of
  git; probe and dump scratch removed after the run)
  anchors on each `pub extern "C" fn` line in
  `native/io.rs` and `native/pretty.rs`, asserts all
  cfg twins agree (the two `rnx_clock_*` symbols have
  wasm32 and native definitions with identical text),
  strips the trailing body brace, and pairs the
  signature with the underlying token derived from the
  `libc::` call sites and `std::*` impls cited in the
  boundary table. It generated
  `tests/foreigndecl_fixtures/io_corpus.txt` (15 lines,
  `<symbol>\t<signature>\t<underlying>`); generation ran
  twice byte-identical (md5 `7960f3547242aba3a3c6164b87b36452`
  both runs). All 15 symbols verified present verbatim
  in `compiler/runtime/host_exports.txt`.
  `tests/foreigndecl_oracle.rnx` recomputes the dump
  from `RtForeignDecls` byte for byte and asserts
  coverage classified from the corpus itself: 15 total,
  14 unsafe and 1 safe (`rnx_print_i64`), underlying
  families 4 `libc:` (isatty, read, ioctl, set_raw
  termios set), 3 `std-io`, 2 `std-fs`, 2 `std-env`,
  2 `std-time`, 1 `std-thread`, 1 `pretty-*`. The gated
  direction (`RNX_10AL_DUMP_DIR`) diffed identical
  before cleanup.
- Directed tests in `tests/foreign_decls.rnx` (5):
  count/order/missing-symbol arms, verbatim signature
  pins (including the safe `rnx_print_i64` spelling),
  the unsafe split, the underlying mapping for the
  four `libc:` symbols, and the dump shape (15 records,
  3 fields each, trailing newline).
- Regression: bounded `foreign` subset passes 8 tests
  (5 directed, 2 oracle, 1 bench); bounded `pretty`
  subset passes 56 (10ac/10ah/10ai corpora unchanged,
  gated dumps identical); bounded `io` subset passes
  56; bounded `read` subset passes 79. The full bounded
  `rnx test` from the package directory produced no
  summary inside its 120 s bound on two attempts under
  load averaging 19-73 (both tail outputs held only the
  usual vendor warnings, no failures recorded); the
  expected count is 627 (619 prior + 5 directed + 2
  oracle + 1 bench). Rerun it when the machine is quiet
  before relying on the full count.

Perf: n/a for declaration data; no hot path was touched
and no pocket was rewired. `tests/bench_foreign_decls.rnx`
smokes registry construction (20,000 rounds over
`all()`/`dumpText()`, about 127 ms single-test time on
this machine under load) only to catch accidental
quadratic blowups in the registry itself.

Deviations and findings:

- The natural first corpus (raw Rust lines including
  the body brace) is unusable as rnx string data at
  reasonable cost in this dialect (`{` handling needs
  `\u{7b}` concatenation per sign), so the record drops
  exactly the trailing ` {`. That normalization is
  applied identically by the extractor and asserted by
  the oracle test; every other byte of the signature
  line is verbatim.
- `rnx_print_i64` is the only safe (non-`unsafe`)
  extern in the cluster. A registry built by pattern
  (`pub unsafe extern`) would silently misrecord it;
  the anchor extraction catches it by construction.
- The `rnx_clock_*` cfg twins mean a naive
  first-match extractor could bind the wasm32 line;
  the texts are identical today, and the extractor now
  asserts twin agreement so a future divergence fails
  loudly instead of silently picking one.
- Underlying tokens for the `std::*` arms name the Rust
  impl (`std::fs::OpenOptions`, `std::time::Instant`,
  `std::env::var`, ...), not a libc symbol, because the
  Rust text names no libc symbol there. Stage B
  execution wiring will need the trampoline to lower
  those arms to direct libc calls (`open`/`read`/
  `write`, `clock_gettime`, `getenv`); the tokens mark
  exactly where that lowering is still owed.

Files: `lib.rnx` (+89 lines: `RtForeignDecl`,
`RtForeignDecls`), `tests/foreign_decls.rnx` (57),
`tests/foreigndecl_oracle.rnx` (110),
`tests/bench_foreign_decls.rnx` (23),
`tests/foreigndecl_fixtures/io_corpus.txt` (15 lines),
this README section (boundary plus landed).
Verification: bounded foreign subset (8 passed), pretty
subset (56 passed), io subset (56 passed), read subset
(79 passed), oracle generation twice byte-identical,
gated 10al dump identical, all 15 symbols present in
host_exports.txt, `rnx fmt --check` clean on touched
rnx files. Full suite: two 120 s attempts produced no
summary under load (see above); no Rust tiers were
needed (no Rust touched).

Deferred, named: the fs cluster (`rnx_fs_*` over
`std::fs`) and the mmap cluster (`rnx_fs_mmap*` over
memmap2) as the next B1 declaration pockets, the
`longjmp`/`_longjmp` and `kill` verbatim-extern clusters
(B1 ready-made, small), socket/epoll declaration data
(B1) behind the B2 mio-driver blocker, ranked item 6
(type-name registry decisions, still no consumer),
ranked item 7 (box-identity unification in the 10x/10z
sims), and the substrate/decision items (ii)/(iii) in
the 10ai boundary. Execution wiring (actually calling
foreign symbols) stays out until a trampoline shape is
chosen; declarations-as-data with equivalence tests is
the landing pattern until then.

Recommended 10am: rerun the full bounded runtime suite
to close the 627 count once the parallel load clears,
then the fs/mmap B1 declaration pocket
(`rnx_fs_mmap*` signatures are single-line Rust externs;
the underlying `mmap/munmap/msync` tokens come from
`sys/mman.h` since memmap2 hides them), or the
`longjmp` pocket if a smaller slice is preferred.

## Slice 10am boundary: Stage B fs/mmap/longjmp pocket (recorded before coding)

Survey at HEAD 898c7c07 over `compiler/runtime/src/native/fs.rs`
(1,330 lines), `compiler/runtime/src/native/export.rs` (138 lines),
`compiler/runtime/host_exports.txt`, and the system headers on this
machine. `fs.rs` carries exactly 42 `pub unsafe extern "C" fn
rnx_fs_*` definitions, every one single-line with the trailing body
brace, and every one of the 42 names is present verbatim in
`host_exports.txt` (lines 195-236). There are no safe `rnx_fs_*`
externs and no cfg twins on the extern signature lines (the
`*_impl` helpers below them carry the cfg arms; the extern lines do
not), so the 10al anchor extraction applies without a twin-agreement
assert. The 42 split by substrate:

| Cluster | Symbols | Rust substrate | Underlying token shape |
|---|---|---|---|
| fs (34, non-mmap) | `rnx_fs_canonicalize{,_err}`, `rnx_fs_chmod_err`, `rnx_fs_copy_err`, `rnx_fs_exists`, `rnx_fs_fsync_err`, `rnx_fs_glob{,_err}`, `rnx_fs_is_dir`, `rnx_fs_is_file`, `rnx_fs_mkdir_err`, `rnx_fs_move_err`, `rnx_fs_pool_depth`, `rnx_fs_read_bytes{,_err}`, `rnx_fs_read_dir{,_err}`, `rnx_fs_read_link{,_err}`, `rnx_fs_read_text{,_err}`, `rnx_fs_remove{,_err}`, `rnx_fs_remove_all{,_err}`, `rnx_fs_rename_err`, `rnx_fs_stat{,_err}`, `rnx_fs_symlink_err`, `rnx_fs_truncate_err`, `rnx_fs_write_bytes{,_err}`, `rnx_fs_write_text{,_err}` | `std::fs::*` (`canonicalize`, `copy`, `create_dir{,_all}`, `read`, `read_dir`, `read_link`, `read_to_string`, `remove_file`, `remove_dir{,_all}`, `rename`, `symlink_metadata`, `OpenOptions` write/set_len/sync arms, `set_permissions`, `PermissionsExt::from_mode`), `std::path::Path::{exists,is_file,is_dir}`, the glob walk over `read_dir` + `symlink_metadata`, and a `thread_local!` `Cell` for `rnx_fs_pool_depth` (fs.rs:672-687). No `libc::` call site appears in `fs.rs`. | `std-fs-*`, `std-path-*`, `std-os-unix-fs-symlink`, `std-thread-local-cell`, named per the Rust impl (10al precedent: the token names the Rust impl, not an invented libc lowering) |
| mmap (8) | `rnx_fs_mmap`, `rnx_fs_mmap_err`, `rnx_fs_mmap_anon`, `rnx_fs_mmap_anon_err`, `rnx_fs_mmap_addr`, `rnx_fs_mmap_len`, `rnx_fs_mmap_flush`, `rnx_fs_mmap_close` | `memmap2` 0.9.11 (`compiler/runtime/Cargo.toml:21`): `Mmap::map(&file)` at fs.rs:753 (mode 0), `MmapMut::map_mut(&file)` at fs.rs:762 (other modes), `MmapMut::map_anon(len as usize)` at fs.rs:797, `MmapMut::flush()` at fs.rs:863-865, drop of the boxed `MmapState` at fs.rs:889, `as_ptr()`/`len()` at fs.rs:724-736. Lengths: file length from `std::fs::metadata` (fs.rs:744-746, empty file rejected fs.rs:747-749); anon length checked positive (fs.rs:794-796). Flags and protections are chosen inside the memmap2 crate and are not named in Rust text here. | Stage B target tokens `stageb-libc-mmap-not-rust-named`, `stageb-libc-munmap-not-rust-named`, `stageb-libc-msync-not-rust-named`, plus `stageb-handle-{addr,len}-not-rust-named` for the two accessors that read the stored mapping. Every mmap token says plainly that the libc name is not Rust-named today; the records describe the Stage B target and the trampoline owes the mapping |
| longjmp (2) | `longjmp`, `_longjmp` | Verbatim extern blocks in `native/export.rs:130-138`: `#[cfg(all(not(target_arch = "wasm32"), windows))] unsafe extern "C" { fn longjmp(env: *mut u8, val: i32) -> !; }` and the `not(windows)` twin for `_longjmp`. Called only from `export_trap` (export.rs:107-128). Neither name is in `host_exports.txt`: they are foreign imports, not exports, so their ground truth is the Rust extern block plus the system header. | `libc:longjmp`, `libc:_longjmp` (Rust-named verbatim; control-flow semantics stay in the substrate `export_trap`) |

Header verification against `/usr/include/sys/mman.h` on this
machine (not from memory): `mmap` at lines 57-58
(`extern void *mmap (void *__addr, size_t __len, int __prot, int
__flags, int __fd, __off_t __offset) __THROW;`), `munmap` at line 76
(`extern int munmap (void *__addr, size_t __len) __THROW;`),
`mprotect` at line 81 (`extern int mprotect (void *__addr, size_t
__len, int __prot) __THROW;`), `msync` at line 89
(`extern int msync (void *__addr, size_t __len, int __flags);`).
`mprotect` is verified but unused by this pocket: no Rust site in
`fs.rs` maps it to a `rnx_fs_*` operation, so no record claims it.
Against `/usr/include/setjmp.h`: `longjmp` at lines 58-59 and
`_longjmp` at lines 65-66, both
`extern void <name> (struct __jmp_buf_tag __env[1], int __val)
__THROWNL __attribute__ ((__noreturn__));`, matching the Rust
`-> !` return. `kill` (`native/io.rs:1988-1990`, verbatim
`fn kill(pid: i32, sig: i32) -> i32;` inside `#[cfg(unix)] unsafe
extern "C"`, header `/usr/include/signal.h:112`) is surveyed here
and deferred as its own small cluster with the process pocket; it
is not in this slice's record set.

Landing shape (declarations-as-data, per the 10al precedent): no
call-site rewiring, no Rust edits. `RtFsForeignDecls` in `lib.rnx`
records all 42 `rnx_fs_*` symbols in alphabetical order with the
verbatim Rust signature line (trailing body brace dropped) and the
underlying token per the table above, plus `count`, `mmapCount`,
`nonMmapCount`, `indexOfSymbol`, `signatureOf`, `underlyingOf`,
`isUnsafe`, `dumpText` (parts-buffer join, trailing newline).
`RtControlForeignDecls` records the two longjmp externs verbatim
including the trailing `;` (the 10al normalization drops a trailing
body brace; an extern declaration has none), with the same lookup
surface; its `isUnsafe` reads the enclosing `unsafe extern "C"`
block in `export.rs`, since the `fn` lines carry no `unsafe`
keyword of their own. All 42 fs records are `pub unsafe extern`
(42 unsafe, 0 safe); both control records are unsafe by block
context. Equivalence is a fixture corpus under
`tests/fsforeigndecl_fixtures/` (`fs_corpus.txt` 34 lines,
`mmap_corpus.txt` 8 lines, `control_corpus.txt` 2 lines) generated
by an oracle extractor (`target/10am-out/extract.py`, kept out of
git) anchored on the `pub unsafe extern "C" fn rnx_fs_*` lines in
`fs.rs` and the `fn longjmp`/`fn _longjmp` lines in `export.rs`,
asserting every `rnx_fs_*` symbol verbatim in `host_exports.txt`.

Out: execution wiring or call-site rewiring into any landed pocket,
Rust edits, `rustdep/`/`linker/`/`cli/` changes, invented symbol
names (the mmap libc tokens are Stage B targets, marked
`not-rust-named`, never presented as Rust spellings), the `kill`
cluster, and `mprotect` records. Perf is n/a for declaration data;
a smoke bench per the 10al precedent only.

## Slice 10am: fs/mmap foreign-declaration pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtFsForeignDecls` in `lib.rnx` (+176 lines with item 2,
   additive at end of file): declaration records for all 42
   `rnx_fs_*` symbols in alphabetical order. Each record carries
   the symbol verbatim, the verbatim Rust signature line with the
   trailing body brace dropped, and the underlying token from the
   boundary table (29 `std-fs-*`, 3 `std-path-*`, 1
   `std-os-unix-fs-symlink`, 1 `std-thread-local-cell`, 8
   `stageb-*-not-rust-named`). Lookup surface: `count`,
   `mmapCount`, `nonMmapCount`, `indexOfSymbol`, `signatureOf`,
   `underlyingOf`, `isUnsafe`, `dumpText` (parts-buffer join,
   trailing newline). All 42 records are `pub unsafe extern` in
   Rust (42 unsafe, 0 safe); there is no safe pin to record in
   this cluster, unlike `rnx_print_i64` in 10al. The 8 mmap
   records sit at indices 11-18 and their tokens name the Stage B
   libc target (`mmap` x4 including both anon records, `msync`
   for flush, `munmap` for close, handle addr/len for the two
   accessors) with `not-rust-named` spelled into every token.
2. `RtControlForeignDecls`: the `longjmp`/`_longjmp` pocket fell
   out as pure declaration data, so it landed. Signatures are the
   verbatim `export.rs` extern lines including the trailing `;`
   (`fn _longjmp(env: *mut u8, val: i32) -> !;`), underlying
   tokens `libc:_longjmp`/`libc:longjmp`, same lookup surface
   over 2 records. `isUnsafe` returns true for both records
   because the enclosing block is `unsafe extern "C"`
   (export.rs:131,136); the `fn` lines carry no `unsafe` keyword
   of their own, and the oracle test asserts that shape instead
   of the 10al prefix rule. No `export_trap` semantics were
   modeled; the records are data for the future trampoline.
3. No Rust source was touched and no minimal hook was needed.
   The parallel `rustdep/` work and the four unstaged
   `benches/*.rnx` tweaks in the tree are untouched.

Equivalence evidence:

- The oracle (`target/10am-out/extract.py`, kept out of git;
  probe, generated snippet, gated dumps and logs removed after
  the run) anchors on the `pub unsafe extern "C" fn rnx_fs_*`
  lines in `native/fs.rs` and the `fn longjmp`/`fn _longjmp`
  lines in `native/export.rs`, verifies the four `sys/mman.h`
  signatures and both `setjmp.h` signatures against the actual
  header text, and asserts all 42 `rnx_fs_*` symbols present
  verbatim in `compiler/runtime/host_exports.txt` while neither
  longjmp name is (foreign imports, ground truth is the Rust
  extern block). It generated
  `tests/fsforeigndecl_fixtures/fs_corpus.txt` (34 lines),
  `mmap_corpus.txt` (8 lines) and `control_corpus.txt` (2 lines);
  generation ran twice byte-identical (md5 `13de6d0bc8e1efc883535ffc7778fd62`,
  `3c87919931968237937c91027956e650`, `b8bbc03e11341fb22789c676a5194c60`).
  `tests/fsforeigndecl_oracle.rnx` recomputes the per-cluster
  dumps from `RtFsForeignDecls` byte for byte and asserts
  coverage classified from the corpora itself: 42 total, 34 fs
  + 8 mmap, 42 unsafe + 0 safe, 29 `std-fs-`, 3 `std-path-`, 1
  `std-os-`, 1 `std-thread-local-cell`, and the stageb split
  (mmap 4, msync 1, munmap 1, handle 2), with every mmap token
  asserted to contain `not-rust-named`.
  `tests/controlforeigndecl_oracle.rnx` does the same for the 2
  control records (2 total, 2 `libc:`, both block-unsafe). The
  gated direction (`RNX_10AM_DUMP_DIR`) diffed identical against
  all three fixtures before cleanup.
- Directed tests: `tests/fs_foreign_decls.rnx` (5: cluster
  counts 42/34/8 and block indices 11/18, verbatim signatures
  including the return-less `rnx_fs_mmap_flush`, unsafe pins,
  underlying mapping including all three stageb libc targets,
  dump shape) and `tests/control_foreign_decls.rnx` (3: count
  and order, verbatim `-> !;` signatures, block-unsafe and
  underlying pins, dump shape).
- Regression: gated 10al io corpus identical (bounded rerun of
  the 10al oracle subset, 7 passed, gated dump diffed clean
  against `tests/foreigndecl_fixtures/io_corpus.txt`). Full
  bounded `rnx test --project runtime` from `compiler/selfhost`:
  first attempt hit the 120 s bound under load averaging 13-28
  with no summary (exit 124, no failures recorded in the tail);
  the rerun completed green, observed 640 passed, 0 failed
  (627 prior + 5 fs directed + 2 fs oracle + 3 control directed
  + 2 control oracle + 1 bench), closing the 627 count the 10al
  section left open.

Perf: n/a for declaration data; no hot path was touched and no
pocket was rewired. `tests/bench_fs_foreign_decls.rnx` smokes
registry construction (20,000 rounds over `all()`/`dumpText()`,
386 ms single-test time under load) only to catch accidental
quadratic blowups in the registry itself.

Deviations and findings:

- The mmap underlying tokens cannot be diffed against
  Rust-extracted text because memmap2 names no libc symbol in
  `fs.rs` (the 10al boundary said the same). The extractor
  therefore verifies the libc spellings against `/usr/include/sys/mman.h`
  text and the records mark every such token `not-rust-named`;
  the declaration describes the Stage B target and the
  trampoline owes the mapping from `Mmap::map`/`map_mut`/
  `map_anon`/`flush`/drop onto `mmap`/`msync`/`munmap` with the
  flags and protections memmap2 chooses today.
- `mprotect` was verified against `sys/mman.h:81` as instructed
  but no record claims it: no `rnx_fs_*` operation needs a
  protection change separate from the initial mapping, so
  recording it would invent a mapping the Rust side does not
  have.
- `longjmp`/`_longjmp` are not in `host_exports.txt` (they are
  imports, and cfg-split windows-only vs not-windows). Their
  corpus anchors on the `export.rs` extern lines instead; the
  extractor asserts both the Rust lines and the `setjmp.h`
  signatures, and asserts the names are absent from the export
  registry so the distinction cannot blur silently.
- The first extractor regex anchored on `) {` and matched only
  the 2 return-less signatures; fixed to the trailing-brace
  anchor and re-verified 42/42 against `host_exports.txt`
  before generation. No product code changed for this.

Files: `lib.rnx` (+176 lines: `RtFsForeignDecls`,
`RtControlForeignDecls`), `tests/fs_foreign_decls.rnx` (64),
`tests/control_foreign_decls.rnx` (38),
`tests/fsforeigndecl_oracle.rnx` (152),
`tests/controlforeigndecl_oracle.rnx` (84),
`tests/bench_fs_foreign_decls.rnx` (23),
`tests/fsforeigndecl_fixtures/{fs,mmap,control}_corpus.txt`
(34 + 8 + 2 lines), this README section (boundary plus landed).
Verification: bounded ForeignDecl subset (14 passed incl. the
10al bench), bounded 10al oracle subset (7 passed, gated dump
identical), full bounded runtime suite 640 passed on rerun
(first attempt 120 s timeout, no summary), oracle generation
twice byte-identical, gated dumps identical, all 42 fs symbols
verbatim in `host_exports.txt`, `rnx fmt --check` clean on
touched rnx files. No Rust tiers were needed (no Rust touched).

Deferred, named: execution wiring (the trampoline mapping each
record onto its underlying operation, including the memmap2
flags/protections question and the `std::fs` to libc lowering),
the `kill` verbatim-extern cluster (io.rs:1988, surveyed in the
boundary), socket/epoll declaration data behind the B2
mio-driver blocker, the type-name registry decisions (ranked
item 6, still no consumer), box-identity unification (ranked
item 7), and the substrate/decision items (ii)/(iii) in the
10ai boundary. Declarations-as-data with equivalence tests
remains the landing pattern until a trampoline shape is chosen.

Recommended 10an: the `kill` cluster is the smallest remaining
pure-declaration pocket (one verbatim extern in io.rs, header
verified at `signal.h:112`), or the socket/epoll B1 declaration
data if a larger slice is preferred; execution wiring for the
42 fs/mmap records waits on the trampoline shape decision.

## Slice 10an boundary: Stage B kill/signal and socket pockets (recorded before coding)

Survey at HEAD 50f1cd71 over `compiler/runtime/src/native/io.rs`,
`compiler/runtime/src/native/net.rs`,
`compiler/runtime/src/reactor.rs`, `compiler/runtime/src/tls.rs`,
`compiler/runtime/src/guard.rs`, `compiler/runtime/host_exports.txt`
(452 names), and the system headers on this machine.

### Kill/signal map

Exactly one verbatim foreign extern serves the signal surface:
io.rs:1987-1990,

    #[cfg(unix)]
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }

Its only Rust consumer is `process_kill_impl` (io.rs:1992-2030):
the unix arm resolves the child pid from the child table, calls
`kill(pid as i32, sig as i32)` (io.rs:2005), and maps rc 0 to 1;
the non-unix arm calls `child.kill()` instead. The exported
consumer is `rnx_process_kill` (io.rs:2405, host_exports.txt:351),
surfacing in stdlib as `Process.kill` over the raw
`__rnx_process_kill` foreign declaration
(`compiler/stdlib/src/process/lib.rnx:47,452`). `kill` itself is
a foreign import, not a host export (the 10am longjmp shape);
`rnx_process_kill` is a host export. No other `rnx_*` signal
export exists: `__rnx_sched_signal`/`__rnx_sched_signal_error`
(host_exports.txt:44-45) are scheduler wakeups, not OS signals,
and stay out. The guard machinery names three more signal
operations as `libc::` call sites with no verbatim extern line in
this tree to anchor on (`libc::sigaltstack` guard.rs:64,
`libc::sigaction` guard.rs:93, `libc::raise` guard.rs:113;
headers `/usr/include/signal.h:333`, `:243`, `:123` verified on
this machine): surveyed here, deferred named below, no records.

Landing shape: `RtSignalForeignDecls` records both lines
verbatim (the extern line including its trailing `;`, the
`rnx_process_kill` line with the trailing body brace dropped per
the 10al normalization). `isUnsafe` follows the 10am control
precedent: true for every record in the set, because `kill` is
unsafe by its enclosing `unsafe extern "C"` block (io.rs:1988)
and `rnx_process_kill` is `pub unsafe extern` in its own right.
Underlying tokens: `libc:kill` for the extern (Rust-named
verbatim, header `/usr/include/signal.h:112`
`extern int kill (__pid_t __pid, int __sig) __THROW;`), and
`libc:kill,std-child-kill` for `rnx_process_kill`, naming both
arms of `process_kill_impl` rather than claiming the wrapper is
only `kill`.

### Socket/epoll honesty classification

The exported socket surface lives in `native/net.rs` as thin
wrappers over `reactor.rs` (mio 1.x driver: `mio::Poll::new`
reactor.rs:990, `mio::Waker` over `WAKE_TOKEN` reactor.rs:15,992,
`mio::Registry::register`/`deregister`, `mio::net::TcpStream`/
`TcpListener` entries, `mio::Token` handle map). Every
`rnx_net_*` (16) and `rnx_dns_*` (4) signature is a single-line
`pub unsafe extern "C" fn` over plain C types (`i64`, `*const u8`,
`*mut u8`): the mio types (`Token`, `Waker`, `Registry`,
`Events`) are internal to the impls and never appear in a
signature, so all 20 records are honest declaration data today.
Per record, by the Rust impl in `reactor.rs`:

| Record(s) | Rust impl underneath | Token shape |
|---|---|---|
| `rnx_net_connect_start` | `mio::net::TcpStream::connect` (reactor.rs:1646,1782) plus `registry.register` (1658,1815); hostname path first resolves in a DNS worker | `stageb-libc-socket-not-rust-named,stageb-libc-connect-not-rust-named` |
| `rnx_net_listener_bind` | `mio::net::TcpListener::bind` (reactor.rs:2194) plus register (2205) | `stageb-libc-socket-not-rust-named,stageb-libc-bind-not-rust-named,stageb-libc-listen-not-rust-named` |
| `rnx_net_listener_bind_reuseport` | hand-rolled `libc::socket` (2099), `libc::setsockopt` SO_REUSEADDR/SO_REUSEPORT (2105), `libc::bind` (2141), `libc::listen` (2146), `libc::fcntl` O_NONBLOCK (2151-2152), then `TcpListener::from_raw_fd` | `libc:socket,setsockopt,bind,listen,fcntl` (Rust-named verbatim) |
| `rnx_net_listener_accept_start` | `try_accept` -> `entry.listener.accept()` mio (reactor.rs:1297), accepted stream registered (1332) | `stageb-libc-accept-not-rust-named` |
| `rnx_net_connect_wait`, `rnx_net_recv_or_wait`, `rnx_net_send_or_wait`, `rnx_net_send_buf`, `rnx_net_listener_accept_wait`, `rnx_dns_lookup_wait` | `submit_op`/`parked_wait` enqueue a `Request` and park on the `OpSlot` condvar (reactor.rs:1610-1618,1925-1940,2261-2264,2051-2062); the reactor thread's poll loop performs the actual connect/read/write/accept | `stageb-reactor-request-not-rust-named` |
| `rnx_dns_lookup_start` | `resolve_host` over `(host, 0).to_socket_addrs()` (reactor.rs:1624) in a DNS worker | `std-net-to-socket-addrs` |
| `rnx_net_recv_get`, `rnx_net_recv_array`, `rnx_net_close`, `rnx_net_error_text`, `rnx_net_take_error`, `rnx_net_listener_port`, `rnx_net_listener_close`, `rnx_dns_lookup_get`, `rnx_dns_lookup_error` | direct reads/removals on the reactor connection/socket/listener/DNS tables (`entry.read_buf`, `stream.take_error()`, `listener.local_addr()`, registry deregister) with no syscall of their own beyond what std/mio do internally | `reactor-table-*` per operation |

Headers verified on this machine: `/usr/include/sys/socket.h`
`socket` line 102, `bind` line 112, `connect` line 126,
`setsockopt` line 277, `listen` line 296, `accept` line 306;
`/usr/include/sys/epoll.h` `epoll_create1` line 115,
`epoll_ctl` line 124, `epoll_wait` line 138. The epoll family is
cluster-level Stage B data with no record claiming it yet (the
10am `mprotect` precedent): no `rnx_*` signature names it, mio
hides `epoll_create1`/`epoll_ctl`/`epoll_wait` inside
`Poll::new` (reactor.rs:990), `registry.register` (1658,1815,
2205,1332) and the poll loop, and `mio::Token`/`mio::Waker` have
no libc spelling at all. The trampoline owes the mapping from
the mio driver onto those three calls; recording them as the
underlying token of a specific `rnx_net_*` record would invent
a mapping the Rust text does not state.

Deferred, named, with the exact blocker per record group:

- `__rnx_reactor_bind_*` (10 hosted: connect/recv/send/recv_buf/
  send_buf/accept/dns in reactor.rs:2281-2510, handshake/
  tls_recv/tls_send in tls.rs:304-338; wasm/freestanding twins
  in reactor_wasm.rs/freestanding_stub.rs): the underlying
  operation is not a syscall but task binding over the reactor
  request queue (`submit_op_bound`, `OpSlot::bind_task`), so no
  honest underlying token exists; `__rnx_reactor_bind_recv_buf`
  and `__rnx_reactor_bind_send_buf` are also multi-line
  signatures (reactor.rs:2308,2336) with no single-line verbatim
  form to anchor. Blocker: task/slot queue semantics plus the
  mio poll driver (B2).
- `rnx_tls_*` (8, host_exports.txt:442-449): rustls sessions over
  `tls.rs`, no libc token at any layer. Blocker: foreign-crate
  substrate permanently (survey row, 10al).
- epoll_create1/epoll_ctl/epoll_wait as standalone records and
  the guard `raise`/`sigaction`/`sigaltstack` tokens: no
  verbatim extern line in this tree; header-verified targets
  only. Blocker: trampoline shape (B2).

Landing shape: `RtSocketForeignDecls` records the 20
`rnx_net_*`/`rnx_dns_*` symbols in alphabetical order with the
verbatim Rust signature line (trailing body brace dropped) and
the token per the table (stageb split: socket+connect 1,
socket+bind+listen 1, accept 1, reactor-request 6, all marked
`not-rust-named`; 1 verbatim `libc:` reuseport record; 1
`std-net-to-socket-addrs`; 9 `reactor-table-*`). All 20 are
`pub unsafe extern` (20 unsafe, 0 safe). Equivalence is a
fixture corpus under `tests/socketforeigndecl_fixtures/` (20
lines) plus `tests/signalforeigndecl_fixtures/` (2 lines)
generated by an oracle extractor (`target/10an-out/extract.py`,
kept out of git) anchored on the net.rs/io.rs lines, asserting
every `rnx_*` symbol verbatim in `host_exports.txt`, `kill`
absent from it, and the socket/epoll/signal header lines above.
Out: execution wiring, any `rustdep/`/`linker/`/`cli/` change,
invented mio-free signatures, and claiming mio internals as
libc tokens. Perf is n/a for declaration data; one smoke bench
per the 10al precedent over both new registries.

## Slice 10an: kill/signal and socket foreign-declaration pockets (landed)

Landed disposition, top-down from the boundary above:

1. `RtSignalForeignDecls` in `lib.rnx` (+137 lines with item 2,
   additive at end of file): 2 records.
   `kill` carries the verbatim io.rs:1989 extern line including
   the trailing `;` (`fn kill(pid: i32, sig: i32) -> i32;`),
   underlying `libc:kill`, block-unsafe via the enclosing
   `#[cfg(unix)] unsafe extern "C"` block (io.rs:1987-1990, the
   10am longjmp precedent; `isUnsafe` returns true for every
   record in the set). `rnx_process_kill` carries the verbatim
   io.rs:2405 line with the trailing body brace dropped,
   underlying `libc:kill,std-child-kill` naming both arms of
   `process_kill_impl` (unix resolves the pid from the child
   table then calls `kill`; non-unix calls `child.kill()`).
   Lookup surface matches the control registry: `count`,
   `indexOfSymbol`, `signatureOf`, `underlyingOf`, `isUnsafe`,
   `dumpText`.
2. `RtSocketForeignDecls`: declaration records for all 20
   `rnx_net_*`/`rnx_dns_*` symbols in alphabetical order, each
   with the verbatim single-line Rust signature (trailing body
   brace dropped) and the boundary token: stageb split is
   socket+connect 1 (`rnx_net_connect_start`), socket+bind+
   listen 1 (`rnx_net_listener_bind`), accept 1
   (`rnx_net_listener_accept_start`), reactor-request 6, all
   marked `not-rust-named`; 1 verbatim `libc:` record
   (`rnx_net_listener_bind_reuseport`:
   `libc:socket,setsockopt,bind,listen,fcntl`, every name a
   Rust `libc::` call site at reactor.rs:2099-2152); 1
   `std-net-to-socket-addrs` (`rnx_dns_lookup_start` via
   `resolve_host`); 9 `reactor-table-*`. All 20 records are
   `pub unsafe extern` in Rust (20 unsafe, 0 safe); the mio
   types (`Token`, `Waker`, `Registry`, `Events`) appear in no
   signature and in no record. Same lookup surface, with the
   prefix-rule `isUnsafe`.
3. No Rust source was touched and no minimal hook was needed.
   The parallel `rustdep/` work (abi fn-loop gate family) and
   the four unstaged `benches/*.rnx` tweaks in the tree are
   untouched.

Equivalence evidence:

- The oracle (`target/10an-out/extract.py`, kept out of git;
  gated dump scratch removed after the run) anchors on the
  `fn kill` line in `native/io.rs` (asserting the enclosing
  `unsafe extern "C"` and `#[cfg(unix)]` lines), the
  `rnx_process_kill` line in the same file, and every
  `pub unsafe extern "C" fn rnx_net_*`/`rnx_dns_*` line in
  `native/net.rs`, asserts `kill` is absent from
  `host_exports.txt` while `rnx_process_kill` (line 351) and
  all 20 socket symbols are present verbatim, and verifies
  the header lines on this machine (`sys/socket.h` socket
  102, bind 112, connect 126, setsockopt 277, listen 296,
  accept 306; `sys/epoll.h` epoll_create1 115, epoll_ctl 124,
  epoll_wait 138; `signal.h` kill 112, raise 123, sigaction
  243, sigaltstack 333). It generated
  `tests/signalforeigndecl_fixtures/signal_corpus.txt` (2
  lines) and `tests/socketforeigndecl_fixtures/socket_corpus.txt`
  (20 lines); generation ran twice byte-identical (md5
  `133f0fd2d022d884465f792dab9f2cd7`,
  `2ec88cdd1a4f5131e1490778516c4415`).
  `tests/signalforeigndecl_oracle.rnx` and
  `tests/socketforeigndecl_oracle.rnx` recompute both dumps
  byte for byte and assert coverage classified from the
  corpora itself: signal 2 total, 2 libc-headed, both unsafe;
  socket 20 total, 4 dns + 16 net, 20 unsafe + 0 safe,
  stageb-libc 3 (every token asserted to contain
  `not-rust-named`), stageb reactor-request 6, verbatim
  `libc:` 1, `std-net-` 1, `reactor-table-` 9. Gated dumps
  (`RNX_10AN_DUMP_DIR`) diffed identical against both
  fixtures, and the gated 10al/10am corpora (io, fs, mmap,
  control) diffed identical in the same gated run.
- Directed tests: `tests/signal_foreign_decls.rnx` (3: count
  and order, verbatim signatures, block-unsafe and
  underlying pins, dump shape) and
  `tests/socket_foreign_decls.rnx` (4: count and block
  indices, verbatim signatures, all-unsafe pins, underlying
  mapping including the reuseport verbatim libc list and
  every stageb marking, dump shape).
- Regression: bounded `ForeignDecl` subset passes 26 tests
  (10am capital-F set plus the 12 new: 3 signal directed,
  2 signal oracle, 4 socket directed, 2 socket oracle,
  1 bench), observed twice; bounded `foreignDecl` subset
  passes 7 (the 10al io set, gated dump identical). The full
  bounded `rnx test --project runtime` from
  `compiler/selfhost` produced no summary inside its 120 s
  bound on two attempts under load averaging 15-21 (both
  exit 124, tails held only the usual vendor warnings, no
  failures recorded). The expected count is 652 (640 prior
  + 12 new); that count is not claimed as observed. Rerun
  the full suite when the machine is quiet before relying
  on it.

Perf: n/a for declaration data; no hot path was touched and
no pocket was rewired. `tests/bench_signal_socket_foreign_decls.rnx`
smokes both registries (20,000 rounds over
`all()`/`dumpText()`, 272 ms single-test time under load)
only to catch accidental quadratic blowups in the registries
themselves.

Deviations and findings:

- The epoll family (`epoll_create1` sys/epoll.h:115,
  `epoll_ctl` :124, `epoll_wait` :138, all header-verified)
  has no record: no `rnx_*` signature names it and mio hides
  all three inside `Poll::new` (reactor.rs:990),
  `registry.register` (1658,1815,2205,1332) and the poll
  loop, so claiming any of them as a specific record's
  underlying token would invent the trampoline's mapping.
  Cluster-level Stage B target, deferred named (the 10am
  `mprotect` precedent).
- `__rnx_reactor_bind_*` (10 hosted) deferred named: their
  underlying operation is task binding over the reactor
  request queue (`submit_op_bound`, `OpSlot::bind_task`),
  not a syscall, so no honest underlying token exists;
  `__rnx_reactor_bind_recv_buf`/`_send_buf` are also
  multi-line signatures (reactor.rs:2308,2336) with no
  single-line verbatim form. `rnx_tls_*` (8) deferred named:
  rustls sessions, no libc token at any layer. The guard
  `raise`/`sigaction`/`sigaltstack` libc call sites
  (guard.rs:64,93,113) are surveyed-not-recorded: no
  verbatim extern line in this tree anchors them.
- `rnx_process_kill`'s token names both impl arms
  (`libc:kill,std-child-kill`) instead of claiming the
  wrapper is only `kill`: the unix arm does child-table
  pid resolution plus already-exited checks before the
  `kill` call, and the non-unix arm never reaches `kill`.
- Test-subset filters are case-sensitive on test-function
  names: `ForeignDecl` selects the capital-F sets (10am
  control/fs plus 10an) and misses the 10al lowercase
  `foreignDecl*` tests; both subsets were run to cover the
  gated corpora.

Files: `lib.rnx` (+137 lines: `RtSignalForeignDecls`,
`RtSocketForeignDecls`), `tests/signal_foreign_decls.rnx`
(39), `tests/signalforeigndecl_oracle.rnx` (84),
`tests/socket_foreign_decls.rnx` (58),
`tests/socketforeigndecl_oracle.rnx` (118),
`tests/bench_signal_socket_foreign_decls.rnx` (32),
`tests/signalforeigndecl_fixtures/signal_corpus.txt` (2
lines), `tests/socketforeigndecl_fixtures/socket_corpus.txt`
(20 lines), this README section (boundary plus landed).
Verification: bounded ForeignDecl subset 26 passed (twice),
bounded foreignDecl subset 7 passed, all six gated corpora
(io/fs/mmap/control/signal/socket) identical, oracle
generation twice byte-identical, all 21 `rnx_*` symbols
verbatim in `host_exports.txt`, `kill` absent from it,
`rnx fmt --check` clean on touched rnx files. Full suite:
two 120 s attempts produced no summary under load (see
above); no Rust tiers were needed (no Rust touched).

Deferred, named: execution wiring (the trampoline mapping
each record onto its underlying operation, including the
mio driver onto socket/connect/bind/listen/accept plus
epoll_create1/epoll_ctl/epoll_wait and the memmap2 flags/
protections question from 10am), `__rnx_reactor_bind_*`
declaration data (blocker: task/slot queue semantics plus
multi-line signatures, above), `rnx_tls_*` (blocker:
rustls substrate), the guard signal tokens (blocker: no
verbatim extern anchor), the type-name registry decisions
(ranked item 6, still no consumer), box-identity
unification (ranked item 7), and the substrate/decision
items (ii)/(iii) in the 10ai boundary.
Declarations-as-data with equivalence tests remains the
landing pattern until a trampoline shape is chosen.

Recommended 10ao: rerun the full bounded runtime suite to
close the 652 count once the parallel load clears, then
the trampoline-shape decision (execution wiring for the
10al/10am/10an declaration records: io 15 + fs 42 + control
2 + signal 2 + socket 20 = 81 records), or the
`__rnx_reactor_bind_*` honesty call if a consumer needs
those signatures as data.

## Slice 10ao boundary: trampoline survey and shape decision (recorded before coding)

Survey at HEAD 622154d0 over the Rust runtime, the LLVM and
Cranelift backends, the linker entry paths in `cli`, the
frontend native-import machinery, and this package's pockets.
Three trampoline shapes already exist in the tree, and the
decision below reuses all three rather than inventing a
fourth.

### (a) Rust-side trampolines and entry today

- Product entry: the LLVM backend synthesizes the entry glue
  (`synthesize_glue`, `compiler/llvm/src/codegen/mod.rs:2908`):
  `rnx_entry_main` wraps the user entry, the compiler-emitted
  `main(argc, argv)` calls `rnx_init` (declared there, defined
  in `native/io.rs:289`), the closure-init registration, and
  the `rnx_set_allocator` / `rnx_set_panic_handler` setters
  when those attributes are present. Cranelift renames a
  `main` entry to `__rnx_user_main`
  (`compiler/cranelift/src/jit/compile.rs:684`). The linker
  entry symbol is `_start` (`compiler/cli/src/cmd/build.rs:2109`
  and twins). None of this is rnx code today, and none of it
  changes in this slice: it is the permanent entry trampoline
  the 10a README already reserves in Rust.
- Archive embedding: `compiler/runtime/build.rs` builds
  `libruntime_native.a` (merging mio/rustls/regex and friends,
  `MERGE_DEPS` at build.rs:9), `compiler/runtime/src/lib.rs:14`
  embeds the bytes, and `cli` pushes the single archive input
  into every link (`compiler/cli/src/cmd/build.rs:2103`).
  `__rnx_*` and `rnx_*` symbols reach products as
  `#[unsafe(no_mangle)] pub unsafe extern "C" fn` bodies in
  that archive; compiled products carry them as plain
  undefined imports resolved at link time (observed in this
  slice: a probe object's `nm` shows `U rnx_alloc` etc. and
  `T rnx_probe_triple` for an rnx `export fn`). The Rust
  bodies then call `libc::` / `std::` directly.
- Thread entry: `rnx_thread_spawn`
  (`compiler/runtime/src/native/sync.rs:1449`) packs the raw
  entry pointer and submits a Rust closure that runs
  `guard_thread_init`, then `thread_main` (sync.rs:34,
  transmutes the packed pointer back to an
  `unsafe extern "C" fn() -> usize`) under `catch_unwind`;
  `rnx_thread_spawn_closure` (sync.rs:1662) is the same shape
  over closure boxes via `closure_thread_main` (sync.rs:1651).
  So the codebase's thread trampoline is a Rust closure over
  a C function pointer, never linker magic.

### (b) rnx foreign-function declarations in the landed compiler

The mechanism exists and is in daily use; there is no
`@std/ffi` package (the stdlib tree has no ffi directory) and
none is needed:

- Syntax: `import { fn name(params): Ret } from native "lib"`
  (`compiler/frontend/src/parser.rs:774` rejects the removed
  bare `native "lib" { ... }` block form and names this
  spelling). Signatures are retained as `NativeFnSig`
  (`compiler/frontend/src/ast.rs:136`) through module merge
  so later passes see the foreign signatures
  (`compiler/frontend/src/modules.rs:184` area). The manual
  states the contract (`website/src/content/manual/13-hardware-and-ffi.md:29`):
  plain C-ABI types only (`Int`, `Float`, `Byte`, `Bool`,
  `Pointer<T>`), the linker appends `-l<lib>` at build time
  (`"c"` is already in the default set), and the JIT resolves
  symbols from the host loader at run time.
- This package already uses it: `lib.rnx:24-28` declares
  `malloc`/`free` from native `"c"` and calls them inside
  `unsafe {}`. Stdlib uses the sibling runtime-import form
  (`from runtime "process"`, `compiler/stdlib/src/process/lib.rnx:47`)
  for `__rnx_*` substrate, which is a different surface from
  Stage B libc declarations and stays as is for Stage A.
- C-ABI export side: a free `export fn` is a C export
  (semantic checks at `compiler/frontend/src/semantic/mod.rs:1240`
  onward). Two constraints matter for trampoline signatures
  and both have an established workaround, verified by probe
  in this slice (objects under `target/10ao-out/probe*`):
  a `Pointer<Byte>` parameter requires a synthetic
  `<name>_len: Int` sibling (semantic/mod.rs:1335) and a
  `Pointer<Byte>` return is rejected outright
  (semantic/mod.rs:1362). Pointer-typed record parameters
  and returns therefore cross the trampoline boundary as
  `Int` addresses, exactly the `rtSysAlloc` precedent
  (`fn rtSysAlloc(size: Int, align: Int): Int`, lib.rnx:7306).
  32-bit parameters (`rnx_print_val` tag `u32`; `kill` and
  `longjmp` `i32` parameters) are accepted as `UInt32`/`Int32`
  but lowered in 64-bit registers (probe disassembly reads
  the full `%rsi`), so trampoline wrappers mask to the
  declared width on entry. The probe also confirmed the
  load-bearing fact: `export fn rnx_probe_triple` emits the
  exact symbol `T rnx_probe_triple` in an object, and
  `rnx build --lib` emits a static archive of the export set,
  so an rnx trampoline archive can carry the `rnx_*` names
  verbatim.
- Limits that do not bind the 81 records: managed types
  (`String`, `Array`, objects, closures) are rejected on the
  foreign and C-export surfaces, and callbacks and variadics
  are outside the bindgen-emitted shape. Every one of the
  81 recorded signatures uses only `i64`/`u64`/`usize`/`u32`/
  `i32`/`bool`/`*const u8`/`*mut u8`/void, so each is
  expressible under the Int-address convention plus entry
  masking. No record signature needs a function pointer, a
  by-value struct, or a variadic.

### (c) How landed pockets script substrate calls today

The seam pattern a trampoline replaces is already uniform:
pockets in `lib.rnx` call substrate through module-private
seam functions, never through invented globals. `rtSysAlloc`/
`rtSysFree` (lib.rnx:7306,7328) wrap the native `malloc`/`free`
declarations; the sync pocket scripts its lock substrate
through `substrateLock`/`substrateUnlock` (lib.rnx:9063);
the alloc/free header logic, stdio cache, and reactor sim
all take their substrate inputs through explicit seam
methods whose returns the tests script. The installed-path
precedent is `installed_allocator_check.rnx` (10h): rnx code
behind the identical names, installed through the landed
`#[GlobalAllocator]` registration, with the compiler glue
calling `rnx_set_allocator` (codegen above). Stage B wiring
is that pattern at archive scope instead of attribute scope.

### Decision

**Chosen shape: rnx-language trampoline wrappers over
`from native "c"` declarations, with the 10al-10an
declaration records (`RtForeignDecls` and siblings in
`lib.rnx`) remaining the source of truth.** Concretely, a
future execution-wiring slice adds, per record cluster, an
rnx module in this package holding (i) `import { fn ... }
from native "c"` declarations for the target libc calls and
(ii) one `export fn <record-symbol>` wrapper per record
whose body is `unsafe {}` foreign calls plus the modeled
logic the pocket already owns. Pointer parameters and
returns cross as `Int`; 32-bit parameters are masked on
entry; `bool` returns stay `Bool`. The entry trampoline
(product `main`/`_start` glue, lib.rs archive embedding,
`rnx_init` path) stays Rust exactly as (a) records, and the
linker stays a linker: it keeps appending `-lc` and pulling
archive members by symbol.

Where each token family lands under this shape:

- `libc:` tokens (Rust-named verbatim): the wrapper calls
  the named libc function(s) directly. Thin wrappers; no
  mapping owed beyond the call.
- `stageb-libc-*-not-rust-named` tokens (`mmap`, `munmap`,
  `msync`, `socket`, `connect`, `bind`, `listen`, `accept`,
  and the epoll family named in 10an): the token already
  names the Stage B libc target header-verified in 10am/10an,
  so the wrapper declares that exact name from native `"c"`.
  What the trampoline still owes per cluster is the
  semantics the Rust crate chose internally: memmap2's
  protection/flags per mode (fs.rs:753,762,797) and mio's
  nonblocking registration model for the socket records.
  Those are Rust-behavior decisions to pin against the
  modeled `RtReactorSim` pockets before wiring, not
  compiler features.
- `std-*` / `pretty-*` tokens: no libc name is Rust-named,
  so the wrapper must lower the Rust `std` operation to
  direct libc calls (`open`/`read`/`write`, `clock_gettime`,
  `getenv`, and kin) as new per-record logic. The token
  stays honest until that lowering is written and tested;
  this slice records the obligation, not the lowering.
- `stageb-reactor-request-not-rust-named` and the new
  `reactor-bind-*` records: these are not thin wrappers at
  any declaration shape. Their operation is task/slot
  binding over the reactor request queue
  (`submit_op_bound` reactor.rs:1600, `OpSlot::bind_task`
  reactor.rs:46), executed by the mio poll driver. Under
  the chosen shape they wire only after an rnx epoll driver
  (`epoll_create1`/`epoll_ctl`/`epoll_wait`, header-verified
  in 10an) replaces the mio driver behind the same queue
  semantics; the modeled `RtReactorSim` decisions are the
  specification for that driver.
- `reactor-table-*` tokens: the trampoline is the modeled
  table logic itself (already pocketed as `RtReactorSim`
  decisions), needing real table storage at wiring time,
  not a foreign declaration.

Alternatives considered and rejected:

- Generated Rust shim layer (hand- or machine-written
  `#[no_mangle]` wrappers in `compiler/runtime` calling
  `libc::` directly, generated from the records). Rejected:
  it freezes a second implementation language at exactly
  the boundary Stage B exists to shrink, duplicates what
  `from native "c"` already expresses, and makes every
  future cluster a Rust edit in a tree this slice must not
  touch. Dissent noted: it is the lowest-risk shape for
  signatures needing exact 32-bit widths, because Rust
  states `i32`/`u32` directly; the probe evidence above
  (mask-on-entry) prices that risk as conventions, not
  blockers, so the dissent does not carry.
- Linker aliasing (link-time symbol alias from each record
  name to its libc target, no wrapper bodies). Rejected:
  aliasing only works when name, arity, and return match,
  which holds for almost none of the 81 (for example
  `rnx_fs_read_text(*const u8) -> *mut u8` is not
  `open`/`read` under any alias, and `rnx_net_*` records
  carry reactor-table semantics no libc name has). It also
  has no supporting machinery in the landed linker paths
  surveyed in (a).
- RootASM `_start` in rnx now (Stage C pulled forward).
  Rejected: Stage C is the freestanding skeleton's shape
  (10al boundary), it solves process entry rather than the
  per-symbol substrate, and host entry glue already works
  in the backends. It remains the optional end state only
  if a freestanding target ever needs it.

Compiler-feature prerequisites, named precisely:

- None for the declaration mechanism or the export
  mechanism: `from native "c"` (parser.rs:774) and
  `export fn` C exports (semantic/mod.rs:1240) are landed,
  and the probe in this slice emitted exact record-shaped
  symbols from both.
- Two conventions, not features: `Int` for pointer
  parameters/returns (semantic/mod.rs:1335,1362) and
  mask-on-entry for 32-bit parameters (probe disassembly).
  An exact-width C-ABI parameter type and a pointer-return
  C export allowance are optional hardening a later slice
  may request; neither blocks the first wiring cluster.
- The one non-language prerequisite execution wiring owes
  is archive integration: `cli` today pushes the single
  Rust runtime archive (`build.rs:2103`); placing an rnx
  trampoline archive ahead of it in the link inputs (the
  `--lib` export archive shape probed here) is `cli/`/
  linker work for the wiring slice, outside this slice's
  write scope. The `longjmp`/`_longjmp` records additionally
  owe a `setjmp`-side substrate decision (their Rust
  counterpart is `export_trap`, export.rs:107-128), and
  their foreign declarations spell the noreturn target as
  a `Void` call that never returns.

Landing shape for this slice (data only, per precedent): a
`reactor-bind` honesty pocket for the 10 deferred
`__rnx_reactor_bind_*` records (underlying = task/OpSlot
binding over `submit_op_bound`/`bind_task`, never a libc
token; the two multi-line signatures at reactor.rs:2308 and
2336 collapsed to single-space form by the extractor,
documented as the one normalization), plus a
trampoline-mapping table pinning all 91 records (81 prior +
10 bind) to their shape class and target token under the
decision above, with oracle and directed tests. No
execution wiring, no Rust edits.

Out: trampoline bodies, `from native` declarations in
`lib.rnx` beyond the existing malloc/free pair, archive or
linker integration, the memmap2 flags/protections pin, the
epoll driver, and the `std-*` libc lowerings. Perf is n/a
for decision data; one smoke bench per precedent.

## Slice 10ao: trampoline decision, reactor-bind pocket, mapping table (landed)

Landed disposition, top-down from the boundary above:

1. `RtReactorBindForeignDecls` in `lib.rnx`: declaration
   records for all 10 hosted `__rnx_reactor_bind_*` symbols
   in alphabetical order, each with the verbatim hosted
   signature (trailing body brace dropped) and an honesty
   token naming the Rust impl: 7 `reactor-bind-submit-bound-*`
   (`submit_op_bound` at reactor.rs:1600, which itself calls
   `slot.bind_task` and enqueues) and 3
   `reactor-bind-task-*` (`bind_task` plus direct mechanisms:
   accept via try_accept/enqueue, dns via the existing dns
   slot, handshake via try_tls/enqueue). No token claims a
   libc name; the oracle test asserts none starts with
   `libc:` or `stageb-libc`. All 10 records are
   `pub unsafe extern` (10 unsafe, 0 safe). Same lookup
   surface as the socket registry.
2. `RtTrampolineDecl` and `RtTrampolineMap`: the decision
   as data. All 91 records (81 prior + 10 bind) in
   alphabetical order, each `(symbol, shape, target,
   underlying)` where underlying is the committed token
   verbatim and shape/target follow the boundary rules:
   `direct` 9 (Rust-named libc, target is the libc list),
   `stageb-libc` 9 (target strips the `-not-rust-named`
   marking: mmap 4, msync 1, munmap 1, socket+connect 1,
   socket+bind+listen 1, accept 1), `stageb-handle` 2
   (target `handle-addr`/`handle-len`), `lowering` 46
   (target is the std/pretty token, naming the Rust impl
   still to be lowered), `reactor-request` 6 (target is
   the owed epoll driver family), `reactor-table` 9
   (target is the table token), `reactor-bind` 10 (target
   is the bind token). Lookup surface: `count`,
   `indexOfSymbol`, `shapeOf`, `targetOf`, `underlyingOf`,
   `dumpText` (parts-buffer join, trailing newline).
3. No Rust source was touched and no minimal hook was
   needed. Probe objects under `target/10ao-out/` (removed
   after the run) verified the two load-bearing compiler
   facts: an rnx `export fn` emits its exact C symbol
   (`T rnx_probe_triple`), `rnx build --lib` archives the
   export set, and a `UInt32` export parameter is read in
   the full 64-bit register (`lea (%rdi,%rsi,1),%rax`).
   The parallel `rustdep/` work and the four unstaged
   `benches/*.rnx` tweaks in the tree are untouched.

Equivalence evidence:

- The oracle (`target/10ao-out/extract.py`, kept out of
  git; probe objects and gated dump scratch removed after
  the run) anchors on the hosted
  `pub unsafe extern "C" fn __rnx_reactor_bind_*` lines in
  `reactor.rs` (accept/connect/dns/recv/recv_buf/send/
  send_buf) and `tls.rs` (handshake/tls_recv/tls_send),
  asserts all 10 names present verbatim in
  `host_exports.txt` (lines 27-36), asserts the 81 prior
  corpus symbols present verbatim there too except the
  three foreign imports (`kill`, `longjmp`, `_longjmp`,
  asserted absent), and classifies every record by the
  boundary rules. It generated
  `tests/reactorbindforeigndecl_fixtures/reactor_bind_corpus.txt`
  (10 lines) and `tests/trampoline_fixtures/trampoline_corpus.txt`
  (91 lines); generation ran twice byte-identical (md5
  `0ea0f72b5e2cc925d419c91ed106b9ed`,
  `f0758af5a825c920fb4c4c7b7c469f69`).
  `tests/reactorbindforeigndecl_oracle.rnx` and
  `tests/trampoline_oracle.rnx` recompute both dumps byte
  for byte and assert coverage classified from the corpora
  themselves: bind 10 total, 10 unsafe, 7 submit-bound +
  3 task-bind, no libc-headed token; map 91 total with
  shapes direct 9, stageb-libc 9, stageb-handle 2,
  lowering 46, reactor-request 6, reactor-table 9,
  reactor-bind 10, and the prior-81 split asserted as a
  sum over the corpus. Gated dumps (`RNX_10AO_DUMP_DIR`)
  diffed identical against both fixtures, and the gated
  10al/10am/10an corpora (io, fs, mmap, control, signal,
  socket) diffed identical in gated reruns.
- Directed tests: `tests/reactor_bind_foreign_decls.rnx`
  (4: count/order/block indices, verbatim signatures
  including both collapsed multi-line forms, unsafe pins,
  underlying mapping with the never-libc assertions and
  dump shape) and `tests/trampoline_map.rnx` (5: count
  and indices, shape/target pins for every class including
  the stripped stageb targets, missing-symbol arms,
  underlying echo, dump shape with 4 fields per record).
- Regression: bounded `ForeignDecl` subset passes 32 tests
  (26 prior 10am/10an + 6 new bind: 4 directed, 2 oracle);
  bounded `trampolineMap` subset passes 7 (5 directed,
  2 oracle); bounded `foreignDecl` subset passes 7 (the
  10al io set, gated io dump identical); bounded
  `benchTrampolineDecls` passes 1 (256 ms single-test time
  under load, 5,000 rounds over both new registries). The
  full bounded `rnx test --project runtime` from
  `compiler/selfhost` produced no summary inside its 120 s
  bound on two attempts under load averaging 41-48 (both
  tails held only the usual vendor warnings, no failures
  recorded). The expected count is 666 (652 prior + 4 bind
  directed + 2 bind oracle + 5 map directed + 2 map oracle
  + 1 bench); that count is not claimed as observed. Rerun
  the full suite when the machine is quiet before relying
  on it.

Perf: n/a for decision data; no hot path was touched and
no pocket was rewired. `tests/bench_trampoline_decls.rnx`
smokes both new registries (5,000 rounds over
`all()`/`dumpText()`, 256 ms single-test time under load)
only to catch accidental quadratic blowups in the
registries themselves.

Deviations and findings:

- The two multi-line signatures (reactor.rs:2308-2315,
  2336-2343) have no single-line verbatim form. The
  extractor joins the wrapped lines, collapses whitespace
  runs to single spaces, removes the spaces the break
  introduces just inside the parentheses, and drops the
  trailing body brace. The Rust trailing comma after
  `timeout_ms: i64,` survives the collapse, so the record
  reads `timeout_ms: i64,)`. Every other byte is the Rust
  text. This is the one normalization in the pocket and
  the oracle pins it.
- `send_buf`'s bind record has a direct-send fast path
  (`direct_send_buf_code`, reactor.rs:2382) before the
  submit-bound enqueue and a `task == 0` shortcut; the
  token names only the submit-bound binding, which is the
  operation the signature exists for. The fast path is
  reactor-internal behavior for the future epoll driver
  slice, not a foreign declaration.
- The probe found the export-fn surface narrower than the
  foreign-import surface: `Pointer<Byte>` returns are
  rejected and `Pointer<Byte>` parameters demand a
  synthetic `_len` sibling (semantic/mod.rs:1335,1362).
  The decision's Int-address convention (the `rtSysAlloc`
  precedent) routes around both without a compiler change,
  and the second probe confirmed `UInt32` parameters are
  accepted but read as full 64-bit registers, hence the
  mask-on-entry convention for the five 32-bit-width
  records (`rnx_print_val` tag, `kill` pid/sig,
  `longjmp`/`_longjmp` val). Neither constraint is claimed
  as a missing compiler feature; both are named
  conventions of the chosen shape, with exact-width C-ABI
  exports recorded as optional hardening.
- Test-subset filters are case-sensitive on test-function
  names (the 10an finding repeats): `ForeignDecl` selects
  the capital-F sets and misses the 10al lowercase
  `foreignDecl*` tests; both subsets were run to cover the
  gated corpora.

Files: `lib.rnx` (+238 lines: `RtReactorBindForeignDecls`,
`RtTrampolineDecl`, `RtTrampolineMap`),
`tests/reactor_bind_foreign_decls.rnx` (60),
`tests/reactorbindforeigndecl_oracle.rnx` (94),
`tests/trampoline_map.rnx` (84),
`tests/trampoline_oracle.rnx` (117),
`tests/bench_trampoline_decls.rnx` (32),
`tests/reactorbindforeigndecl_fixtures/reactor_bind_corpus.txt`
(10 lines), `tests/trampoline_fixtures/trampoline_corpus.txt`
(91 lines), this README section (boundary plus landed).
Verification: bounded ForeignDecl subset 32 passed,
trampolineMap subset 7 passed, foreignDecl subset 7
passed, benchTrampolineDecls 1 passed, all eight gated
corpora (io/fs/mmap/control/signal/socket/bind/map)
identical, oracle generation twice byte-identical, all 88
host-export symbols verbatim in `host_exports.txt` (the 3
foreign imports asserted absent), `rnx fmt --check` clean
on touched rnx files. Full suite: two 120 s attempts
produced no summary under load (see above); no Rust tiers
were needed (no Rust touched).

Deferred, named: execution wiring under the chosen shape
(rnx `export fn` wrappers over `from native "c"`, starting
with the 9 `direct` records), the archive-integration
prerequisite in `cli/` (placing an rnx trampoline archive
ahead of the single Rust runtime archive input), the
memmap2 flags/protections pin for the `stageb-libc` mmap
records, the `std-*` libc lowerings for the 46 `lowering`
records, the rnx epoll driver behind the 6
`reactor-request` and 10 `reactor-bind` records, the
`setjmp`-side substrate decision for `longjmp`/`_longjmp`,
`rnx_tls_*` declaration data (blocker: rustls substrate,
unchanged), the guard signal tokens (blocker: no verbatim
extern anchor, unchanged), the type-name registry
decisions (ranked item 6, still no consumer),
box-identity unification (ranked item 7), and the
substrate/decision items (ii)/(iii) in the 10ai boundary.

Recommended 10ap: rerun the full bounded runtime suite to
close the 666 count once the parallel load clears, then
the first execution-wiring slice under the chosen shape:
rnx trampoline wrappers for the 9 `direct` records
(`rnx_io_is_tty`, `rnx_io_winsize`, `rnx_io_read_line`,
`rnx_io_set_raw`, `kill`, `longjmp`, `_longjmp`,
`rnx_process_kill`, `rnx_net_listener_bind_reuseport`)
as `export fn` wrappers over existing `from native "c"`
declarations in a scratch-verified pocket, with the
archive-integration question in `cli/` surveyed before
any of it links.

## Slice 10ap: direct-class trampoline wrappers, first execution wiring (landed)

Landed disposition, top-down from the 10ao decision:

1. `trampoline_direct.rnx` (new, 387 lines after `fmt`): one
   `export fn` per `direct` record over `from native "c"`
   declarations, signatures adapted only by the named
   conventions. Per record: `_longjmp` and `longjmp`
   (`env: *mut u8` to `Int`, `val: i32` to `Int` masked with
   `& 4294967295`, noreturn to `Void`); `kill` (`i32` pair to
   masked `Int`, `i32` return to `Int`); `rnx_io_is_tty`
   (`i64` fd kept `Int`, `bool` return kept `Bool`, Rust
   range guard `0..i32::MAX` kept before the `isatty`
   forward); `rnx_io_read_line`, `rnx_io_winsize` and
   `rnx_io_set_raw` (`*mut u8` returns to `Int` addresses);
   `rnx_process_kill` (`i64` pair kept `Int`, signal masked
   to 32 bits); `rnx_net_listener_bind_reuseport`
   (`host: *const u8` to `Int` plus the synthetic `host_len`
   sibling semantic/mod.rs:1335 requires, port kept `Int`).
   The file is deliberately not imported by `lib.rnx` and
   not a `Project.config` entry: it is a standalone `--lib`
   compilation unit, so the runtime test graph and the
   embedded driver graph do not compile it. It does join
   the `cli/build.rs` embedding (every `.rnx` under
   `compiler/selfhost/` is embedded as bytes);
   `cargo check -p cli --profile ci-test` passes with it
   present (40.68 s, one pre-existing `parsed_part` warning
   in untouched cli code). No name collisions: no
   `export fn` with any of the nine names exists in
   `lib.rnx` or its tests (only string literals in the
   declaration records).
2. Cli archive survey (read-only, no edits): a program
   link today is user objects, then the single
   `resolved_runtime.archive_input()` (`cli/src/cmd/mod.rs:50`,
   pushed at `build.rs:2103` and twins), then foreign libs
   from the link plan. There is no slot for an rnx trampoline
   archive. Worse, `rnx build --lib` bundles the Rust
   `runtime_native` archive into its output, and that
   archive already defines six of the nine symbols
   (everything except the identity imports `kill`,
   `longjmp`, `_longjmp`): the first scratch link failed
   with multiple-definition errors for exactly those six.
   The cli integration slice therefore owes: build the
   wrapper file as a `--lib` unit, take only its `user.o`
   member (or build with `--emit-obj` and archive that),
   insert it ahead of the runtime archive input, and drop
   or let the static linker skip the Rust definitions of
   the covered symbols (per-member extraction makes order
   alone insufficient once a Rust member is pulled for a
   sibling symbol). Until that slice lands, nothing links
   this archive into a product; the proof below hand-links
   in scratch only.
3. The identity-record defect (compiler finding, not
   worked around): a native import may not share its local
   name with an export (`duplicate foreign function` E108,
   lir lower/mod.rs:1465), so `kill`, `longjmp` and
   `_longjmp` use the `as` alias form
   (`fn kill(...) as cKill`, symbol stays `kill` per
   lower/mod.rs:1518-1521). That compiles and emits the
   exact `T` symbols, but the generated foreign thunk
   (`__rnx_impl_1_kill` in `user.o`) calls itself with no
   relocation: when the foreign symbol equals a defined
   export in the same module, the thunk binds locally
   instead of staying an external PLT call. `kill`,
   `longjmp` and `_longjmp` wrappers, and `rnx_process_kill`
   through its `cKill` forward, therefore recurse at
   runtime if linked from this archive. Do not link them
   ahead of libc until the compiler keeps such thunks
   external, or drop the three identity records from the
   archive (libc already provides those symbols; a Rust
   program never defined them). The link proof does not
   call these four.

Equivalence evidence:

- Symbol emission: `rnx build --lib --cpu-versions
  baseline` on the wrapper file (scratch copy under
  `target/10ap-out/`, bounded 4 GiB) produces
  `libtrampoline_direct.a`; the `user.o` member's global
  `T` symbols are exactly `_longjmp`, `kill`, `longjmp`,
  `rnx_io_is_tty`, `rnx_io_read_line`, `rnx_io_set_raw`,
  `rnx_io_winsize`, `rnx_net_listener_bind_reuseport`,
  `rnx_process_kill` (9, no extra, no missing). Baseline
  matters: the default `fat` CPU versions add exported
  clones of private helpers (`directParseIpv4.b0` etc.).
- Hand-link proof (scratch only, `cc` in
  `target/10ap-out/`, extracted `user.o` first with
  `--allow-multiple-definition` against the bundled
  runtime archive for the `rnx_ensure_init`/`rnx_export_*`
  scaffolding): a C program calling five wrappers, stdin
  from `/dev/null`, exit 0, output `is_tty_devnull=0`,
  `is_tty_neg=0`, `is_tty_huge=0` (fd `2^32+1` rejected by
  the Rust range guard, not masked to fd 1),
  `winsize=80,24` (ioctl default on a pipe),
  `set_raw_neg=1`, `set_raw_devnull=1`,
  `read_line_eof=[]`, `reuseport_fd=4` with an ephemeral
  bound port, `reuseport_badport=-1`,
  `reuseport_badhost=-1`. The 32-bit masking convention
  itself is pinned by disassembly of the kill thunk
  (`mov %edi,%edi` / `mov %esi,%esi`) plus the explicit
  `& 4294967295` masks in the wrappers; it cannot be
  exercised at runtime until the identity defect above
  is fixed.
- Directed tests `tests/trampoline_direct.rnx` (3):
  direct count recomputed from `RtTrampolineMap` is 9,
  every direct target token pinned, and each record
  signature recomputed from its registry (`RtForeignDecls`,
  `RtControlForeignDecls`, `RtSignalForeignDecls`,
  `RtSocketForeignDecls`) asserted verbatim against the
  adapted wrapper signature table.
- Regression: bounded `rnx test --project runtime` from
  `compiler/selfhost` passes 669 tests (666 at HEAD plus
  the 3 new), observed on the second attempt; the first
  attempt hit its 180 s bound with no summary under load
  (exit 124) and is not claimed. Bounded subsets
  `ForeignDecl` (32) and `trampolineMap` (7) pass, so the
  gated 10al-10ao corpora are unchanged in behavior.
  `rnx fmt --check` clean on both new files. No Rust
  tiers were run beyond the cli check above: no Rust
  source changed, and the new `.rnx` file is outside the
  `lib.rnx` graph the driver compiles.

Deviations from the Rust bodies, named plainly (the
10ao "thin wrapper" expectation does not hold for four
records; the tokens name the libc calls Rust makes, but
the surrounding Rust logic is not a forward):

- `rnx_io_winsize` performs the `ioctl(TIOCGWINSZ)` and
  the 80x24 default, but returns a raw 8-byte winsize
  buffer address, not the rnx array pointer Rust returns
  (`rnx_array_new`/`push`, io.rs:1476). A caller compiled
  against the Rust contract would misread it.
- `rnx_io_read_line` is one `read(0, buf, 4095)` into a
  zeroed 4096-byte malloc block, NUL-terminated. Rust
  loops over chunks, splits lines, and splices the stdin
  leftover (io.rs:714); this pocket truncates long lines
  and can return more than one line. The return is a raw
  C buffer, not Rust's `alloc_str` string pointer.
- `rnx_io_set_raw` does the `isatty`/`tcgetattr`/
  `tcsetattr` termios edit (clear or set `ICANON|ECHO` in
  `c_lflag`, `VMIN`/`VTIME` on enable) and returns 0/1,
  not Rust's error-string pointer (io.rs:1490). It keeps
  no saved termios and registers no `atexit` restore
  hook: that needs a callback export, which would break
  the nine-symbol archive shape.
- `rnx_process_kill` treats `handle` as a pid. Rust
  looks the child up in its table, refuses finished or
  unknown children, and maps `kill` success to 1
  (io.rs:1992). The pocket forwards `kill(handle, sig)`
  directly; with a real Rust child handle it signals
  the wrong process space. It is also subject to the
  identity-thunk defect above.
- `rnx_net_listener_bind_reuseport` parses IPv4
  dotted-quad literals only (no DNS, no IPv6), then
  `socket`/`SO_REUSEADDR`/`SO_REUSEPORT`/`bind`/`listen`/
  nonblocking `fcntl` as in reactor.rs:2085, returning
  the raw fd. Rust resolves the host, registers the
  listener with the reactor, and returns its handle
  (reactor.rs:2175); the pocket's fd is not a reactor
  handle and no error text is recorded on failure.

Perf: n/a beyond forwarding: each wrapper is one libc
call (plus a bounded buffer zeroing or a short parse on
the io records). No call overhead is claimed beyond
that; the export scaffolding (`rnx_ensure_init`,
export push/pop per call, visible in the object
disassembly) is compiler-generated for every `export fn`
and is the same cost any rnx export pays.

Files: `trampoline_direct.rnx` (387 lines),
`tests/trampoline_direct.rnx` (111 lines), this README
section. Scratch evidence under `target/10ap-out/`
(archive, extracted `user.o` nm listing, proof source,
binary and output); heavy build dirs there were cleaned
after the run, the summarized logs are this section.
The four unstaged `benches/*.rnx` tweaks and the parallel
`rustdep/` work were not touched.

Deferred, named: the cli archive-integration slice
(build the wrapper unit in the cli build path, link only
its object ahead of the runtime archive, retire the six
covered Rust definitions); the compiler fix for
foreign thunks whose symbol is defined in the same
module (or dropping the three identity records from the
archive); the array/string-pointer fidelity for
`rnx_io_winsize`/`rnx_io_read_line` and the 0/1-to-error
string fidelity for `rnx_io_set_raw` (needs the rnx
allocation substrate in the trampoline archive); the
child-table and reactor-handle semantics behind
`rnx_process_kill` and the reuseport record; the
`stageb-libc` class (mmap family, socket/connect,
listener bind, accept) as the next wrapper class once
the integration slice exists to link it.

Recommended next slice: the cli archive-integration
slice in its minimal form (link the direct `user.o`
ahead of the runtime archive behind a flag or in the
runtime crate's own link, with the six covered Rust
symbols retired from the pulled members), because every
further wrapper class needs somewhere to link; the
identity-thunk compiler fix is the alternative first
step if `kill`/`longjmp` must be covered by the same
archive.

## Slice 10aq: foreign identity thunk fix (landed)

The compiler defect in the 10ap section is fixed in the
LLVM and Cranelift backends. LIR lowering was already
correct: an aliased import registers under its alias
(`cKill`) with `symbol` set to the foreign name (`kill`),
and calls lower to `CallTarget::Foreign` carrying that
symbol. The loss happened at backend declaration time,
where the foreign declaration and a user function with
the same name merged into one symbol. LLVM skipped the
foreign declaration when a user function of that name
existed (`lower_fn.rs`), so the foreign call bound to the
user function, which the `--lib` emitter then renamed to
`__rnx_impl_*`, producing a self-call with no relocation.
Cranelift merged the two declarations the same way,
because same-name declarations share one `FuncId`.

The fix keeps the two declarations distinct. LLVM now
records foreign declarations in a `(lib, symbol)` map
threaded to call lowering, and on a name collision with
a plain user function it renames the user function to
`{symbol}.__rnx_user` and gives the foreign declaration
the plain symbol name. The LLVM JIT function map rebuild
after passes now re-resolves by each value's own LLVM
name, since the old by-key lookup returned the foreign
declaration for a renamed user function. Cranelift
declares a colliding foreign import under
`{symbol}.__rnx_foreign` and registers the libc address
under that name. `--lib` emission has one remaining
constraint: an LLVM module cannot hold a wrapper
definition and a distinct foreign declaration under one
name, so when the foreign declaration owns the symbol
the wrapper takes `{symbol}.__rnx_wrap` and the foreign
symbol stays external. Unprefixed `kill`, `longjmp`, and
`_longjmp` therefore resolve to libc in linked products,
which matches the 10ap alternative of not defining the
identity symbols in the archive; with a `--lib` prefix
the wrapper name does not collide and is unaffected.
The un-aliased same-name form still fails with E108 in
LIR lowering, unchanged.

Verification (scratch under `target/10aq-out/`): the
minimal aliased program before the fix produced a
`__rnx_impl_0_kill` thunk calling itself with no
relocation; after the fix the object shows `U kill` and
`R_X86_64_PLT32 kill` in the thunk, with the wrapper as
`T kill.__rnx_wrap`. Rebuilt `libtrampoline_direct.a`
(`--lib --cpu-versions baseline`): the six non-identity
wrappers keep their exact `T` names, the three identity
records show `U kill` / `U longjmp` / `U _longjmp` with
PLT relocations to those symbols (two `kill` relocations
total: the identity wrapper and `rnx_process_kill`), and
a hand-linked proof printed `kill=0 process_kill=1` for
`getpid()` with no recursion. `longjmp` was checked by
symbol and relocation only, not executed. New tests:
two LIR tests pinning the E108 duplicate rejection and
the aliased registration, JIT execution tests on both
backends calling `kill(getpid(), 0)` through the
same-named export and a distinct-name forwarder, an LLVM
IR test asserting the call targets the external
declaration, and an `emit_library` object test asserting
the deferred symbol shape. Owning tiers pass: lir (308),
llvm jit (59) and llvm non-jit (66), cranelift jit (59)
and cranelift lib (9). The bounded runtime suite was not
observed green in this slice: two attempts stopped at
24 passed with the remaining files failing at test
worker spawn (`No such file or directory`) while a
parallel agent was rebuilding `target/ci-test/rnx`
concurrently; a single-file run (`benchBytesArray`)
passed. Rerun the full suite when rebuilds quiesce
before relying on the 669 count.

Recommended next slice: the cli archive-integration
slice from 10ap, now unblocked for the identity records
as well: build the wrapper unit in the cli build path,
link only its object ahead of the runtime archive, and
retire the six covered Rust definitions. The three
identity records need no archive definition because libc
provides them; their wrappers remain in the file as the
checked shapes, and `rnx_process_kill` forwards through
the external `kill` symbol.

## Slice 10ar boundary: stageb-libc mmap wrapper pocket (recorded before coding)

Survey at HEAD 4a2833e4 over `RtTrampolineMap` (10ao),
`RtFsForeignDecls` (10am), `compiler/runtime/src/native/fs.rs`
mmap surface (lines 690-899), memmap2 0.9.11 (the version in
`compiler/runtime/Cargo.toml:21`, source on disk under the
cargo registry), `compiler/cli/src/cmd/trampoline.rs`
(10aq-era opt-in archive path, commit 694f9850), and the
system headers on this machine.

The nine `stageb-libc` records split into two unlike
groups:

| Records | Rust surface | Underlying decision owed |
| --- | --- | --- |
| `rnx_fs_mmap`, `rnx_fs_mmap_err`, `rnx_fs_mmap_anon`, `rnx_fs_mmap_anon_err` (target `mmap`), `rnx_fs_mmap_flush` (`msync`), `rnx_fs_mmap_close` (`munmap`) | fs.rs:740-899 over memmap2 `Mmap::map` (mode 0), `MmapMut::map_mut` (other modes), `MmapMut::map_anon`, `MmapMut::flush`, drop | memmap2 prot/flags per mode, flush sync flag, drop `munmap(addr, len)`, length validation order |
| `rnx_net_connect_start` (`socket,connect`), `rnx_net_listener_bind` (`socket,bind,listen`), `rnx_net_listener_accept_start` (`accept`) | net.rs:5,98,113 over the mio reactor (10an survey) | reactor handle ids, async connect/accept through the poll driver, DNS worker path: no thin forward exists |

memmap2 semantics, read from the vendored 0.9.11 source
(not from memory): `MmapInner::map` (unix.rs:246) passes
`PROT_READ` and `MAP_SHARED | populate | no_reserve` with
populate/no_reserve off on the `Mmap::map` path (lib.rs:762);
`map_mut` (unix.rs:288) passes `PROT_READ | PROT_WRITE`
with `MAP_SHARED` (lib.rs:1273 via `MmapOptions::map_mut`);
`map_anon` (unix.rs:335) passes `PROT_READ | PROT_WRITE`
with `MAP_PRIVATE | MAP_ANON` and fd -1 (lib.rs:1288);
`MmapMut::flush` (lib.rs:1321) is a full-range
`inner.flush(0, len)`, which calls
`msync(ptr, len, MS_SYNC)` (unix.rs:374), never
`MS_ASYNC`; `Drop for MmapInner` (unix.rs:521) calls
`munmap(ptr, len)` and ignores errors. Length for file
maps comes from `file_len(fd)` inside `get_len`
(lib.rs:265), with `validate_len` rejecting lengths over
`isize::MAX` (lib.rs:247); fs.rs additionally reads
`std::fs::metadata` itself and rejects zero before
opening. Headers verified on this machine:
`/usr/include/sys/mman.h` `mmap` line 57, `munmap` line
76, `msync` line 89; `/usr/include/bits/mman-linux.h`
`PROT_READ` 0x1 (line 32), `PROT_WRITE` 0x2 (line 33),
`PROT_EXEC` 0x4 (line 34), `MAP_SHARED` 0x01 (line 42),
`MAP_PRIVATE` 0x02 (line 43), `MAP_ANON` via
`MAP_ANONYMOUS` (lines 53-57, value 0x20 on x86_64),
`MS_ASYNC` 1 (line 82), `MS_SYNC` 4 (line 83),
`MS_INVALIDATE` 2 (line 84), all probed by a compiled
C program in scratch. Struct `stat` on this machine:
`st_size` at offset 48, size 144 (compiled probe).

fs.rs branch order for `fs_mmap_impl` (fs.rs:740): when
`mode != 0`, `check_protected_write` (the S301 trap)
runs first; then `metadata` (error text
`mmap failed for `{path}`: {e}`), then the empty reject
(`cannot map an empty file`), then mode 0 opens read-only
(`File::open`) and other modes open read-write
(`OpenOptions` read+write, no create), then the memmap2
call. `fs_mmap_anon_impl` (fs.rs:793) rejects `len <= 0`
with `mmapAnon failed: non-positive length {len}` before
`map_anon`. Handles are `Box<MmapState>` pointers tracked
in `LIVE_MMAPS`: `addr`/`len` answer 0 for null or
non-live handles (fs.rs:828,843), `flush` is a no-op for
non-live and read backings and `msync`s write backings
including anonymous ones (fs.rs:858; the stdlib `Mmap`
doc at fs/lib.rnx:638 says anonymous flush is a no-op,
which does not match the Rust backing choice, and the
Rust behavior is the one transcribed here), and `close`
is a no-op for null or non-live handles and otherwise
removes the handle and drops the mapping (fs.rs:881).
The non-err exports return null on failure; the `_err`
exports return `alloc_str` text (empty on success, after
closing the just-made mapping).

Landing shape: pure decisions first in `lib.rnx`
(`RtStagebMmap`, modeled over mode/protected/metadata/
open/map/len inputs), executable wrappers second in a new
standalone sibling `trampoline_stageb.rnx` (the direct
file keeps its nine-record shape; a sibling also keeps
the cli `filter_source` input for the landed direct
source untouched). The two `stageb-handle` accessors
(`rnx_fs_mmap_addr`, `rnx_fs_mmap_len`) land with the
cluster because no probe can read a mapping back without
them; that is the mmap cluster's own handle surface, not
the separate stageb-handle class. The three net records
defer named (table above). Cli `COVERED` extends only if
the wrappers prove drop-in semantics against the Rust
exports; the survey expectation is defer, decided on the
evidence below.

Out: the net trio, cli edits beyond a justified COVERED
extension, Rust edits, execution-order changes to the
landed direct wrappers, and the stageb-handle class for
any other record family.

## Slice 10ar: stageb-libc mmap wrappers, first stageb execution pocket (landed)

Landed disposition, top-down from the boundary above:

1. `RtStagebMmap` and `RtStagebMmapPlan` in `lib.rnx`
   (+209 lines, appended): the modeled decisions.
   `fileOutcome(mode, protectedHit, metaOk, metaLen,
   openOk, mapOk)` returns err codes 0 ok, 1
   protected-trap, 2 metadata, 3 empty, 4 open, 5 map,
   with prot/flags chosen at the map call (mode 0:
   kind read, prot 1, flags 1; other modes: kind write,
   prot 3, flags 1, both `MAP_SHARED` exactly as
   memmap2 `map`/`map_mut` do). `anonOutcome` returns
   6 non-positive or 7 map-failed, with prot 3 and
   flags 34 (`MAP_PRIVATE | MAP_ANON`) at the call.
   `flushOutcome` msyncs with flags 4 only for live
   write and anonymous backings, `closeOutcome` unmaps
   only a live non-null handle, and `accessorValue`
   answers 0 for non-live handles. `dumpText` emits the
   full modeled grid (286 lines).
2. `trampoline_stageb.rnx` (new, 682 lines): a standalone
   `--lib` unit in the 10ap shape holding the eight
   mmap-cluster exports over `mmap`/`munmap`/`msync`/
   `open`/`close`/`stat`/`strerror`/`__errno_location`
   declarations from native `"c"`. The path parameter
   keeps the Rust rnx-string contract (length word at
   +16, bytes at +32, as `native_str` reads it); the
   wrapper copies it to a NUL-terminated C string for
   `stat`/`open`. Metadata length comes from the
   `stat` buffer `st_size` slot (offset 48 on this
   machine), the empty reject precedes open, mode 0
   opens `O_RDONLY | O_CLOEXEC` and other modes
   `O_RDWR | O_CLOEXEC`, the fd is closed right after
   `mmap` (memmap2 also drops it there), and
   `MAP_FAILED` (-1) maps to the error text. Handles
   mirror the Rust `Box<MmapState>`: a calloc'd cell
   (address, length, kind) in a live set held by a
   function-local `static let` table, so null,
   unknown, and closed handles answer exactly as the
   Rust `LIVE_MMAPS` guard does, with no dereference of
   an unknown handle. The `_err` wrappers reproduce
   the Rust success shape (map, close, empty string)
   and the Rust error texts byte for byte in the probe
   below (`mmap failed for `{path}`: {strerror} (os
   error {errno})`, the empty-file text, and both
   `mmapAnon failed` forms including the i64-min
   length), built as byte-code literals so the unit
   needs no string substrate. The file is not imported
   by `lib.rnx` and not a `Project.config` entry; it
   joins the cli embedding as bytes (build.rs walks
   every `.rnx` under `compiler/selfhost/` with
   `include_str!`), and `cargo check -p cli` passes
   with it present (below). No name collisions: no
   `export fn rnx_fs_mmap*` exists anywhere else in
   `compiler/selfhost/` (grep-clean; only record
   string literals in `lib.rnx`).
3. Cli COVERED verdict: DEFERRED, no cli edits. The
   gating in `compiler/cli/src/cmd/trampoline.rs` reads
   exactly one embedded source
   (`runtime/trampoline_direct.rnx`, `SOURCE_REL`),
   filters it to the five COVERED exports plus helper
   items, and weakens those five definitions in the
   Rust runtime archive. Extending it to the mmap
   cluster would need a second source (or a merge
   breaking the direct file's tested shape), archive
   weakening for eight more symbols, and proof that
   the filtered unit's live-table `static let`
   initializes identically. More importantly the
   wrappers are not drop-in yet, for two observable
   reasons: the `_err` strings are malloc-backed in
   the rnx string layout without the substrate
   allocation header (`rnx_alloc` reserves 24 bytes
   before the body pointer, common.rs HEADER_LEN), so
   a Rust-substrate free of one is unsafe; and the
   protected-write S301 trap is not reproduced (next
   item). Either alone blocks a semantics-identical
   claim.
4. Deferred, named, per record: `rnx_net_connect_start`
   (blocker: returns a reactor handle for an async
   connect through the mio poll driver, with a DNS
   worker on the hostname path at net.rs:5 over
   reactor.rs; a raw `socket`+`connect` forward would
   return a raw fd with blocking semantics, the same
   deviation 10ap recorded for reuseport), 
   `rnx_net_listener_bind` (same blocker: reactor
   listener handle plus registration, net.rs:98),
   `rnx_net_listener_accept_start` (same blocker:
   `try_accept` on the reactor entry, net.rs:113).
   The mmap cluster's two stageb-handle accessors
   landed with items 1-2; the stageb-handle class
   beyond this cluster stays out.

Equivalence evidence:

- Decision corpus vs Rust oracle: the extractor
  (`target/10ar-out/extract.py`, kept out of git)
  anchors verbatim on the fs.rs branch lines in order
  (`check_protected_write` before `std::fs::metadata`
  before the empty reject before `Mmap::map`/
  `map_mut` before `mmap_track`; `len <= 0` before
  `map_anon`), on the memmap2 unix.rs/lib.rs prot,
  flags, `MS_SYNC` flush, and `munmap` drop lines, and
  on the `sys/mman.h` and `bits/mman-linux.h` texts
  with values parsed from the headers, then emits
  `tests/stagebmmap_fixtures/mmap_decision_corpus.txt`
  (286 lines: file grid 256 over mode {0,1,3,-1} x
  protected x metadata x len {0,1,4096,i64::MAX} x
  open x map; anon 14 over len {0,-1,i64::MIN,1,16,
  4096,i64::MAX} x map; flush 8; close 4; addr 2;
  lenacc 2). Generation ran twice byte-identical
  (md5 `264ec374e5c744ee138b2fc169b06234`).
  `tests/stagebmmap_oracle.rnx` recomputes the dump
  byte for byte and asserts coverage from the corpus
  itself: file err split trap 96, metadata 80, empty
  20, open 30, map 15, ok 15; anon ok 4, nonpos 6,
  map-failed 4. The gated dump (`RNX_10AR_DUMP_DIR`)
  diffed identical. Directed tests
  `tests/stageb_mmap_decisions.rnx` (4) pin branch
  order (trap before metadata only for mode != 0,
  metadata before empty, open before map, prot/flags
  still shown on map failure), boundary lens, and
  the flush/close/accessor arms.
  `tests/trampoline_stageb.rnx` (3) pins the
  stageb-libc total (9, network trio still map-only)
  plus the eight wrapper signatures against
  `RtFsForeignDecls` verbatim records.
- Archive and hand-linked probe: `rnx build --lib
  --cpu-versions baseline` (scratch copy under
  `target/10ar-out/stageb/`, bounded) produces
  `libtrampoline_stageb.a`; the `user.o` member's
  global `T` symbols are exactly the eight expected
  (`rnx_fs_mmap`, `rnx_fs_mmap_addr`, `rnx_fs_mmap_anon`,
  `rnx_fs_mmap_anon_err`, `rnx_fs_mmap_close`,
  `rnx_fs_mmap_err`, `rnx_fs_mmap_flush`,
  `rnx_fs_mmap_len`), no extra, no missing. A C probe
  hand-linked from that `user.o` ahead of the bundled
  runtime archive (`--allow-multiple-definition`, the
  10ap method) exits 0 with every check passing:
  read-only file map reads `hello-stageb-mmap` back
  (len 17), addr/len answer 0 after close, double
  close and flush-after-close are safe, a writable
  map's first byte `H` reaches the file after flush
  (the `MAP_SHARED` proof), anonymous map write+read
  round-trips, missing-file and empty-file error
  texts match the Rust formats byte for byte,
  `mmapAnon failed: non-positive length` matches for
  0, -5, and i64::MIN, and null plus garbage handles
  answer 0/no-op without dereferencing. Probe source
  kept under `target/10ar-out/stageb/probe.c`; the
  extracted object tree and build cache there were
  cleaned after the run.
- Regression: the full bounded runtime suite from
  `compiler/selfhost` with the stable binary copy
  passes 678 tests (669 prior + 4 decisions + 2 oracle
  + 3 stageb directed), observed on the first attempt
  (about 50 s under load averaging 14-35), so the
  gated 10al-10aq corpora are unchanged in behavior.
  `rnx fmt --check` is clean on every touched `.rnx`
  file including `lib.rnx`. `cargo check -p cli
  --profile ci-test` passes in 50.74 s with only the
  pre-existing `parsed_part` warning, confirming the
  new file embeds cleanly; no cli source was edited,
  so the cli trampoline tier is unaffected by
  construction (its COVERED set and filter tests read
  only the untouched direct source).

Deviations and findings, named plainly:

- The protected-write trap is omitted in the wrapper:
  `check_protected_write` needs `normalized_abs`,
  component matching, and a manifest walk
  (io.rs:1518-1605), none of which a standalone
  trampoline unit reproduces today. A writable map of
  a protected path therefore succeeds in the pocket
  where Rust traps with S301. The modeled decision
  keeps the trap branch (err 1, 96 corpus lines) so
  the omission is pinned, not silent. This is a
  COVERED blocker (item 3).
- The `_err` strings lack the substrate allocation
  header (item 3): layout-compatible for reading
  (length word and bytes), not safe to free through
  the Rust substrate. Also a COVERED blocker.
- `st_size` at offset 48 is this machine's glibc
  x86_64 `struct stat` layout (compiled probe), not a
  portable constant; other targets need their own
  offset or an `fstat`-free length source. The Rust
  side derives length through std on any target, so
  this is a portability deviation confined to the
  wrapper unit.
- Length-source race: memmap2 re-derives length from
  the opened fd (`file_len`), while the wrapper uses
  the earlier path `stat`, matching fs.rs's own
  metadata read. Only a concurrent resize between
  the two reads can observe the difference.
- Allocation failure of the handle cell or live-set
  growth reports the empty error string and a null
  handle (the stdlib fallback text then applies on
  the Rust side); Rust has no equivalent reachable
  branch short of allocator failure. Recorded, not
  modeled in the corpus.
- The stdlib doc for `Mmap.flush` (fs/lib.rnx:638)
  says anonymous maps are a flush no-op; the Rust
  substrate msyncs them because the anonymous backing
  is `Write`. The wrapper follows Rust. Externally
  the msync result is swallowed either way, so the
  only observable difference is the syscall itself.
  Worth a one-line doc correction in a later slice.

Perf: forwarding plus validation only. The probe
measured 2000 anonymous map+unmap cycles through the
wrappers in 7 ms on this machine under load; no
other timing is claimed.

Files: `lib.rnx` (+209 lines: `RtStagebMmapPlan`,
`RtStagebMmap`), `trampoline_stageb.rnx` (682 lines),
`tests/stageb_mmap_decisions.rnx` (96),
`tests/stagebmmap_oracle.rnx` (114),
`tests/trampoline_stageb.rnx` (122),
`tests/stagebmmap_fixtures/mmap_decision_corpus.txt`
(286 lines), this README section (boundary plus
landed). Scratch evidence under `target/10ar-out/`
(extractor, constants probe, archive build, gated
dump, hand-link probe source); heavy object trees
there were cleaned after the run. The four unstaged
`benches/*.rnx` tweaks and the parallel `rustdep/`
work were not touched.

Deferred, named: the cli COVERED extension for the
mmap cluster (blockers in item 3: second-source
filtering plus archive weakening, the `_err`
allocation header, the S301 trap, and the
machine-specific `st_size` offset); the three net
stageb-libc records (blocker: reactor handles and
the mio poll driver, item 4); the stageb-handle
class beyond the mmap cluster; the lowering class
(46 records); and the stdlib flush doc correction
noted above.

Recommended next slice: close the two COVERED
blockers that are pure trampoline work, in order:
the `_err` allocation header (write the substrate
24-byte allocation header ahead of the string body
so an rnx string free is safe, pinned by a probe
that frees through substrate entry points), then
the protected-path check as a modeled decision
lifted from `is_protected_path` over the copied C
path with its own corpus. With both proven, the cli
slice can extend `filter_source` to a second
embedded source and weaken the eight mmap
definitions; the net trio waits for the epoll
driver regardless.

## Slice 10as: substrate-valid `_err` strings for the stageb mmap wrappers (landed)

Survey at HEAD 3cd1dbc6 (the parallel `rustdep/` work
landed e2277c2f during this slice; it does not touch this
file). Rust `_err` contract, from `native/fs.rs:782-824`
and `native/common.rs:1530-1547,1739-1749`: both `_err`
exports return `alloc_str("")` on success (after closing
the just-made mapping) and `alloc_str(&e)` on failure.
`alloc_str` copies into `str_alloc(len)`, which allocates
`str_body_size(len) = 33 + len` bytes through `rnx_alloc`
with align 8 and writes the string header (refcount 1 at
+0, ascii flag 0 at +4, zero at +8, length at +16, char
cache 0 at +24, bytes at +32, NUL terminator). There is
no `into_string` leak and no static storage: the caller
owns an `rnx_alloc` block and frees it through the
substrate. The two substrate free paths a caller can
take are `rnx_str_free` (`native/string.rs:419`, which
calls `rnx_free(ptr, 33 + len)`) and `rnx_release` /
`rnx_release_local` (`native/common.rs:1481,1503`, which
decrement the refcount and call `rnx_free` at count 0).
`rnx_free` (`common.rs:585-607`) reads the packed header
word at body-8 (size in the low 48 bits, align log2 at
shift 48, tracked bit at 63; `pack_header`, lines
279-286), panics on a size mismatch, and returns the
block through `free_dispatch`: the installed allocator
hook when one is set, otherwise the freelist over
`std::alloc` (lines 440-457). It never calls libc
`free` on the default path.

Options considered, grounded in that code:

- (a) Call the substrate constructor. `rnx_string_from_utf8`
  (`native/string.rs:9-15`, `compiler/runtime/host_exports.txt:405`)
  lossy-converts the bytes and returns `alloc_str` of the
  result. This is the option taken.
- (b) Hand-write the 24-byte allocation header over a
  libc `malloc` block. Rejected: the header word alone
  does not make the block substrate-valid, because
  `rnx_free` would hand a malloc pointer to the freelist
  or to an installed rnx hook (with a false live-count
  decrement), pairing the block with the wrong allocator.
  Writing the same header over an `rnx_alloc` block would
  be byte-valid but duplicates `str_alloc` and loses the
  lossy conversion the Rust error texts go through.
- (c) Return a static string. Rejected on the fs.rs
  evidence above: substrate free reads the header word
  ahead of the body and would panic on the size check
  (or worse, free read-only storage).

Landed (`trampoline_stageb.rnx`, +42/-21 lines, 703
lines total): the four error builders and the empty
string still assemble their text in a calloc scratch
buffer with bytes at the +32 offset, unchanged. Each
builder now returns through a new `stagebFinishString`,
which calls `rnx_string_from_utf8(scratch + 32, total)`,
frees the scratch with libc `free`, and returns the
substrate string. The empty success string takes the
same path with length 0. Two bounded differences from
10ar, both matching Rust: invalid UTF-8 bytes in the
path portion now become U+FFFD through the lossy
conversion, exactly as Rust's `native_str` lossy decode
plus `format!` produces (the ASCII backtick delimiters
around the path keep either conversion from joining
sequences across the boundary); and substrate allocation
failure for a valid layout panics inside `rnx_alloc`,
which is what Rust `alloc_str` does today. Scratch
calloc failure still returns null, as before.

S301 survey, and why it stays deferred. `fs_mmap_impl`
runs `check_protected_write` first when mode != 0
(fs.rs:741-743). In `native/io.rs`, `check_protected_write`
(1601-1605) calls `is_protected_path` (1568-1599):
`normalized_abs` (1530-1554, `canonicalize` with a
lexical fallback), a case-insensitive file-name check
for `Project.config` / `Project.deplock`, component
checks for `.git` and `.rnx`, and a `target` component
gated on `has_manifest_above` (1556-1566). A hit calls
`s301_trap` (1518-1528): with `export_depth() > 0` it
routes to `export_trap` (`native/export.rs:107-128`,
stash the message, pop the export stack, `_longjmp` or
abort); otherwise it prints the exact S301 text to
stderr and exits 1. None of these is a C-ABI substrate
symbol: all are `pub(crate)` and absent from
`host_exports.txt` (grep-clean). The exported `rnx_panic`
(io.rs:261) is not a substitute: it dispatches to
`export_trap` identically when depth > 0, but at depth 0
it prints `rnx panic: {msg}` and aborts (and honors a
registered panic handler), where S301 prints `{msg}`
and exits 1. The export stack depth itself is not
queryable through any exported symbol (`rnx_export_push`
/ `pop` / `clear` / `drain` exist; no peek), so a wrapper
cannot reproduce both trap arms exactly. Per the slice
rule (lift only behind a substrate check symbol), S301
defers with the missing symbols named:
`is_protected_path`, `check_protected_write`,
`normalized_abs`, `s301_trap`, `export_depth`,
`export_trap` as C-ABI surface.

`st_size` decision: the offset-48 glibc x86_64 read
stays as landed in 10ar. No second target was probed in
this slice, so no cfg gate was added; the portability
limit is unchanged and recorded.

Cli COVERED verdict: DEFERRED, no cli edits. The `_err`
allocation blocker is closed, but COVERED still needs
the S301 trap (above, not wrapper-expressible today),
the single-source `filter_source` gating
(`SOURCE_REL` names only `runtime/trampoline_direct.rnx`,
trampoline.rs:9,27-105; a second embedded source plus
eight archive weakenings is cli-slice work), and the
`st_size` portability limit. One assembly note for that
future slice: `filter_source` keeps an import line when
its local name appears in the kept text, and
`rnx_string_from_utf8` appears in the kept wrapper
bodies, so the substrate constructor import survives
filtering by construction (read from the filter code,
not exercised through a cli build in this slice).

Equivalence evidence:

- Hand-linked probe (`target/10as-out/stageb/probe10as.c`,
  built from the archive's `user.o` ahead of
  `libruntime_native.so`, bounded): 33 PASS, failures=0,
  exit 0. Every `_err` result (file success empty,
  missing-file, empty-file, anon zero, anon i64-min,
  anon success empty) carries the substrate header word
  `(33 + len) | (3 << 48)` at body-8, refcount 1, NUL
  terminator, and `rnx_string_data` at body+32. Texts
  are byte-identical to the 10ar-verified Rust formats.
  Results were freed through all three substrate paths
  (`rnx_str_free`, `rnx_release`, `rnx_release_local`),
  including a retain/release roundtrip that leaves the
  text readable at count 1, plus 500 stress cycles of
  produce-and-substrate-free with no panic or crash.
  Success paths unchanged: read-map bytes, writable
  flush visibility, anonymous roundtrip, null/garbage
  handle answers.
- Symbol set: `nm` on the new `user.o` shows exactly
  the same eight `T` exports as 10ar
  (`rnx_fs_mmap`, `rnx_fs_mmap_addr`, `rnx_fs_mmap_anon`,
  `rnx_fs_mmap_anon_err`, `rnx_fs_mmap_close`,
  `rnx_fs_mmap_err`, `rnx_fs_mmap_flush`,
  `rnx_fs_mmap_len`). The only new undefined symbol is
  `rnx_string_from_utf8`.
- Decision corpus: `lib.rnx` modeled decisions are
  untouched in this slice, so the gated 10ar dumps are
  unchanged by construction; the runtime suite below
  includes the stageb oracle tests recomputing them.
- Bounded runtime suite with the stable binary copy
  (`target/10as-out/rnx-stable`, `TMPDIR` redirected
  under `target/10as-out/tmp`, 4 GiB `ulimit -v`,
  timeout 300): 678 passed, 0 failed in 51.1 s, exit 0,
  observed on the first attempt. `rnx fmt --check` clean
  on the touched file. The standalone `--lib` archive
  build above (bounded, baseline) is the
  compile-in-graph check; there is no new `.rnx` file,
  and collision grep shows no other
  `export fn rnx_string_from_utf8` in the runtime tree.

Perf: the probe's 2000 anonymous map+unmap cycles took
8 ms in one observation under load (10ar measured 7 ms
for the same smoke). No other timing is claimed.

Files: `trampoline_stageb.rnx` (+42/-21),
this README section. Scratch evidence under
`target/10as-out/` (probe source and output, suite log,
archive build; the extracted object tree there was
cleaned after the run). Nothing under `rustdep/`, `cli/`,
`frontend/`, `lir/`, or `linker/` was touched, and the
four unstaged `benches/*.rnx` tweaks were left alone.

Deferred, named: the S301 protected-path trap in the
wrapper (blocker: no C-ABI substrate symbol for the
check, the trap, or the export depth; `rnx_panic`
differs on the depth-0 arm); the cli COVERED extension
for the mmap cluster (remaining blockers: S301,
second-source filtering plus archive weakening, the
`st_size` offset); the three net stageb-libc records;
the stageb-handle class beyond the mmap cluster; the
lowering class (46 records); the stdlib flush doc
correction noted in 10ar.

Recommended next slice: a Rust-side decision slice,
not a wrapper slice. Export a minimal C-ABI surface
for the protected path (the check itself, or the depth
query plus a trap entry that preserves both arms) from
`native/io.rs` / `native/export.rs` with
`host_exports.txt` entries and Rust tests, then the
wrapper can call it from mode != 0 before `stat`,
pinned by a probe that runs a writable map of a
protected path in both export and plain modes. With
that landed, the cli slice extends `filter_source` to
the stageb source and weakens the eight mmap
definitions; the `_err` strings need no further work.

## Slice 10au: S301 trap lifted into the stageb mmap wrappers; cli COVERED extended (landed)

10at landed the substrate surface: `__rnx_is_protected_path`
and `__rnx_check_protected_write` (`*const u8` in/out,
`host_exports.txt`, `nm` T confirmed on the runtime archive
at HEAD 738dedd4). Surveys in this slice: the archive
defines all eight `rnx_fs_mmap*` symbols as `T` (nm on
`libruntime_native.a`), plus `__rnx_check_protected_write`,
`__rnx_is_protected_path`, `rnx_export_push`, and
`rnx_last_error`; the export-depth push is `rnx_export_push`
(`native/export.rs:23`, a `*mut u8` jmp_buf pointer on a
thread-local stack, popped by `export_trap`).

One finding shaped the lift: a plain call to the check
from inside the wrappers does not preserve the depth-0
arm. The generated export wrapper around `rnx_fs_mmap`
and `rnx_fs_mmap_err` itself pushes one export boundary
(`_setjmp` + `rnx_export_push`, verified in the built
`user.o` disassembly: exactly one push per wrapper), so a
trap raised in the core is caught by the wrapper and
returns null instead of exiting 1. The wrapper therefore
asks the verdict first: on a protected hit (mode != 0
only, before any stat or open, untouched substrate path
pointer, zero conversion) it pops that one boundary with
`rnx_export_pop` and then calls `__rnx_check_protected_
write`. The check then sees the caller's depth exactly
as `fs_mmap_impl` does: depth 0 prints the S301 text and
exits 1; under a caller boundary it pops that boundary,
stashes the text for `rnx_last_error`, and longjmps. On
either arm the check never returns, so the popped
boundary is never needed again; an unprotected path pops
nothing. The pop rests on the one-push compiler
invariant above and says so in the source. This is also
why `__rnx_is_protected_path` is imported here: the
runtime decision needs the verdict to pop conditionally.

Landed, in order:

1. `trampoline_stageb.rnx`: imports
   `__rnx_check_protected_write`, `__rnx_is_protected_path`,
   and `rnx_export_pop`; `stagebMmapCore` runs the
   verdict/pop/check sequence first when mode != 0; the
   10ar/10as fidelity-limit notes this supersedes are
   removed. The modeled `RtStagebMmap` decisions in
   `lib.rnx` are untouched and stay decision records
   (err=1 remains a plan code, 96 corpus lines): the
   modeled corpus is unchanged, and runtime behavior now
   traps for real, matching Rust. `__rnx_is_protected_path`
   would otherwise have stayed unimported.
2. Cli COVERED extended (`compiler/cli/src/cmd/
   trampoline.rs`): `STAGEB_COVERED` names the eight mmap
   exports; `filter_source` is generalized over a covered
   set (`filter_stageb_source` for
   `runtime/trampoline_stageb.rnx`, embedded the same way
   as the direct source); `build_object` now builds both
   filtered sources and returns both objects, linked ahead
   of the runtime archive; `weaken_runtime_archive`
   weakens all thirteen covered definitions (same
   same-length patch). The build call site in
   `cmd/build.rs` maps the two objects to link inputs and
   hashes the stageb source in the cache key, which is
   the only build.rs change. Flag help in `args.rs` lists
   the mmap eight and states that a writable protected
   map still traps with S301. Gating is unchanged: ELF
   Linux glibc only. The `st_size` offset-48 read stays
   as the documented accepted limit.
3. Tests: unit tests pin the stageb filter (all eight
   exports kept; `__rnx_check_protected_write`,
   `__rnx_is_protected_path`, `rnx_export_pop`, and
   `rnx_string_from_utf8` imports survive filtering by
   the name-appears-in-kept-text rule, verified not
   assumed; missing export rejected) and the weakening
   of all thirteen definitions. The integration test
   builds a program using `fs.mmap` with
   `--trampoline-archive`: a read-only map of a normal
   file runs and reads its bytes back, `nm` shows each
   mmap symbol defined once, and a writable map of a
   scratch `.git/config` path exits 1 with the byte-exact
   S301 stderr.

Probe evidence (`target/10au-out/stageb/`, hand-linked
from the `--lib` archive's `user.o` ahead of the runtime
archive, bounded 4 GiB, subprocess per arm): plain
writable map of the protected file exits 1 with
byte-exact S301 stderr; writable map of a protected
nonexistent path also exits 1 with the trap text, not an
open error (check before stat, Rust order); export mode
(setjmp plus `rnx_export_push`) lands the longjmp and
`rnx_last_error()` equals the S301 text byte for byte;
mode 0 on the protected path succeeds (len 17, bytes
read back); spot success and `_err` reruns pass (read
bytes, writable flush visibility, anonymous roundtrip,
missing-file and non-positive-length error texts, empty
success string, null handles). `nm` on `user.o`: exactly
the eight `T` exports, no strays; `__rnx_check_protected_
write`, `__rnx_is_protected_path`, and `rnx_export_pop`
appear as `U` imports.

Equivalence: the bounded runtime suite on the stable
binary copy passes 678 tests (count as run in this
slice), and the gated 10ar/10as corpora are unchanged
because the modeled decisions were not touched.
`rnx fmt --check` is clean on the touched `.rnx` file.
Stock builds without the flag are unchanged (existing
cli tests).

Deferred, named: the `st_size` glibc offset (accepted
limit, unchanged); the three net stageb-libc records;
the stageb-handle class beyond the mmap cluster; the
lowering class (46 records); the stdlib flush doc
correction noted in 10ar. The one-push pop invariant is
the fragile point to recheck if export wrapper codegen
changes: the probe arms above fail loudly if it does.

Recommended next slice: the net trio's thin edge, or
the stageb-handle class for the next record family
whose Rust side is a plain libc forward. The mmap
cluster no longer blocks either.

## Slice 10av: lowering-class survey; fs file-io core wrappers; cli COVERED extended (landed)

Survey of the 46 `lowering` records in `RtTrampolineMap`
(10ao), grouped by underlying token (counts from
`trampoline_corpus.txt`): `std-fs-*` 29 one-shot path
operations in `fs.rs` plus `rnx_file_open`/`rnx_file_close`
(2, `io.rs`); `std-path-{exists,is-file,is-dir}` 3;
`std-os-unix-fs-symlink` 1 (`rnx_fs_symlink_err`);
`std-thread-local-cell` 1 (`rnx_fs_pool_depth`);
`std-io-stdout` 3 (`rnx_print_*`); `std-time-*` 2
(`rnx_clock_*`); `std-thread-sleep` 1; `std-env-var{,-os}`
2; `std-net-to-socket-addrs` 1 (`rnx_dns_lookup_start`);
`pretty-profile-isatty-env` 1 (`rnx_io_pretty`).

Handle encoding verdict (the survey gate for cli
weakening): none of the 29 `fs.rs` one-shot symbols
carries an fd. Paths and texts are substrate string
pointers (length word at +16, bytes at +32, `STR_HEADER`
32; `native_str` applies `from_utf8_lossy`). Returns are
substrate strings (`alloc_str`), substrate arrays
(`rnx_array_new`/`rnx_array_push` in `rnx_fs_stat`), or
byte buffers: `rnx_fs_read_bytes` returns a
`Box<ByteBufferState>` whose `Owned(Vec)` variant sits
behind the identical C surface as the inline variant
`rnx_bytes_alloc` builds (`rnx_bytes_len`,
`rnx_bytes_data`, `rnx_bytes_free` dispatch on
`block_total`), and `rnx_fs_write_bytes` reads its input
the same way. So wrappers that build strings through
`rnx_string_from_utf8`, arrays through the substrate
constructors, and buffers through `rnx_bytes_alloc` are
consumable and freeable by Rust code, and Rust-produced
buffers are readable through those accessors without
touching the `ByteDataInner` layout. The fd-handle
family is the opposite: `rnx_file_open` returns a
`Box<std::fs::File>` pointer registered in the Rust
`FILES` shards (plus the stdio cache), and `file_of`
rejects anything not live there, so a raw fd or a
wrapper cell cannot weaken `rnx_file_open`/
`rnx_file_close` piecemeal while `rnx_file_read_*` and
friends stay Rust. Both stay deferred, named.

Per-family verdicts: fs one-shot file-io core (this
slice, below) is libc-equivalent with Rust error
mapping. The remaining `fs.rs` symbols are also
libc-shaped but larger: `canonicalize{,_err}` (realpath),
`read_link{,_err}` (readlink), `mkdir_err` (mkdir plus
the recursive walk), `remove{,_err}` (unlink then rmdir
fallback chain), `remove_all{,_err}` (recursive walk),
`copy_err` (copy loop plus the destination-permissions
copy `std::fs::copy` performs), `rename_err` (rename(2)),
`move_err` (rename, then copy and remove), `glob{,_err}`
(the `**` walk over read_dir and symlink_metadata, logic
already modeled in `fs.rs`), `read_dir{,_err}`
(opendir/readdir with sort) and `std-os-unix-fs-symlink`
`symlink_err` (symlink(2)) are deferred as the next fs
cluster, each with its protected-write sites to survey.
`rnx_fs_pool_depth` is substrate TLS
(`__rnx_tls_load/store`), not libc. Time: monotonic
needs the first-call origin `Instant` anchors (state,
not a bare `clock_gettime`), wall and sleep are close
(`clock_gettime(CLOCK_REALTIME)`, an EINTR-retrying
`nanosleep` loop) and stay deferred. Env: `getenv`
matches except that `std::env::var` also answers empty
for non-Unicode values where a raw byte copy would not;
deferred. Print: raw `write(1)` would bypass the Rust
stdout lock and line buffer that order output against
file writes to fd 1, so `rnx_print_*` stay deferred.
`rnx_io_pretty` is the `Value` pretty printer, not a
libc call. `rnx_dns_lookup_start` is a blocking
`ToSocketAddrs` behind an async reactor slot; a libc
lowering changes the threading semantics and stays
deferred with the reactor classes.

Landed, in order:

1. Decision pocket `RtLoweringFs` in `lib.rnx` (+388
   lines): write flags per `fs_write_opts` mode (0
   create_new, 1 create, 3 append, other
   create+truncate, always O_CLOEXEC with mode 0666),
   read/truncate/fsync outcomes in `fs.rs` branch order
   (protected trap first, then the truncate
   negative-length reject, then open, then the
   operation), stat fields over the raw `st_mode`
   (`PermissionsExt::mode` returns the full mode;
   probed 33188 for a 0644 file) with mtime clamped at
   0 and follow/no-follow kinds, chmod mode masking to
   07777, and a strict UTF-8 validator plus NUL scan
   (the two non-OS error tails: `stream did not contain
   valid UTF-8` and `file name contained an unexpected
   NUL byte`, both probed from the Rust std surface).
2. Wrappers `trampoline_lowering.rnx` (1,334 lines)
   over `from native "c"` declarations: the 16-symbol
   file-io core (`exists`, `is_file`, `is_dir`, `stat`,
   `stat_err`, `read_text{,_err}`, `read_bytes{,_err}`,
   `write_text{,_err}`, `write_bytes{,_err}`,
   `truncate_err`, `fsync_err`, `chmod_err`). Paths and
   texts are normalized through `rnx_string_from_utf8`
   only when invalid UTF-8, replicating `native_str`
   lossy conversion branch for branch. Protected sites
   (write, truncate, fsync, chmod) run the 10au
   verdict/pop/check sequence; disassembly of the built
   `user.o` shows exactly one `rnx_export_push` per
   wrapper including every protected site, and the
   `_err` exports call the shared cores directly (not
   the sibling plain exports, whose extra generated
   boundary would eat the pop). Two substrate
   collisions shaped the file: an unaliased
   Int-returning `rnx_array_new` declaration changes
   the signature the compiler's `ArrayNew` intrinsic
   expects and panics LLVM codegen as soon as the file
   also contains an array literal, so the array/bytes
   substrate imports are aliased (`lowerArrayNew` and
   friends) and every fixed byte sequence is spelled
   as put calls with no array literal anywhere. Libc
   `int` returns are masked through a signed-32 helper:
   the differential probe caught a failed `open`
   reading back as a large positive `Int` (zero-extended
   -1) and surfacing as `Bad file descriptor (os error
   9)` on the following read.
3. Cli COVERED extended (`compiler/cli/src/cmd/
   trampoline.rs` only): `LOWERING_COVERED` names the
   16 exports, `filter_lowering_source` filters
   `runtime/trampoline_lowering.rnx` (embedded by the
   existing selfhost walk; no export-name collision
   with the direct or stageb files, verified by grep),
   `build_object` returns three objects through the
   existing generic link mapping in `build.rs`, and
   `weaken_runtime_archive` weakens all 16 definitions
   alongside the prior 13. Deviation, named: the build
   cache key in `cmd/build.rs` hashes only the direct
   and stageb sources, so a future edit to
   `trampoline_lowering.rnx` alone would not change the
   key; adding the lowering source to that hash is a
   one-line follow-up outside this slice's write scope.

Evidence: the oracle extractor (kept under
`target/10av-out/`, 41 anchors into `fs.rs`) generated
`tests/loweringfs_fixtures/lowering_decision_corpus.txt`
(225 lines: write 48, read 8, truncate 24, fsync 8,
chmod 36, stat 72, statfail 1, follow 8, utf8 20)
twice byte-identical (md5
`96d8057ec2874a53c7f2a66de7ac1bc6`); its UTF-8 samples
are cross-checked against a strict decoder in the
extractor. Directed tests (8) pin every branch above;
the oracle test recomputes the corpus and asserts the
in-test coverage counts (write traps 24, truncate
traps 12 because the trap precedes the length reject
at all three lengths, symlink stat rows 9, valid UTF-8
samples 10). Targeted subsets on the stable binary
copy: `loweringFs` 10 passed, `stagebMmap` 6 passed
(the gated 10ar/10as corpora are untouched; `lib.rnx`
is append-only in this slice). The gated 10av dump
diffed byte-identical against the fixture. A full
bounded runtime suite run was in flight under the
parent slice; its summary line was lost under vendor
warnings in the captured tail, so no full-suite count
is claimed for this slice, and per the verification
policy change no further full pass was run.

Hand-linked probe (`target/10av-out/probe10av/probe.c`,
kept out of tree): one C source linked against the
Rust archive alone and against the wrapper `user.o`
ahead of it (`--allow-multiple-definition`). The main
arm (exists/is_file/is_dir over file, dir, symlink and
broken symlink; all stat fields including symlink
lstat rows; every error text for missing paths,
invalid UTF-8, embedded NUL and empty paths; write
modes 0/1/2/3/99 with file contents read back;
write_bytes through a substrate buffer and read_bytes
back through `rnx_bytes_len`/`rnx_bytes_data` with
`rnx_bytes_free`; truncate negative/ok/grow; fsync;
chmod 0600 and -1) is byte-identical between the two
binaries modulo the scratch directory name and the
symlink mtime second (md5
`1ee40fc144b28f7120dd11a670a80f52` for both normalized
outputs). Protected arms match Rust exactly: plain
write to a scratch `.git/config` exits 1 with the S301
stderr, the export-boundary arm catches the longjmp
with `rnx_last_error()` byte-equal, and read_text on
the protected path succeeds. `nm` on the wrapper
`user.o`: exactly the 16 expected `T` exports.
Perf smoke, same probe `bench` arm (200 reads of a
64 KiB file through `rnx_fs_read_text`): Rust about
4.2 ms, wrapper about 54.5 ms in one observation each
(byte-wise copy loops; recorded honestly, not a gate).

Cli tier: `cargo nextest run -p cli --profile ci
--cargo-profile ci-test -E 'test(trampoline)'` passes
14/14 (8 unit including the two new lowering filter
tests and the 29-symbol weakening assertion, plus the
4 trampoline-archive integration tests over the
three-object build). `cargo check -p cli --profile
ci-test` passes with only the pre-existing
`parsed_part` warning. `rnx fmt --check` is clean on
all touched `.rnx` files.

Accepted limits, named: struct stat offsets are the
glibc x86_64 layout (st_mode +24, st_size +48,
st_mtime +88), so aarch64 mode reads are wrong the way
10ar accepted for st_size; a null byte buffer to
write_bytes answers -1/empty where Rust panics in
`bytes_state`; a zero-length write return reports the
current errno where Rust reports its WriteZero text.

Deferred, named: the remaining 16 `fs.rs` one-shot
symbols (canonicalize, glob, read_dir, read_link,
mkdir, remove, remove_all, copy, rename, move pairs
above), `rnx_fs_symlink_err`, `rnx_fs_pool_depth`,
`rnx_file_open`/`rnx_file_close` (Box<File> handle,
above), the clock pair, sleep, env pair, `rnx_print_*`
trio, `rnx_io_pretty`, and `rnx_dns_lookup_start`;
the `build.rs` cache-key line for the lowering
source; the aarch64 stat offsets.

Recommended next slice: the remaining fs one-shot
cluster (read_dir/read_link/canonicalize/mkdir/
remove/rename/symlink are the thin libc forwards;
glob, copy, move and remove_all carry walk logic),
then clocks and env.

## Slice 10aw: remaining fs one-shot cluster; cli cache key and COVERED extended (landed)

Survey of the rest of `fs.rs`: 17 exports in 11 operation
families remained (`rnx_fs_mkdir_err`; `rnx_fs_remove{,_err}`;
`rnx_fs_remove_all{,_err}`; `rnx_fs_copy_err`;
`rnx_fs_rename_err`; `rnx_fs_move_err`;
`rnx_fs_symlink_err`; `rnx_fs_canonicalize{,_err}`;
`rnx_fs_read_link{,_err}`; `rnx_fs_read_dir{,_err}`;
`rnx_fs_glob{,_err}`). All 17 landed in this slice.
Returns are substrate strings, substrate string arrays, or
bools, none carries an fd, so the 10av handle gate passes
for the whole cluster. Directory order is not observable
in `read_dir` or `glob`: `fs_read_dir_impl` sorts the
names and `fs_glob_impl` sorts at every walk level and
again at the end, so raw `readdir` order on either side
cannot affect the result. The Rust probe below confirms
the sorted outputs; no order-parity deferral was needed.

Semantics pinned by probing the Rust archive before
coding (hand-linked C probe, same source against the Rust
archive and against the wrappers):

- `mkdir` recursive is the DirBuilder algorithm:
  `create_dir_all` accepts EEXIST only for a directory,
  retries after creating the parent only on ENOENT, and
  treats the empty path as success. An existing file gives
  EEXIST from the first call, a path through a file gives
  ENOTDIR from the first call.
- `remove` and `remove_all` try `remove_file` first;
  ENOENT is a false result with an empty error; any other
  unlink error falls through to `remove_dir` or
  `remove_dir_all`, and the error text carries the second
  errno (a non-empty directory reports ENOTEMPTY from
  rmdir, not EISDIR from unlink).
- `copy` checks only the destination before the mode-1
  exists skip, so a protected destination traps even when
  the copy would be skipped. `std::fs::copy` then opens
  the source, rejects a non-regular source with its own
  tail text before creating the destination (`the source
  path is neither a regular file nor a symlink to a
  regular file`), copies the bytes, and sets the
  destination permissions from the source mode masked to
  0777 (a setuid source copies as 0755, probed). The
  protected check on the destination precedes all of it.
- `rename` and `move` check both endpoints, from first,
  before any syscall. `move` falls back from any rename
  failure to copy plus `remove_file`, and reports the
  fallback error under the move prefix; the rename errno
  is discarded (a missing source reports the copy ENOENT).
- `symlink` checks only the link endpoint.
- `read_dir` names are the lossy file names sorted; a
  directory read error surfaces as `readDir failed`.
- `glob` never reports a NUL pattern: the
  `symlink_metadata` guards make any pattern component
  containing a NUL byte prune to an empty successful
  result (probed). The empty pattern is the one named
  error (`glob pattern must not be empty`).
- `remove_all` on a tree whose subdirectory is read-only
  stops at the first failing unlink (EACCES) and leaves
  the remaining siblings in place (probed), so the walk
  is stop-on-first-error in directory order.
- `canonicalize` is `realpath`; `read_link` is a growing
  `readlink` buffer; both report the plain OS error text.

Landed, in order:

1. Decision pocket extensions on `RtLoweringFs` in
   `lib.rnx` (+426 lines): `mkdirOutcome` (protected,
   single, first-call EEXIST/ENOTDIR, parent failure,
   retry outcomes), `removeOutcome` (shared by remove and
   remove_all, second-errno text), `copyOutcome` (dest
   trap, mode-1 skip, source open, non-regular, dest open,
   copy loop, dest permissions) plus `copyPerm` masking to
   0777, `renameOutcome` and `moveOutcome` (endpoint order
   recorded in the plan), `symlinkOutcome`,
   `oneShotOutcome`, `globMatchBytes` (the Rust star match
   byte for byte), `globLiteralCount`, `sortedNames`, and
   `globBaseText`.
2. Wrappers in `trampoline_lowering.rnx` (now 3,586
   lines): the 17 exports over `mkdir`/`rmdir`/`unlink`/
   `rename`/`symlink`/`readlink`/`realpath`/`opendir`/
   `readdir`/`closedir`/`fchmod`/`fstat` with the 10av
   conventions (signed-32 masking, aliased substrate
   imports, no array literals, invalid UTF-8 normalized
   through `rnx_string_from_utf8` only). Internal walks
   use malloc string lists with bytewise insertion sorts.
   `remove_all` snapshots entry names before deleting
   (Rust streams the open directory; snapshot order is
   the same directory order) and stops at the first error.
   Two-path error texts (`copy`/`rename`/`move`/`symlink`
   failed from X to Y) go through a new `lowerMakeErr2`
   beside the single-path builder. The `from` parameter
   name is spelled `fromPath`: `from` is a banned
   identifier in this compiler.
3. Cli: `cmd/build.rs` now hashes the lowering source in
   the trampoline cache key beside the direct and stageb
   sources (the one-line follow-up named in 10av), and
   `LOWERING_COVERED` in `cmd/trampoline.rs` names all 33
   lowering exports (16 from 10av plus these 17), so the
   archive weakening covers them and the filter test
   asserts each rewritten import survives.

Evidence: the oracle extractor (kept under
`target/10aw-out/`, 23 anchors into `fs.rs`) generated
`tests/loweringfs2_fixtures/lowering2_decision_corpus.txt`
(199 lines: mkdir 36, remove 32, remove_all 32, copy 20,
copyperm 6, rename 12, move 24, symlink 6, oneshot 9,
globmatch 8, globplan 10, sort 4) twice byte-identical
(md5 `dbaa4a0e128d4494c0343850a1aca170`). Directed tests
(6) pin every branch above; the oracle test recomputes
the corpus and asserts the counts in-test (mkdir traps
18, mkdir parent failures 1, remove second-errno rows 4,
copy skips 1, copy traps 10, move from-endpoint rows 12,
glob matches 7). Targeted subsets on the stable binary
copy: `loweringFs` 18 passed (10 from 10av plus 8 new,
gated 10av corpus untouched), `stagebMmap` 6 passed. The
gated 10aw dump diffs byte-identical against the fixture.
No full suite run, per the targeted verification policy
for this slice.

Hand-linked probe (`target/10aw-out/probe10aw/probe.c`):
one C source linked against the Rust shared runtime and
against the wrapper `user.o` ahead of it
(`--allow-multiple-definition`). The main arm (mkdir
single/recursive/existing-file/through-file/empty/dot/
root, remove and remove_all including the read-only
mid-walk failure with remaining-tree state, copy
permissions 0600/0755/setuid and mode-1 skip including a
missing source, copy of a directory source and to a
directory, rename and move including both fallback error
arms, symlink and read_link relative and absolute,
canonicalize, embedded NUL in every path position,
read_dir sorted output, glob star/starstar/tail/qmark/
literal/through-file/missing-prefix cases) is
byte-identical between the two binaries once the scratch
directory name is aligned (md5
`1c4ac161a4092e0ee400a5417742b1b7` for both outputs).
Protected arms match Rust exactly for mkdir (plain exit 1
and export-boundary longjmp with byte-equal
`rnx_last_error`), remove, remove_all, copy destination,
rename from and to, move from and to, and symlink link:
ten arms, each exiting 1 with the same S301 stderr in
plain mode. `nm` on the wrapper `user.o`: exactly the 33
expected `T` exports (16 old plus 17 new), no strays.

Cli tier: `cargo nextest run -p cli --profile ci
--cargo-profile ci-test -E 'test(trampoline)'` passes
14/14 on the retry (the first attempt failed inside the
shared build with a parallel agent's cargo run; the
rerun is clean). `rnx fmt --check` is clean on every
touched `.rnx` file. `rustfmt --check` on the two touched
cli files shows only pre-existing diffs outside the
touched hunks.

Accepted limits, named: glob and read_dir ordering and
matching work on raw name bytes, so an invalid UTF-8 file
name sorts and matches by its raw bytes where Rust sorts
and matches the lossy replacement text (valid names,
everything the probe and stdlib exercise, are exact);
the `_err` exports for read_dir and glob free the array
elements but leak the substrate array container (there
is no array-free substrate entry); `remove_all` snapshots
names before deleting, so a directory mutated during the
walk can differ from the streaming Rust walk.

Deferred, named: unchanged (file open/close Box<File>
handles, clocks, env, sleep, `rnx_print_*`, pool depth,
dns, io pretty). The fs one-shot family in `fs.rs` is now
fully covered: 33 of 42 `rnx_fs_*` exports, the remaining
9 being the mmap eight (stageb, already covered) and
`rnx_fs_pool_depth`.

Recommended next slice: clocks and env from the lowering
survey (wall clock and sleep are close libc forwards;
monotonic needs the first-call origin anchors, and env
needs the non-Unicode empty-answer rule), then the
print trio.

## Slice 10ax: clocks, sleep, and env lowering wrappers; cli COVERED extended (landed)

Survey of the remaining time/env/sleep lowering records
in `RtTrampolineMap` (10ao): exactly five symbols, all in
`io.rs`, none previously landed as wrappers (the 10al
direct-class entries are declarations in the io corpus,
not implementations; `rnx_env_set`, `rnx_env_cwd`,
`rnx_env_args_*`, and `rnx_process_remove_env` are not
lowering records in the corpus and stay out of this
slice). `rnx_clock_monotonic_nanos` anchors a process-wide
`LazyLock<Instant>` on first call and returns
`elapsed().as_nanos()` clamped at `u64::MAX`;
`rnx_clock_wall_ms` returns `SystemTime` millis since the
epoch clamped at `i64::MAX`, and 0 before the epoch;
`rnx_sleep_nanos` is `thread::sleep(Duration::from_nanos)`;
`rnx_env_get` is `env::var(key).unwrap_or_default()` and
`rnx_env_has` is `env::var_os(key).is_some()`, both over
`native_str` (lossy UTF-8) keys.

Semantics pinned by probing the Rust archive before
coding (hand-linked C probe against
`libruntime_native.so`):

- Monotonic first call reads about 170ns (the anchor is
  the first call, not process start) and is
  non-decreasing; a 2ms sleep advances it by at least 1ms.
- Wall matches libc `CLOCK_REALTIME` millis in the same
  run (diff 0 observed).
- `thread::sleep` resumes after EINTR: a 3s sleep
  interrupted at 1s by SIGALRM without SA_RESTART still
  elapsed 3000ms, so the wrapper loops on `nanosleep`
  with the kernel remaining time. A `u64::MAX` sleep does
  not return early (still pending at 5s), matching a
  timespec seconds field that fits `time_t` easily; the
  split itself is pinned in the decision corpus instead
  of executed.
- Env presence is exact, not cached: `set_var` between
  calls is visible to the next get. Non-Unicode values
  answer empty from `var` but count present for `var_os`.
  Empty keys, keys containing `=`, and keys containing a
  NUL byte answer empty/false even when the intact
  variable exists (all probed); a non-Unicode key goes
  through the lossy conversion and simply misses.

Landed, in order:

1. Decision pocket `RtLoweringClockEnv` in `lib.rnx`
   (+209 lines): `monotonicElapsed` with nsec borrow,
   saturate-before-origin, and the u64 clamp including
   the exact edge (seconds diff 18446744073 with nsec
   709551615 is `u64::MAX` unclamped, 709551616 clamps);
   `wallMs` with the pre-epoch zero, the i64 clamp, and
   the boundary case the extractor caught in the first
   pocket draft (sec 9223372036854775 with a 999ms part
   is already past `i64::MAX`); `sleepSplit` over u64
   bits via two-limb division; `sleepOutcome` (done,
   EINTR-continue, stop); `envOutcome` (missing,
   non-Unicode, value, bad-key).
2. Wrappers in `trampoline_lowering.rnx` (now 3,845
   lines): the five exports over `clock_gettime`
   (MONOTONIC 1, REALTIME 0), `nanosleep`, and `getenv`.
   The monotonic origin lives in `LowerTable` (four new
   fields plus the shared timespec buffer), written on
   the first call exactly like the Rust `LazyLock`; the
   following read is a fresh `clock_gettime`, so the
   first call returns a small elapsed just as Rust does.
   Env keys reuse the 10av lossy normalization, reject
   empty/`=`/NUL keys before `getenv`, validate values
   with the strict UTF-8 check (invalid answers the
   empty string), and copy values through
   `rnx_string_from_utf8`. Sleep splits u64 bits with
   the pocket limb arithmetic and copies the kernel
   `rem` back on EINTR. One naming find: `guard` is a
   banned identifier in this compiler, so the loop
   counter is `fuel` as in the file-io loops.
3. Cli COVERED extended (`compiler/cli/src/cmd/
   trampoline.rs` only): `LOWERING_COVERED` names all 38
   lowering exports (33 prior plus the five here), so
   the archive weakening covers them and the filter test
   asserts each rewritten import survives. The five move
   together, which keeps the monotonic origin family
   inside one implementation: every
   `rnx_clock_monotonic_nanos` caller in a weakened link
   reads the wrapper origin, and no covered symbol pairs
   a wrapper elapsed value with a Rust-anchored one. The
   build cache key in `cmd/build.rs` already hashes the
   lowering source (10aw), and this slice appends to
   that existing file, so no build.rs change was needed.

Evidence: the oracle extractor (kept under
`target/10ax-out/`, anchors into `io.rs` above) generated
`tests/loweringclockenv_fixtures/clockenv_decision_corpus.txt`
(56 lines: mono 10, wall 17, splitsleep 9, sleepout 4,
env 16) twice byte-identical (md5
`ebd34bb2241f28de88e7ca6c68b91db8`). Directed tests (6)
pin every branch above; the oracle test recomputes the
corpus and asserts the counts in-test (mono clamps 2,
saturates 2, wall clamps 5, pre-epoch 4, EINTR continues
1, env non-Unicode 1, bad-key 12). Targeted subsets on
the stable binary copy: `loweringClock` 8 passed,
`loweringFs` 18 passed, `stagebMmap` 6 passed. The gated
10ax dump diffs byte-identical against the fixture.

Hand-linked probe (`target/10ax-out/probe10ax/probe2.c`):
one C source linked against the Rust shared runtime and
against the wrapper object ahead of it
(`--allow-multiple-definition`). Timing equivalence is
stated as verdicts, not absolutes, because the two
origins anchor at their own first calls and wall reads
cross millisecond boundaries between the two binaries:
monotonic first reading small, sequence non-decreasing,
2ms and 20ms sleeps advancing past their lower bounds,
wall within 5ms of a same-run libc read, and the EINTR
arm (SIGALRM at 1s, no SA_RESTART) elapsing the full 3s
in both arms. The env arms are byte-exact: plain, bad
(non-Unicode) value, empty value, missing, empty key,
`=` key, NUL key, non-Unicode key, `=`-only and NUL-only
keys, set/get roundtrip visible immediately, and
`unsetenv` visible to the next get/has. The normalized
outputs are byte-identical between the two binaries.
`nm` on the wrapper object: the 33 prior `rnx_fs_*`
exports plus the five new ones, no strays (the fat-clone
siblings the standalone `--lib` build emits are the
pre-existing baseline-build artifact shape; the cli
filtered build is baseline-only).

Cli tier: `cargo nextest run -p cli --profile ci
--cargo-profile ci-test -E 'test(trampoline)'` passes
14/14, including the weakening test over all 38 names
and the four trampoline-archive integration tests over
the three-object build. `rnx fmt --check` is clean on
every touched `.rnx` file. `rustfmt --check` on the
touched cli file shows only pre-existing diffs outside
the touched hunk.

Accepted limits, named: concurrent first callers of
`rnx_clock_monotonic_nanos` race the origin write (the
Rust `LazyLock` cannot; a racing reader can only
re-anchor or read the completed pair, and readings
saturate at 0 rather than going negative); a failing
`clock_gettime` answers 0 where Rust panics inside
`Instant::now`/`SystemTime::now` (unreachable for
MONOTONIC/REALTIME on Linux); `nanosleep` errors other
than EINTR stop the sleep silently, matching the std
loop; env values are copied with a bounded strlen walk
(they are NUL-free C strings by construction).

Deferred, named: unchanged (`rnx_print_*` stdout
lock/ordering, `rnx_fs_pool_depth`, `rnx_dns_lookup_start`,
`rnx_io_pretty`, fd-handle file open/close), plus the
non-corpus env setters/getters (`rnx_env_set`,
`rnx_env_cwd`, `rnx_env_args_*`, `rnx_process_remove_env`)
which have no lowering record and would need their own
survey.

Recommended next slice: the print trio
(`rnx_print_*`), whose blocker is the Rust stdout lock
and line-buffer ordering against raw fd 1 writes, then
the remaining io.rs substrate pockets.

## Slice 10ay: print trio decision pocket and wrappers; cli COVERED stays deferred (ordering gate)

Survey disambiguation: `rnx_print_str`, `rnx_print_i64`,
and `rnx_print_val` are lowering-class records only
(`RtTrampolineMap`, token `std-io-stdout`, from 10al
declarations). `trampoline_direct.rnx` has never exported
them: its nine exports are the direct class from 10ao.
There is no existing wrapper to upgrade and no duplicate
symbol risk; this slice adds the first implementations in
`trampoline_lowering.rnx`.

Rust shapes transcribed from `native/io.rs`: `rnx_print_str`
skips a null pointer or zero length and writes
`String::from_utf8_lossy` bytes through `std::io::stdout()`
(embedded NUL is valid UTF-8 and passes through; invalid
sequences become U+FFFD per maximal subpart).
`rnx_print_i64` writes the signed decimal.
`rnx_print_val(bits, tag)` masks the tag to u32:
TAG_INT 0 signed decimal, TAG_UINT 10 unsigned decimal,
TAG_BOOL 1 true iff bits nonzero, TAG_FLOAT 2 the hosted
`fmt_float_into` text, TAG_STR 3 null for zero bits else
the lossy substrate string. The default arm answers null
for zero bits, re-dispatches a boxed value through
`any_box_tag` on the `rnx_any_unbox` payload (the STR box
arm also answers null for a zero payload), and otherwise
prints `pretty_any_colored(bits, 1)`, whose color flag is
`pretty_color_on(1)` (tty on fd 1 and a nonzero cached
profile). All arms ignore write errors (`let _ =`).

Substrate-entry verdict: no exported symbol writes
through the Rust `Stdout` buffer. The file handles
(`rnx_file_from_handle` plus `rnx_file_write_text`) dup
the fd into a `std::fs::File`, which is the same raw-write
bypass. The missing export, named for a future runtime
slice (out of scope here), is `__rnx_stdout_write_all(ptr,
len)` in `native/io.rs`: lock `std::io::stdout()`,
`write_all`, ignore the result. Lossy conversion stays
wrapper-side through `rnx_string_from_utf8`.

Landed, in order:

1. Decision pocket `RtLoweringPrint` in `lib.rnx`
   (+263 lines): `decI64Text` over the unsigned magnitude
   (i64::MIN exact), `decU64Text`, `lossyBytes` over
   `rtLossyUtf8`, `floatText` (hosted `fmt_float` via
   `Float.toString`, which lowers to `rnx_float_to_str`),
   `strArm` (null or zero length skips), `valArm` (tag
   mask, scalar arms, boxed re-dispatch with the marker-4
   condition on the STR arm, pretty fallback; arm codes 0
   to 6), `writeOutcome` (done, resume on partial or
   EINTR, stop on error or zero write), and `prettyOn`
   over `RtPrettyProfile.colorOn`.
2. Wrappers in `trampoline_lowering.rnx` (now 4,149
   lines): the three exports over a shared fd-1 write-all
   loop. Print_str normalizes invalid UTF-8 through
   `rnx_string_from_utf8` only, like the fs paths.
   Print_val float text goes through the substrate
   `rnx_float_to_str` (which is `fmt_float`), boxed
   dispatch through the substrate `rnx_any_tag` and
   `rnx_any_unbox` (marker 6/7 words report TAG_STR there
   but take the pretty arm here, matching `any_box_tag`
   returning None), and the pretty arm through the
   substrate `rnx_io_pretty(bits, 1)`. No string headers
   are built by hand anywhere.
3. Cli: unchanged. `LOWERING_COVERED` does not name the
   trio, so the filtered cli build drops the three
   exports (the same shape as the uncovered direct
   exports). The ordering gate below is the reason.

Evidence: the oracle extractor (kept under
`target/10ay-out/`, a Rust program transcribing the io.rs
helpers verbatim) generated
`tests/loweringprint_fixtures/loweringprint_decision_corpus.txt`
(101 lines: dec64 12, decu64 9, lossy 20, float 18, strarm
5, write 9, valarm 20, prettycol 8) twice byte-identical
(md5 `5818ccdc8d1f6827a3d96337e39d6964`). Directed tests
(9) pin every branch; the oracle test recomputes the
corpus and asserts the counts in-test (lossy replacement
rows 13, valarm pretty 4, valarm null 3, write continues
2, pretty on 3). Targeted subsets on the stable binary
copy: `loweringPrint` 10 passed, `loweringFs` 18 passed,
`stagebMmap` 6 passed, `trampoline` 14 passed. The gated
10ay dump diffs byte-identical against the fixture.

Hand-linked probe (`target/10ay-out/probe10ay/`): one C
source against the Rust shared runtime and against the
wrapper object ahead of it (`--allow-multiple-definition`)
covers str null/zero/valid/NUL/invalid/truncated, every
i64 edge, every val tag arm including NaN and infinity
float text, boxed int/uint/bool/float/str arms, inline
words, the pretty arm on untracked words (markers 0, 6,
7, all `<unknown>`), and a tag that masks to TAG_INT.
Stdout is byte-identical between the two binaries (md5
`662bc038bac825c0d4c725a67d9a5943` for both). `nm` on the
wrapper object: 41 `T` exports (the 38 covered lowering
symbols plus the 3 print exports), exactly one
`rnx_print_*` each, no strays, and no print symbol in the
direct file (grep-confirmed).

Mixed interleave probe (same directory, a Rust helper
staticlib writing through `std::io::stdout()` beside the
wrapper object, pipe read before exit): the sequence
Rust `R1-NO-NL`, wrapper `W1`, sleep, Rust `R2-NL` lands
as `W1R1-NO-NLR2-NL` with the wrapper bytes visible
pre-exit, against the all-Rust ordering
`R1-NO-NLW1R2-NL` with nothing visible pre-exit. An
explicit Rust flush after both writes still leaves the
wrapper bytes first. On `_exit` after a newline-less
write the Rust bytes are lost (in the C-hosted helper;
a Rust-hosted `main` return flushes at cleanup) while
the wrapper bytes are already out. SIGPIPE: with the
disposition ignored both sides survive silently; with
the default disposition the wrapper write is killed by
SIGPIPE (rc -13) while the Rust write survives, because
touching std initializes the runtime SIGPIPE-ignore. In
a Rust-hosted weakened link the disposition is already
ignored before user code, so that arm matches the Rust
behavior there; the ordering arm does not, in any host.
Closed fd 1 is silent on both sides. This divergence is
the named blocker: the trio stays out of cli COVERED
until `__rnx_stdout_write_all` exists, at which point
the wrappers swap the fd-1 loop for that entry and the
mixed probe becomes the acceptance gate.

Accepted limits, named: fd-1 ordering against Rust-side
stdout writes (above); a negative length to
`rnx_print_str` answers nothing where Rust takes a huge
`usize` (caller-contract violation path); SIGPIPE in a
C-hosted process with the default disposition (above).

Deferred, named: `__rnx_stdout_write_all` substrate
entry and the cli COVERED extension for the print trio;
`rnx_fs_pool_depth`, `rnx_dns_lookup_start`,
`rnx_io_pretty` (the standalone symbol, still Rust),
the fd-handle file open/close family, and the non-corpus
env setters/getters from 10ax.

Stage B remaining lowering classes after 10ay: print
trio (wrappers landed, COVERED deferred on the stdout
substrate entry), `rnx_fs_pool_depth` (TLS substrate),
`rnx_dns_lookup_start` (reactor), `rnx_io_pretty`
(pretty dispatch over real fds). The direct, stageb,
fs one-shot, clock, sleep, and env families are covered.

Recommended next slice: land `__rnx_stdout_write_all`
in the Rust runtime (one small io.rs addition), swap the
wrapper write loop to it, rerun the mixed probe as the
gate, and extend cli COVERED to the trio. That closes
the lowering class except pool depth, dns, and io
pretty.

## Slice 10ba: print wrappers swapped to __rnx_stdout_write_all; cli COVERED extended (gate green)

The substrate entry landed in `native/io.rs` (3fdef4f4):
`__rnx_stdout_write_all(ptr, len) -> i64` locks
`std::io::stdout()`, `write_all`s with no explicit flush,
returns the length or -1, and answers 0 without reading
for a null pointer or zero length. The freestanding twin
returns -1 as a no-op, matching the freestanding Rust
`rnx_print_*` stubs, which write nothing either.

Swap, in `trampoline_lowering.rnx` only: the fd-1
write-all loop in `lowerWriteAll` is replaced by one
`__rnx_stdout_write_all(buf, len)` call (imported from
native "c" beside `__rnx_check_protected_write`), with a
null or non-positive length guard on the wrapper side.
The i64 result is ignored, matching the `let _ =`
convention on every Rust print arm in io.rs; partial
writes and EINTR resume substrate-side inside
`write_all`. Every shaping path is unchanged: decI64 and
decU64 over the unsigned magnitude, lossy conversion
through `rnx_string_from_utf8` wrapper-side (the entry
takes raw bytes), the val tag dispatch, float text
through `rnx_float_to_str`, and the pretty arm through
`rnx_io_pretty`. No flush is added anywhere.

Mixed-probe gate (`target/10ba-out/probe10ba/`, the 10ay
`mixed.c` protocol hand-linked against the Rust runtime
archive and against the wrapper `user.o` ahead of it
with `--allow-multiple-definition`; a Rust helper
staticlib provides the Rust-side stdout writes). Per arm,
wrapper binary against all-Rust baseline:

- (a) mixed: Rust `R1-NO-NL`, wrapper `W1`, sleep, Rust
  `R2-NL\n`. Pre-exit capture empty on both; final bytes
  `R1-NO-NLW1R2-NL\n` identical. The `mixedflush` arm
  (explicit Rust flush after both writes) matches too:
  `R1-NO-NLW1` visible, then `R2-NL\n`.
- (b) wraponly: nothing pre-exit, final
  `R1-NO-NLW1R2-NL\n` identical.
- (c) _exit arm: wrapper bytes dropped exactly like the
  Rust partial (`exitloss-wrap` stdout is empty, same as
  `exitloss-rust`), because the bytes now sit in the
  shared LineWriter buffer.
- (d) SIGPIPE default arm: survives on both sides in the
  C-hosted probe (rc 0, `survived` on stderr). Touching
  `std::io::stdout()` inside the substrate entry
  initializes the runtime SIGPIPE-ignore before the
  write, so the dead-pipe write returns an error the
  entry reports as -1 and the wrapper ignores, the same
  outcome as the Rust trio here. In a Rust-hosted link
  the disposition is already ignored before user code.
- (e) single-arm byte identity (the 10ay `probe.c`
  corpus) and closed-fd: stdout byte-identical between
  the two binaries, md5 `662bc038bac825c0d4c725a67d9a5943`
  for both under `setarch -R` (the same md5 10ay
  recorded). Without address randomization the pretty
  arm on the untracked stack word is run-dependent on
  both sides equally (segment 38 reads `<unknown>` or
  `Unknown` depending on the stack address), so the
  paired no-ASLR run is the identity evidence. Closed
  fd 1 is silent on both sides.

Logs: `mixed-rust.txt` and `mixed-wrap.txt` in the probe
directory are byte-identical. `nm` on the wrapper
`user.o` (built `--lib --cpu-versions baseline`): `U
__rnx_stdout_write_all`, and the `T` export set is
unchanged at 41 (the 38 covered lowering symbols plus
the print trio), diffed against the 10ay object. The
decision corpus is untouched by construction and by
evidence: the gated dump (`RNX_10AY_DUMP_DIR`) diffs
byte-identical against the 10ay dump and the committed
fixture.

Cli: `LOWERING_COVERED` in `compiler/cli/src/cmd/trampoline.rs`
now names `rnx_print_str`, `rnx_print_i64`, and
`rnx_print_val` (41 covered lowering symbols), so the
archive weakening covers the Rust definitions (verified
`T` in the runtime archive by `nm`, and weakened by the
existing weaken unit test) and the filtered lowering
build keeps the trio. The filter unit test asserts the
`__rnx_stdout_write_all` import survives filtering
(name-in-kept-text, the 10au precedent). New integration
test `trampoline_archive_print_interleave_orders_and_defines_trio_once`:
under `--trampoline-archive`, a program mixing direct
trio calls with a `println!` runs byte-identical to the
same program in a stock build (both buffer trio writes
in the shared LineWriter, flush on volume, and land the
File-path `println!` in the same place), and `nm` shows
each trio symbol defined exactly once. Targeted tiers:
cli `test(trampoline)` 15 passed; selfhost subsets on
the stable binary copy: `loweringPrint` 10, `loweringFs`
18, `loweringFs2` 8, `loweringClock` 8, `stagebMmap` 6,
`trampoline` 14, all passed. `rnx fmt --check` clean on
the wrapper file; rustfmt shows only pre-existing diffs
outside the touched hunks. No full suite run, per the
targeted verification policy for this slice.

Accepted limits, named: the freestanding twin returns
-1 and writes nothing, the same no-op behavior as the
freestanding Rust `rnx_print_*` stubs, so freestanding
print output diverges from hosted on both sides equally
by design; SIGPIPE disposition in a non-Rust-hosted link
is the caller's disposition until the first
`std::io::stdout()` touch inside the entry initializes
the ignore (which is also what the Rust trio does); a
negative length to `rnx_print_str` still answers nothing
where Rust takes a huge `usize` (caller-contract
violation path, unchanged from 10ay).

Stage B remaining lowering classes after 10ba:
`rnx_fs_pool_depth` (TLS substrate),
`rnx_dns_lookup_start` (reactor), `rnx_io_pretty` (the
standalone symbol, pretty dispatch over real fds), the
fd-handle file open/close family, and the reactor
classes behind the net trio (`rnx_net_*`). The direct,
stageb, fs one-shot, clock, sleep, env, and print
families are covered.

## Slice 10bb: pool depth wrapper landed over substrate TLS; io_pretty deferred on note-table getters

Survey corrections to the standing deferral names. Neither
symbol is what its one-line deferral suggested.

`rnx_fs_pool_depth(delta: i64) -> i64` (`native/fs.rs:672-687`)
is not a thread-pool queue depth. It is a per-OS-thread
`Cell<i64>` starting at 0: `next = max(current + delta, 0)`
is stored and returned, so delta 0 reads the depth and
negatives clamp at zero (addition wraps in the release
build, and a wrapped negative sum clamps). Stdlib fs async
entries use it as a reentrancy flag: a pool worker applies
+1 before its operation and -1 after, and an async entry
reading a positive depth on its own thread runs inline
instead of submitting (`compiler/stdlib/src/fs/lib.rnx`
read/write/stat async bodies). There is no pool object,
lock, or queue behind it, and uninitialized threads read 0
by construction. The substrate already exports the truth:
`__rnx_tls_load`/`__rnx_tls_store` (`native/common.rs:1129,1149`,
`host_exports.txt:53-54`) over a per-thread slot map, which
is exactly the Cell's isolation (fresh thread 0, pooled
thread keeps its value across tasks). No new Rust export
was needed. One Rust-internal caller bypasses the C symbol:
the interpreter dispatch (`machine/builtin.rs:1855`) calls
`fs_pool_depth_impl` directly, so comptime execution keeps
the Rust counter even in a weakened link (named limit,
same shape as the other covered families).

`rnx_io_pretty(any: u64, fd: i64) -> *mut u8`
(`native/pretty.rs:876-878`) does not write to the fd. It
returns `alloc_str(pretty_any_colored(any, fd))`; the fd
only selects the color flag through `pretty_color_on(fd)`
(cached isatty per fd, then once-cached env profile, 10ai).
So there is no stdout-lock or fd-write ordering question
for this symbol (the 10ay/10ba gate does not apply), and
the profile/tty inputs are wrapper-available (getenv and
isatty composition over the landed `RtPrettyCache`/`RtPrettyProfile`
decisions). The blocker is the Walker tables. The Rust
walker reads four stores with no exported getter:
`CLASS_FIELDS` (`class_fields_of`/`_position`/`_present`),
`ENUM_SCHEMA` (`enum_schema_of`), `NAMESPACES`
(`namespace_of`), and the heap track (`heap_kind_of`,
`collections.rs:3690`, `pub(crate)`); `any_box_addr`
(`collections.rs:4074`) and the gmap snapshot path
(`gmap_live_ptr` + `gmap_state(live).snapshot()`) are
likewise crate-internal. Exported today and usable:
`rnx_obj_class`, `rnx_type_name`, `rnx_any_tag`,
`rnx_any_unbox`, `rnx_array_len`/`rnx_array_get`, and the
gmap cursor (`rnx_gmap_next_key`/`rnx_gmap_key_at` resolve
the live pointer inside). That is a multi-export substrate
surface, not the single verdict-returning export of the
10at/10az pattern, so no `compiler/runtime/` export was
landed in this slice and the wrapper stays deferred.

Landed, in order:

1. Decision pocket `RtLoweringPoolDepth` (+ plan and
   per-thread table classes) in `lib.rnx` (+127 lines):
   `applyDelta(current, delta)` transcribes the clamp
   (plan err = clamped flag, out0 = next, out1 = raw
   wrapping sum, out2 = current); `RtLoweringPoolDepthTable`
   models the thread_local isolation over explicit thread
   keys. The Rust test
   `pool_depth_nests_and_stays_thread_local` (fs.rs:1180)
   ports 1:1 over the table.
2. Wrapper in `trampoline_lowering.rnx` (+43 lines with
   header): `rnx_fs_pool_depth` over one substrate TLS
   slot, 910101. The slot is hand-picked in the reserved
   high range (the common.rs tls test uses 910001/910002
   transiently): the compiler assigns threadlocal slots
   sequentially from 0 per compilation (`StaticAlloc`,
   lir lower/mod.rs:261), and `TlsLoad` passes the raw slot
   to `__rnx_tls_load` (llvm mem.rs:809), so a separately
   compiled program's own threadlocals cannot reach 910101
   short of ~455k statics. A `threadlocal let` in the
   wrapper source would instead take a low sequential slot
   in the wrapper's own compilation and collide with the
   linked program's slot 0. In a weakened cli link the
   wrapper is the only definition of the symbol, so every
   compiled caller shares this one slot per thread and the
   counter is truthful; a hand-linked mixed binary resolves
   the symbol once for all callers the same way.
3. Cli COVERED extended (`compiler/cli/src/cmd/trampoline.rs`
   only): `LOWERING_COVERED` names all 42 lowering exports
   (41 prior plus `rnx_fs_pool_depth`); the filter unit test
   asserts the `__rnx_tls_load`/`__rnx_tls_store` imports
   survive filtering. The build cache key in `cmd/build.rs`
   already hashes the lowering source (10aw) and this slice
   appends to that file, so no build.rs change was needed.

Evidence: the oracle (`target/10bb-out/oracle/oracle.rs`,
kept out of tree) extracts the fs.rs cell verbatim and
drives five deterministic blocks (main, three spawned
threads joined in order, main again). It generated
`tests/loweringpooldepth_fixtures/pooldepth_decision_corpus.txt`
(31 lines: thread 0: 10, thread 1: 7, thread 2: 5, thread 3:
9 edge steps, 7 clamp rows, the i64::MAX then +1 wrap row)
twice byte-identical (md5
`26907b089e3e365ce6cf038a0bc6bc68`). Directed tests (3) pin
the Rust test sequence 1:1, the clamp/wrap edges
(`9223372036854775807 + 1` wraps to i64::MIN then clamps to
0; the i64::MIN delta clamps from any depth), and table
isolation; the oracle test recomputes the corpus and
asserts the counts in-test. Targeted subsets on the stable
binary copy: `poolDepth` 3 passed, `loweringPoolDepth` 2
passed (gated dump diffs byte-identical against the
fixture), `loweringPrint` 10 passed, `loweringFs` 18
passed, `stagebMmap` 6 passed, `trampoline` 14 passed.

Hand-linked probe (`target/10bb-out/probe10bb/probe.c`):
one C source against the Rust shared runtime and against
the wrapper `user.o` ahead of it
(`--allow-multiple-definition`). Arms: the main-thread
nest/clamp sequence; a fresh spawned thread reading 0 and
running its own sequence while main holds depth 2; a
condvar handshake with the worker held at depth 3 while
main reads its own 2, then worker drains 3,2,1,0,0; and the
edge block (i64::MAX, +1 wrap, i64::MIN deltas). Outputs
are byte-identical between the two binaries (md5
`4ca0196e52261bc404a25bd5a3041c22` for both, three wrap runs
identical), and `nm` on the wrap binary shows
`rnx_fs_pool_depth` defined once from `user.o`. Equivalence
here is exact values, not ranges: every arm is
deterministic by construction (the handshake holds the
worker still; no timing assert anywhere). `nm` on the
wrapper `user.o`: exactly 42 `T` exports (the 41 covered
lowering symbols plus pool depth), `U __rnx_tls_load` and
`U __rnx_tls_store`, and `U rnx_io_pretty` for the print
pretty arm, confirming that symbol is still Rust.

Cli tier: `cargo nextest run -p cli --profile ci
--cargo-profile ci-test -E 'test(trampoline)'` passes
16/16, including the new
`trampoline_archive_pool_depth_matches_stock_and_defines_once`
(trampoline bytes equal stock bytes over the nest/clamp/wrap
sequence, symbol defined once) and the weakening assertion
over all 42 names. `rnx fmt --check` is clean on every
touched `.rnx` file. No full suite run, per the targeted
verification policy for this slice.

Accepted limits, named: the interpreter dispatch keeps the
Rust counter (above); the freestanding twin of
`__rnx_tls_load` has a 256-slot global array, so slot
910101 reads 0 and stores nothing there and the wrapper
would answer `max(delta, 0)` per call instead of the
freestanding Rust stub's flat 0 (the trampoline archive is
hosted ELF Linux glibc only, so no supported link reaches
that arm); concurrent same-thread calls cannot occur (the
Cell contract is per-thread, and the wrapper load/store
pair is no more atomic than the Rust cell get/set pair).

Deferred, named: `rnx_io_pretty` standalone wrapper. The
decision half already landed (10ah `RtPrettyPlain.ioPretty`
over modeled profile/isTty, 10ai `RtPrettyCache.colorOnFd`
with miss-probes-once and first-wins profile semantics);
the execution wrapper needs this exact substrate surface
(proposed signatures for a parent-decided runtime slice,
10at shape: one `#[no_mangle]` fn in pretty.rs plus a
freestanding twin, `host_exports.txt` entry, and Rust
tests each):

- `pub unsafe extern "C" fn __rnx_pretty_color_on(fd: i64) -> i64`
  (1 when the shared cached tty/profile conjunction holds;
  freestanding twin 0). This is the one verdict-returning
  export; on its own it unblocks nothing.
- `pub unsafe extern "C" fn __rnx_note_fields_desc(idx: u64) -> *mut u8`
  (alloc_str of the `name:kind,...` desc `rnx_note_fields`
  accepts, null when the class is unnoted), and the twins
  `__rnx_note_enum_desc(enu: u64, variant: u64) -> *mut u8`
  (`Name:kind,...`) and `__rnx_note_namespace_desc(idx: u64) -> *mut u8`
  (`alias|name:kind,...` with the same escaping the setter
  parses). Re-encoding the desc strings reuses the setter
  formats; returning substrate arrays would need new
  walking accessors instead.
- `pub unsafe extern "C" fn __rnx_heap_kind(any: u64) -> i64`
  (`heap_kind_of` mapped, -1 when none) and
  `pub unsafe extern "C" fn __rnx_any_box_addr(any: u64) -> i64`
  (0 when not a box).
- `pub unsafe extern "C" fn __rnx_gmap_snapshot(handle: *mut u8, out: *mut u8) -> i64`
  (fills a substrate `u64` array with retained k/v pairs in
  snapshot order, returns -1 when the live pointer is null;
  caller releases each pair with `rnx_any_release` after
  printing, exactly as the Rust walker does). The exported
  cursor pair could substitute with a live-view caveat;
  snapshot keeps the retain pairing exact.

With those exports the wrapper is a direct port: color from
`__rnx_pretty_color_on(fd)`, walk with the exported note
accessors over substrate arrays/strings, return
`rnx_string_from_utf8` text. The mixed-cache hazard then
disappears because the wrapper and every Rust-internal
caller share the one pretty_color_on cache; env changes
mid-process stay first-wins on both sides. Also unchanged:
`rnx_dns_lookup_start` (reactor), the fd-handle file
open/close family, and the reactor classes behind the net
trio.

Stage B remaining lowering classes after 10bb:
`rnx_io_pretty` (standalone symbol, blocked on the note
getter exports above), `rnx_dns_lookup_start` (reactor),
the fd-handle file open/close family, and the reactor
classes. The direct, stageb, fs one-shot (pool depth
included), clock, sleep, env, and print families are
covered: 42 of the 46 lowering records.

Recommended next slice: the io_pretty substrate export
set above (one pretty.rs slice in the 10at shape), then the
wrapper port with the color-profile matrix probe (env-forced
profiles, tty and pipe fds, env change after first call on
both arms). After that the lowering class is closed except
dns.

## Slice 10bd: rnx_io_pretty wrapper landed over the 10bc getters; cli COVERED extended (gate green)

The substrate getters landed in 10bc (`pretty.rs:896-985`):
`__rnx_pretty_color_on`, `__rnx_note_fields_desc`,
`__rnx_note_enum_desc`, `__rnx_note_namespace_desc`,
`__rnx_heap_kind`, `__rnx_any_box_addr`, and
`__rnx_gmap_snapshot`, plus freestanding twins in
`freestanding_stub.rs`. The wrapper appends to
`trampoline_lowering.rnx` (+1,672 lines with the phase
header; no new source file, so the `cmd/build.rs` cache
key already hashing `LOWERING_SOURCE_REL` contents
covers it and no build.rs change was needed):
`rnx_io_pretty(anyBits, fd)` calls
`__rnx_pretty_color_on(fd)` exactly once, then walks
with 1:1 pretty.rs Walker arms over a per-call
`PrettyCtx` (growable byte buffer via malloc/realloc,
pointer stack capped at 64 slots; nesting is already
bounded by the depth cap 3): `fmt_any` (null, box
payload read at `addr+8` immediately after
`__rnx_any_box_addr` returns and before any other decode
on the thread, heap-kind arms 2=str/1=array/3=obj/4=enum/
else `<fn>`, then the array-kind fallback, then the
enum-instance fallback, then `rnx_obj_class` with
idx==0 string bytes, fields-present objects, else
`<unknown>`), `fmt_elem` (kinds 1/10/2/3/4/6/7/8, rest
any), `fmt_array_ptr` (noted kind/aux or any, elements
via `rnx_array_get`), `fmt_obj_ptr` (namespace desc
first, then shortened `rnx_type_name` with the substrate
`Unknown` fallback exactly matching `type_name_get`
absence, Map/Set by shortened name, noted fields at
`16+i*8`, absent fields `Name{...}`, empty-but-present
desc `Name{}`), `fmt_namespace` (split-escaped export
scan, alias and names unescaped, kinds verbatim,
`str=` unescaped only when a backslash is present,
`int=`/`bool=`/`float=` parses with Rust `parse`
failure-to-zero rules), `fmt_gmap`/`fmt_set` (handle/
inner field-position scans over a copied fields desc,
snapshot pairs released with `rnx_any_release` right
after each pair prints, shell released with
`rnx_release_array(snap, 8, 0)`), and the enum arms
(desc null prints `Unknown`, name shortened at the
last dot, payloads at `24+i*8`, trailing-colon desc
yields one empty kind = any). Desc substrate strings
are copied out and freed with `rnx_str_free` before
any recursion descends. Paint/key coloring transcribes
the Walker codes (36 num, 32 str, 35 bool/null, 33 key
with inner color suppressed). The result returns
through `rnx_string_from_utf8` over the ctx buffer,
like `alloc_str`. The print trio pretty arm now calls
this export, so the substrate `rnx_io_pretty` import
is gone; trim is ASCII-whitespace based (the Rust
`trim` is Unicode, but note descs are compiler-emitted
ASCII tokens; the probe covers spaced segments).

Accepted limits, named: the array-kind unpack
(magic 0x4B4E bits 48..64, kind bits 0..8 in 1..10,
aux bits 8..48, pointer guards `>>48==0`, aligned,
`>=1<<40`) and the enum-instance unpack (bit63 at +8,
enu masked, variant at +16) are replicated
wrapper-side from `pretty.rs` `array_kind_of` /
`enum_inst_of` text, as the 10bc flag anticipated; the
probe exercises both fallback arms (noted-only array,
untracked enum instance) with byte identity, so the
replication is evidence-backed, not guessed. A
per-call ctx replaces the Rust per-call Walker, so
concurrent calls on different threads do not share
buffer/stack state. Freestanding: the getter twins
return 0/null/-1 there, the wrapper walks the same
fallbacks over null descs (hosted-only link in
practice, same named shape as 10bb).

Differential probe (`target/10bd-out/probe10bd/probe.c`,
one C source hand-linked against the Rust runtime
archive and against the wrapper `user.o` ahead of it
with `--allow-multiple-definition`): value trees built
via substrate constructors (`rnx_any_box` inline and
heap boxes across int/uint/bool/float/str markers,
`rnx_string_from_utf8` strings including a hand-built
invalid-UTF-8 string, noted-kind arrays, a heap-tracked
array, an array cycle, a depth-5 noted-array chain,
tracked and untracked objects with all field kinds, a
self-cycle node, a depth-5 node chain, ghost and
unknown-class objects in both tracked (`Name{...}` /
`Unknown{...}`) and untracked (`<unknown>`) arms,
empty-fields and lonely-field objects, tracked and
fallback enum instances including bare, trailing-colon,
unknown-variant, and depth-5 nested enums, a heap-box
`<fn>`, gmap Map and Set objects with entries, a
no-handle-field Map, a null-handle Map, an empty Map,
a null/no-inner-field Set, and three namespaces with
escape-heavy descs) x fd matrix (1, /dev/null, 99, -1).
Pipe arm byte-identical (md5
`d96de5e44068fa356f7541ba1e396cc7` both, three repeat
wrap runs identical). Color matrix under `script(1)`
pty, identical in all five configurations (md5
`9dcdbf47dadf513dacf401e526f0fa64` for the
256color arm): TERM=xterm-256color colored,
NO_COLOR=1 plain, TERM=dumb plain,
COLORTERM=truecolor with TERM=dumb colored, no TERM
variables plain. Mid-process env change arm (`flip`):
called under a pty with TERM=xterm, then setenv
TERM=dumb, then NO_COLOR=1, then restore; all four
outputs stay colored on both arms (shared substrate
cache first-wins, md5 `8f0c0d6e242b32021b52a91d30097e00`
both). Release discipline: 1,000x pretty over the map
tree in every probe run, checksum and gmap snapshot
length unchanged after, map still prints identically;
no crash, no leak-shaped drift.

`nm` on the wrapper `user.o` (built `--lib
--cpu-versions baseline`): exactly 43 `T` exports
(the prior 42 plus `rnx_io_pretty`), `U` imports
include the seven 10bc getters plus `rnx_obj_class`,
`rnx_type_name`, `rnx_any_release`, and
`rnx_release_array` (aliased `lowerReleaseArray`,
dtor null) over the existing substrate set.

Cli: `LOWERING_COVERED` in
`compiler/cli/src/cmd/trampoline.rs` now names
`rnx_io_pretty` (43 covered lowering symbols); the
filter unit test asserts the seven getter imports,
`rnx_obj_class`, `rnx_type_name`, `rnx_any_release`,
and the `lowerReleaseArray` alias survive filtering.
New integration test
`trampoline_archive_io_pretty_matches_stock_and_defines_once`:
direct `rnx_io_pretty` calls (null, boxed int/uint/
bool/float) written with raw fd writes plus a
`println!` of a real array run byte-identical under
`--trampoline-archive` and stock, and `nm` shows
`rnx_io_pretty` defined once. Targeted tiers: cli
`test(trampoline) or test(embedded_lowering)` 17
passed; selfhost subsets on the stable binary copy:
`pretty` 56 passed (10ac plain, 10ah colored, and
10ai cache corpora unchanged; `lib.rnx` untouched
this slice), `loweringPrint` 10, `loweringFs` 18,
`stagebMmap` 6, `loweringPoolDepth` 2, all passed.
`rnx fmt --check` clean on the wrapper file; rustfmt
shows only pre-existing diffs outside the touched cli
hunks. No full suite run, per the targeted
verification policy for this slice.

Stage B remaining lowering classes after 10bd:
`rnx_dns_lookup_start` (reactor), the fd-handle file
open/close family, and the reactor classes behind the
net trio (`rnx_net_*`). The direct, stageb, fs
one-shot (pool depth included), clock, sleep, env,
print, and io_pretty families are covered: 43 of the
46 lowering records.

Recommended next slice: the fd-handle file family
(`rnx_file_open` et al. over the io.rs FILES table
shape), or `rnx_dns_lookup_start` if the reactor
request-table pocket is preferred first.

## Slice 10be: fd-handle file family wrappers; cli COVERED extended all-or-nothing (gate green)

Survey of the complete handle family in `native/io.rs`
(host_exports.txt:179-192): exactly 14 exports carry or
consume a file handle. `rnx_file_open` and
`rnx_file_close` are the two lowering records;
`rnx_file_flush`, `rnx_file_seek`, `rnx_file_tell`,
`rnx_file_lock`, `rnx_file_unlock`, `rnx_file_lock_err`,
`rnx_file_read_text`, `rnx_file_read_text_err`,
`rnx_file_write_text`, `rnx_file_read_bytes`,
`rnx_file_write_bytes`, and `rnx_file_from_handle` are
the other twelve. There are no handle-borne truncate,
fsync, len, or stat exports: those stdlib File methods
run their path-based `rnx_fs_*` entries (landed in 10av)
plus `rnx_file_flush`, and `native/fs.rs` never touches
a file handle (mmap opens its own File by path inside
`fs_mmap_impl`). Freestanding twins answer
null/0/-1 per symbol and change nothing here (the
trampoline archive is hosted ELF Linux only).

Handle encoding and ownership (io.rs:588-800, 1609):
`rnx_file_open` returns a `Box<fs::File>` pointer
registered in 64 `FILES` shards (`HashMap<usize, bool>`
readable flag; re-registering merges readable=true and
never downgrades). `file_of` rejects null and any
pointer not live in the shards, so foreign pointers are
never dereferenced. `rnx_file_from_handle` dups the fd,
registers the dup'd Box, records the source fd in
`STDIO_HANDLES` for every fd, and for fds 0..2 reuses
one cached handle per (fd, readable) key with a
refcount in `STDIO_CACHE`; the dup fd really closes
only when the count reaches zero. `rnx_file_close`
order: cache decrement returns at once, then unregister
(false means a no-op for foreign or already-closed
handles), then the stdio-map removal, then the Box
drop. `std::fs::File` is an unbuffered fd wrapper (no
LineWriter), so handle writes go straight to the
kernel and ordering against one-shot path writes is
kernel ordering only; the probe interleave arm below
confirms it. Reads are single `read` calls (bytes) or
read-to-EOF with UTF-8 validation (text, answering the
empty string at the C entry on any error); writes are
`write_all` (text uses raw `str_bytes`, not the lossy
`native_str` the path ops use). Seek rejects negative
positions before the handle check; tell clamps at
i64::MAX; lock/unlock are `flock` with the thread-local
`FILE_LOCK_ERR` text, where only a nonblocking
EWOULDBLOCK (errno 11) returns 1.

Consumer list outside the family (the split-brain
audit): `machine/builtin.rs` calls the `*_impl`
functions directly (open, seek, tell, lock, unlock,
from_handle, read/write bytes and text) and reads
`stdio_fd_of` for its fd-1/2 output capture; that is
compiler-process interpreter state, handles never
cross into a linked product, and the comptime counter
in 10bb set the named-limit shape for it. In a linked
product the only remaining handle-adjacent Rust code
is `rnx_io_read_line`, which shares the fd-0 leftover
buffer and read serial lock with stdin file reads;
in a weakened link that symbol is the direct-class
wrapper (10ap), which never touches the Rust leftover,
so the Rust producer is unreachable there. No other
Rust code calls `rnx_file_*` or the impls: fs.rs has
none, mmap takes paths, and the print trio goes
through `__rnx_stdout_write_all`. Verdict: option (a),
wrappers own the table over raw fds and all 14 symbols
weaken together; no substrate export is needed, so no
`compiler/runtime/` change landed. The leftover
substrate entries that a mixed Rust-read_line link
would need are named below instead.

Landed, in order:

1. Decision pocket `RtLoweringFileHandles` (+ table
   class) in `lib.rnx` (+531 lines): `openPlan` (trap
   for modes 1..5, Rust OpenOptions flags with
   O_CLOEXEC, readable merge rule inputs),
   `readTextErrPlan`, `bytesRangePlan` (both panic
   checks in Rust order), `seekPlan`, `tellPlan`,
   `lockPlan`/`unlockPlan` (wouldblock only on
   nonblocking errno 11), `fromHandlePlan`, and
   `RtLoweringFileTable` modeling FILES register
   merge, the stdio fd map, the StdioCache refcount
   lifecycle, and the `rnx_file_close` step order
   over explicit fake handles.
2. Wrappers appended to `trampoline_lowering.rnx`
   (now 7,022 lines; +6 native imports: `dup`,
   `lseek`, `flock`, `rnx_mutex_lock`,
   `rnx_mutex_unlock`, `rnx_panic`): the 14 exports
   over a malloc cell per handle (fd, readable,
   stdio fd, cache fd) returned as its address and
   tracked in a live table behind substrate mutex id
   910102, with stdin serial id 910104 and the
   lock-error text in TLS slot 910103. Open runs the
   protected verdict/pop/check sequence before the
   NUL reject and the open, exactly like
   `file_open_impl`. The stdio cache mirrors the
   Rust refcount (same cell returned for repeated
   from_handle on fds 0..2 with the same readable
   flag, dup fd closed only at zero). Byte-buffer
   null and range violations pop this export's own
   boundary and call `rnx_panic`, so plain callers
   abort with the Rust text and export callers trap
   with the same `rnx_last_error`, verified by probe.
   One masking correction over the 10av pattern:
   read/write/lseek results are full-width `ssize_t`
   and are not i32-masked here (the probe caught a
   4e18 seek truncated negative).
3. Cli COVERED extended (`compiler/cli/src/cmd/
   trampoline.rs` only): `LOWERING_COVERED` names all
   57 lowering exports (43 prior plus these 14), so
   the archive weakening covers the whole family
   together; the filter test asserts the six new
   imports survive. The build cache key already
   hashes the lowering source (10aw) and this slice
   appends to that file, so no build.rs change was
   needed. New integration test
   `trampoline_archive_file_handles_match_stock_and_defines_once`
   in `trampoline_archive.rs`.

Evidence: the oracle extractor (kept under
`target/10be-out/oracle/`, transcribing the io.rs
helpers with the StdioCache copied verbatim) generated
`tests/loweringfilehandles_fixtures/loweringfilehandles_decision_corpus.txt`
(71 lines: open 12, readerr 3, range 8, seek 5, tell 4,
lock 6, unlock 3, fromhandle 8, reg 7, cache 11,
close 4) twice byte-identical (md5
`3825546fe6f5d07d7ee84204ec248e3a`); the gated dump
diffs byte-identical against the fixture. Directed
tests (8) pin every branch, including the Rust
register-merge and StdioCache lifecycle sequences
ported 1:1 over the pocket table. Targeted subsets
on the stable binary copy: `loweringFileHandles` 10
passed, `loweringFs` 18, `loweringFs2` 8,
`loweringPrint` 10, `loweringClock` 8, `stagebMmap`
6, `trampoline` 14, all passed.

Hand-linked probe (`target/10be-out/probe/`, one C
source against the Rust shared runtime and against
the wrapper `user.o` ahead of it with
`--allow-multiple-definition`): the main arm (modes
0/1/2/3/4/5/6/negative, read/write text and bytes at
offsets, seek/tell including the 4e18 seek, flush,
lock contention with the exact wouldblock text,
invalid UTF-8, NUL paths, null and foreign handles,
double close, from_handle cache identity and dup
semantics, handle writes interleaved with one-shot
append writes, 200 open/close cycles with the fd
count unchanged at 4) is byte-identical between the
two binaries (md5
`d59f2a9841fd9adddb97464ed94a7c51` for both outputs,
final file bytes identical). `nm` on the wrapper
`user.o`: exactly 57 `T` exports (the prior 43 plus
the 14), `U` imports are libc plus substrate only
(`dup`, `flock`, `lseek`, `rnx_mutex_lock/unlock`,
`rnx_panic` new). The protected and panic arms
(probe2) match Rust exactly per arm in stdout,
stderr, and exit/signal: plain protected open exits
1 with the S301 text, the export-boundary arm catches
the longjmp with byte-equal `rnx_last_error`, read
and negative-mode opens of the protected path do not
trap, and the byte-range/null-buffer arms abort with
`rnx panic: ...` plain and trap with the same text
under an export boundary. The stdin arm
(from_handle(0) twice, read to EOF, close decrements
then final) and the four-thread hammer arm (50
open/write/seek/read/close cycles per thread over
own and shared files, no deadlock on the table
mutex) are likewise identical between the binaries.

Cli tier: `cargo nextest run -p cli --profile ci
--cargo-profile ci-test -E 'test(trampoline)'`
passes 18/18, including the weakening assertion over
all 57 names and the new file-handle integration
test (stock and trampoline stdout byte-identical,
a.txt/b.txt/c.bin bytes identical, each family
symbol defined once). `rnx fmt --check` is clean on
every touched `.rnx` file; rustfmt shows only
pre-existing diffs outside the touched hunks. No
full suite run, per the targeted verification
policy for this slice.

Accepted limits, named: the interpreter dispatch in
`machine/builtin.rs` keeps the Rust impls and its
own FILES registry (compiler-process only, handles
never cross); stdin leftover sharing with a Rust
`rnx_io_read_line` in a hand-mixed link is split
(the exact missing substrate surface, if a parent
slice wants it, is a leftover take/splice pair plus
a serial-lock pair in io.rs, which is not the small
10at verdict shape, so it did not land here), and in
a weakened link the direct read_line wrapper already
sets that divergence (10ap); concurrent close racing
an in-flight operation on the same handle is a
caller-contract race in both implementations (the
wrapper snapshots the fd under the table mutex and
then does IO unlocked, like the Rust shard checks);
`off + want` overflowing i64 wraps in the release
Rust checks and then dies in slice indexing with a
different panic text, where the wrapper range check
wraps the same way and reads or writes through the
computed end (caller-contract path); handle cells
are freed on final close, so a stale handle value
recycled by malloc aliases a new live cell exactly
as a freed Rust Box address can.

Deferred, named: the stdin leftover/serial substrate
entries above; `rnx_dns_lookup_start` (reactor) and
the reactor classes behind the net trio. No
`compiler/runtime/` export was missing for this
family under the all-or-nothing move.

Stage B remaining lowering classes after 10be:
`rnx_dns_lookup_start` (reactor) and the reactor
classes behind the net trio (`rnx_net_*`). The
direct, stageb, fs one-shot (pool depth included),
clock, sleep, env, print, io_pretty, and fd-handle
file families are covered: 45 of the 46 lowering
records, the remaining one being dns.

Recommended next slice: `rnx_dns_lookup_start` and
the reactor request-table pocket, or the net trio
binding class behind it.

## Slice 10bf: net-trio and dns admission pocket landed; wrappers deferred on reactor split-brain

Survey of `compiler/runtime/src/reactor.rs` (3,377 lines) and
`native/net.rs` (165 lines) at HEAD da83b0d0, for the four
exports `rnx_net_connect_start`, `rnx_net_listener_bind`
(the plain bind; the reuseport record is the already-landed
direct wrapper), `rnx_net_listener_accept_start`, and
`rnx_dns_lookup_start`. The 10v `RtReactorSim` already models
the request table below this layer (poll batches, queues,
parked slots, the DNS entry rows); this slice pockets the
admission layer above it that 10v did not reach.

### Consumer, token, and fd map

Every consumer of reactor tokens and fds, from the Rust text:

- `poll_step` is the only reader of mio readiness. It maps
  each event token through `token_map` to a handle and calls
  `retry_handle`, which runs `process_pending` over that
  handle's queued requests, then expires deadlines. An fd
  the Rust registry never registered produces no event and
  no retry, ever.
- `try_request` consumes the `SocketEntry` behind a handle:
  Connect reads `take_error` and `peer_addr`, Read and Write
  move bytes through the stream and the read/write buffers,
  and `flush_entry_write` plus `set_write_watch` reregister
  write interest.
- `try_accept` consumes the `ListenerEntry`: it accepts on
  the mio listener, allocates the stream handle and token in
  the target reactor, inserts the row with write watch off
  and READABLE interest (connect uses watch on and
  READABLE|WRITABLE), and registers the new stream.
- `cancel_task_on` scans parked slots, DNS entries, deadline
  ops, and queued requests for a task match, marks the slot
  tombstone, and cancels each match. `OpSlot.complete` on a
  cancelled slot settles to -4 without signaling, and
  `bind_task` late-signals a done non-cancelled slot.
- The close paths own the fds. `net_close` removes the table
  row, flushes, deregisters, completes queued requests -1,
  then clears the token; the `TcpStream` drops with the last
  entry clone. `net_listener_close` deregisters the listener,
  completes queued and parked requests -1, then clears the
  token. Register failures drop the just-created stream or
  listener (closing the fd) and either recycle the unused
  token (connect and bind: `recycle_unused`) or clear it
  (the DNS connect job and `try_accept`: `token_map.clear`,
  which also pushes the token onto the free list).
- TLS sessions sit in the same tables by handle, and
  `insert_tls_session` rewrites the handle's tokens, so a
  wrapper-owned handle would also be invisible to TLS.
- Allocation is unbounded and ordered. Reactor ids start at
  1; per reactor, handles start at 1, slots at 2, and mio
  tokens at 1 (`WAKE_TOKEN` 0 is reserved and never
  allocated). Handles and slots pack as `(id << 32) |
  (local & 0xFFFFFFFF)`, so the local counter wraps through
  the mask with no cap and no exhaustion error, while the
  token counter is a plain `usize` with LIFO free-list reuse
  bounding it by the peak concurrent count. The order per
  path matters and is pinned by the pocket: connect
  allocates handle then token only after a successful
  connect, and a register failure leaks the handle counter;
  the DNS connect job allocates the handle at start, then
  the token only after connect succeeds inside the job, and
  inserts the row before registering; bind allocates handle
  then token only after a successful bind; accept allocates
  the stream handle then the token inside `try_accept`, or
  a slot only on the WouldBlock park path; dns lookup
  allocates the slot first on both the literal and the
  named path.
- DNS runs on one global lazy worker thread named `rnx-dns`
  over a FIFO queue, one job at a time, each job wrapped in
  `catch_unwind`. A spawn failure can only happen when the
  queue is first built; the lookup then completes its slot
  -1 with `DNS worker spawn failed: {e}`, and the connect
  job writes the same text into `pending_dns`. Cancellation
  of a DNS slot does not stop the job: the job still writes
  the entry ip or error, and the complete settles to -4.
  A `dns_lookup_get` or `dns_lookup_error` removes the row,
  so a job that finishes afterwards finds no entry and
  changes nothing.
- The interpreter dispatch in `machine/builtin.rs` calls the
  same `net_*` and `dns_*` impls directly. That is compiler
  process state, and handles never cross into a linked
  product, so it sets the same named limit as 10bb and 10be.

### Per-symbol substrate verdicts

- `rnx_net_connect_start`: deferred. A libc wrapper would
  create a nonblocking fd the Rust registry cannot see, so
  `poll_step` retries, `try_request` connect outcomes, TLS
  connect over the handle, and `cancel_task_on` queue
  matches would all miss it in a mixed link. The immediate
  error texts also live in Rust state a wrapper cannot
  write: the per-reactor last error (`connect \`{addr}\`
  failed: {e}`, `reactor register failed: {e}`) and, on the
  DNS path, the `pending_dns` message.
- `rnx_net_listener_bind`: deferred, same split-brain. The
  plain bind is mio `TcpListener::bind` plus register with
  READABLE interest. The reuseport wrapper that already
  landed is direct-class only: it returns the raw fd, not a
  reactor handle, and its own header names that divergence,
  so it is not a precedent for a drop-in lowering wrapper.
- `rnx_net_listener_accept_start`: deferred, hardest of the
  four. The listener fd itself lives inside the Rust
  `ListenerEntry`, so a wrapper cannot even call `accept` on
  it. The park path registers the slot in Rust parked state
  and enqueues an Accept request the Rust poll loop retries
  on listener-token events; a wrapper-owned parked slot
  would never complete. A fatal accept error returns -1
  (never parks), and a poisoned queue lock still consumes
  the slot id and leaves the parked row behind.
- `rnx_dns_lookup_start`: deferred as a wrapper, landed as
  decisions. There is no fd coupling, but there is Rust
  state coupling: the slot counter, the `dns` entry table
  the cancel scan and the get/error row removals read, and
  the single FIFO worker whose ordering and thread identity
  a per-lookup wrapper thread would change.

No substrate export set was landed in this slice. The
blocker is not one missing entry in the 10at verdict shape;
it is the set below (the 10bb io_pretty shape: propose the
exact surface, land it in a parent-decided runtime slice),
plus freestanding twins and `host_exports.txt` entries per
name:

- `__rnx_reactor_adopt_fd(fd: i64, kind: i64) -> i64`, kind
  1 stream (READABLE|WRITABLE, write watch on), 2 listener
  (READABLE), 3 accepted stream (READABLE, watch off). It
  allocates the handle and token in the current reactor,
  registers the fd, inserts the row and token map, and on
  register failure recycles the token, sets the last error
  `reactor register failed: {e}` Rust-side, and returns -1.
  The caller keeps no ownership after a successful adopt.
- `__rnx_reactor_note_error(msg: *const u8) -> Void`, setting
  the current reactor last error (the bind resolve and port
  arms, and the wrapper-side connect and bind failure texts).
- `__rnx_dns_resolve_ip(host: *const u8) -> *mut u8`, running
  `resolve_host` and returning `alloc_str` of the ip, or
  null with the reason left for `__rnx_reactor_note_error`
  to carry (read once by the caller, since the note is
  take-on-read state).
- `__rnx_dns_entry_start() -> i64`, allocating the slot and
  inserting the empty DNS entry; and
  `__rnx_dns_entry_complete(slot: i64, ip: *const u8,
  err: *const u8) -> i64`, writing the fields and completing
  0 or -1 (-1 when the row is gone). The wrapper job still
  needs the one global FIFO worker to stay truthful, so
  either the wrapper submits to a Rust-side queue export or
  the accepted limit (thread per lookup, no FIFO ordering)
  is named in that slice.

With the adopt entry alone, connect and bind wrappers over
libc nonblocking sockets become truthful (mixed-link poll
retries then see the fd through the Rust registry). Accept
additionally needs the parked-queue admission above, which
is the Rust `net_listener_accept_start` body itself, so an
accept wrapper adds nothing until the listener row and its
fd are wrapper-owned end to end.

### Landed pocket

`RtLoweringNet` (plus `RtLoweringNetRes` and the `RtLoweringDns`
shape record) appended to `lib.rnx` (+553 lines): `portOk` and
`portText` transcribe `port_u16`; `addrText` formats the
SocketAddr text (v6 bracketed); `isIpv4Text` is the strict
Rust v4 literal rule (four decimal parts, no leading zeros);
`resolvePlan` transcribes the `resolve_host` scan order
(literal first, scan error as `cannot resolve \`{host}\`: {e}`,
first IPv4 wins over an earlier IPv6, else the first address,
else `cannot resolve \`{host}\``). Over a `RtReactorSim` the
instance methods run the admission branches: `connectIp`
(port, connect, handle, token, register, in that order, with
the token recycle and fd close on register failure),
`connectNamedStart` and `connectNamedJob` (pending row at
start, the fail closure writing the message and waking, the
lock-poison arm, insert-before-register, the remove-row and
clear-token register arm, pending removal on success),
`listenerBind` (resolve, port, bind with the reuseport step
ladder where a step past socket opens and then closes the
fd, then handle, token, register), `acceptStart` (missing or
closed listener -1 with no slot, fatal accept and register
errors returning -1 without parking, the park path with the
negative slot id, and the enqueue-failure arm that consumes
the slot and keeps the parked row), and `dnsStart` plus
`dnsJob` (slot first, literal inline complete before insert,
the lock-fail arms that return the slot id with no row, the
spawn-failure completes, and the job landing fields beside a
cancelled slot). The fd ledger records each fake fd with its
kind, owning handle, closed flag, and close reason (1
register-fail drop, 2 lock-poison drop, 3 bind-step close,
4 table drop in the DNS job), so close-set parity is part of
the corpus, not an assertion about real fds.

Equivalence evidence:

- The oracle (`target/10bf-out/oracle/gen.py`, kept out of
  git) transcribes the reactor.rs branches over abstract
  counters (handle, slot, and token allocation with the
  LIFO free list, token map, pending and DNS rows, the fd
  ledger, last error, and wake events). It generated
  `tests/loweringnetdns_fixtures/loweringnetdns_decision_corpus.txt`
  (58 lines: port 7, v4 9, resolve 5, connect-ip 7,
  connect-start 2, connect-job 6, bind 7, accept 6,
  dns-start 3, dns-job 4) twice byte-identical (md5
  `a704d4de1913284b1ecc2c338af6658a` both runs). The gated
  dump (`RNX_10BF_DUMP_DIR`) diffs byte-identical against
  the fixture. Counts are asserted in-test, including the
  handle wrap at the 32-bit local mask (`ret=4294967296`
  after the max local) and the dns cancel race line.
- Directed tests (`tests/lowering_netdns_decisions.rnx`, 10
  tests): port and address text, the v4 literal rule, the
  resolve scan order, connect-ip allocation order (bad
  port and connect failure allocate nothing, register
  failure leaks the handle counter and recycles the token
  for LIFO reuse), the DNS connect job arms (resolve, port,
  lock poison, register, success, spawn failure, five wakes),
  bind paths including the reuseport socket-step no-fd arm,
  accept paths (parked negative slot, immediate accept with
  write watch off, fatal errors not parking, the
  enqueue-fail parked row still binding), the DNS start and
  job arms with the cancel race (ip lands, result -4), the
  early-get race, the late-bind signal, and the handle and
  slot wrap edges.
- Targeted subsets on the stable binary copy: `loweringNet`
  10 passed (8 directed plus the corpus driver pair),
  `loweringDns` 2 passed, `reactor` 38 passed (the 10v
  suite names unchanged). `rnx fmt --check` clean on every
  touched `.rnx` file. No full suite run, per the targeted
  verification policy for this slice. No wrapper was
  attempted, so no mixed-link probe was required; that gate
  belongs to the slice that lands the adopt surface.

Accepted limits, named: substrate outcomes are scripted
parameters (the 10v shape), so real `to_socket_addrs` scan
results, real connect and bind errno texts, and real poll
batches are pinned only through the scripted texts the
corpus carries. `isIpv4Text` covers the literal rule only;
IPv6 literal acceptance stays with the scripted `litHas`
input because Rust `IpAddr` compression is not modeled.
The DNS worker FIFO and the spawn-failure text are modeled
as outcomes; the thread itself stays Rust. The interpreter
dispatch keeps the Rust impls (compiler process only).

Deferred, named: execution wrappers for all four symbols and
the substrate adopt surface proposed above (adopt, note
error, resolve, DNS entry start and complete, each with its
freestanding twin); the rest of the `rnx_net_*` family
behind them (connect wait, recv and send waits and buffers,
take error, error text, close, listener port and close),
whose decisions already sit in the 10v pocket; the
`__rnx_reactor_bind_*` task-binding class (10 hosted binds
plus cancel); and the TLS class (`rnx_tls_*` and its binds,
rustls substrate permanently, per 10an). Cli verdict: no
symbol joins `LOWERING_COVERED` this slice, because no
wrapper landed. `rnx_net_listener_bind_reuseport` stays in
the direct `COVERED` set with its named raw-fd limit.

Stage B remaining lowering classes after 10bf:
`rnx_dns_lookup_start` (reactor, blocked on the DNS entry
surface) and the reactor classes behind the net trio. The
direct, stageb, fs one-shot, clock, sleep, env, print,
io_pretty, and fd-handle file families are covered: 45 of
the 46 lowering records.

Recommended next slice: the reactor adopt surface above in
`compiler/runtime` (one small reactor slice in the 10at and
10bc shape: adopt, note-error, resolve, and the DNS entry
pair, with freestanding twins and host-export entries),
then connect and bind wrappers over libc with the
mixed-link probe as the gate (wrapper-created listener and
client driven to completion through `poll_step` in the same
process, fd counts equal on both arms). After that, dns
with the worker-queue decision, then accept once the
listener row is wrapper-owned end to end.

## Slice 10bh: net-trio and dns wrappers over the adopt substrate

The 10bg substrate exports landed at HEAD d6254a55:
`__rnx_reactor_adopt_fd` dups the caller fd, checks
`SO_TYPE` is a stream socket and the inode is not already
adopted, sets `O_NONBLOCK` on the dup, registers it, and
closes the caller fd on success. On failure the caller fd
stays open and stays the caller's. `__rnx_dns_resolve_ip`
stores its failure reason in the reactor last-error slot
for one immediate take. `__rnx_dns_entry_start` and
`__rnx_dns_entry_complete` own the DNS row lifecycle: a
late complete on a removed row returns -1 and changes
nothing, and an error text wins over an ip text when both
are passed. No export submits work to the Rust DNS FIFO
worker (`dns_submit` is private), so there is no
substrate-true job submission entry for a wrapper.

### Per-symbol call sequences as implemented

All three wrappers append to `trampoline_lowering.rnx`
(+1,002 lines including imports and the header note) over
`from native "c"` declarations for socket, connect, bind,
listen, setsockopt, fcntl, and the five substrate entries
plus `rnx_net_error_text`. Address families are the Linux
values (AF_INET 2, AF_INET6 10), matching the 10ap direct
wrapper limit. IPv4 and IPv6 literals parse wrapper-side
(strict v4 with no leading zeros, full v6 with one `::`
compression and an optional embedded v4 tail), and error
texts format the canonical Rust `SocketAddr` spelling,
including the `::ffff:a.b.c.d` mapped form and longest
zero-run compression.

- `rnx_net_listener_bind` (plain bind, not reuseport):
  resolve (literal parse, else `__rnx_dns_resolve_ip`
  with the immediate error take and re-note on null),
  port check (`invalid port \`{port}\``), socket,
  `SO_REUSEADDR` (the std listener sets it, so plain bind
  differs from the reuseport record only by the missing
  `SO_REUSEPORT`), bind, listen backlog 128, then adopt
  kind 2. Failures note `bind \`{addr}\` failed: {strerror}
  (os error {errno})` and close the owned fd. The Rust
  body is synchronous, so this wrapper is synchronous in
  exactly the same places.
- `rnx_net_connect_start`: resolve as above, port check,
  nonblocking socket, connect. `EINPROGRESS` proceeds to
  adopt kind 1 exactly as a completed connect does; any
  other errno notes `connect \`{addr}\` failed: {strerror}
  (os error {errno})`, closes the fd, and returns -1.
  Adopt failure closes the wrapper fd (the substrate
  leaves the caller fd open on failure) and returns -1
  with the substrate register text already noted.
- `rnx_dns_lookup_start`: `__rnx_dns_entry_start` first,
  then a literal completes inline through
  `__rnx_dns_entry_complete` with the canonical ip text
  (the Rust literal arm also completes before returning),
  and a named host resolves through `__rnx_dns_resolve_ip`
  and completes with the ip, or with `DNS resolution
  failed for host \`{host}\`: {reason}` built from the
  immediately taken resolve error.

### Named-host decision: synchronous (a), coverage deferred

Named connect chose option (a): synchronous resolve in
the wrapper. The settled texts match the internal
`pending_dns` outcomes byte for byte, and the stdlib
caller reads the same final string either way (through
the handle on the pending arm, through the -1 last error
on the synchronous arm). What differs is timing: the
internal start returns a live handle and the failure
lands when the DNS job and the next poll step run, so a
task cancel can settle the wait at -4 during that window
and `rnx_net_take_error` in the instant after
`rnx_net_connect_wait` returns can still answer -1 before
settling to 0 on a later call (observed in the probe on
the Rust arm, deterministic across runs). The wrapper
has no pending window, so neither outcome exists there.
The pending-pair exports (`pending_start`/`pending_fail`)
were not landed; they stay a parent decision for a later
slice, and neither `rnx_net_connect_start` nor
`rnx_dns_lookup_start` joins `LOWERING_COVERED` on this
evidence. DNS named hosts take the same synchronous
shape for the same reason: a per-lookup wrapper thread
would break the FIFO worker completion order, which is
observable, while the synchronous form keeps completion
in submission order and changes only the pending window.
`rnx_net_listener_accept_start` has no wrapper: the
probe drives the existing Rust export over the adopted
listener to completion, so a wrapper would add nothing.

### Equivalence evidence

The hand-linked differential probe (`target/10bh-out/probe/`,
kept out of git) links one C harness against the Rust
archive and against the wrapper object ahead of a
weakened Rust archive (the cli weakening shape), loopback
only. Arms, identical modulo the ephemeral listener port
in two texts: invalid port texts for literal connect,
named-shaped connect port, and bind; empty-host bind
resolve text; bind-in-use text; the full listener and
client pair through Rust `net_connect_wait`, accept,
send, and recv in both directions, with double-close
answers; the bind-connect-then-cancel shape followed by
a fresh wait at 0; connect-refused through a bounded
`rnx_net_take_error` poll (111, then `connect failed:
Connection refused (os error 111)`); named connect to
`localhost` (the `/etc/hosts` entry, no external DNS);
named bind; the IPv6 `::1` pair through a non-canonical
`0:0:0:0:0:0:0:1` client literal; dns literal, canonical
v6, and mapped-v4 results; dns empty-host error text;
dns `localhost` result; the 10bg cancel shape (bind,
cancel, late complete settles -4 with the ip landing)
and a late complete on a removed row. The one remaining
diff is the named-connect take-error instant described
above: Rust answers -1 immediately after the wait and 0
after the accept, the wrapper answers 0 at both points.
Fd counts match: 4 at start and 8 at the end on both arms
(the four extra are the reactor epoll and wake fds the
substrate opens lazily, present in both arms), and 8
after the pair closes on both arms. A `connect_wait` on
the refused handle parks without completing on both arms
in this harness, so the refused arm polls `take_error`
with a bound instead; that is substrate behavior in the
C harness, identical on both arms, recorded here rather
than worked around silently.

Decision corpora are unchanged: the gated dump
(`RNX_10BF_DUMP_DIR`) diffs byte-identical against the
10bf fixture (md5 `a704d4de1913284b1ecc2c338af6658a`,
the same sum 10bf recorded twice). Targeted subsets on
the stable binary copy: `loweringNet` 10 passed,
`loweringDns` 2 passed, `loweringFs` 18 passed,
`loweringPrint` 10 passed, `loweringClock` 8 passed.
Cli subset `test(trampoline)` on the rebuilt cli: 18
passed, including the filter, weaken, and
trampoline-archive tests with the new covered entry. A
stdlib net product (bind, connect, accept, write, read)
builds and runs on the new cli through the plain build
path. The same product with `--trampoline-archive`
fails at archive build time with the top-level await
diagnostic on both the new cli and the pre-change stable
binary, so that is a pre-existing entry-shape limit, not
a 10bh regression. `rnx fmt --check` is clean on the
touched `.rnx` file. The wrapper object exports the
prior covered set plus `rnx_net_connect_start`,
`rnx_net_listener_bind`, and `rnx_dns_lookup_start`, and
references the adopt, note-error, resolve, and DNS entry
substrate.

Cli verdicts: `rnx_net_listener_bind` joins
`LOWERING_COVERED` (covered count 57 to 58). The probe
proves it drop-in on every arm that bind owns: adopted
listener driven by the Rust poll loop to accepted
streams, error texts byte-identical, fd counts equal.
`rnx_net_connect_start` and `rnx_dns_lookup_start` stay
out: their wrappers land in the source for the mixed-link
probe, but only the literal paths are timing-faithful,
and the filter drops both exports from product archives
until the pending shapes land.

Accepted limits, named: address families are the Linux
values; named connect and dns lose the pending window
and its cancel and take-error timing outcomes described
above; a refused connect surfaces through the substrate
take-error path on both arms, so the wrapper claim there
rests on the immediate errno text and the bounded poll,
not on a completed wait.

Stage B remaining after 10bh: `rnx_net_connect_start`
(named pending pair), `rnx_dns_lookup_start` (FIFO worker
submission entry or an accepted pending shape), and the
reactor request-table, task-bind, and TLS classes behind
them. The plain bind record is covered; accept needs no
wrapper until the listener row changes hands.

Recommended next slice: the pending pair in
`compiler/runtime` (`__rnx_reactor_pending_start` /
`__rnx_reactor_pending_fail` in the 10bg shape, with
freestanding twins and host-export entries), then named
connect through option (b) behind the same probe, with
the take-error instant and the cancel window as explicit
arms. After that, the DNS worker submission entry so
`rnx_dns_lookup_start` can complete on the Rust FIFO
worker instead of synchronously.

## Slice 10bj: named connect pending settles and dns FIFO submission

The substrate slice landed at HEAD 21982049:
`__rnx_reactor_pending_start` mints the handle and the
`None` pending row, `__rnx_reactor_pending_fail` writes
the message once and wakes, `__rnx_reactor_pending_succeed`
adopts a caller fd into the preminted handle (prepare
arms leave the pending row `None` with the caller fd
open; the register arm settles the register text), and
`__rnx_dns_submit` enqueues a DNS entry on the existing
FIFO worker. Reader semantics verified in reactor.rs
before coding: `net_take_error` needs a table row (-1
both pending and after fail), `net_error_text(handle)`
takes the pending message once leaving `Some("")`, and
`net_close` removes the pending row and returns -1.

### Job model decision: no job thread from lib objects

The internal connect job runs on the single DNS FIFO
worker, so a wrapper thread would not preserve
cross-ordering against dns_lookup completions; there is
also no generic worker submission entry, and resolving
through a dns entry still needs a continuation thread.
Thread.spawn was surveyed as the job mechanism and
does not work from this object: spawn closures resolve
through the runtime closure registry, which only
executable builds populate (`__rnx_closure_init` is
emitted by the executable codegen path; lib objects
emit thunk symbols with no registration calls), fn
names are not values in rnx, and trampoline products
export no dynamic symbols for a dlsym lookup. A
hand-linked experiment confirmed both halves: a
capturing closure spawn from a `--lib` object panics
"unknown closure" in the worker, and the same program
as a normal product runs correctly because the product
init registers its closures. The wrapper therefore
runs the named-connect job inline between
`pending_start` and the return: texts, handle
consumption, and the register arm match the internal
job, and the pending window collapses. Spawn failure
has no arm to define because no spawn happens; the
inline path is the only path. Named dns takes the
substrate FIFO worker, so its ordering is exact.

### Per-symbol shapes as implemented

- `rnx_dns_lookup_start`: literal arm unchanged
  (entry start, canonical complete inline). Named arm
  is now `__rnx_dns_entry_start` plus
  `__rnx_dns_submit(slot, host)`; a -1 submit return
  already carries the spawn-failure error in the
  entry, and the slot id returns either way, matching
  the Rust body. The synchronous resolve and its
  hand-built error text are deleted.
- `rnx_net_connect_start`: literal arm unchanged
  (10bh: port check, nonblocking connect, adopt).
  Named arm mints the pending handle, copies the host
  substrate string, and runs the job inline: resolve
  through `__rnx_dns_resolve_ip` (null takes the
  reason with `rnx_net_error_text(-1)` as the next net
  call on the same thread, straight-line, then
  `pending_fail` with that text: the substrate note
  already holds the full `cannot resolve ...` reason,
  so no second wrap), port check through the shared
  invalid-port text builder, nonblocking connect
  (0 or EINPROGRESS proceeds), then
  `pending_succeed`: success transfers ownership, the
  register arm has already settled the pending text
  and the wrapper closes its fd, and the prepare arm
  is told apart by the substrate last-error text it
  notes (`reactor adopt failed: ...`), which the job
  takes and passes to `pending_fail` after closing
  its fd. Any other connect errno closes the fd and
  fails with the shared `connect failed: ...` text.
  The 10bh text builders now return substrate strings
  (`lowerNetMakeInvalidPortText`,
  `lowerNetMakeVerbErrText`) with the note helpers as
  thin delegates, so bind and literal texts are
  byte-identical to 10bh.

### Equivalence evidence

The differential probe is one rnx product (raw native
imports, loopback only) built stock and with
`--trampoline-archive`, in `target/10bj-out/probe/`
(scratch). Arms run cancel-first in a fresh process:
dns FIFO blockers (200 invalid submits) fill the Rust
worker so the internal job cannot settle before the
cancel, and no `*_wait` has spawned the reactor thread
yet when bind+cancel run. With the wrapper entries
temporarily covered, every settled arm is
byte-identical to stock (modulo ephemeral ports and
the fd lines below): cancel bind/cancel returns 0/0,
landed take and fresh wait 0 after release, fail text
taken once then empty with wait -1 and take -1, named
bad-port text through the pending row, refused named
connect text `connect failed: Connection refused (os
error 111)` with take polling to 111, dns literal,
empty, FIFO (invalid first, localhost second), and
dns cancel (-4 wait, ip lands) texts, literal pair
roundtrip, and bad-port/bind texts. The only
functional diffs are the two predicted transients:
`pre_take` reads 0 on the wrapper (job already settled
inline) against -1 on stock (job still pending), in
the cancel arm and the succeed take arm. Fd counts
differ by one reactor (+4 fds: three eventpoll-labeled
dups and one eventfd, stable across repeated runs).
Root cause is substrate-side: `dns_submit_entry`
completes through `dns_entry_complete`, whose
`reactor_for_ref` calls `current_reactor()` on the DNS
worker thread and lazily creates a second reactor
there; the internal job captures `inner` and creates
none. The HEAD (10bh) trampoline build matches stock
fd counts, so the delta is new with FIFO submission.

Decision corpora are unchanged: the gated dump diffs
byte-identical against the 10bf fixture (md5
`a704d4de1913284b1ecc2c338af6658a`). Targeted subsets
on the stable binary copy: `loweringNet` 10 passed,
`loweringDns` 2 passed, `loweringFs` 18 passed,
`loweringPrint` 10 passed. The wrapper object exports
the same covered set and references the pending trio
and dns_submit; the temporary-cover probe binary is
the nm evidence shape (defined T for
`rnx_net_connect_start`, `rnx_dns_lookup_start`).

### Cli verdicts

Neither symbol joins `LOWERING_COVERED` this slice.
Connect keeps the (a) timing diffs with one step
closer shape than 10bh (pending handle minted, texts
settled through the pending row, handle consumed on
named failure): the cancel window and the take-error
transient differ by construction until a job thread
exists in lib objects. Dns is blocked only by the
+4 fd substrate artifact above; every dns arm
including FIFO order and cancel is byte-identical.
Filter-survival unit asserts for the pending trio and
dns_submit imports land with the integration
mixed-link regression test (named localhost
connect+send/recv and dns in a trampoline product,
stock-identical stdout). Observable (a)-vs-internal
diff table for connect: immediate -1 return on named
failure (10bh) vs handle plus pending text (now,
matching internal); cancel during resolve settles -4
internal, completes before bind wrapper; take_error
transient -1 internal, settled 0/-1 wrapper.

Accepted limits, named: named connect has no pending
window (inline job, see above); the resolve-fail take
and the prepare-arm take read per-reactor last-error
state, so concurrent failing jobs on different threads
could cross-take reasons (the internal single worker
cannot); OOM arms leave the pending row unsettled
exactly where the 10bh paths returned -1 silently;
dns FIFO submission carries the +4 fd reactor
artifact until the substrate captures its reactor at
submit time.

Stage B remaining after 10bj: `rnx_net_connect_start`
(named pending window; blocked on lib-object closure
registration or a substrate generic-job submission
entry), `rnx_dns_lookup_start` (one substrate reactor
capture away from covered), and the reactor
request-table, task-bind, and TLS classes behind them.

Recommended next slice: substrate, in `compiler/runtime`
(first the one-line reactor capture in
`dns_submit_entry` so the worker completion creates no
second reactor; then lib-object closure registration
or a generic FIFO job entry that runs a registered
wrapper job, which unblocks the connect pending
window), then re-run this probe with both symbols
covered and the fd and pre_take arms as the gate.

## Slice 10bl: named connect perform and cli covered

The substrate slice landed at HEAD 13dbf450:
`__rnx_reactor_perform_pending_connect(handle, host,
port)` enqueues the whole resolve+connect job on the
DNS FIFO worker (the same worker and ordering as the
internal job and dns_lookup), captures the submitter
reactor so no second reactor is minted on the worker,
and settles a worker spawn failure into the pending
row with the internal `DNS worker spawn failed: ...`
text before returning -1. Settle-once guards in
`pending_fail_on` and `pending_succeed_on` make a
second perform on a settled or missing row lose
safely. The wrapper calls perform exactly once per
minted pending handle.

Host copy proof, from the substrate source rather than
assumption: the C entry converts the host pointer with
`native_str(host)` synchronously and moves the owned
String into the job closure before returning
(`perform_pending_connect` in reactor.rs). The wrapper
may therefore pass its substrate-string copy and free
it as soon as perform returns. The probe below carries
a mutation arm for this (the caller buffer is
overwritten with x bytes after connect_start returns,
behind 400 FIFO blockers, and the connect still lands
on localhost), so the proof does not rest on reading
alone.

### Consumer spec as implemented

The named arm of `rnx_net_connect_start` is now:
mint with `__rnx_reactor_pending_start()` (a negative
return answers -1 and mints no row), copy the host to
a substrate string (the existing normalized copy from
10bj, taken before the mint so a copy failure returns
-1 with no row leaked), call
`__rnx_reactor_perform_pending_connect(h, hostCopy,
port)` exactly once, free the copy, and return the
handle unconditionally. A -1 perform return on a
valid minted handle is the spawn-fail case the
substrate has already settled, exactly as the
internal body returns the handle there. The inline
job helpers (`lowerNetConnectJob`,
`lowerNetFailPending`, `lowerNetFreeJobArgs`,
`lowerNetMakeCannotResolveText`, about 170 lines) and
the now-unused `__rnx_reactor_pending_fail` and
`__rnx_reactor_pending_succeed` imports are deleted.
The literal arm is byte-identical to 10bh (port check,
nonblocking connect, adopt) and never creates a
pending row. The dns wrapper sequence is unchanged
(entry start plus `__rnx_dns_submit`); with the 10bk
reactor capture its only blocking artifact is gone.

The 10bj cross-take limit narrows. The named path no
longer resolve-takes on any thread: resolution and
its error text now live inside the substrate job,
which carries the message directly into
`pending_fail_on`. The immediate-take resolve helper
(`lowerNetResolve16`) remains on the listener-bind
path only, with the same straight-line take-next-call
shape as 10bj, so the concurrent-bind cross-take
exposure is unchanged there and gone for connect.

### Probe and per-arm verdicts

The 10bj differential probe (one rnx product, raw
native imports, loopback only, stock and
`--trampoline-archive` builds from the rebuilt binary)
gained two arms, in `target/10bl-out/probe/`
(scratch). Verdicts, stock against trampoline:

- (a) transient refused: 400 invalid-host dns submits
  occupy the FIFO worker first, then a named connect
  to a freshly closed localhost port. Immediate
  `rnx_net_take_error` reads -1 and the error text
  reads empty while the job is queued, then the
  settle polls to 111 with text `connect failed:
  Connection refused (os error 111)`. Green, and the
  pre_take instant now matches stock on every named
  arm (cancel, resolve-fail, good, and this one all
  read -1 in both builds; 10bj read 0 on the wrapper).
- (b) cancel window: bind_connect plus cancel before
  the queued job runs answers 0/0 in both builds, the
  pending row survives, and after release the late
  succeed lands (`pollTake` 0, fresh connect_wait 0,
  post-take 0). The task slot itself settles -4
  substrate-side (pinned by the 10bk in-module test);
  the probe observes the wrapper-visible half. Green.
- (c) error texts: named bad port settles `invalid
  port \`65536\`` through the pending row, resolve
  failure settles `cannot resolve
  \`nonexistent.invalid\`: ...` once (second read
  empty, wait -1, take -1). Green.
- (d) literal pair: literal bad-port texts, the
  roundtrip pair (wait 0, take 0, bytes 65/66), and
  bind-in-use text are byte-identical. Green.
- (e) fd counts: `fds_start=4`, `fds_after_pair=14`,
  `fds_final=14`, delta 10 in both builds, and the
  sorted fd-target multisets are identical (14
  targets: stdio, the gate pipe, eventpoll and
  eventfd rows, the stdout and stderr files). The
  10bj +4 artifact is gone on both the connect and
  dns arms. One wrinkle: the last two fd rows swap
  numbers between builds (the `/proc/self/fd`
  directory opened by listFds itself trades numbers
  with a reactor eventpoll), so fd-number assignment
  at the tail differs while count and targets match.
  Green on count and targets, noted as ordering
  noise. A scratch-only fix was needed to rerun the
  10bj probe at all: its listFds helper writes
  through a null pointer (`putByteAt(0, 0)`), which
  the older probe binary survived and the rebuilt
  binary faults on, in stock and trampoline builds
  alike (confirmed with an unmodified copy of the
  10bj probe). The write is removed in the scratch
  copy only.
- (f) settled bytes: normalized outputs (ephemeral
  ports, pipe and socket inode numbers, pid, output
  file names, and the fd tail order above) are
  identical between builds, all 47 lines. Green.
- Host-copy mutation arm: connect_start to a
  listening localhost port behind 400 blockers, caller
  buffer overwritten with x bytes immediately after
  the return. Pre-take reads -1, then landed 0, wait
  0, accept present in both builds. Green.

The wrapper object in the trampoline binary defines
`rnx_net_connect_start` and `rnx_dns_lookup_start`
once each (T, count 1), and the perform, pending
start, and dns submit entries resolve from the
substrate archive. Decision corpora are unchanged:
the gated fixture still hashes to
`a704d4de1913284b1ecc2c338af6658a` (lib.rnx pockets
untouched).
Targeted subsets on the stable binary copy:
`loweringNet` 10 passed, `loweringDns` 2 passed,
`loweringFs` 18 passed, `loweringPrint` 10 passed.
The rnx wrapper file is fmt clean.

### Cli verdicts

Both symbols join `LOWERING_COVERED` (58 to 60):
`rnx_net_connect_start` and `rnx_dns_lookup_start`.
Filter-survival asserts are updated: pending_start,
perform_pending_connect, and dns_submit imports must
survive filtering, and the deleted pending_fail and
pending_succeed imports must stay out. The mixed-link
regression test (`trampoline_archive_named_net_
matches_stock_and_defines_once`) now runs the named
localhost connect+send/recv and the dns lookup on the
wrapper entries, prints stock-identical stdout, and
asserts both symbols defined once. The weaken test
covers both new symbols through the covered loop.
The trampoline tier passes 19/19 (10 unit, 9
integration including the named-net mixed link). No
fd-count assert is added to the harness: the probe
fd arms above carry that evidence with the full
target listing, which a printed delta in the harness
source would only duplicate at weaker strength.

Observable (a)-vs-internal diff table, closed by
this slice:

| Instant | Internal (stock) | Wrapper 10bj | Wrapper 10bl |
| --- | --- | --- | --- |
| Immediate take_error, named connect in flight | -1 | settled value | -1 |
| Cancel during resolve | task -4, row pending, late settle lands | already settled before bind | task -4, row pending, late settle lands |
| Named failure return | handle plus pending text | handle plus pending text | handle plus pending text (unchanged from 10bj) |
| fd count after dns/connect arms | baseline | +4 | baseline |
| Spawn failure | handle, text settled in row | no spawn arm existed | handle, text settled in row by substrate |

Accepted limits, named: the prepare-arm cross-take
from 10bk remains substrate-side (a failed adopt
reads the reactor last-error; on a shared reactor a
concurrent failed adopt could take a sibling reason,
where the internal job reads the same state, so this
is parity, not a new exposure); the perform-once
contract is wrapper discipline backed by settle-once
guards (a second perform returns -1 and settles
nothing); OOM arms in the wrapper copy step return
-1 with no row minted, where the internal body owns
the host string already.

Stage B remaining after 10bl: the pending pair and
both net/dns entry wrappers are done. Left are the
reactor request-table, task-bind, and TLS-affine
classes (accept wrapper needs none today because
accept stays a Rust export over adopted listeners),
and then the remaining runtime families behind them.
TLS stays permanently substrate.

Recommended next slice: the reactor bind class
(`__rnx_reactor_bind_*` task binding and the
request-table bookkeeping behind parked waits),
which is the next consumer of the same pending and
slot machinery this slice proved out, with the
pending-row cancel window as its regression gate.

## Slice 10bm: reactor bind decision pocket; wrappers deferred on the missing enqueue substrate

Survey of `compiler/runtime/src/reactor.rs` (bind entries,
`submit_op_bound`, `cancel_task_on`, the `OpSlot` impl, the
wait entries, and the table readers), `tls.rs` (the three
TLS binds and `try_tls`), the constructor shapes in
`compiler/stdlib/src/net/lib.rnx`, the JIT symbol
registration in `compiler/cranelift/src/jit/compile.rs`,
and the 10v `RtReactorSim` surface, at HEAD 08e64815.

### State ownership and every reader

All bind state lives in the Rust reactor `Inner`: the
connection state (socket table, token map, listeners,
parked slots and the parked-by-handle index, deadline ops
and heap, tombstoned tasks, DNS entries, pending DNS
rows), the request queue (`by_handle` rows plus parked
accepts), the last-error slot, and the atomics
(`reactor_idle`, `tombstoned_any`). Each queued request
owns an `OpSlot` (`state` mutex, `task` atomic, done and
cancelled flags, condvar waiters). Handles and slots pack
`(id << 32) | (local & 0xFFFFFFFF)`; reactor ids start at
1, handles at local 1, slots at local 2, and the local
counter wraps through the mask with no exhaustion arm, in
both Rust and the sim.

Readers of that state, each reached by tracing the text:

- `poll_step` is the only mio readiness reader. It maps
  each event token through the token map to a handle and
  calls `retry_handle`, which runs `process_pending` over
  the queued requests, then expires due deadlines.
  `try_request` snapshots the slot first: a done slot
  returns its result, a cancelled slot removes its
  tombstone, and a live task found in the tombstone set
  cancels the slot and returns -4 without executing.
- `cancel_task_on` is the only tombstone writer. It sets
  the any-flag, inserts the task, scans parked slots,
  DNS entries, and deadline ops (pruning done deadline
  entries in the same pass), cancels every match, then
  scans the queued rows, cancels those matches, and
  wakes the reactor unconditionally. `OpSlot.cancel`
  settles a live slot to -4 with no signal, and
  `OpSlot.complete` on a cancelled slot also settles to
  -4 with no signal, so a cancelled task is never
  signaled from either arm. `bind_task` late-signals
  only when the previous task was non-positive, the slot
  is done, and it was not cancelled; rebinding over a
  live task id never signals.
- `submit_op_bound` registers the deadline first (the
  deadline row survives an enqueue failure), binds the
  task, then enqueues. An enqueue lock failure returns
  -1 with the slot bound and unqueued. The wake rule is
  deadline-before-poll-at or not-direct-tried or reactor
  thread present, then idle-only. Direct-tried is the
  Rust match: Read only with a recv buffer, Write,
  Accept, and Connect always.
- The close paths complete queued (and, for listeners,
  parked) slots at -1 after flushing and deregistering,
  then clear the token. TLS sessions sit in the same
  tables by handle, and `insert_tls_session` rewrites a
  handle's tokens, so any wrapper-owned handle would be
  invisible to TLS keying as well as to the poll loop.
- The compiler reaches the bind entries three ways, and
  only one is linkable: linked products take the archive
  symbol by name, the Cranelift JIT registers the Rust
  function pointers directly (`compile.rs` symbol table),
  and the interpreter dispatch in `machine/builtin.rs`
  calls the Rust impls. A trampoline wrapper would serve
  linked products only. That limit is the same named one
  from 10bb and 10be, and it is not the blocker here; the
  blocker is below.

### Per-symbol verdicts

Decision column: landed means `RtReactorBind` transcribes
the branches over the sim (scripted substrate outcomes in
the 10v shape). Wrapper column: every execution wrapper
is deferred for the one structural reason at the end of
this subsection, plus the per-symbol execution coupling
named in its row.

| Symbol | Rust body | State touched | Decision | Wrapper |
| --- | --- | --- | --- | --- |
| `__rnx_reactor_bind_connect` | `submit_op_bound`, Connect, no deadline | slot task, queue row, wake flag | landed | deferred: body is the substrate enqueue itself |
| `__rnx_reactor_bind_recv` | `submit_op_bound`, Read, `max`, no recv buffer | slot task, queue row, wake (not direct-tried) | landed | deferred: same |
| `__rnx_reactor_bind_send` | `submit_op_bound`, Write, one byte `as u8` | slot task, queue row, payload truncation | landed | deferred: same |
| `__rnx_reactor_bind_recv_buf` | `submit_op_bound`, Read with recv buffer, off, len, timeout deadline | deadline row, slot task, queue row | landed | deferred: same; multi-line signature at reactor.rs:2308 pinned in the 10ao record |
| `__rnx_reactor_bind_send_buf` | bounds check over substrate byte-buffer state, then `direct_send_buf_code`, then `submit_op_bound` on WouldBlock | last error, entry error, direct stream write, slot task, queue row | landed | deferred: the direct arm writes the stream inline before any submit; needs a direct substrate entry |
| `__rnx_reactor_bind_accept` | listener check, fresh slot bound, `try_accept` inline, else enqueue Accept | listener row, new stream handle and token in the target reactor, slot settle or queue row | landed | deferred: `try_accept` executes accept plus register inline; a wrapper adds nothing until the listener row moves (10bh precedent) |
| `__rnx_reactor_bind_dns` | DNS entry slot lookup, `bind_task` | DNS row slot task, late signal on done slot | landed | deferred: closest to pure bookkeeping, but the DNS table and its slot fetch have no export |
| `__rnx_reactor_bind_handshake` | `tls_live` gate, fresh slot bound, `try_tls` inline, else enqueue | TLS session, slot settle or queue row | landed (decision arms) | deferred permanently: `try_tls` is rustls execution |
| `__rnx_reactor_bind_tls_recv` | `tls_live` gate, then `submit_op_bound` TlsRead | TLS session gate, slot task, queue row | landed (decision arms) | deferred permanently: session execution is rustls; the gate and submit shape are the only portable part |
| `__rnx_reactor_bind_tls_send` | `tls_live` gate, then `submit_op_bound` TlsWrite, one byte | same | landed (decision arms) | deferred permanently: same |
| `__rnx_reactor_cancel_task` | `task <= 0` rejected; per-reactor `cancel_task_on` scan; returns 0 | tombstone set and any-flag, parked, DNS, deadline, and queued slot cancels, wake | landed | stays substrate: the scan is the atomic unit, like `poll_step`; no decomposition proposed |
| `bind_slot_task` (internal, no C export) | parked slot lookup by `abs(slot_id)`, `bind_task` | parked slot task, late signal | landed | no symbol to cover; decision only |

Reactor-request records (`rnx_net_connect_wait`,
`rnx_net_recv_or_wait`, `rnx_net_send_or_wait`,
`rnx_net_send_buf`, `rnx_net_listener_accept_wait`,
`rnx_dns_lookup_wait`): all six are the `submit_op` park
shape (ensure reactor thread, optional deadline, enqueue,
wake, then park on the slot condvar) or a parked/DNS wait
over an existing slot. Decisions landed: enqueue and wake
effects, the modeled park instant returning the current
slot result, scripted settles through the sim drain and
retry paths, and the enqueue-failure -1 that leaves the
slot unqueued. Wrappers deferred: a wrapper-owned slot
has no Rust condvar to park on and no poll path to settle
it, so the park itself needs a substrate entry. Note the
accept wait takes the positive parked slot id (the
stdlib caller negates the parked encoding before calling;
`parked_wait` rejects ids at or below 1), and the facade
mirrors that.

Reactor-table records (`rnx_net_recv_get`,
`rnx_net_recv_array`, `rnx_net_close`,
`rnx_net_error_text`, `rnx_net_take_error`,
`rnx_net_listener_port`, `rnx_net_listener_close`,
`rnx_dns_lookup_get`, `rnx_dns_lookup_error`): decisions
landed over the sim rows, including the two arms a
wrapper slice must not fumble: `net_recv_take` copies the
read-buffer prefix without draining it, and the DNS get
and error reads remove the row (a missing row reads empty
for get and `DNS resolution failed` for error).
`listener_port` has no sim row field, so its
`local_addr` outcome is a scripted parameter. Wrappers
deferred: each body is a direct read or removal on the
Rust tables (the `take_error` stream call, `local_addr`,
token clearing and slot completes on close), so a wrapper
today would only rename the Rust body behind per-symbol
accessor exports. `rnx_net_error_text` is already
consumed as substrate by the landed net wrappers and is
unchanged.

The structural blocker for every execution wrapper above
is one missing substrate surface, and it is not a
small-pattern (10at, 10az, 10bg) addition: the bind
entries are themselves the substrate, so a wrapper named
`__rnx_reactor_bind_*` over a weakened archive would call
itself. The wrapper-doable decomposition (10bg shape)
needs the queue, slot, deadline, and direct-write
primitives exposed first, with the payload copy and the
deadline `Instant` built substrate-side. Proposed
surface, named for a parent-decided runtime slice, each
with a freestanding twin and a `host_exports.txt` entry:

- `__rnx_reactor_enqueue_bound(op: i64, handle: i64,
  max: i64, payload: *const u8, payload_len: i64,
  recv_buf: i64, buf_off: i64, buf_len: i64,
  timeout_ms: i64, task: i64) -> i64`: builds the fresh
  slot and the timeout deadline substrate-side, copies
  the payload, and runs `submit_op_bound` verbatim
  (op codes are the Rust `Op` declaration order). Covers
  connect, recv, send, recv_buf, tls_recv, tls_send.
- `__rnx_reactor_submit_park(op: i64, handle: i64,
  max: i64, payload: *const u8, payload_len: i64) -> i64`:
  runs `submit_op` verbatim and returns the park result.
  Covers connect_wait, recv_or_wait, send_or_wait,
  send_buf (all four have no deadline and no recv buffer
  in the Rust bodies).
- `__rnx_reactor_direct_send_buf(handle: i64, buf: i64,
  off: i64, len: i64) -> i64`: runs
  `direct_send_buf_code` verbatim, including the entry
  error write on failure. The bounds check stays
  wrapper-side over the substrate byte-buffer accessors
  (`rnx_bytes_len` and friends are already exported).
- `__rnx_reactor_bind_existing(kind: i64, id: i64,
  task: i64) -> i64`: kind 0 binds the DNS entry slot,
  kind 1 binds the parked slot by absolute id. Covers
  bind_dns and the internal `bind_slot_task` shape.

Accept and handshake stay deferred even with that
surface: both execute their first attempt inline
(`try_accept`, `try_tls`) against table rows a wrapper
cannot construct, so their wrappers add nothing until
the listener row and the TLS session move, and the TLS
binds stay substrate permanently under the 10ao
boundary, confirmed here.

### Landed pocket

`RtReactorBind` appended to `lib.rnx` (+497 lines) over
an `RtReactorSim`: `submitBound` and `submitPark` are the
two Rust entry shapes with the enqueue outcome scripted;
the ten bind methods construct requests exactly as the
Rust bodies do (byte truncation on send payloads, the
send_buf bounds check before the direct arm, the
direct-signal arm returning 0 with the count signaled,
the task-zero arm returning the direct code, accept
binding before `try_accept` and returning -1 on enqueue
failure with no wake, DNS and parked-slot binds through
the sim lookups, the TLS live gate before any slot
allocates); `cancelTask` delegates to the sim scan;
the six request methods use the park shape; the nine
table methods delegate to the sim rows. The 10v sim is
extended by composition only; no sim method semantics
changed.

### Equivalence evidence

- The oracle (`target/10bm-out/oracle/gen.py`, kept out
  of git) transcribes the same branches over a mini
  model and generated
  `tests/loweringreactorbind_fixtures/loweringreactorbind_decision_corpus.txt`
  (76 lines: bindconn 2, bindrecv 2, bindsend 1,
  bindrecvbuf 3, bindsendbuf 7, bindaccept 4, binddns 4,
  bindslot 2, cancel 5, bindtls 7, reqwait 8, tblget 5,
  tblarray 5, tblerr 5, tblport 4, tblclose 2,
  tbllisclose 2, tbldns 4, wrap 4) twice byte-identical
  (md5 `0c6939bb225531064074e1f4ec84d731` both runs).
  The rnx recomputation matches the fixture byte for
  byte, counts are asserted in-test per prefix, and the
  gated dump (`RNX_10BM_DUMP_DIR`) diffed identical
  against the fixture. The gated 10bf dump is unchanged
  (md5 `a704d4de1913284b1ecc2c338af6658a`, identical to
  the committed fixture), so the pocket append changed
  no prior corpus.
- Directed tests (`tests/reactor_bind_decisions.rnx`, 10
  tests): connect/recv/send settle through a modeled
  drain (byte truncation, enqueue-fail slot left bound),
  send_buf arms (bounds text, task-zero direct, direct
  signal, missing-handle signal, WouldBlock submit then
  settle), recv_buf deadline registration surviving an
  enqueue failure and expiring to -3, accept
  bind-then-retry settle with the stream handle signal,
  DNS and parked-slot binds inside the cancel live set
  (cancelled DNS settles -4 with the ip landing, parked
  wait settles -4), the cancel window (survivor settles
  and signals, cancelled task never signals, late bind
  signals a done slot, rebind over a live task does not),
  TLS gate arms (dead allocates no slot), park shape
  (reactor-thread flag, modeled pending instant, accept
  wait round trip), table records (recv-array no drain,
  take-once error texts, close completing queued slots,
  DNS row removal), and the handle and slot wrap edges
  (`ret=-4294967296` after the local max, the counter
  itself never wrapping).
- Targeted subsets on the stable binary copy (rebuilt
  cli copied to `target/10bm-out/rnx-stable` before any
  probe, per the 10bj embedding lesson): `reactorBind`
  filter 18 passed (10 directed, 2 corpus, 6 pre-existing
  foreign-declaration), `loweringNet` 10 passed,
  `loweringDns` 2 passed. `rnx fmt --check` clean on
  every touched `.rnx` file. No full suite run, per the
  targeted verification policy for this slice.
- Substrate-side evidence for the deferral gate: the
  four named Rust reactor tests that drive the real bind
  entries through poll and cancel pass
  (`recv_buf_lands_in_caller_buffer`,
  `cancelled_op_does_not_execute_or_signal`,
  `pending_cancel_during_window_settles_minus4_and_late_fail_lands`,
  `dns_submit_cancel_before_submit_settles_minus4_and_late_row_is_rejected`).
  `nm` on the built `libruntime_native.a` shows all ten
  `__rnx_reactor_bind_*` symbols plus
  `__rnx_reactor_cancel_task` as T (substrate), and
  `trampoline_lowering.rnx` is untouched with its 60
  export functions, so the wrapper object T set is the
  prior 60 with substrate-only undefined references.
  No mixed-link probe was run because no wrapper landed;
  that gate (bind to drive to settle byte-identical,
  cancel windows, slot reuse after settle, fd counts
  equal) belongs to the slice that lands the enqueue
  surface above, with the named Rust tests here as its
  substrate baseline.

Accepted limits, named: enqueue lock failure, `tls_live`,
the `try_tls` outcome, the `try_accept` row fields, and
the listener `local_addr` outcome are scripted
parameters (the 10v shape); the five-second park timeout
is modeled as the slot state at the decision instant,
never as elapsed time; an unknown send_buf buffer id
reads as the bounds text in the model, where the Rust
body dereferences the caller's pointer (a bogus non-null
pointer is caller-side UB the wrapper slice must define);
the TLS decision arms model the live gate and the
try-first submit shape only, never session execution;
the JIT and interpreter reach the Rust bind impls
directly, so a future wrapper serves linked products
only.

Deferred, named: execution wrappers for all ten binds,
the cancel scan, the six request records, and the nine
table records, blocked on the proposed enqueue surface
(`enqueue_bound`, `submit_park`, `direct_send_buf`,
`bind_existing`, each with freestanding twin and host
export); the accept wrapper (no value until the listener
row is wrapper-owned); the TLS binds (permanent
substrate, rustls). Cli verdict: no symbol joins
`LOWERING_COVERED` this slice (the set stays at 60, and
`compiler/cli/src/cmd/trampoline.rs` is untouched), and
no new trampoline source joins the embedding, so no
cache key changes.

Stage B remaining after 10bm: the `reactor-bind` 10,
`reactor-request` 6, and `reactor-table` 9 records in
`RtTrampolineMap` stay uncovered as classes, behind the
proposed enqueue surface and the still-Rust poll driver
(`poll_step`, `process_pending`, `try_request`) that
settles every queued slot. The TLS-affine binds
(handshake, tls_recv, tls_send) are permanently
substrate and leave the remaining set once that boundary
is accepted in the map. Everything else classified
before this slice keeps its verdict.

Recommended next slice: the enqueue substrate family in
`compiler/runtime` in the 10bg shape (`enqueue_bound`,
`submit_park`, `direct_send_buf`, `bind_existing`, with
freestanding twins and host-export entries), then
connect, recv, send, and recv_buf wrappers over it
behind the mixed-link probe (wrapper-bound task driven
to completion through the Rust poll path, settle codes
and texts byte-identical, cancel windows, slot reuse,
fd counts equal), then the send_buf direct arm and the
park-shape request wrappers. Accept and TLS stay
deferred as named above.

## Slice 10bo: reactor bind and wait wrappers over the enqueue substrate

The enqueue substrate named in 10bm has landed in
`compiler/runtime` (`__rnx_reactor_enqueue_bound`,
`__rnx_reactor_submit_park`,
`__rnx_reactor_direct_send_buf`,
`__rnx_reactor_bind_existing`, with freestanding twins
and host-export entries; op codes 0 connect, 1 read,
2 write; payload copied substrate-side before return;
`recv_buf` borrowed until settle; deadline built
substrate-side from `timeout_ms`, negative for none).
This slice lands the execution wrappers over it in
`compiler/selfhost/runtime/trampoline_lowering.rnx`
(+258 lines), marshaling per 10bm verbatim:
`__rnx_reactor_bind_connect` enqueue_bound(0,h,0,null,0,
0,0,0,-1,task); `bind_recv` (1,h,max,null,...);
`bind_send` one stack byte (2,h,0,&b,1,...);
`bind_recv_buf` (1,h,len,null,0,buf,off,len,timeout,task)
with the borrow invariant noted at the export (the
wrapper never frees, moves, or reallocates the buffer;
bound forms rely on the caller's settle contract, park
forms return only after settle);
`rnx_net_connect_wait` submit_park(0,h,0,null,0),
`rnx_net_recv_or_wait` (1,h,max,null,0),
`rnx_net_send_or_wait` (2,h,0,&byte,1). The wait-form
`rnx_net_send_buf` takes the substrate Array<Int>
(arr_len at +16, data pointer slot at +32, i64 slots)
and repacks the low bytes into a packed scratch buffer
before submit_park(2,h,0,packed,len), because the
substrate copies payload bytes packed; the scratch is
freed after submit_park returns (the copy already
happened at submit).

`__rnx_reactor_bind_send_buf` runs the 10bm sequence:
bounds pre-check wrapper-side (null buffer, negative
off/len, off or len past `rnx_bytes_len`, computed as
off>total then len>total-off so off+len overflow never
forms) -> `__rnx_reactor_note_error` with "send failed:
byte buffer out of bounds", return -1, no signal; then
direct = `__rnx_reactor_direct_send_buf`; task 0 returns
direct; direct != -2 signals the task and returns 0;
else enqueue_bound(2,h,0,bytes_data+off,len,0,0,0,
timeout_ms,task) with the substrate copy. The signal
arm is the one place the wrapper cannot call the Rust
`signal_int` (crate-private): it boxes the direct code
with `rnx_any_box` TAG_INT 0 and calls the exported
`__rnx_sched_signal(task, boxed, 0)`, which mirrors
signal_int plus drain delivery exactly (drain boxes
raw_int values with the same call, then releases;
sched_signal retains, drain releases). Direct codes
(success counts and -1) are never inline-word shaped,
so the box passthrough in rnx_any_box cannot misfire.

One symbol does not land covered:
`__rnx_reactor_bind_dns`. Its wrapper over
bind_existing kind 0 is in the source, but the substrate
`__rnx_reactor_bind_existing` kind-0 arm calls the
exported `__rnx_reactor_bind_dns` name, so a covered
wrapper recurses through itself (probe-proven: call
stack exhausted at the bind_dns arm in the trampoline
build, stock green). The wrapper and its bind_existing
import stay filtered out; bind_dns remains the Rust
export. The parked `bind_slot_task` has no C symbol to
cover (internal Rust fn, reached only through
bind_existing kind 1); kind 1 is exercised in the probe
over a parked accept slot. No other wrapper has this
defect: the enqueue/park/direct substrate entries call
crate-internal mangled fns (submit_op_bound, submit_op,
direct_send_buf_code), never the exported bind/wait
names the wrappers define (probe-proven by the green
trampoline arms below).

### Probe and per-arm verdicts

Mixed-link probe (`target/10bo-out/probe/main.rnx`,
one raw native-import product plus a closing async
writeBuf arm, loopback only, stock and
`--trampoline-archive` builds from the rebuilt stable
binary, `--debug` both sides). Outputs are
byte-identical (18 lines, no ephemeral ports printed):

- A connect: bind_connect rc 0, connect_wait 0.
- B accept substrate over the adopted listener: true.
- C bind_send: rc 0, peer recv 1 byte 65.
- D bind_recv: send_or_wait 1, bind_recv rc 0, latched
  byte 66 in the read buffer.
- E recv_buf: rc 0, byte-exact "hello" at offset 4 with
  the 0xAA prefix intact (sends precede the bind so the
  read lands whole).
- F send_buf task 0: direct 5, peer receives 5 ending
  'd'.
- G bounds: null, i64::MAX off+len, and negative off
  all return -1 with the entry text 38 bytes
  "send failed: byte buffer out of bounds" (first/last
  's'), second read empty. No-signal is by construction
  (the bounds arm returns before the signal call) plus
  the async arm below: a phantom signal would corrupt
  the chunked sender's task accounting, and the 70000
  byte writeBuf resolves exact in both builds.
- I cancel window: bind_recv_buf task, cancel_task 0,
  fresh bind_recv_buf after peer bytes lands "x" with
  the cancelled buffer's 0xAA sentinel intact (cancelled
  op never executed; fresh settle proves FIFO passed
  it); leftover second byte drained explicitly before J.
- J deadline: bind_recv_buf timeout 50ms expires to the
  entry text "recv failed: timed out" (22 bytes, first
  'r', last 't'), second read empty, fresh recv after
  peer byte lands (expired op consumed nothing). The
  poll is clock-bounded (monotonic >300ms) because
  wait_activity returns instantly on the async owner.
- K backpressure and mutation: adopted socket with
  SO_SNDBUF 4096 filled by task-0 direct sends to the
  WouldBlock latch, then bind_send_buf queues "ABCDE";
  the source buffer is overwritten with X bytes after
  the enqueue returns and the peer still receives the
  original ABCDE tail after the pattern filler (byte
  exact over the whole stream), proving the substrate
  payload copy at submit.
- L send_buf wait form over a hand-built substrate
  array (malloc header slots, no array constructor):
  rc 5, peer receives 5 ending 'd'.
- M bind_dns (substrate, uncovered per above): rc 0,
  wait 0, get length 9, identical in both builds.
- N parked bind: bind_existing kind 1 over a parked
  accept slot rc 0, client connects, accept_wait lands
  a handle (task signal is to an unregistered fake id,
  a no-op in both builds).
- P async signal arm: TcpStream.writeBuf of 70000
  pattern bytes resolves 70000 and reads back exact
  (two chunks: the second chunk binds with a task and
  its direct success travels the wrapper signal arm;
  a wrong box would reject or hang, neither happens).
- O fd counts: start 4, end 8, delta 4 in both builds
  (reactor fds stay resident after close, as in 10bl);
  all closes 0. PROBE fail=0, exit 42 both builds.

The probe initially hung at J for a probe-side reason
(the I arm leftover byte was consumed by the deadline
op, so nothing expired); the drain in I and the clock
bound in J are probe fixes, not wrapper changes.

### Cli verdicts

Nine symbols join `LOWERING_COVERED` (60 to 69): the
five bind entries connect/recv/send/recv_buf/send_buf
and the four waits connect_wait/recv_or_wait/
send_or_wait/send_buf. `__rnx_reactor_bind_dns` does
not join (recursion above); accept, handshake, and the
TLS binds stay substrate. Filter-survival asserts add
enqueue_bound, submit_park, direct_send_buf,
sched_signal, and rnx_any_box imports, and pin
bind_existing plus the bind_dns export as filtered out.
No new trampoline source joins the embedding, so no
cache-key change (the existing key already hashes the
lowering source bytes, build.rs trampoline-archive
arm). The integration test
`trampoline_archive_reactor_bind_matches_stock_and_defines_once`
drives bind_connect+bind_recv round-trip, the bounds
arm (rc -1, text length 38), and the 70000-byte
writeBuf signal arm in stock and trampoline builds
with identical stdout, asserting the nine symbols
defined once. The cli trampoline tier passes 22/22
(10 unit + 12 integration after the new test).
Targeted runtime subsets on the stable binary:
`reactorBind` 18 passed, `loweringNet` 10 passed,
`loweringDns` 2 passed. `rnx fmt --check` clean on the
wrapper file; the rustfmt diffs in the two touched cli
files are the two pre-existing HEAD hunks. nm on the
trampoline product: all 69 LOWERING_COVERED symbols
defined exactly once (T), the enqueue family resolves
T from the substrate archive, bind_dns and bind_accept
stay substrate T. The 10bm gated decision corpus is
unchanged (md5 `0c6939bb225531064074e1f4ec84d731`).

Accepted limits, named: plain (non-@std) programs
cannot register scheduler tasks directly (runtime
`__rnx_sched_*` imports are registry-verified @std-only
and native closure arguments are rejected), so bound-op
settle signals are observed through wait-form latches,
buffer contents, and the stdlib async arms rather than
raw task callbacks, except the send_buf direct arm,
which the 70000-byte writeBuf drives through real
registered tasks internally; the bounds-arm no-signal
property is by construction plus that flow, not a raw
callback count. The send_buf bounds pre-check reads
`rnx_bytes_len` on a non-null buffer exactly like the
Rust body (a bogus non-null pointer is caller-side UB
in both). Wrapper note_error writes the current
reactor's last error where Rust writes the handle
reactor's; same shape as the landed net wrappers.
Enqueue lock failure and other substrate outcomes stay
substrate-side. JIT and interpreter dispatch keep the
Rust bind impls (linked products only, as before).

Stage B remaining after 10bo: reactor-request records
left are listener_accept_wait and dns_lookup_wait
(parked/DNS waits over existing slots, no substrate
entry; substrate stays), reactor-table 9 reads stay
deferred (each a direct Rust table read/removal),
bind_dns waits on a substrate bind_existing that calls
the internal impl instead of the exported name, and
accept/handshake/TLS binds are permanently substrate
(try_accept/try_tls execution, rustls). Everything
else classified before this slice keeps its verdict.

Recommended next slice: the reactor-table 9 reads
(recv_get/recv_array/close/error_text/take_error/
listener_port/listener_close/dns_get/dns_error)
against a small accessor substrate in the 10bg shape,
with the net_recv_take no-drain and DNS row-removal
arms as the probe gate; or, if the parent prefers
closing the bind class first, the one-line substrate
bind_dns internalization (bind_existing kind 0 calling
the impl directly) followed by covering bind_dns here.
(The bind_dns internalization landed at HEAD 7b751bf1
and bind_dns is covered; this slice is the table reads.)

## Slice 10bq: reactor-table 9 reads over accessor substrate

Survey of the nine `reactor-table-*` records (the 10an
row, the 10bm decisions) against `native/net.rs` (the
exported `rnx_net_*`/`rnx_dns_*` entries), `reactor.rs`
(the internal impls and the `Inner` tables), and
`host_exports.txt`. Every body is a direct read or
removal on Rust-owned state a wrapper cannot see:
the socket table (`read_buf`, `error`, `closed`, the
stream), the listener table, the DNS slot table, the
pending-DNS rows, and the last-error slot. There is no
direct-wrapper case: no body is already thin over an
exported substrate entry (the one exported entry the
trampoline already consumed, `rnx_net_error_text` for
the last-error take in the resolve helper, is itself
one of the nine and is covered here). Exact internal
semantics, verified in the Rust text:

- `net_recv_get` peeks `read_buf[idx]` under the entry
  lock (missing/closed/poison all answer -1; a negative
  index wraps to a huge usize and misses).
- `net_recv_take` (behind `rnx_net_recv_array`) copies
  the `read_buf` prefix of length clamped `n` without
  draining it: repeated takes return the same bytes
  until the next Read execution replaces the buffer.
  The 10bm no-drain arm is the real semantics, not a
  sim artifact. The array is then built substrate-side
  (`rnx_array_new(len, 8)`, i64 slots, `arr_write`).
- `net_take_error` consumes the stream error
  (`TcpStream::take_error` under the entry and stream
  locks; missing/closed/poison answer -1) and on error
  writes `connect failed: {e}` into the entry error
  slot and answers the raw OS code (or -2).
- `net_error_text` is take-once at three levels: the
  entry error (`mem::take`), then the pending-DNS row
  (`mem::take` on `Some(msg)`), then, for a negative
  handle, the reactor last-error slot. A second read
  answers empty.
- `net_close` removes the table row first, then
  flushes, deregisters, marks closed, completes every
  queued slot for the handle at -1, and clears the
  token; a missing row also drops any pending-DNS row
  and answers -1. `net_listener_close` removes the
  listener row, deregisters, completes queued and
  parked slots at -1, and clears the token.
- `net_listener_port` peeks `local_addr().port()`
  under the conn lock (-1 when missing, closed, or
  poisoned).
- `dns_lookup_get` and `dns_lookup_error` both remove
  the DNS row under the conn lock (poison answers the
  same as missing): get answers the ip or empty,
  error answers the err or `DNS resolution failed`.

### Landed shape

Substrate (`compiler/runtime`, +9 exports, each with
a wasm twin in `reactor_wasm.rs` and a freestanding
twin in `native/freestanding_stub.rs`, registered in
`host_exports.txt`): `__rnx_reactor_table_recv_get`,
`__rnx_reactor_table_recv_array`,
`__rnx_reactor_table_close`,
`__rnx_reactor_table_error_text`,
`__rnx_reactor_table_take_error`,
`__rnx_reactor_table_listener_port`,
`__rnx_reactor_table_listener_close`,
`__rnx_reactor_table_dns_get`, and
`__rnx_reactor_table_dns_error`. Each getter calls
the internal impl exactly once (`net_recv_get`,
`net_recv_array_impl`, `net_close`, `net_error_text`,
`net_take_error`, `net_listener_port`,
`net_listener_close`, `dns_lookup_get`,
`dns_lookup_error`) and never an exported covered
name, so weakening cannot recurse wrapper to
substrate (the 10bp audit: the only textual callers
of the nine exported names in `compiler/runtime/src`
are their own definitions). The array builder was
extracted from `net.rs` to `net_recv_array_impl` in
`reactor.rs` so the export and the getter share it;
poison arms are the impls' own, identical by
construction. One new Rust test
(`table_getters_preserve_peek_take_and_row_removal`)
plants state through the landed substrate paths
(loopback pair and recv, pending start/fail, note
error, listener bind, DNS start/complete) and asserts
the getter truth for all nine, including repeated
recv takes, take-once texts, and row-removal seconds.

Wrappers (`trampoline_lowering.rnx`, +9 exports plus
one copy helper): each export calls its getter
exactly once, with no retry: the destructive reads
(error_text, DNS get/error, take_error, both closes)
cannot double-take because there is no second call
on any path. The three text wrappers copy the
getter's substrate string into a fresh substrate
string wrapper-side (`rnx_string_from_utf8` over the
getter bytes) and free the getter string, so the
returned string is wrapper-produced; the i64 and
array wrappers return the getter result directly
(the array shape stays substrate-built, as in the
Rust export). The resolve helper's last-error read
now calls this file's own `rnx_net_error_text`
export (the import is removed), which reaches the
getter once: no recursion.

### Probe and cli verdicts

Mixed-link probe (`target/10bq-out/probe/main.rnx`,
raw native-import product, loopback, stock and
`--trampoline-archive` builds from the rebuilt stable
binary, `--debug` both): byte-identical, exit 42
both, no ephemeral ports printed. Arms: listener
port peek repeats equal; recv get peeks (65, -1 for
index 1 and for -1, repeat 65); recv array takes
twice return the same single byte (no-drain), zero
and negative takes are empty, and recv get still
answers 65 afterwards; the next recv execution lands
66 at index 0 (the reactor Read path, not the take,
replaces the buffer); live take_error answers 0
twice; refused connect (listener closed first, then
connect to its port) answers wait 111, take 0 (the
connect execution already consumed the stream error
into the entry slot), error text 49 bytes starting
99, second text empty, close 0; last-error note then
error_text(-1) answers 11 bytes starting 116, second
empty; DNS get answers 9 bytes starting 49, second
get empty, error on the removed row answers the
21-byte default; a filler DNS host errors take-once
(default or worker text, first byte 68 either way)
then the 21-byte default; closes answer 0 then -1,
with recv get and listener port -1 after close. Fd
counts: start 6, end 10, delta 4 in both builds.

Cli: the nine symbols join `LOWERING_COVERED`
(69 to 78) only after the probe above was green;
the filter test asserts the nine
`__rnx_reactor_table_*` imports and the nine exports
survive filtering. The reactor-bind integration
test now also drives recv_array (twice, no-drain),
live take_error, and the DNS second-get/error arms
on the raw entries, and defines all nine once.
Targeted tiers: runtime `table_getters` plus
`host_exports` (and the `bind_existing_dns` and
refused-111 neighbors by name) pass; selfhost
`reactorBind` 18, `loweringNet` 10, `loweringDns` 2
pass on the stable binary; cli `test(trampoline)`
22/22. `rnx fmt --check` is clean on the wrapper
file; the rustfmt check over the touched Rust files
shows no diff in the new hunks (reactor.rs keeps its
pre-existing drift; the file was not reformatted).
nm on the trampoline probe product: the nine covered
names defined once (T), the nine getters resolved T
from the substrate archive. The 10bm gated decision
corpus is unchanged (md5
`0c6939bb225531064074e1f4ec84d731`); no pocket in
`lib.rnx` changed, because the 10bm table decisions
already transcribed these semantics.

Accepted limits, named: the getters preserve the
impls' poison arms (missing-answer defaults), they
do not force conn/entry locks the way the newer
substrate entries do, because identical-by-
construction with the exported bodies is the point
here; text getter strings are copied wrapper-side,
so a getter string is freed even if the copy
allocation answers null (the export then answers
null, matching the `alloc_str` null arm). JIT and
interpreter dispatch keep the Rust table impls
(linked products only, as before).

Stage B remaining after 10bq: accept, handshake,
and the TLS binds stay permanent substrate
(try_accept/try_tls execution, rustls); the parked
waits `rnx_net_listener_accept_wait` and
`rnx_dns_lookup_wait` stay substrate (they park on
existing Rust slots; the submit_park wrappers do not
cover them and no new entry is proposed); the poll
driver that settles every queued slot stays Rust.
The `reactor-table` class in `RtTrampolineMap` is
now fully covered (9 of 9).

Recommended next slice: the parked waits
(`listener_accept_wait`/`dns_lookup_wait`) over a
small substrate park entry in the submit_park shape,
or the poll-driver survey (poll_step/process_pending
over epoll foreign declarations) that the remaining
wait and bind classes all ride on.

## Slice 10br: parked waits over park-existing substrate

Survey of the two remaining `reactor-request` records
against `reactor.rs` (the internal impls), `native/net.rs`
(the exported shapes), and the stdlib net surface. Both
waits already take a plain slot id, not a handle and not
a pointer: the id space is packed (`pack_ref`, slot ids
from 2) and no slot pointer crosses the C boundary today.

- `dns_lookup_wait(slot_id)` resolves the reactor from
  the packed id, ensures the reactor thread, clones the
  `Arc<OpSlot>` out of the DNS row (`conn.dns[slot_id]`),
  and parks on it with `Op::Dns` and `PARK_TIMEOUT`. A
  missing row or a poisoned conn lock answers -1. The
  row stays in the table while parked (only the DNS get
  and error reads remove it), so `cancel_task_on` finds the slot
  by task in its DNS scan at any point during the park
  and settles it -4. The wait binds no task itself; a
  task arrives only through `bind_dns` before the wait.
- `net_listener_accept_wait(slot_id)` goes through
  `parked_wait`: the caller passes the positive parked
  id (the stdlib negates the `-slot_id` encoding from
  `accept_start` before calling), ids at or below 1
  answer -1, and the entry is removed from
  `parked_slots` before parking, so a second wait on
  the same slot answers -1 even while the first is
  parked. It then parks with `Op::Accept` and
  `PARK_TIMEOUT` on the queued request's slot. Because
  the parked entry is removed up front, a task cancel
  that lands after the wait starts is found only while
  the Accept request is still in the by-handle queue;
  once the reactor moves it to the parked-accepts queue
  the cancel scan no longer sees it, and the park ends
  by readiness, by listener close (-1 through the
  queued completes), or not at all. A cancel that lands
  before the wait (the `bind_existing` kind 1 shape)
  settles -4 deterministically. This asymmetry is the
  internal semantics, kept as is.
- `park_timeout` returns the slot result when done and
  otherwise re-waits the full timeout (5 s) and loops:
  there is no elapsed or timeout return, and neither
  wait takes a `timeout_ms` argument or registers a
  deadline, so no -3 arm exists for these two waits.
  Poison on the slot lock answers -1. `complete` on a
  cancelled slot rewrites the result to -4 (first
  completion wins); `cancel` marks done with -4 and
  notifies the condvar waiters.

### Landed shape

Substrate (`compiler/runtime`, +2 exports, each with a
wasm twin in `reactor_wasm.rs` and a freestanding twin
in `native/freestanding_stub.rs`, registered in
`host_exports.txt`): `__rnx_reactor_park_accept(slot)`
and `__rnx_reactor_park_dns(slot)`. Each entry calls
its internal impl exactly once (`net_listener_accept_wait`
through `parked_wait`, `dns_lookup_wait`) and never an
exported covered name, so weakening cannot recurse
wrapper to substrate (the 10bp audit: the only textual
callers of the two exported wait names in
`compiler/runtime/src` are their own `native/net.rs`
definitions and the interpreter dispatch table). One
generic park-existing entry was considered and dropped:
the two impls differ in lookup (parked-slot removal vs
DNS row clone), invalid arms, and cancel observability,
and the landed wrappers are one-argument forwards, so a
kind dispatch would only add an error arm neither body
has. One new Rust test
(`park_existing_accept_and_dns_settle_and_cancel`):
invalid ids (0, 1, negative, bogus packed) answer -1
with no panic; DNS submit-then-park and park-then-
complete on a spawned thread both settle 0 with the ip
row intact; a DNS task cancelled while the park thread
is parked settles -4 and the late completion still
lands the ip; a parked accept settles with a live
handle when the client connects while its thread is
parked, a second wait on the consumed slot answers -1,
a task cancelled before the accept wait settles -4,
and a listener close during the park settles -1.

Wrappers (`trampoline_lowering.rnx`, +2 imports and
exports): `rnx_net_listener_accept_wait(slot)` and
`rnx_dns_lookup_wait(slot)` each make exactly one
substrate call and return it. There is no wrapper-side
retry: the substrate re-wait loop owns parking, and a
second call would change observable semantics (the
accept arm would answer -1 on the removed slot; the
DNS arm would re-park on a settled slot).

### Probe and cli verdicts

Mixed-link probe (`target/10br-out/probe/main.rnx`,
raw native-import product, loopback, stock and
`--trampoline-archive` builds from the rebuilt cli
binary copied stable before probing): byte-identical,
exit 42 both, no ephemeral ports printed. Arms:
invalid waits (-1 for accept 0, 1, and -7; DNS -1 and
0); a parked accept (bind, accept_start parked,
connect, accept_wait) lands a handle and a second wait
on the slot answers -1, then client-to-accepted and
accepted-to-client single bytes round-trip (65 and
66); an accept slot bound and cancelled before its
wait settles -4; DNS submit-then-park settles 0 twice
(the row survives the wait) with the 9-byte ip and an
empty second get; a DNS entry completed before its
wait settles 0; a DNS slot bound and cancelled before
its wait settles -4 with the late completion still
landing the 9-byte ip; a DNS entry failed with an
8-byte error text settles -1 and the error read starts
with its first byte. Fd counts: start 6, end 10,
delta 4 in both builds. No timeout arm is probed,
because neither wait has one (above); the re-wait loop
itself is pinned by the existing
`park_timeout_rewaits_past_deadline` Rust test. nm on
the trampoline probe product shows both covered names
defined once (T), both park entries T from the
substrate archive, and the wrapper impls calling the
park entries directly; nm on the newest
`libruntime_native.a` shows both park entries T.

Cli: the two symbols join `LOWERING_COVERED` (78 to
80) with the probe green. The filter test asserts the
two `__rnx_reactor_park_*` imports and the two exports
survive filtering. The reactor-bind integration test
already drives both waits (parked accept round trip,
DNS slot wait) in stock and trampoline builds with
identical stdout; it now also asserts both defined
once. Targeted tiers: runtime named tests 9 passed
(the new test, `park_timeout_rewaits_past_deadline`,
`bind_existing_dns_and_parked_slot_settle_and_cancel`,
`table_getters_preserve_peek_take_and_row_removal`,
`host_exports_match_runtime_source`,
`listener_accept_parked_wakes_on_connect`,
`blocked_accept_parks_until_listener_readable`,
`dns_entry_start_complete_cancel_and_row_removal_lifecycle`,
`submit_park_settles_via_readiness_and_write`);
selfhost `reactorBind` 18, `loweringNet` 10,
`loweringDns` 2 pass on the stable binary; cli
`test(trampoline)` 22/22. `rnx fmt --check` is clean
on the wrapper file; the rustfmt diffs over the
touched Rust files are the pre-existing file-wide
drift (reactor.rs and the freestanding module indent),
with no diff in the new hunks.

Accepted limits, named: the accept cancel-during-park
race described above is internal behavior, not
changed here (the deterministic arms are cancel
before the wait, readiness settle, and listener-close
-1); neither wait has a caller timeout, so a quiet
listener or a stuck resolver parks until settle or
listener close; JIT and interpreter dispatch keep the
Rust wait impls (linked products only, as before).

Stage B remaining after 10br: accept, handshake, and
the TLS binds stay permanent substrate
(try_accept/try_tls execution, rustls); the poll
driver that settles every queued slot
(`poll_step`/`process_pending`/`try_request`) stays
Rust, and with it the reactor thread; the
`reactor-request` class in `RtTrampolineMap` is now
fully covered (6 of 6). Everything else classified
before this slice keeps its verdict.

Recommended next slice: the poll-driver survey
(`poll_step`/`process_pending`/`try_request` over
epoll foreign declarations), the last substrate class
every remaining bind and wait shape rides on, or the
accept bind over a listener-row substrate entry if
the parent prefers closing the bind class first.

## Slice 10bs: poll-driver survey; permanent substrate, Stage B reactor closeout

Survey only. No code landed in this slice: no modeled
correction (no drift found, below), no wake substrate
entry (no consumer, below), no runtime export. The
surveyed file is `compiler/runtime/src/reactor.rs`
(5,473 lines at HEAD 8d83f619), plus `tls.rs` for the
retry arm, `reactor_wasm.rs` for the stub boundary,
and the landed wrappers for wake usage.

### Poll driver anatomy

One `Reactor` owns one mio `PollState { poll, events }`
(reactor.rs:909-912, capacity 1024 events), one cloned
`Registry`, one `Waker`, and one `Arc<Inner>` holding
the single `ConnState` lock (table, listeners, token
map, deadline heap, parked index, DNS rows:
reactor.rs:569-587) and the `PendingQueues` lock
(reactor.rs:649-655, 714-801). Sockets are not fds in
the tables: `SocketEntry` holds
`Arc<Mutex<mio::net::TcpStream>>` plus its token
(reactor.rs:314-323), and `ListenerEntry` holds a
`mio::net::TcpListener` (reactor.rs:391-395). Handle
and slot ids are packed reactor references
(reactor.rs:946-963); fd numbers never cross a table
boundary. Every `register`/`reregister`/`deregister`
call goes through that one registry (try_accept
reactor.rs:1332, connect sites reactor.rs:1655, 1812,
2221, 2815, 2864, 3090, write watch reactor.rs:349, close
deregisters reactor.rs:2003, 3284, tls.rs:431).

`poll_step` (reactor.rs:1534-1588) is the only caller
of `Poll::poll`. Order: compute the timeout under the
conn lock (`poll_timeout` prunes stale heap heads,
reactor.rs:203-217; chosen wait is
`min(reactor_wait, max_wait)` capped at 100ms; stamp
`poll_at`; set `reactor_idle`), then force a zero
timeout if the queue is nonempty or an inline wake is
pending, then poll, clear idle, drain the whole queue
(`drain_queue`, reactor.rs:1347-1352), retry each ready
non-wake token's handle (`retry_handle` over
`take_handle_all`, reactor.rs:1521-1526), and expire
deadlines last. `WAKE_TOKEN` (token 0, reactor.rs:15)
events are skipped; the ready test is readable,
writable, read-closed, write-closed, or error.

`process_pending` (reactor.rs:1369-1519) takes an
already-drained snapshot. A single Read/Write/Connect
request takes a fast path (done slot dropped, one
`try_request`, write flush on settle, requeue to the
waiting queue only when `keep_after_retry` holds,
reactor.rs:1354-1367). The general path partitions
accepts first (each through `try_accept` or
`park_accept`), then TLS (`tls::retry_tls`, then a
dirty-session flush), then streams; stream completions
are held until every touched handle is flushed in
sorted order, then completed, then kept requests are
requeued.

`try_request` (reactor.rs:1121-1280) executes against
the socket entry: done slots return the stored result
(removing a cancelled task's tombstone); cancelled or
tombstoned slots settle -4 through `slot.cancel()`
(reactor.rs:91-109) and remove the tombstone; a missing
entry retries (returns None) and a closed entry answers
-1. Connect reads `take_error` then `peer_addr` on the
locked stream (reactor.rs:1164-1191). Read moves bytes
either into a caller buffer through the raw byte-buffer
pointer with bounds checks (reactor.rs:1193-1221) or
through the entry read buffer (reactor.rs:1223-1245).
Write fills the 65536-byte write buffer and flushes
through `flush_entry_write` (reactor.rs:363-389), with
`set_write_watch` reregistering interest
(reactor.rs:337-355). Accept and TLS ops answer -1
here; accepts and TLS run in their own arms above.

`expire_due` (reactor.rs:279-312) pops every due
deadline under the conn lock, collects the not-done
ops, then writes the per-op timeout text into the
socket entry error and completes each slot -3.
Deadline registration returns whether the current poll
must be woken (idle and the new deadline beats
`poll_at`, reactor.rs:263-264), so expiry timing is
coupled to the poll timeout choice, not separable.

Thread lifecycle: `ensure_reactor_thread`
(reactor.rs:1084-1103) spawns once per reactor behind
a swap guard; the thread holds the `PollState` lock
for its whole life and loops `poll_step(None)` with no
exit path (spawn failure resets the flag). Callers are
`submit_op` (reactor.rs:1878), `dns_lookup_wait`
(reactor.rs:2069), and `parked_wait`
(reactor.rs:3263). Without a thread, `poll_inline`
(reactor.rs:1105-1119) runs one step under a try-lock;
the scheduler wait loop (scheduler.rs:379) and the
thread park loops (threads.rs:131, 144) drive it.
Reactors are per-OS-thread lazy singletons, leaked
`&'static` values in a global list
(reactor.rs:985-1019), resolved from packed ids by
`reactor_for_ref` (reactor.rs:976-983), so adopt and
bind operations land on the current thread's reactor.
The interpreter dispatch calls the same `net_*` and
`dns_*` impls in the compiler process
(machine/builtin.rs:2184, 2331); handles never cross
into a linked product (the 10bf limit, unchanged).

Wake map: `wake_if_idle` (reactor.rs:1528-1532) is
called from `submit_op_bound` (reactor.rs:1615),
`submit_op` (reactor.rs:1887), the accept bind
(reactor.rs:2513), and the TLS park and handshake arms
(tls.rs:292, 320). Unconditional wakes happen in the
cancel scan (reactor.rs:2489), the pending fail and
succeed entries (reactor.rs:3031, 3101, 3106), and
every arm of the DNS pending-connect job
(reactor.rs:1766, 1823, 1828). Scheduler pokes go
through `notify_owner_poke`/`notify_all_inline_pokes`
(reactor.rs:1056-1078, scheduler.rs:280, 293), which
wake an idle poller or set `inline_wake_pending` for
the next step's zero timeout. The global `rnx-dns`
worker (reactor.rs:1688-1738) does not wake the
reactor for plain lookups: its jobs write the DNS row
and complete the slot (reactor.rs:2043-2062), and the
parked waiter settles through the slot condvar or a
task signal. Only the pending-connect job, which
creates a registered socket, wakes the poller.

### Per-piece verdicts

- `poll_step` loop: permanent. The timeout choice,
  the poll syscall, and the drain/retry/expire order
  share one critical-section sequence (conn lock for
  `poll_at` and idle, queue and inline-wake checks,
  then `Poll::poll` on the reactor's own poll object).
  The pure part (timeout computation) is already
  modeled as `pollStepTimeout`; a wrapper computing a
  timeout has no poll entry to feed it to.
- `process_pending`: permanent. It partitions and
  executes accept, TLS, and stream arms over drained
  Rust queues. There is no queue-drain export, and
  queued requests carry `Arc<OpSlot>` slots that never
  cross the boundary (the 10br finding). The decision
  order is already modeled as `processPending`.
- `try_request` per-op execution: permanent. Connect
  (`take_error`/`peer_addr`), caller-buffer and
  buffered reads, and capped writes all run on the
  Rust-owned stream inside its mutex, with write-watch
  reregistration through the Rust registry. Branch
  decisions are already modeled as `tryRequest`.
- `try_accept`: permanent (unchanged from 10bm/10bq).
  It accepts on the mio listener, allocates handle and
  token in the target reactor, inserts the row, and
  registers the stream (reactor.rs:1282-1345).
- TLS arm (`retry_tls`/`try_tls`, tls.rs:141-224):
  permanent. rustls session pumping, plaintext drain,
  and dirty-session flushing under the conn lock.
- `expire_due`: permanent as execution. Its inputs
  (deadline heap, deadline ops, entry error writes,
  slot completion) are all Rust table state, and its
  wake coupling runs through `register_deadline`'s
  return under the same lock. The computation is
  already modeled as `expireDue`.
- Token map: permanent. `TokenIndex` lives in
  `ConnState` (reactor.rs:579) and is mutated only
  under the conn lock at register, clear, and TLS
  rewrite sites (`insert_tls_session`
  reactor.rs:882, `tls_close_cleanup`
  reactor.rs:891). `poll_step` resolves tokens through
  it (reactor.rs:1582); a wrapper-side token registry
  would resolve stale or recycled tokens against the
  wrong table (the reuse hazard reactor.rs:401-408
  names).
- Wake helpers: already substrate-internal, and no
  landed wrapper needs an external wake. A text search
  of all three wrapper files (`trampoline_lowering.rnx`,
  `trampoline_stageb.rnx`, `trampoline_direct.rnx`) for
  wake, poke, and poll finds zero references: every
  landed reactor wrapper calls a substrate entry that
  wakes internally (enqueue, park, pending succeed and
  fail, cancel). Surveyed but not landed, because no
  consumer proves the need: a
  `__rnx_reactor_wake_current` entry wrapping
  `wake_if_idle(current_reactor())` with wasm and
  freestanding -1 twins, and a poll-timeout query
  entry. The scheduler and thread park loops that
  drive `poll_inline` today are Rust-internal callers
  of an existing substrate path, not wrapper needs.

The split-brain blocker, stated from the source: a
wrapper poll driver would need its own mio-epoll
instance, but the registered fds, the token map, the
queues, and the slots all live behind Rust locks in
`Inner`, and the streams behind the handles are mio
objects in Rust tables, not fd numbers a wrapper can
poll. Linux allows one fd in two epoll instances, so
epoll exclusivity is not the blocker; ownership is.
Two pollers on the same registrations would each
receive readiness and race `process_pending` over the
same queue snapshot discipline and the same stream
mutexes, while a wrapper poller over fds the Rust
registry never registered receives nothing from
`poll_step` retries, cancel scans, or TLS. The single
poller invariant is structural: the reactor thread
holds the `PollState` lock for life and `poll_inline`
try-locks the same poll object. Weakening the whole
driver would mean moving `ConnState`, `PendingQueues`,
`TokenIndex`, slots, and stream ownership out of Rust
together, which is a reactor rewrite, not a pocket.

### Modeled-versus-Rust drift check

No drift found, and no modeled correction landed.
Two independent checks, both in `target/10bs-out/`:

- Rust core stability since the 10v model extraction:
  the fourteen poll-core functions (`poll_step`,
  `process_pending`, `try_request`, `expire_due`,
  `poll_timeout`, `keep_after_retry`, `drain_queue`,
  `retry_handle`, `wake_if_idle`,
  `ensure_reactor_thread`, `poll_inline`, `try_accept`,
  `flush_entry_write`, `set_write_watch`) are
  byte-identical between dd349c8d (the 10v extraction
  point) and HEAD 8d83f619, extracted by function body
  and compared (`target/10bs-out/drift.txt`, all SAME).
  The file grew around the core (adopt, pending,
  perform, table getters, park entries), not inside it.
- Model spot-check against the current text:
  `pollStepTimeout` (lib.rnx:18057) mirrors the 100ms
  cap, `poll_at` stamp, idle set, and queue/inline
  zeroing (its negative clamp is model-only and
  harmless against Rust `Duration` saturation);
  `pollStep` (lib.rnx:18098) mirrors drain, then
  ready-token retries with token 0 skipped, then
  expiry; `expireDue` (lib.rnx:17349) and
  `timeoutError` (lib.rnx:17333) mirror the heap-pop
  order, the -3 completion, and the per-op texts;
  `tryRequest` (lib.rnx:17674) mirrors the
  done/cancelled/tombstone -4 paths with tombstone
  removal, the closed -1 arm, the Connect outcome
  kinds, the Read caps, and the Write buffer loop.
  The named model-only divergences from 10v stand
  unchanged and are limits, not drift: scripted poll
  batches instead of real mio events, the deferred
  1024-event batch cap, the sequential `park_timeout`,
  the unmodeled lock-poison requeue arm, and TLS ops
  completing -1 in the no-session model where the Rust
  `retry_tls` arm can requeue a WouldBlock session op
  (tls.rs:219-224). That last item is the TLS
  permanent-substrate verdict above, already named in
  10v; it is not a poll-core change.

Because no pocket was touched, no test suite ran in
this slice, per the targeted verification policy.
The gated decision corpora are untouched and still
hash to the recorded sums: loweringnetdns
`a704d4de1913284b1ecc2c338af6658a`, loweringreactorbind
`0c6939bb225531064074e1f4ec84d731`.

### Freestanding and wasm boundary

`reactor_wasm.rs` (470 lines) is a stub boundary, not
a second poll driver: `poll_inline` returns false
(reactor_wasm.rs:13-15), the poke helpers are no-ops
(reactor_wasm.rs:1-11), every reactor substrate entry
returns -1 or null (reactor_wasm.rs:138-323), and the
net, dns, and tls surfaces return -1 with fixed
unsupported texts (reactor_wasm.rs:325-470). The
freestanding native stub mirrors the same -1 twins
(native/freestanding_stub.rs reactor module). There
is no stub poll loop to port; inline waits on those
targets spin on their own slices because `poll_inline`
answers false. Any future wake or poll entry would
take the same -1 twin shape as the entries landed
since 10bg. Surveyed only; nothing landed.

### Stage B reactor closeout

Final disposition of every `RtTrampolineMap` class
(103 rows as amended in 10bt, verified against the
map in lib.rnx and the covered sets in
compiler/cli/src/cmd/trampoline.rs; 10bt question
preceding rows):

| Class | Rows | Covered (weakened) | Permanent substrate |
| --- | --- | --- | --- |
| lowering | 58 | 58 | none (10bt added the 12 missing `rnx_file_*` rows; all 14 family rows and all other lowering rows are in LOWERING_COVERED) |
| direct | 9 | 5 weakened, 9 wrappers landed | kill, longjmp, _longjmp, rnx_process_kill: wrappers exist but stay out of the weaken filter by design (10bt decision record below; the cli filter test asserts their absence) |
| stageb-libc | 9 | 8 (6 mmap family plus connect_start, listener_bind) | rnx_net_listener_accept_start: the listener fd lives in the Rust `ListenerEntry`; `try_accept` executes accept and register |
| stageb-handle | 2 | 2 (mmap addr, len) | none |
| reactor-bind | 10 | 6 (connect, recv, send, recv_buf, send_buf, dns) | bind_accept (`try_accept` execution); bind_handshake, bind_tls_recv, bind_tls_send (rustls `try_tls`) |
| reactor-table | 9 | 9 | none |
| reactor-request | 6 | 6 | none |

Counted from the files, not from prior prose: 94 of
103 map rows are in a weakened covered set (5 direct,
8 stageb, 81 lowering-file; the lowering file set
breaks down by map shape as 58 lowering plus 2
stageb-libc plus 6 reactor-bind plus 6
reactor-request plus 9 reactor-table), 98 have
landed wrappers (94 weakened plus the 4 direct
rows below), and 5 rows stay uncovered with
permanent verdicts (`rnx_net_listener_accept_start`,
`__rnx_reactor_bind_accept`, `__rnx_reactor_bind_handshake`,
`__rnx_reactor_bind_tls_recv`, `__rnx_reactor_bind_tls_send`).
Before 10bt the map held 91 rows (46 lowering) and
12 `rnx_file_*` names sat in the cli weakening set
with no map rows; the cli count was already 81, not
the 80 in the 10br prose. 10bt reconciled the three
sources (see the 10bt section and the cli
consistency test).

Permanent substrate, whole list: the poll driver
(`poll_step`, `process_pending`, `try_request`,
`expire_due`, token map, reactor thread and
`poll_inline`), accept execution (`try_accept` plus
the two accept admission symbols), handshake and TLS
(`try_tls`/`retry_tls` plus the three TLS binds), the
`rnx-dns` worker thread, scheduler signal and poke
routing, and interpreter dispatch (compiler process
only). Every other reactor symbol in the map is
covered.

Stage B reactor verdict: closed. All map rows
carry a final disposition above, and the poll-driver
survey was the last unnamed surface. Recommended
next slice: none for the reactor. The two cleanup
items named here at 10bs (reconcile the counts and
add the `rnx_file_*` rows; decide the four direct
forwards) landed in 10bt below. Freestanding
net support, if ever wanted, starts from the wasm
stub boundary surveyed above, not from this driver.

## Slice 10bt: covered-count reconciliation and the direct-4 decision

Convention for counts: each slice section above is
an as-of-its-slice record and its historical counts
stand as written for that slice. The canonical
current counts are the closeout table in the 10bs
section as amended by this slice, recomputed from
the files. Where a historical count was already
wrong when written (the 10br "78 to 80" prose; the
file held 81 names), this section names it instead
of rewriting the older section.

Reconciliation, before and after (counted
mechanically from lib.rnx RtTrampolineMap.all() and
the three covered lists in trampoline.rs):

| Source | Before | After |
| --- | --- | --- |
| Map rows (lowering shape) | 91 (46) | 103 (58) |
| Map rows by shape | direct 9, stageb-libc 9, stageb-handle 2, lowering 46, reactor-request 6, reactor-table 9, reactor-bind 10 | direct 9, stageb-libc 9, stageb-handle 2, lowering 58, reactor-request 6, reactor-table 9, reactor-bind 10 |
| CLI weakened names | 94 (COVERED 5, STAGEB_COVERED 8, LOWERING_COVERED 81) | 94 (unchanged; no names added or retired) |
| Map-only names | 9 (the 5 permanent rows plus kill, longjmp, _longjmp, rnx_process_kill) | 9 (same set) |
| CLI-only names | 12 `rnx_file_*` | none |
| Weakened map rows | 82 | 94 |
| Rows with landed wrappers | 86 in-map (98 wrapper exports counting the 12 unmapped) | 98 (94 weakened plus 4 direct unweakened) |

The 12 added rows (rnx_file_flush, rnx_file_seek,
rnx_file_tell, rnx_file_lock, rnx_file_unlock,
rnx_file_lock_err, rnx_file_read_text,
rnx_file_read_text_err, rnx_file_write_text,
rnx_file_read_bytes, rnx_file_write_bytes,
rnx_file_from_handle) are `lowering` shape,
alphabetical among the existing rnx_file_close and
rnx_file_open rows. Their target and underlying
tokens name the Rust bodies in io.rs they replace,
in the same style as the existing file rows:
`std-fs-file-flush`, `std-fs-file-seek`,
`std-fs-file-tell`, `std-fs-file-flock`,
`std-fs-file-flock-unlock`,
`std-fs-file-flock-error-text` (the thread-local
FILE_LOCK_ERR clone), `std-fs-file-read-to-string`
(shared by the read_text pair, like the
canonicalize pair), `std-fs-file-read`,
`std-fs-file-write-all` (shared by the write_text
and write_bytes pair), and `std-fs-file-from-raw-fd`
(dup plus from_raw_fd). The wrappers themselves are
the 10be family: a malloc cell per handle behind
substrate mutex 910102, stdin serial 910104, and
the lock-error text in TLS slot 910103; the tokens
record the replaced Rust operation, not the wrapper
mechanism, matching every other lowering row. The
names are live: the cli weakening test already
asserted all 81 LOWERING_COVERED names weaken in
the runtime archive, and the embedded lowering
filter test asserts the exports survive filtering.

A new cli unit test
(`map_covered_set_matches_cli_covered_set` in
trampoline.rs) recomputes the map from the embedded
lib.rnx and asserts both directions: the cli set
(94) is a subset of the map, the map-only remainder
is exactly the nine names above, and every
lowering-shape row (58) sits in LOWERING_COVERED.
The trampoline corpus fixture was regenerated
through the oracle gated dump twice byte-identical
(md5 `c5c9a037a4ce1ba9aed695d69ea0ab9c`, 103 lines)
and the gated dump diffs identical against it.

### Direct-4 decision: none join the weaken filter

Per symbol, from the current wrapper state in
trampoline_direct.rnx (all four wrappers landed in
10ap; the cli filter keeps all four out, and the
embedded filter test asserts that):

- `kill` (wrapper lines 111-115): identity forward
  through the `cKill` alias to libc kill. After
  10aq exhausted the plain-name route, the plain
  `kill` symbol in a linked product comes from
  libc; weakening the Rust archive definition would
  only add a `kill.__rnx_wrap` body that nothing
  calls, and placing the wrapper archive ahead of
  libc is what the filter design already excludes.
  Decision: intentionally unweakened, closed.
- `longjmp` (117-121) and `_longjmp` (123-127): same
  shape through `cLongjmp` and `cLongjmpU`. The
  plain names are libc's in the link; a weakened
  wrapper body would never be called. Decision:
  intentionally unweakened, closed.
- `rnx_process_kill` (379-387): not an identity
  forward in effect. The wrapper masks both
  arguments to 32 bits and calls `cKill(handle, sig)`
  directly, treating the handle as a pid. The Rust
  body (`process_kill_impl`, io.rs:2201) first
  resolves the handle in the child table
  (`child_entry_snapshot`): handles are sequential
  table ids starting at 1 (io.rs:1941, 2116-2118),
  never pids, and the impl extracts the stored pid
  (io.rs:2207-2214) and returns 0 for unknown or
  reaped handles. Weakening this wrapper would
  therefore signal whatever process happens to have
  pid equal to the small table id (or fail where
  Rust would succeed), silently mis-killing.
  Decision: DO-NOT-WEAKEN until a child-table
  substrate exists for the wrapper to resolve
  handle to pid through. This is a semantics gap,
  not an ELF naming constraint; the other three
  are naming constraints only.

No weakening changed in this slice. No direct
wrapper was touched.

### Final Stage B numbers

| Class | Rows | Weakened | Wrapped, unweakened | Permanent (no wrapper) |
| --- | --- | --- | --- | --- |
| lowering | 58 | 58 | 0 | 0 |
| direct | 9 | 5 | 4 | 0 |
| stageb-libc | 9 | 8 | 0 | 1 |
| stageb-handle | 2 | 2 | 0 | 0 |
| reactor-bind | 10 | 6 | 0 | 4 |
| reactor-table | 9 | 9 | 0 | 0 |
| reactor-request | 6 | 6 | 0 | 0 |
| total | 103 | 94 | 4 | 5 |

Files: lib.rnx (+12 map rows), trampoline_lowering.rnx
(header closeout paragraph), tests/trampoline_map.rnx
and tests/trampoline_oracle.rnx (counts and indices),
tests/trampoline_fixtures/trampoline_corpus.txt
(regenerated, 103 lines), trampoline.rs (one
consistency test; no list change), this README
(closeout table amended, this section). Verification
and the remaining optional work are recorded in the
slice report; recommended next slice: none inside
Stage B. Outside it, the named remainders are
interpreter parity for the trampoline surface and
freestanding (wasm and stub) net forms, both
starting from the boundaries surveyed in 10bs.

## Slice 10bu: interpreter parity survey for the trampoline surface (survey only)

Survey only. No code landed: no pocket proved both
clean and needed, for the process-mixing reason
below. The covered set was recomputed from
`compiler/cli/src/cmd/trampoline.rs:1-102` (94 names:
5 direct, 8 stageb, 81 lowering), and every name was
matched to its interpreter dispatch arm in
`compiler/runtime/src/machine/builtin.rs` and its
wrapper export in `trampoline_direct.rnx`,
`trampoline_stageb.rnx`, or `trampoline_lowering.rnx`.
The interpreter never dispatches the C names
directly: stdlib calls spelled `__rnx_*` resolve
through the builtin table (`builtin.rs:603-978` calls
at `exec.rs:1386-1390`), and captured output drains
at `exec.rs:959`.

### Process mixing: the load-bearing evidence

Three execution modes exist in the tree, and no
supported process mixes the first with the third:

- Interpreter and JIT run inside the cli process.
  The embedded driver is interpreter-executed in
  `run_embedded_driver` (`host_exec.rs:180-188`,
  `TestBackend::Interpreter`); when it leaves a seam
  request, stock main runs in the same cli process
  (`main.rs:274-280`). The Cranelift JIT registers
  the Rust function pointers directly for these
  symbols (clock and files `compile.rs:253-289`,
  net, TLS substrate, and reactor binds
  `compile.rs:423-478`, pool depth
  `compile.rs:563`), so interpreter, JIT, and stock
  host code in one cli process all reach the same
  Rust impls and tables: one `FILES` registry, one
  pool-depth cell, one reactor `Inner` per thread,
  one clock origin. That mixing is single-state by
  construction.
- Trampoline wrappers exist only in AOT products.
  `--trampoline-archive` is accepted for executable
  builds only (`cmd/build.rs:1136-1137`,
  `args.rs:208`) and enters the link as link inputs
  (`cmd/build.rs:2197-2378`); the product is a
  separate process. No cli code path loads a
  trampoline object in-process (the trampoline
  handling in `compiler/cli/src` is the archive
  build, the weakening filter, and link inputs).
- Hand-linked mixed probes from earlier slices
  resolve each symbol once for the whole binary
  (`--allow-multiple-definition`), so no fork is
  possible there either.

The fork vector is therefore only the interpreter
dispatch itself, which calls `*_impl` functions by
name and bypasses symbol resolution: a process
containing both a `Machine` and wrapper-linked code
calling the C symbol would fork state at exactly
the symbols whose wrappers own a table (pool depth,
file handles, mmap handles, clock origin, stdin
leftover). No such process exists in the tree
today. The pool-depth pocket below is judged
against that fact.

### Per-family parity map

| Family (count) | Interpreter path today | Product wrapper path | Verdict |
| --- | --- | --- | --- |
| direct io: is_tty, winsize, read_line, set_raw (4) | `*_impl` calls, `builtin.rs:1370-1403` | libc wrappers, `trampoline_direct.rnx:129,141,162,221` | equivalent-but-separate; named return-shape limits in the wrapper header (`trampoline_direct.rnx:11-15`) and the stdin leftover split in hand-mixed links (10be) |
| direct reuseport bind (1) | Rust impl returns a reactor handle (`reactor.rs:2183-2185`, arm `builtin.rs:2355-2360`) | raw fd, IPv4 literals only (`trampoline_direct.rnx:17-19,245`) | divergent-named, pre-existing (10ap, 10bf) |
| stageb mmap (8) | `fs_mmap_*_impl` calls, `builtin.rs:2060-2121`; body `fs.rs:740` | libc mmap wrappers, own handle table, `trampoline_stageb.rnx:634-721` | equivalent-but-separate-state; consistent within a product because the family weakens together |
| fs one-shot (33) | `fs_*_impl` calls, `builtin.rs:1813-2059` | libc wrappers, `trampoline_lowering.rnx:1730-1901,3776-3907` | identical-by-construction on the protected path: both sides reach `check_protected_write` (`fs.rs:366` ff.; wrapper substrate `trampoline_lowering.rnx:383,638`) |
| clock (2) | `rnx_clock_monotonic_nanos` / `rnx_clock_wall_ms` exports, `builtin.rs:1141-1152`; origin `io.rs:563-569` | `lowerTable` origin, `trampoline_lowering.rnx:3953-4002` | equivalent-but-separate-origin; only deltas are observable, and the modes run in different processes |
| sleep (1) | no builtin arm; a native-declared `rnx_sleep_nanos` call takes `foreign_call` (`exec.rs:1442-1446`) and fails resolution | `nanosleep` wrapper, `trampoline_lowering.rnx:4004` | interpreter-missing for the native-declared shape only; @std sleep paths do not use this symbol interpreted |
| env get/has (2) | `env_*_impl` calls, `builtin.rs:2138-2145` | getenv wrappers, `trampoline_lowering.rnx:4106,4129` | equivalent; process env is shared state in every mode |
| print trio (3) | no builtin arms; @std print goes `ioWriteArgs` (`stdlib/src/io/lib.rnx:548-566`) to the stdout file write builtin, captured at `builtin.rs:1786-1804`; native-declared `rnx_print_*` takes the foreign path above | fd writes, `trampoline_lowering.rnx:4319-4345` | equivalent for the @std path; divergent-named capture ordering (interpreted fd 1 is buffered to run end, fd 2 writes at once) and interpreter-missing for the native-declared shape |
| pool depth (1) | `fs_pool_depth_impl`, `builtin.rs:1854-1857`; cell at `fs.rs:672-687` | TLS slot 910101, `trampoline_lowering.rnx:4403-4415` over `common.rs:1129-1164` | equivalent-but-separate-state; see the pocket verdict below |
| io_pretty (1) | machine pretty walker, `builtin.rs:3094-3097` | wrapper walker over the 10bc getters, `trampoline_lowering.rnx:6002` | equivalent-but-separate-implementation (interpreter `Value` model vs substrate any-boxes); exotic-value drift is the named risk, no state is shared or forked |
| file handles (14) | `file_*_impl` calls, `builtin.rs:1321-1409,1721-1804`; Rust `FILES` registry, `io.rs:754` | own malloc-cell table, `trampoline_lowering.rnx:6724` ff. (mutex 910102, 10be) | equivalent-but-separate-state; consistent within each mode (interpreter and JIT share the Rust table in cli; the product weakens all 14 together) |
| net admission: listener_bind, connect_start, dns_start (3) | reactor impls, `builtin.rs:2182-2184,2329-2331,2349-2354` | adopt and pending substrate, `trampoline_lowering.rnx:7872,7940,8051` | identical-by-construction: adopt inserts into the same Rust reactor tables, pending settles substrate-side (10bh, 10bl probes) |
| reactor binds (6) | exported bind impls, `builtin.rs:2249-2310` | enqueue substrate, `trampoline_lowering.rnx:8188-8265` | identical-by-construction (substrate calls the internal submit once, 10bo) |
| reactor waits: connect_wait, recv_or_wait, send_or_wait, send_buf (4) | reactor impls, `builtin.rs:2192-2225` | submit_park substrate, `trampoline_lowering.rnx:8272-8303` | identical-by-construction (10bo) |
| reactor table reads (9) | reactor impls, `builtin.rs:2188-2248,2339-2378` | table getters, `trampoline_lowering.rnx:8357-8413` | identical-by-construction (getter calls the impl once, 10bq) |
| parked waits (2) | reactor impls, `builtin.rs:2335-2338,2371-2374` | park substrate, `trampoline_lowering.rnx:8420-8427` | identical-by-construction (10br) |

S301 note, applicable to the fs, file, and mmap
rows: the interpreter impls run
`check_protected_write` inside the same `*_impl`
bodies (for example `file_open_impl` modes 1-5,
`io.rs:755-757`), and `s301_trap` exits the process
or traps at an export boundary (`io.rs:1717-1727`).
Interpreted code has no export boundary, so an
interpreted protected write ends the cli process
with the S301 text, matching a plain product call;
the wrapper sequences replicate the verdict and
the trap shape (10au, 10be). The stdout capture
arms (`builtin.rs:1734-1804`) check `stdio_fd_of`
before any protected check, and handle writes are
not path operations, so capture does not bypass
S301 for path opens.

### Pocket verdicts (recorded before any code)

- Pool depth sharing (interpreter arm to TLS slot
  910101, or the Rust impl to the same slot):
  mechanically clean (same clamp, fresh slot reads
  0, freestanding twin shape at
  `common.rs:1141-1163`), but the acceptance gate
  for a pocket is a mixed-process probe, and the
  survey above proves no supported mixed process
  exists to probe. A synthetic two-storage test
  would only test the mechanism itself. Deferred,
  named, with this exact landing shape if an
  in-process trampoline load ever lands: one arm
  change at `builtin.rs:1855`, the existing
  `pool_depth_nests_and_stays_thread_local` Rust
  test (`fs.rs:1180` ff.), plus a continuity probe.
- File-handle cross-use: needs the leftover and
  adoption substrate entries named in 10be, which
  are not the small-pattern shape and have no
  consumer today. Deferred, named.
- Clock origin sharing: no consumer can observe
  cross-mode absolute values, and origins are
  per-process by definition. Closed, no action.
- Reactor families: no pocket exists to land. The
  wrappers already adopt into or call substrate
  entries over the same Rust tables and impls the
  interpreter calls, and both sides are only ever
  resident in one process at a time.

### Freestanding and wasm boundary

Unchanged from the 10bs survey, recorded here for
the parity closeout: `reactor_wasm.rs` stubs every
reactor entry to -1 or null (`reactor_wasm.rs:138-323`
at the 10bs survey), the freestanding twins answer
flat values (pool depth 0,
`freestanding_stub.rs:2237`; clocks 0,
`freestanding_stub.rs:2027-2029`; print and sleep
empty, `freestanding_stub.rs:2011,2031`), and the
machine module is unconditional in the hosted
runtime crate (`compiler/runtime/src/lib.rs:5`)
with no wasm or freestanding interpreter entry in
the tree. The trampoline archive is hosted ELF
Linux only. Nothing in this boundary has a trivial
landing; it stays a possible future start point,
not a parity gap.

### Evidence

- Spot probe (`target/10bu-out/probe/main.rnx`,
  fs write/read/exists plus print, bounded):
  interpreter and Cranelift outputs identical
  (`true`, `hello-parity`, `true`, `12`).
- Named tests: `builtin_table_resolves_every_builtin_name`
  and `map_covered_set_matches_cli_covered_set`,
  2 passed. No pocket was touched, so no selfhost
  suite ran (tiered verification policy).

### Closeout and remaining list

Stage B was closed in 10bt. Interpreter parity
for the trampoline surface is now dispositioned:
57 covered names are identical-by-construction and
32 more are equivalent within their single
execution mode; the print trio is equivalent on
the @std path and interpreter-missing only as a
native-declared shape. The named divergences are
the reuseport raw-fd shape, the direct
return-shape limits, interpreted
stdout capture ordering, the interpreter-missing
native-declared print and sleep shapes, and the
separate-state storages (pool depth, file handles,
mmap handles, clock origin, io_pretty model) that
fork only under a mixed process that does not
exist in the tree. Every one of those is either
pre-existing on the product side or unreachable
until in-process trampoline loading exists.

Recommended next slice: none required. If a
future slice loads trampoline objects in-process,
the first landable pocket is the pool-depth slot
sharing above, followed by the file-handle
leftover substrate from 10be.

## Slice 10bv: freestanding and wasm trampoline forms survey (survey only)

Survey only. No pocket landed: the two proven
one-line runtime fixes below sit in
`compiler/runtime/`, outside this slice's write
bounds, and every cli gating extension would be a
semantics lie on current substrates (last section).
The covered set was recomputed from
`compiler/cli/src/cmd/trampoline.rs:1-102` (94
names: 5 direct, 8 stageb, 81 lowering-file) and
matched per symbol against three Rust surfaces:
the freestanding stub archive, the wasm pack
archive, and the direct-rustc wasm archive. All
build evidence is bounded runs under
`target/10bv-out/` (logs and symbol censuses
kept; heavy target dirs removed).

Two different wasm runtimes exist and must not be
conflated:

- Path B (the product path): a WASI target pack
  is required or the link fails E124
  (`compiler/cli/src/cmd/mod.rs:210-223`); inputs
  are user objects, pack crt/libs/builtins, and
  the resolved runtime archive
  (`mod.rs:250-265`, resolved at `mod.rs:75-122`).
  The pack archive is the standalone
  `compiler/runtime/wasi` crate (no_std, hand
  declared preview1 imports), staged by the
  `wasi_pack` sysroot example
  (`compiler/sysroot/examples/wasi_pack.rs:4-9`).
  There is no wasi-libc in the tree (searched
  `compiler/runtime`, `compiler/sysroot`,
  `compiler/cli/src`: no hits); the only imports
  are `fd_write`, `proc_exit`, `clock_time_get`,
  `random_get`, and `poll_oneoff`
  (`compiler/runtime/wasi/src/wasi.rs:44-56`).
- Path A (the embedded-archive path):
  `compiler/runtime/build.rs:69-102` builds
  `src/native/mod.rs` with rustc `--cfg
  reactor_stub` for a wasm32 target
  (`build.rs:752-753`), swapping only the reactor
  module for `reactor_wasm.rs`
  (`native/mod.rs:18-23`). It does not build at
  HEAD (blocker section below).

### Freestanding runtime today

Selection is by cargo feature plus target:
`native/mod.rs:1-10` makes the native module
`no_std` under `feature = "freestanding"` and
re-exports the stub modules (`fs`, `io`, `net`,
`pretty`, `reactor`, `sync`, and friends), while
`common`, `string`, `collections`, `interrupt`,
and `crypto` stay the real files
(`native/mod.rs:61-78`). The bundle archive
builds today for both none targets with the
original code (bounded evidence:
`target/10bv-out/freestanding-bundle-x86_64.log`
and `...-aarch64.log`, exit 0; the resulting
x86_64 archive defines all 94 covered names plus
`_start`, census in
`target/10bv-out/freestanding-symbols.txt`).
Targets are `x86_64-unknown-none` and
`aarch64-unknown-none`, tier 3, facilities
Alloc+Hardware only, prelude `@std/freestanding`
(`compiler/sysroot/src/target.rs:494,531,581-595,671-685,712-714`).
A product links through the freestanding branch
at `compiler/cli/src/cmd/build.rs:2195-2213`
(fully static, entry `_start`, inputs user
objects plus runtime plus foreign libs) against
a staged pack archive; there is no none-pack
builder example next to `wasi_pack.rs` (only
`pack_seal`, `uefi_pack`, `wasi_pack` exist).

Per symbol, from `freestanding_stub.rs` source
(not hosted analogies):

- Real: `common` (allocator hook, TLS slots,
  headers) and `collections` are the hosted
  files; the stub `pretty` module is a full
  walker (lines 1158-2006) whose export
  `rnx_io_pretty` (1893-1896) always renders
  colorless (`pretty_any_colored` ignores its fd
  and forces `color: false`, 1870-1875), and the
  seven 10bc getters are real over its FS
  registries (1914-2005), with
  `__rnx_pretty_color_on` answering 0 (1915).
  The stub `error` module is likewise real
  (711-880).
- Reactor/scheduler/future: flat twins. C
  entries return -1 or null (359-543: binds,
  enqueue, submit_park, table reads, park,
  adopt, pending, dns_submit, perform), the
  scheduler drain/poke/wait return 0 (260-278),
  and the internal `net_*`/`tls_*` functions
  return -1 with fixed unsupported texts
  (545-692). There is no reactor and no poll
  loop; inline waits spin on the caller's own
  slices because nothing completes them.
- Io/fs/net C surface: one-line stubs.
  Print trio is void no-op (2011-2017) even
  though a serial writer exists in the same file
  (179-183, used only by boot messages);
  `__rnx_stdout_write_all` returns -1 (2013).
  Clocks return 0 (2027-2029), sleep is a no-op
  (2031), env answers null/false (2083-2085),
  the file family answers 0, null, or -1 for
  lock (2033-2067, 2055-2059), and the fs
  one-shot family answers false, null, or 0
  (2171-2235), including `rnx_fs_pool_depth`
  flat 0 (2237) and the mmap family null/0/no-op
  (2239-2253).
- One divergence between the stub's two net
  layers: the C exports return 0 for waits and
  for `rnx_net_listener_bind` (2263-2271, 2287)
  where the hosted impl returns -1 on failure
  (`reactor.rs:2191-2198`) and the internal stub
  functions return -1 (545-630). Starts
  (`connect_start`, `dns_lookup_start`,
  `accept_start`) return -1 in both layers
  (2259, 2279, 2294).

### Bundle panic_handler blocker, root-caused

The freestanding feature build fails only in
one configuration: bundle crate, host target,
`--features "native-bundle freestanding"`
(evidence: `target/10bv-out/freestanding-bundle-host.log`,
exit 101, sole error `#[panic_handler] function
required, but not found`). Cause: the feature
turns the module `no_std`
(`native/mod.rs:1`), but the only panic handler
is gated on the target OS, not the feature
(`freestanding_stub.rs:219-223`,
`#[cfg(target_os = "none")]`). Both none targets
build today because they satisfy that cfg. This
is a one-line registration gap, proved on a
scratch copy under `target/10bv-out/rtcopy/`
(not in tree): widening the cfg to
`any(target_os = "none", feature = "freestanding")`
makes the host+freestanding build exit 0 and
keeps the x86_64-none build exit 0
(`...-host-patched.log`, `...-none-patched.log`).
Landing it needs a runtime slice (the file is
outside this slice's bounds); its targeted proof
is those two cargo commands. No structural tail
was found behind it.

### Wasm path A blocker, root-caused

Replaying the `build.rs:71-101` rustc invocation
for `wasm32-unknown-unknown` fails with exactly
one error (`target/10bv-out/wasm-archive-a2.log`):
`net.rs:51` calls `reactor::net_recv_array_impl`
(hosted signature `reactor.rs:1929`), which
`reactor_wasm.rs` never defines. Adding the
null-returning twin on the scratch copy builds
green (`...-wasm-archive-a-patched.log`, exit 0)
and the archive defines 92 of 94 covered names;
the missing pair is both clocks, because
`io.rs:551-565` gates the wasm clock variant on
`not(reactor_stub)` and the hosted variant on
`not(target_arch = "wasm32")`, so a reactor_stub
build gets neither. Both fixes are named
substrate entries for a runtime slice:
`pub(crate) fn net_recv_array_impl(_handle: i64,
_n: i64) -> *mut u8` in `reactor_wasm.rs`, and
the clock cfg at `io.rs:551`.

### RootASM, hardware, allocator, panic

RootASM today: the attribute and asm instruction
calls are real in the Rust compiler (semantic
checks `compiler/frontend/src/semantic/walker.rs:1680-1912`;
lowering tables including `syscall` implicit
registers at
`compiler/lir/src/lower/calls/intrinsics.rs:2712`),
LLVM backend only (Cranelift rejects with E108,
`compiler/cranelift/src/jit/compile.rs:680,2458`).
The stdlib surface is `@std/hardware` catalog
stubs: `Interrupts` (`lib.rnx:62`), `Ports`,
`Msrs`, `Cpuid`, `Paging`, `X86Asm`
(`asm/x86_64.rnx:155,177,200,233,285`), `SysRegs`,
`Cache`, `A64Asm` (`asm/aarch64.rnx:203,230,286`),
and generic `Asm` (`asm.rnx:39`), all empty
classes whose methods are compiler-claimed. The
syscall precedent is the raw instruction:
`X86Asm.syscall()` with the number in Rax
(manual `13-hardware-and-ffi.md:247`, exercised
as getpid in the RootASM e2e test). There is no
syscall catalog class and no stdlib syscall
wrapper (searched both hardware asm files: no
`syscall` entry). Stage C `_start` in rnx has
one named gap: the archive `_start` is a strong
symbol (`freestanding_stub.rs:192-194` x86_64,
global asm 77-111 aarch64) in the same
codegen-units=1 member as everything else, so a
user RootASM `_start` collides whenever any
other archive symbol is pulled; the named fix is
a weak `boot_entry` or a member split (substrate
design, not done here).

Allocator (10g) freestanding arm: real. The
registration synthesized at
`compiler/lir/src/lower/mod.rs:2374-2435` calls
`rnx_set_allocator`, whose freestanding build is
the hosted `common.rs:486` hook; the default
allocator is the stub bump arena (256 KiB,
`freestanding_stub.rs:118-164`) with free a
dispatch that returns true without reclaiming
when no hook is installed (`common.rs:459-474`).
PanicHandler (10i) freestanding arm: inert. The
synthesized init (`lower/mod.rs:2437-2483`)
calls `rnx_set_panic_handler`, whose stub twin
is an empty function (`freestanding_stub.rs:2023`)
and `rnx_panic` loops forever without reading
the message or any handler (2021). On wasm path
B both setters are absent from the wasi archive
(census in `target/10bv-out/wasi-symbols.txt`:
`rnx_alloc`/`rnx_free` present,
`rnx_set_allocator`/`rnx_set_panic_handler`
absent), while `rnx_panic_str` is real
(`wasi/src/lib.rs:170-176`). Named substrate for
both: store-and-dispatch arms mirroring hosted
`io.rs:391-435` in the stub io module and one
static slot pair in the wasi crate.

### Per-family verdict table

Forms named: exists-real (Rust archive carries
real behavior), stub (symbol present, flat
answer), absent, portable (wrapper logic needs
only named substrate twins), blocked (named
substrate missing), permanent-no-form.

| Family (count) | Freestanding today | Wasm product (path B) | Freestanding wrapper form | Wasm wrapper form |
| --- | --- | --- | --- | --- |
| direct covered io/reuseport (5) | stub: false/null, bind C-export 0 (`freestanding_stub.rs:2037,2061-2065,2290`) | absent; path A hosted files define them when built | permanent-no-form: all imports are libc (`trampoline_direct.rnx:25-43`), no tty/socket substrate exists | permanent-no-form: preview1 has no sockets or tty query in the declared imports (`wasi.rs:44-56`) |
| direct unwrapped (4: kill/longjmp pair, process_kill) | kill/longjmp absent; process_kill stub 0 (2157) | absent (`proc_exit` exists, `wasi.rs:47`) | permanent-no-form (10bt decision stands; no process concept) | permanent-no-form |
| stageb mmap (8) | stub null/0/no-op (2239-2253) | absent | permanent-no-form: libc mmap family (`trampoline_stageb.rnx:63-80`); a kernel has no mmap syscall surface to wrap | permanent-no-form: linear memory grow replaces mmap; no preview1 mapping import |
| fs one-shot (33) | stub false/null/0 (2171-2235) | absent, although the descriptor claims Fs (`target.rs:485-492`) and `@std/fs` passes its capability gate: a link-time gap | blocked-on-named-substrate: a freestanding vfs/ramdisk behind the `fs` stub module plus a defined stat layout (wrapper reads glibc offsets, `trampoline_lowering.rnx:60-63`) | blocked-on-named-substrate: `path_open`/`fd_read`/`fd_seek`/`fd_close`/`path_filestat_get` imports in `wasi.rs:44-56` plus `rnx_fs_*` bodies in the wasi crate |
| clock (2) | stub 0 (2027-2029) | exists-real in wasi crate (lib.rs:399-414 over `clock_time_get`) | blocked: needs a tick source substrate (rdtsc is in the asm table, `intrinsics.rs:2710`, but no TSC driver exists) | exists-real already; a wrapper would only duplicate it |
| sleep (1) | stub no-op (2031) | exists-real via `poll_oneoff` (lib.rs:417-419, wasi.rs:85-109) | blocked on the same tick substrate | exists-real already |
| env get/has (2) | stub null/false (2083-2085) | absent | blocked: no env/cmdline block substrate in the stub | blocked-on-named-import: `environ_get`/`environ_sizes_get` are preview1 but undeclared (`wasi.rs:44-56`) |
| print trio (3) | stub void no-op (2011-2017); stdout substrate twin -1 (2013) | exists-real under wasi names `rnx_wasi_println`/`_write` (lib.rs:116-134 over `fd_write`); `rnx_print_*` absent | blocked-on-named-substrate: a serial arm for `__rnx_stdout_write_all` in the stub io module (serial writer exists at 179-183); past it, the shaping half is portable-as-is | blocked-on-named-substrate: `__rnx_stdout_write_all` in the wasi crate over `write_bytes` (`wasi.rs:126-128`); past it, portable-as-is |
| pool depth (1) | stub flat 0 (2237); TLS substrate is a 256-slot array (`common.rs:1125-1164`) | absent (no `__rnx_tls_*` in wasi archive) | blocked-on-named-substrate: wrapper slot 910101 (`trampoline_lowering.rnx:4405-4412`) exceeds the array and would answer max(delta,0) per call, not the stub's flat 0 and not a nesting counter. Fix shape: keyed slot map in the freestanding TLS arm (hosted shape `common.rs:1120-1123`), then portable-as-is. A low reserved slot instead would collide with user threadlocals by construction | blocked-on-named-substrate: single-thread `__rnx_tls_load`/`__rnx_tls_store` statics in the wasi crate, then portable-as-is |
| io_pretty (1) | exists-real walker, colorless (1158-2006, 1893-1896) | absent; path A defines it from hosted `pretty.rs` when built | exists-real already; a wrapper would duplicate the Rust walker for no gain | blocked-on-named-substrate: the 10bc getters plus note tables over the wasi heap (absent today); `@std/wasi` printing does not use it |
| file handles (14) | stub 0/null/-1 (2033-2067) | absent | blocked on the fs substrate above; wrapper cell state also rides mutex 910102/910104 (`trampoline_lowering.rnx:6068-6086`) whose freestanding twin is a no-op (`freestanding_stub.rs:1059-1063`), safe only because spawn returns -1 (1129-1138) | blocked on the wasm fd imports above; single-threaded, so a no-op mutex twin is semantically fine there |
| net admission (3) | stub: starts -1, listener_bind C 0 (2259,2279,2287) | absent and capability-gated off: no Net facility (`target.rs:485-494`), `@std/net` rejected before link | permanent-no-form today: no NIC or loopback substrate; named revisit surface is a real `__rnx_reactor_adopt_fd` (stub twin -1 at 488) over a driver | permanent-no-form by design: preview1 has no sockets and the crate targets preview1 hosts on purpose (`wasi.rs:7-10`) |
| reactor binds (6) | stub -1 (359-410) | absent; path A stub -1 (`reactor_wasm.rs:138-190`) | permanent-no-form: wrappers are pure forwards to substrate entries whose twins already answer -1; linking them changes nothing | permanent-no-form (same; `poll_inline` false at `reactor_wasm.rs:13-15`) |
| reactor waits (4) | stub C 0 vs internal -1 (2263-2271 vs 556-570) | absent; path A internal -1 (336-358) | permanent-no-form (as binds) | permanent-no-form |
| reactor table reads (9) | stub -1/null (432-475) | absent; path A -1/null (212-255) | permanent-no-form (as binds) | permanent-no-form |
| parked waits (2) | stub -1 (477-485) | absent; path A -1 (257-265) | permanent-no-form (as binds) | permanent-no-form |
| permanent five (accept_start, handshake, tls recv/send binds) | stub -1 (604-606, 636-648, C 2294) | absent; path A -1 (183-190, 414-426) | permanent substrate everywhere (10bs verdict unchanged) | permanent-no-form |

There is no reactor on either target by design,
and the stub semantics say so plainly: every
admission returns -1 (freestanding C layer
excepted, above), waits answer 0 or -1 without
ever completing, and the wasm twin's
`poll_inline` is false so inline waits spin on
their own slices (10bs). A freestanding reactor
would be a new driver over a NIC substrate that
does not exist; a wasm reactor would need
preview2 tcp, which the wasi crate excludes on
purpose.

### Pocket verdicts (recorded before any code)

- Bundle panic_handler cfg widening: proven
  one-line on a scratch copy (above), but the
  file is `compiler/runtime/`, outside this
  slice's write bounds. Deferred with the exact
  patch and proof commands recorded; first
  candidate for the next runtime slice.
- Wasm `net_recv_array_impl` twin plus clock cfg:
  proven one-fn on a scratch copy, same bounds
  exclusion. Deferred, named.
- Pool depth freestanding slot strategy: needs
  the keyed TLS map in `common.rs` (runtime
  bounds) or accepts a semantics lie. Deferred,
  named substrate above.
- Print shaping on freestanding/wasm: needs the
  `__rnx_stdout_write_all` arms (stub io module,
  wasi crate; both out of bounds). Deferred,
  named.
- Cli gate extension to freestanding/wasm
  (`compiler/cli/src/cmd/build.rs:1473-1490`
  currently E108s everything but ELF Linux glibc
  x86_64/aarch64): rejected without a pocket
  proof. The wrappers import libc names
  (mmap, open, socket, clock_gettime in the
  three import blocks) that neither link
  provides (fully static none link at
  `build.rs:2195-2213` has no libc inputs; the
  wasm pack link at `mod.rs:250-265` rejects
  `-l` names with E108), so extending the gate
  today converts a clean E108 into link
  failures or stub-clobbering duplicates. No
  `trampoline.rs` change landed.

### Evidence

Bounded runs, all log files kept under
`target/10bv-out/`:

- Freestanding bundle, original code:
  x86_64-unknown-none exit 0, aarch64 exit 0
  (`freestanding-bundle-x86_64.log`,
  `freestanding-bundle-aarch64.log`); nm census
  of the x86_64 archive: 94/94 covered defined,
  `_start` defined.
- Bundle host+freestanding, original code:
  exit 101, one panic_handler error
  (`freestanding-bundle-host.log`); scratch copy
  with the cfg widened: exit 0 host and
  x86_64-none (`...-patched.log` pair).
- Wasm path A rustc replay: exit 1, sole error
  missing `net_recv_array_impl`
  (`wasm-archive-a2.log`); scratch copy plus
  twin: exit 0, 92/94 defined, clocks missing
  (census recorded in session output).
- Wasi crate (path B archive) build: exit 0
  (`wasi-crate.log`); llvm-nm census: of the 94
  covered names only clocks and sleep are
  present (real), the other 91 absent
  (`wasi-symbols.txt`).

No test suite ran: no pocket touched code, per
the tiered verification policy. The only tree
change in this slice is this README section.

### Closeout and remaining list

Stage B is closed (10bt). Remaining anywhere:
the abi tail in the parallel qwen arm; the two
proven runtime one-liners above (panic_handler
cfg, wasm twin plus clock cfg) for a runtime
slice; freestanding forms behind the named
substrates (TLS slot map, serial stdout arm,
vfs/ramdisk, NIC adopt) and wasm forms behind
the named wasi imports (fd/path/environ families
plus the stdout and TLS entries); the deferred
interpreter pocket from 10bu (pool-depth slot
sharing if in-process trampoline loading ever
lands); the pre-push gate; and user decisions
on targets. Recommended next slice: land the
two proven runtime one-liners in one small
runtime slice with the targeted builds above as
its proof, since they unblock host-side
freestanding checks and the path A archive that
every later wasm trampoline question builds on.

## Slice 10ch: depth>=1 symlink creation verified on a second preview1 host

Decision slice, no code change. Context is slice 10cg at HEAD
59bee891 (depth-aware absolute symlink target re-rooting in
`compiler/runtime/wasi/src/lib.rs`): absolute targets are stored
re-rooted at creation (leading slashes stripped, one `../` per
link-path component), relative targets verbatim, and depth-0
creation passes on Node. The open question from 10cg was whether
depth>=1 creation (stored targets that climb, such as
`../hello.txt`) is impossible on any preview1 host, or only
rejected by Node/uvwasi. Note there is no 10cg section in this
README at HEAD 59bee891; the 10cg context used here is the commit
message and the probe logs under `target/10cg-out/`.

Bounded runs only: every probe run was timeout-wrapped with
`TMPDIR` under `target/10ch-out/tmp`, scratch builds used
`CARGO_TARGET_DIR` under `target/10ch-out/`, no downloads.

### Host availability survey

Evidence: `target/10ch-out/logs/survey1.txt`, `survey2.txt`,
`survey3.txt`, and `cargo-offline-wasmtime2.log`.

| Candidate | Result |
| --- | --- |
| `wasmtime`, `wasmer`, `wasm3`, `wasmtime-cli`, `wavm`, `wasmedge` binaries | not found on PATH or in `~/.cargo/bin` |
| python `wasmtime` module | `ModuleNotFoundError` (existence check only) |
| cargo registry cache | only `wasi-0.11.1+wasi-snapshot-preview1` (guest bindings), `wasmtime-internal-core 48.0.2`, and `wasmtime-internal-jit-icache-coherence 48.0.2`. No `wasmtime`, `wasmtime-wasi`, `wiggle`, or `cap-std` crates |
| scratch crate depending on `wasmtime`/`wasmtime-wasi` 48, `cargo build --offline` | exit 101, `no matching package named wasmtime found` |
| rustup targets installed | includes `wasm32-unknown-unknown` and `wasm32-wasip2` (guest targets; no preview1 host) |
| Node | v26.14.0, uvwasi 0.0.23, uv 1.53.0 (the 10cg host, unchanged) |
| Deno | 2.9.9 stable. The `--unstable-wasi` flag no longer exists, but `node:wasi` imports and runs preview1 modules |
| Bun | 1.3.14. `node:wasi` imports and runs preview1 modules, with a read-through-symlink defect noted below |

So wasmtime itself is not available offline on this box. Deno and
Bun are available offline preview1 hosts through their `node:wasi`
compatibility surface, and both were probed. Their verdicts are
host evidence, not a wasmtime verdict.

### Probe method

The 10cg probe guest was adapted in scratch only
(`target/10ch-out/test/probe_deno.rs`): the `deferred_arm` cases,
which asserted the Node ENOTCAPABLE text, became `link_arm` cases
asserting creation success, the exact stored form, and
canonicalize equality. It was built the 10cg way (rustc to object
for `wasm32-unknown-unknown`, then `wasm-ld` with a freshly built
`libruntime_native.a`); the resulting module imports exactly the
same ten `wasi_snapshot_preview1` names as the 10cg probe
(`target/10ch-out/logs/probe_deno-imports.txt`). The same wasm was
then run under Deno, Node, and Bun with the 10cg `run.mjs`
harness (preopen at the sandbox root). A second small guest
(`probe_sub.rs` with `run_sub.mjs`) ran the parent-dirfd
equivalent: the preopen root is the `sub` subdirectory, so stored
targets that climb can escape the preopen itself.

### Verdicts per arm

| Arm group | Deno 2.9.9 | Node 26.14.0 + uvwasi 0.0.23 | Bun 1.3.14 |
| --- | --- | --- | --- |
| absolute target, link depth 1 (`/hello.txt` at `/sub/abssub`, stored `../hello.txt`) | accepted, stored and canon exact, reads body | rejected, `Capabilities insufficient` (ENOTCAPABLE) | accepted, stored and canon exact |
| absolute target, link depth 2 (`/a/b/absdeep`, stored `../../hello.txt`) | accepted, exact | rejected, ENOTCAPABLE | accepted, exact |
| relative link path, `//` link path, `/./` link path, `..` internal to target | accepted, exact | rejected, ENOTCAPABLE | accepted, exact |
| relative `../hello.txt` target at depth 1 | accepted, exact | rejected, ENOTCAPABLE | accepted, exact |
| dangling absolute target at depth 1 | created, stored `../no-such.txt`, canonize errors as on Node | rejected, ENOTCAPABLE | created, exact |
| root target `/` at depth 1 and 2 (stored `..`, `../..`) | accepted, stored and canon (`/`) exact | rejected, ENOTCAPABLE | accepted, exact |
| double-slash target at depth 1 | accepted, exact | rejected, ENOTCAPABLE | accepted, exact |
| depth 0 arms, planted twins, EEXIST and S301 arms | pass, as on Node | pass (10cg baseline) | pass except read-through below |
| sub-preopen trials (5): depth-1 absolute inside, depth-0, relative escape from preopen root, root target from inner dir, depth-2 inner | all accepted; the escape trials read the parent sandbox file and resolve `..` to the guest root, stored forms exact | only the depth-0 trial accepted; every climbing stored form rejected ENOTCAPABLE | all accepted with stored and canon exact; read-through text broken (see below) |

Full logs: `deno-probe_deno2.log` (ALL PASS, exit 0),
`node-probe_deno.log` (depth arms FAIL with the ENOTCAPABLE text,
everything else PASS), `bun-probe_deno.log`,
`deno-probe_sub.log`, `node-probe_sub.log`, `bun-probe_sub.log`,
and `deno-probe2.log` (the 10cg relative-form trial matrix: all
14 trials created under Deno).

Two host differences unrelated to depth are recorded for later
test writers. First, the empty-target errno word differs: Node
answers `Invalid argument`, Deno and Bun answer
`No such file or directory`; the caller-original message head is
the same. Second, Bun fails `read_text` through symlinks with a
host-side ENOENT against a cwd-joined path (`abs_root_reads`,
`planted_depth1_reads`, `planted_depth2_reads`). That failure also
hits depth-0 and host-planted links, so it is a Bun read-path
defect, not a re-rooting or depth effect. Bun creation evidence
(accept, stored form, canonicalize) is unaffected.

### Interpretation

The stored forms computed by the 10cg guest re-rooting are
accepted verbatim by two independent preview1 hosts (Deno and
Bun), with canonicalize and readback equality where the host read
path works. Node/uvwasi is the stricter outlier: its
`path_resolver` requires the normalized target to stay under the
fd's own path at creation time, so any climbing stored form is
ENOTCAPABLE there. Preview1 symlink creation semantics themselves
do not forbid climbing stored targets on the evidence available.
Wasmtime was not run (unavailable offline, above), so the claim is
bounded to the hosts actually probed. One Deno observation is
recorded without a decision attached: in the sub-preopen arm,
Deno resolved a `../hello.txt` link at the preopen root to the
parent sandbox file. That is the host's resolution policy for a
caller-requested relative target, the same stored form a hosted
or kernel creation would produce; guest re-rooting did not invent
the climb there.

### Decision

Options priced against the probe evidence:

- (a) Accept the Node/uvwasi limit. Depth>=1 absolute-target and
  escaping relative symlink creation fails on Node-hosted wasm
  products with the ENOTCAPABLE text; depth-0 creation works;
  resolution of host-planted climbing links already works on
  Node; hosted native and kernel/freestanding products are
  unaffected because the OS stores the target verbatim. Cost is a
  documented limitation on the Node-hosted path only.
- (b) Helper-symlink-hop workaround. Still rejected. It would add
  guest-visible intermediate links and readlink/canonicalize
  divergence on every host to work around one host, and the new
  evidence removes its premise: accepting hosts take the direct
  stored form exactly as computed.
- (c) Upstream uvwasi tracking. Recorded shape only (no network
  here): `path_resolver` rejects a normalized symlink target that
  climbs above the fd path at creation, where other preview1
  hosts accept it. Worth an issue when a network window exists;
  nothing should block on it.
- (d) Wasmtime CI-only verification. Deferred. It remains the one
  named host not yet run, and the scratch harness here is shaped
  to rerun under a wasmtime binary with a `--dir` preopen when CI
  gains one. It is a confirmation opportunity, not a decision
  dependency.

Recommendation: (a), with (c) recorded and (d) optional later.
Rationale: the first-class targets (kernel, freestanding, hosted
native) never see this limit, and Node-hosted wasm is the
dev-preview path. The guest computation is host-independent and
now proven exact on two further hosts, so changing it to satisfy
uvwasi would trade correctness on accepting hosts for one
host's creation-time rule.

No code change landed. The re-rooting in
`compiler/runtime/wasi/src/lib.rs` demanded no fix: accepting
hosts took the stored forms exactly as computed. Symbol census
unchanged: the freshly built archive filters to the same 128
`rnx_*`/`__rnx_*` names as the 10cg baseline with an empty diff
(`target/10ch-out/logs/census-diff.txt`). Only this README
section changed in the tree.

### Remaining wasm items and next slice

Unchanged by this slice, as named in the 10cg handoff: the
`print_val` walker on wasm, the path-A clocks, and chmod
(permanent, no preview1 import in the crate). Recommended next
slice: the `print_val` walker decision pocket (survey before
coding, following the 10bv pattern), since the symlink question
is now closed and the other two items are already decided rather
than open.

## Slice 10ci: wasm path-B print_val walker (decision recorded before code)

Decision first, code second, per the 10bv pattern. No modeled
rnx pocket is landed: `RtPrettyPlain` (10ac) already models
these decisions in rnx for the selfhost side, and the wasm
crate needs the Rust substrate itself, not a second rnx copy.
The walker is transcribed from the freestanding walker
(`freestanding_stub.rs` pretty mod, lines 1164-2012, and its
print_val twin at 2168-2214) onto path-B substrate, not shared
by inclusion: the freestanding crate has `alloc`, locks, and
the hosted collections heap, and the wasi crate has none of
those (no_std, no alloc, raw `alloc_bytes` heap). A transcription
keeps the freestanding walker untouched.

### Arm map (hosted print_val to path-B substrate)

The entry point keeps the hosted ABI shape the compiler and
native-c clients already use: `rnx_print_val(bits: u64, tag)` in
the wasi crate's u64-parameter convention (the tag is masked to
u32, as hosted). Output goes through `__rnx_stdout_write_all`
(10ca), which is `fd_write` on fd 1 in this crate. Two tag
vocabularies meet here and must not be conflated:

- Scalar tag argument (caller ABI). The compiler passes these
values (`any_box_tag` in `compiler/lir/src/lower/views.rs:4-14`:
I64/I8 0, Bool 1, F64/F32 2, Str 3, U64 10). Values 0-3 are
also this crate's own `TAG_INT/TAG_BOOL/TAG_FLOAT/TAG_STR`
(`heap.rs:22-25`), derived from the wasi source. Value 10 has
no heap or box meaning on wasm (the wasi `rnx_any_box` maps
only tags 0-3 to markers and returns the raw payload for any
other tag, `lib.rs` rnx_any_box); it is accepted only as the
scalar uint arm the caller ABI defines.
- Boxed markers (wasm heap vocabulary). `ANY_BOX_INT` 0b001,
`ANY_BOX_BOOL` 0b010, `ANY_BOX_FLOAT` 0b011, `ANY_BOX_STR`
0b100 under mask 0b111 (`heap.rs:27-32`), with membership in
the crate's box registry (`any_box_addr`, `heap.rs:621-627`).
There is no uint box and no inline scalar encoding on wasm:
markers 0, 5, 6, 7 are never boxes here, so a word carrying
one falls to the pretty arm (the hosted default-arm shape,
with the wasm marker set substituted). Hosted markers 5
(uint) and 6/7 (str variants) are not borrowed.

Arms, in order:

| Arm | Hosted/FS shape | Path-B substrate | Status |
| --- | --- | --- | --- |
| tag 0 int | signed decimal | `dec_i64` text into `__rnx_stdout_write_all` | landed |
| tag 10 uint | unsigned decimal | caller-ABI scalar arm only (above) | landed |
| tag 1 bool | bits nonzero | same | landed |
| tag 2 float | hosted integral `.1` rule, FS plain Display | path-B rule is plain Rust Display: `wasi::format_f64` is `format_args!("{value}")` (wasi.rs:633-639) and `write_value` already prints boxed floats through it (lib.rs:75-78). The walker formats through the same Display rule into its buffer without the 32-byte cap of `format_f64`, so long spellings (subnormals) survive. Integral floats print as `1`, `0`, `-0`; NaN any payload as `NaN`; infinities as `inf`/`-inf` | landed |
| tag 3 str | null for 0 bits, else lossy string bytes | lossy maximal-subpart through the crate buffer (`push_lossy` shape, as `rnx_print_str` already does here) | landed |
| default, bits 0 | `null` | same | landed |
| default, boxed | re-dispatch on `any_box_tag` payload | re-dispatch on the wasm markers above over `box_payload` (heap.rs:637-639): int/bool/float scalars, str box null for a 0 payload else lossy | landed |
| default, pretty | `pretty_any_colored(bits, 1)` | plain walker (color decision below), depth cap 3, cycle stack, output buffered then one `__rnx_stdout_write_all` call | landed, plain only |

### Pretty walker substrate map (FS walker call to path-B equivalent)

- `any_box_addr` / box payload: `heap::any_box_addr` +
  `box_payload` (registry-backed, no inline decode; wasm has
  no inline words). Equivalent.
- `heap_kind_of`: `heap::heap_kind` over the KINDS registry
  (`rnx_heap_track` note, `lib.rs:386-388`). Kinds 1-4 are
  the same numbers (`HEAP_ARRAY/STR/OBJ/ENUM`, heap.rs:34-37).
  An unrecognized tracked kind answers `<fn>`, as FS does.
- `arr_len`, `rnx_array_get(ptr, i, 8)`: `arr_len` and
  `array_get(..., 8)` in heap.rs. Equivalent for len-bounded
  reads.
- `array_kind_of`: the wasi `rnx_note_array_kind` is today a
  no-op stub (heap.rs:660-662 discards its arguments). The
  walker only uses presence (the stored kind is ignored
  there), and tracked arrays already arrive via `heap_kind`.
  Landed as storage in the same entry point (first-wins,
  like the other note tables) so the fallback arm ports
  faithfully; no new symbol.
- `enum_inst_of`: word at offset 8 with bit 63 set gives
  (enum index, variant at offset 16). Same compiler-emitted
  layout on wasm; transcribed with a bounds check (below).
- `rnx_obj_class`: absent on path B. Hosted reads the word
  at offset 8 (0 when bit 63 is set, the word is a box, or
  the pointer is not a plausible heap address,
  collections.rs:4219). Landed here as `rnx_obj_class(addr)`
  over the same offset-8 word with the box check against
  this crate's registry and a linear-memory bounds check in
  place of the hosted address plausibility checks. The
  walker uses the same helper internally.
- `type_name_get`: absent on path B. Hosted `rnx_type_name`
  answers the noted name or `Unknown` (collections.rs:4553).
  Landed as `rnx_type_name(idx)` over the new type-name
  table below, same fallback.
- `gmap_live_ptr` / `gmap_state().snapshot()`: no equivalent.
  There is no generic-map state on the wasm heap in this
  crate (no gmap entry points exist in lib.rs at all). The
  FS `Map`/`Set` arms are therefore not ported: a `Map` or
  `Set` object renders through the ordinary object arm
  (fields when noted, else `Name{...}`). Named gap, deferred
  with the gmap substrate itself; it affects only the pretty
  rendering of those two class names on wasm.
- `fmt_float_into`: the path-B Display rule above (this is
  the FS plain rule by coincidence of substrate, not by
  import: both crates format with `{value}`, the hosted
  integral `.1` rule is not applied on either).
- String building (`String` out): the crate's `ByteBuf`,
  flushed once through `__rnx_stdout_write_all`. The walker
  always renders plain (below), so the FS paint helpers take
  their identity branch throughout and are not transcribed.

Walker shape kept from FS: depth cap 3 (`...` at depth 3 in
array/obj/enum arms), the ancestor cycle stack (`<cycle>`),
`fmt_elem` kind dispatch for noted fields and enum payloads
(field kinds `int/bool/float/str/array/obj/enum:<aux>/any`,
anything else falls to `fmt_any`; FS has no `uint` field
kind and neither does this port), namespace rendering from
the noted descriptor, and the miss fallbacks: untracked word
with a class index but no noted fields answers `<unknown>`;
enum with no noted schema answers `Unknown`; object with a
class index but no noted fields answers `Name{...}` with
`Unknown` when no type name is noted. One wasm-only guard:
reads the FS walker would make through an out-of-linear-memory
word (a garbage `any` word) answer `<unknown>` here instead of
trapping the guest. Valid words are unaffected; the walker
keeps the FS/hosted precondition that `bits` is a real any
word.

### Note registries on path B

Today only `rnx_note_array_kind` exists (as the no-op above);
`rnx_note_fields/enum/namespace` and `rnx_note_type` are
absent, although LLVM codegen already calls all four when a
wasm product with classes is compiled (codegen mem.rs note
calls), so those products cannot link against this archive
today. The obj/enum/namespace walker arms need exactly these
tables, so they land here, mirroring the hosted/FS semantics:
first-wins inserts (a second note for the same key is
ignored, matching the hosted caches and the FS BTreeMap
inserts), null descriptors ignored, namespace descriptors
without `|` ignored. Storage is four fixed tables over the
crate heap holding verbatim copies of the descriptor strings
the compiler emitted (the same texts `pretty_field_desc` and
`pretty_namespace_desc` produce); the walker parses on each
render, so setter and walker cannot disagree on encoding.
The 10bc desc getters (`__rnx_note_fields_desc` and friends)
are not landed: no wasm consumer reads them (the section
below records them as deferred), and storing verbatim makes
the future re-encode a pure read of the same bytes.

Census additions are therefore exactly: `rnx_print_val`,
`rnx_note_type`, `rnx_note_fields`, `rnx_note_enum`,
`rnx_note_namespace`, `rnx_obj_class`, `rnx_type_name`
(the last two are the table getters the walker and codegen
both name). Zero losses against the 128-symbol 10cg baseline.

### Color decision

Plain only. The FS walker is colorless by construction
(`pretty_any_colored` forces `color: false`,
freestanding_stub.rs:1876-1881, and `__rnx_pretty_color_on`
answers 0), and this port keeps that shape. A preview1 tty
probe exists in principle (`fd_fdstat_get` filetype 2,
character device; the import is already declared in wasi.rs
for `open_rights`), but hosted color is not tty alone: it is
the env profile ladder plus a cached tty answer (10ah), and
no PTY host probe is available in this slice's bounds (Node
preview1 here is a pipe, which would only ever prove the
plain arm). Colored output on path B is deferred with its
profile substrate; the documented limit is that wasm
`print_val` never emits escape codes.

### Probe plan (10cb harness shape)

Guest under `target/10ci-out/` built like the 10cb/10cg probes
(rustc object for wasm32-unknown-unknown linked with
`wasm-ld` against the freshly built archive), run on Node
preview1 with stdout captured by redirect (print_val writes
fd 1 directly, so the harness compares the whole stdout byte
stream against the expected matrix adapted from the FS
print_val test in freestanding_stub.rs:2438): scalar int
MIN/MAX/edges, uint edges, bool, float spellings under the
path-B Display rule (integral, subnormal length, NaN
payloads, infinities, -0), str valid/empty/null/invalid
lossy, boxed int/bool/float/str including null payload, every
unboxed marker word reaching the pretty arm, array (empty,
mixed, self-cycle, depth cap), object (noted fields, unknown
class miss, unnoted-fields miss), enum (noted schema, unknown
schema miss), namespace descriptor, `<fn>` unknown-kind arm,
and the null words. A Deno spot-check runs the same module
if its node:wasi harness accepts it cheaply.

### Landed and verified

Files: `compiler/runtime/wasi/src/lib.rs` (the walker, the
note tables, and `rnx_print_val` after `rnx_print_i64`; the
existing `rnx_note_array_kind` now stores instead of
discarding), `compiler/runtime/wasi/src/heap.rs` (the no-op
array-kind stub replaced by a `mem_size` accessor for the
walker bounds guard), and this section. No shared file with
the hosted or freestanding runtimes was touched, so hosted is
unaffected by construction (the wasi crate is a detached
no_std crate with its own workspace).

Verification, all bounded under `target/10ci-out/` (logs,
census, and probe kept; the scratch cargo dir removed):

- Build: wasm32 release exit 0 (`logs/wasi-build2.log`,
  after a formatting-only pass over the new hunks; the crate
  carries pre-existing rustfmt drift outside them).
- Census against the 128-symbol 10cg baseline
  (`target/10cg-out/logs/symbols-after.txt`): exactly the
  seven additions named above, zero losses
  (`logs/census-diff.txt`, 128 to 135 defined
  `rnx_*`/`__rnx_*` names).
- Probe (Node preview1, stdout captured by redirect): 60
  cases byte-identical to the expected matrix
  (`probe/expected.txt`, md5
  `996213209377a195b24dc9e824c9ca47` for both files). The
  matrix adapts the FS print_val test shapes: scalar
  int/uint/bool edges, float spellings under the path-B
  Display rule (including the 326-byte subnormal and the
  309-digit 1e308, which pin the uncapped formatting), str
  null/empty/lossy, boxed arms for every wasm marker
  including the absent uint box (a raw `u64::MAX` word
  answers `<unknown>` through the pretty arm instead of
  trapping), arrays (mixed, empty, self-cycle, shared
  non-cycle, depth cap), objects (noted fields with type
  name, unnoted-fields `Unknown{...}`, unknown-class
  `<unknown>`, self-referential field cycle), enums (noted
  payload and unit variants, unknown schema), namespace
  rendering, tracked-string, and the `<fn>` unknown-kind
  arm. The same module under Deno 2.9.9 (node:wasi) is
  byte-identical too, which also confirms the plain-only
  color decision reads the same on that host.

Deferred, named: colored output (profile ladder plus a PTY
host probe); the `Map`/`Set` pretty arms (no gmap snapshot
substrate on path B; those classes render as ordinary
objects here); the 10bc desc getters
(`__rnx_note_fields_desc`, `__rnx_note_enum_desc`,
`__rnx_note_namespace_desc`, `__rnx_heap_kind`,
`__rnx_any_box_addr`) which no wasm consumer reads yet; and
the `write_value` placeholders behind `rnx_wasi_println`,
which are a separate entry point from `print_val` and keep
their `<array>`/`<object>` answers in this slice.

### Remaining wasm items and next slice

After this slice: the path-A clocks (wasm archive cfg fix,
already proven on a scratch copy in 10bv), chmod (permanent,
no preview1 import), the gmap substrate that Map/Set pretty
and any future generic-map product feature on path B would
need, and the color profile substrate if colored wasm
output is ever wanted. Recommended next slice: the two
proven path-A one-liners from 10bv (the `net_recv_array_impl`
twin and the clock cfg) in one small runtime slice, since
they unblock the path-A archive that later wasm questions
build on.

## Exec-memory pocket: anonymous executable mappings for the Mode C stencil JIT (landed)

Landed disposition, top-down:

1. `RtExecPocket` in `lib.rnx` (appended at end of file,
   additive) over a second `from native "c"` import block
   declaring `mmap`, `mprotect`, `munmap` (libc) and the four
   closure-invoke builtins (`rnx_closure_register`,
   `rnx_closure_new`, `rnx_closure_invoke0`,
   `rnx_closure_release`, Rust runtime). Pointers cross as Int
   per the 10ao convention; every foreign call sits in
   `unsafe { ... }` (E201 otherwise).

2. Two allocation shapes, both anonymous (`MAP_PRIVATE|MAP_ANON`
   = 34, addr 0, fd -1, offset 0):
   - `allocRw(size)` plus `protect(addr, len, prot)`: an RW
     mapping (prot 3) flipped to RX (prot 5) after the stencils
     are written, for W^X discipline. `protect` toggles both ways
     (3 <-> 5) so a patch window opens, gets written, and
     re-seals. This is the shape the landed stencil consumer
     uses: `ExecStencilPage` in `jit/execute.rnx` allocates RW,
     composes stencils, protects to RX to seal, and on replace
     opens an RW window, rewrites, and re-seals.
   - `allocRwx(size)`: one RWX mapping, prot 7 (R|W|E). Simpler
     on Linux x86_64: no protect toggle is needed to patch an
     immediate in place. Exposed as the alternative shape; the
     landed consumer does not use it.

   Sizes round up to 4096 (`pageRound`); the page size is fixed
   at 4096, verified on the VM via `getconf PAGESIZE`
   (`sysconf(_SC_PAGESIZE)` is the robust alternative if a target
   ever differs). Non-positive sizes return 0; `mmap` MAP_FAILED
   (-1) returns 0; `protect` on a null or bogus pointer or a zero
   length returns -1; `free` on 0 is a no-op.

3. Execute path: `call0(code, fid)` registers fid -> code in the
   substrate closure-code table (`rnx_closure_register`), builds a
   zero-capture box (`rnx_closure_new(fid, 0)`), invokes it
   (`rnx_closure_invoke0` -> `closure_call` in collections.rs,
   which transmutes the address to an `extern "C" fn() -> u64`
   and calls), then releases the box. A null code returns 0
   without invoking. Declaration quirk: the builtin signature
   table declares `rnx_closure_release` as returning i64 while the
   Rust function returns void; the rnx decl spells it `: Int` to
   match the table (E108 otherwise), which is ABI-harmless on
   x86_64 SystemV.

4. C-ABI exports (snake_case, private per the naming split):
   `__rnx_exec_alloc`, `__rnx_exec_alloc_rw`, `__rnx_exec_protect`,
   `__rnx_exec_free`, `__rnx_exec_call0`.

5. Census: five `direct` rows in `RtTrampolineMap` (sorted before
   the reactor-bind block), corpus `trampoline_corpus.txt` grown
   to 108 lines, direct count 9 -> 14; pins in
   `tests/trampoline_map.rnx` and `tests/trampoline_oracle.rnx`
   amended. The family has no Rust extern definitions, so it stays
   out of `RtForeignDecls`/`RtFsForeignDecls` (those record symbols
   with verbatim Rust signatures); the trampoline map is the
   census for a pure-rnx libc wrapper family, per the `rnx_io_*`
   precedent.

6. Proof (`tests/exec_pocket.rnx`, four tests, all green on the
   VM):
   - RWX shape: alloc 1 page, write `b8 2a 00 00 00 c3`
     (`mov eax, 42; ret`), call -> 42, patch the immediate to 7
     in place, call -> 7, munmap.
   - W^X shape: alloc RW, write the stencil, protect RX, call ->
     42, protect RW, patch to 7, re-protect RX, call -> 7.
   - Page rounding and PROT constants (1/2/4, page 4096).
   - Failure cases: zero and negative size return 0; 2^62 bytes
     exceeds user VA and returns 0 (MAP_FAILED, not a crash);
     protect on null/bogus/zero-len returns -1; call0 on null code
     returns 0.

Header verification against `/usr/include` on the VM (not from
memory): `mmap`/`munmap`/`mprotect` in `x86_64-linux-gnu/sys/mman.h`
(`mmap64` under `__USE_FILE_OFFSET64`), PROT_READ=1/PROT_WRITE=2/
PROT_EXEC=4 and MAP_ANONYMOUS=0x20 in `asm-generic/mman-common.h`,
MAP_PRIVATE=2 (matches the existing `RtStagebMmap` constants),
page size 4096 via `getconf PAGESIZE`. This closes the 10am note
that `mprotect` was verified but unused: `__rnx_exec_protect` is
its first consumer.

Closure-id reservation (Part 7). The substrate closure registry
(`collections.rs`) is a global `Mutex<BTreeMap<u64, usize>>` (fid ->
code address) plus a per-thread `CLOSURE_CODE_CACHE` that
`closure_code` consults first. `rnx_closure_register` overwrites the
global entry and invalidates no thread cache, so rebinding a live fid
dispatches stale on any thread that already cached it; the repro
(`tests/closureid_repro.rnx`) shows the same thread returning the old
page's result after a rebind while a fresh thread sees the new one.
`RtExecPocket` adds a reservation layer: `reserveFid()` hands out
monotonic fids (first is 1) that are never reused within the process
lifetime, synchronized through the `AtomicInt` fetch-add cell (the
`@std/sync` precedent), so each exec page keeps its own fid for its whole
life and there is no cross-page stale dispatch. Proofs in
`tests/closure_reserve.rnx`: two fresh fids and two pages interleave
correctly; reserves are monotonic and unique and a retired fid is not
re-handled-out; retire-then-invoke returns 0; 100 reserves across two
threads are all distinct; unreserved fids (zero, negative, past the
counter) are rejected.

Closure-id unregister (Part 8). The substrate gained an epoch-aware
`rnx_closure_unregister(fid)` (`collections.rs`): it removes the global
fid -> addr entry and bumps a `CLOSURE_REG_EPOCH` only on a real removal.
The per-thread `CLOSURE_CODE_CACHE` is now `(fill epoch, map)`;
`closure_code` keeps the lock-free fast path on an epoch-match hit and,
on an epoch mismatch or miss, refills from the global registry. So an
unregister invalidates every thread's cache lazily on its next lookup:
a retire-then-rebind dispatches the fresh address, and a retired fid with
no rebind hits the existing loud `unknown closure` panic. `retireFid`
tombstones the fid rnx-side (under the `Mutex`) and then calls the
unregister, tombstone-first so the rnx dispatch gate closes before the
substrate entry is reclaimed; `call0` rejects retired and never-reserved
fids with 0. The regression proof (`tests/closureid_repro.rnx`) shows the
same-thread rebind after retire->unregister returning the fresh page (222,
was stale 111 before the unregister), retire-then-invoke returning 0 via
the gate, and cross-thread convergence (main thread's stale cache
invalidated and a fresh thread both dispatch the fresh page). Leak bound:
the global registry holds one entry per live fid and retirement reclaims
the retired fid's entry; the per-thread cache is invalidated lazily, so
retired fids do not accumulate cache entries. The residual rnx-side leak
is the tombstone table, one Int per retire (~8 bytes plus array overhead),
never compacted, because `call0`'s `isRetired` gate needs it. The only
census-adjacent change is the `host_exports.txt` entry for
`rnx_closure_unregister` (verified by the `host_exports_match_runtime_source`
cargo test); like the other `rnx_closure_*` builtins it is not a
trampoline-map or foreign-decl row, so those censuses are unchanged.

HMR hot-swap slot table (Part 9). `RtHotSlot` mirrors the Cranelift JIT's
hot dispatch table (`compiler/cranelift/src/jit/mod.rs`): `reserveSlot()`
hands out monotonic, never-reused slot ids (AtomicInt fetch-add, namespaced
away from the exec pocket's cells); `publishSlot(slot, addr, fid)` stores the
code address and its reserved fid into per-slot AtomicInt cells (SeqCst
store, Release-equivalent-or-stronger; on x86_64 a pointer-width atomic
store/load is atomic, so a published address is never torn); `invokeSlot(slot)`
loads the published pair and dispatches through `RtExecPocket.call0(addr, fid)`;
`retireSlot(slot)` tombstones the slot and retires the current fid (substrate
unregister + epoch bump). A hot-swapped function is a new exec page plus a NEW
reserved fid published into the slot, so dispatch is always fresh (a new fid has
no stale per-thread cache entry). Ordering is publish-new THEN retire-old; the
caller quiesces (a per-slot in-flight counter tracks synchronous invokes;
`inFlight(slot)` exposes it) before retiring, and detached workers are the
caller's concern since the exec pocket has no residency token for them. The
hot-reload statics registry `RtHotStatics` is the pocket-side piece of
`intern_statics_for_reload`: a name -> Int cell registry allocated from
`rtSysAlloc` carrying state across reload per PLAN §4 (unchanged statics keep
their cell and value, reshaped statics are fresh zero-initialized, added
statics are fresh, removed statics are dropped). The actual static bytes and
the StaticLoad/StaticStore displacement patching are the consumer's (lane D)
concern. Proofs in `tests/hotslot.rnx`: publish v1 then hot-swap to v2 returns
42 with no stale; a concurrent invoke-during-swap loop yields only 41 or 42
(never torn); retire makes invokeSlot return 0 and loadSlot Err; 100 slot ids
reserved across two threads are unique; the statics carry rules hold. No new
foreign decls were added (AtomicInt/Mutex/rtSysAlloc/RtExecPocket all predate
this part), so the census is unchanged.

Residency tokens (Part 10). The exec pocket gains a per-fid residency counter
(the rnx twin of Cranelift's `JitEpoch.live` count, collections.rs:4698, and
`JitResidency` token, mod.rs:641): `enterResidency(fid)` / `exitResidency(fid)`
increment/decrement an `AtomicInt` cell (`518001000 + fid`), `residentCount(fid)`
reads it. `call0` auto-enters and exits around a synchronous dispatch, so a
synchronous invoke holds residency(fid) for the duration of the call. Detached
workers take the child's token on the spawning thread BEFORE the spawn (Cranelift's
model, collections.rs:4670-4697) via `enterResidency`, and `exitResidency` at the
worker's end. Counting unification: `residentCount(fid)` = synchronous `call0`
holds + detached spawn/worker holds; the Part 9 per-slot `inFlight(slot)` counter
is retained as the per-slot synchronous diagnostic (a distinct key, so no
double-count within either counter). Retire now drains residency instead of
requiring caller proof: `RtExecPocket.retireFidDrained(fid, timeoutMs)` and
`RtHotSlot.retireSlot(slot, timeoutMs)` sleep-spin (via `rnx_sleep_nanos`, 1ms
steps so `timeoutMs` maps to wall time) re-reading `residentCount(fid)` until it
reaches 0 or the timeout expires, then tombstone + `retireFid`; `timeoutMs < 0`
blocks until drained (Cranelift-faithful `Drop` semantics, mod.rs:331), and
`timeoutMs == 0` is an immediate non-blocking check. `RtHotSlot.retireSlotDrain`
is the blocking variant. This closes the Part 9 caller-quiescence gap: publish-new
then retire-old is safe while old invokes are in flight (they complete on the old
page, the drain sees count 0, then retire unregisters + epoch-bumps and the
caller frees the page). The drain loop is bounded: each iteration either lowers
the count or advances the slept-time toward the bound. Proofs in
`tests/residency.rnx`: a detached worker hold makes retire time out (Err, count
>= 1) then succeed after the worker exits, with invoke after retire returning 0;
an old-page dispatch completes on the old page (41) across a hot-swap while
retire-old times out then succeeds; a concurrent invoke-during-swap loop with
delayed retire cycles yields only 41 or 42 (bad = 0); timeout=0 is an immediate
Err when resident and Ok when drained. The only new foreign decl is
`rnx_sleep_nanos`, which is already in both `RtForeignDecls` and
`RtTrampolineMap`, so the census is unchanged.

Deferred, named: macOS `MAP_JIT` (the pthread JIT write-protect
toggle) and the Windows `VirtualAlloc` path; Linux x86_64 only in
this part, and the Mode C JIT layer should raise a loud E108 on
other targets. The stageb mmap cluster stays RW-only (prot 3);
this pocket is the first PROT_EXEC user. Stage-A posture held:
rnx logic over substrate, no Rust edits, no codegen/lir/frontend/
cli changes.

Exec-family arg dispatch (Part 11, trampoline burn-down). The exec pocket
exposed only the zero-argument `call0`; the arg-taking dispatch (reservation
gate + capture fill + closure invoke) was replicated outside the pocket in lane
D's `ExecStencilPage.__invokeMany` (jit/execute.rnx), which re-implements the
reserved/not-retired gate and the box capture fill. Part 11 folds that into the
pocket: `RtExecPocket.callMany(code, fid, args)` registers the fid, builds a
`ncaps = args.length()` box via `rnx_closure_new`, writes each u64 argument into
its capture slot (`box + 32 + i*16`; the tag at `box + 24 + i*16` stays zero from
`closure_new`, so `closure_args` passes the value through and `closure_call`
transmutes the entry to `fn(u64, u64, ...) -> u64`, delivering the arguments in
GP registers), brackets the invoke with the Part 10 residency enter/exit, and
releases the box. `__rnx_exec_call_many(code, fid, argv, argc)` is the raw-pointer
trampoline export (argv a u64 array, argc <= 8, null argv with args answers 0).
The map gains a sixth exec direct row, `__rnx_exec_call_many`, same closure-invoke
target and underlying as `call0`.

Census recount (from `RtTrampolineMap.all()` and the cli COVERED lists, after the
row addition): 109 map rows by shape - direct 15, lowering 58, reactor-bind 10,
stageb-libc 9, reactor-table 9, reactor-request 6, stageb-handle 2. Weakened set
unchanged at 94 (cli COVERED 5 + STAGEB_COVERED 8 + LOWERING_COVERED 81); every
weakened family is probe-proven drop-in (fs one-shot 34 in 10av/10aw, file handle
14 in 10be, reactor-table 9 in 10bq, reactor-bind 6 in 10bo, reactor-request 6 in
10br, stageb mmap 8 in 10ar/10as/10au, net trio 3 in 10bh/10bl, clock/sleep 3 and
env 2 in 10ax, print 3 in 10ba, io direct 4 plus io_pretty and pool_depth in
10ap/10bb/10bd). Direct unweakened grows from 9 to 10: the four by design (kill,
longjmp, _longjmp, rnx_process_kill, 10bt) plus the six rnx-native exec exports
(`__rnx_exec_alloc`, `alloc_rw`, `call0`, `call_many`, `free`, `protect`). The
exec family is not in any cli COVERED list - it is rnx-native over the substrate
closure builtins and mmap, not a substrate weakening - so the weakened count does
not move. Five rows stay permanent (`rnx_net_listener_accept_start`,
`__rnx_reactor_bind_accept`, `__rnx_reactor_bind_handshake`,
`__rnx_reactor_bind_tls_recv`, `__rnx_reactor_bind_tls_send`).

Delta and fix: the exec family's only convention gap was the missing arg dispatch
(`call0` alone, gate duplicated lane-side). `callMany` folds it, so the pocket is
the single source of the gated dispatch and lane D can drop its local helper. The
other exec deltas are deliberate and unchanged: `allocRwx`/`allocRw` answer 0 on
mmap failure (the `ExecStencilPage` `addr == 0` contract) rather than MAP_FAILED
-1; `protect` gates a null address or non-positive length to -1, matching
mprotect's EINVAL; `free` no-ops on a null address; `call0`/`callMany` answer 0
on the gated paths (null code, non-positive or unreserved or retired fid, more
than eight args) instead of the substrate's "unknown closure" panic, which is the
Part 7 reservation gate.

Proofs (`tests/exec_callmany.rnx`, 7 tests): zero-arg `callMany` matches `call0`;
one, two, three, and eight u64 arguments arrive in GP registers (rdi/rsi/rdx and
the stack slots, verified by arg-sum and arg7-return stencils); the gate arms
(null code, non-positive and negative fid, unreserved fid, retired fid, nine args)
all answer 0; the raw-pointer `__rnx_exec_call_many` export matches the pocket
`callMany` and its own gate arms; the residency bracket is balanced (a manual
hold survives a `callMany` dispatch and the count returns to the hold); and a
concurrent 200-iteration `callMany` loop on a shared page returns the same value
every time (bad = 0). Pins updated to the new census: `tests/trampoline_map.rnx`
(count 109, shifted indices, a `call_many` shape/target pin, dump 110 lines),
`tests/trampoline_oracle.rnx` (total 109, direct 15, classified sum 99),
`tests/trampoline_direct.rnx` (fifteen direct records), and the corpus fixture
`tests/trampoline_fixtures/trampoline_corpus.txt` regenerated to 109 lines with
the `call_many` row inserted after `call0`. No new foreign decl (the closure
builtins and mmap are already declared), so `RtForeignDecls` is unchanged.

Load-hardening of the Part 10 race loop. The first full-suite run with the new
exec tests came back 780/1: `concurrentRetireInvokeRaceLoop` (residency.rnx) hit
the substrate "unknown closure" panic and passed 3/3 in isolation. Under load main
races ahead of the contended worker and the immediate `retireFid` unregisters a
fid the worker is still mid-`call0` on (register -> concurrent unregister ->
invoke0 -> closure_code None -> panic); the delayed ring of 10 only guarantees a
*recent* invoke finished, not one lagging 10 cycles under contention. The retire
now goes through the Part 10 residency drain (`retireFidDrained(fidHistory[i-10],
1000)`), so an in-flight invoke of the retired fid holds residency until the
dispatch releases it and the retire waits instead of unregistering under it —
exactly what the residency tokens exist for. The loop stays fast (the drain
returns immediately when the old fid has no in-flight invoke).

Deferred, named: lane D's `ExecStencilPage.__invokeMany` can now be replaced by
`RtExecPocket.callMany` (a jit/ edit, lane D's concern, not landed here); the
substrate `rnx_closure_invoke_many`/`invoke1` builtins are not declared in the
runtime pocket (the capture-fill path through `invoke0` is what the dispatch
uses, so no new decl was needed).

## TLS-over-system-library pocket: blocking client over libssl (landed, Part 14)

`RtTlsPocket` in `lib.rnx` is a blocking TLS client that binds the system
OpenSSL (libssl/libcrypto) and libc sockets, distinct from the substrate's
rustls TLS (`native/tls.rs`, reactor-integrated over mio, exported as
`rnx_tls_*` and `__rnx_reactor_bind_tls_*`). The substrate rustls path stays
untouched; this pocket is the blocking surface for code that already holds a
raw fd. Reactor integration is a named follow-up (lane C/Future); this part is
the pocket primitive only.

Linking verdict: the pocket declares `from native "ssl"`, `from native
"crypto"`, and `from native "c"` (socket/connect/close). At JIT/test runtime
the substrate foreign resolver (`native/io.rs` `resolve_foreign`) dlopens the
library (`libssl.so`, `libcrypto.so`) and dlsyms each symbol, caching the
handle. There is no link-line dependency (`-lssl -lcrypto`), no Project.config
native dep, and no Rust substrate change; `from native "lib"` is resolved at
runtime the same way the exec pocket's `from native "c"` malloc/mmap are.
`SSL_set_tlsext_host_name` is a header macro over `SSL_ctrl`, so the pocket
calls `SSL_ctrl(ssl, SSL_CTRL_SET_TLSEXT_HOSTNAME=55, TLSEXT_NAMETYPE_host_name
=0, name)` directly.

API (all foreign calls inside `unsafe {}`, E201):
- `tlsClientConnect(fd, serverName) -> Int` handshake over an already-connected
  fd; builds a per-connect `SSL_CTX` from `TLS_client_method`, turns verification
  ON (`SSL_VERIFY_PEER` + `SSL_CTX_set_default_verify_paths`, plus an optional CA
  file via `SSL_CTX_load_verify_locations`), sets SNI, and returns a session
  handle (a malloc'd `{ ssl, ctx, fd }` block) or 0 on failure.
- `tlsRead(handle, buf, max) -> Int` and `tlsWrite(handle, buf, len) -> Int`
  return a positive byte count, or a negative Err kind: `WANT_READ -> -2`,
  `WANT_WRITE -> -3` (the kinds a reactor follow-up maps to its poll
  registration; a blocking fd never yields them), `SYSCALL -> -5`, clean EOF
  (`ZERO_RETURN`) `-> -6`, anything else `-> -1`.
- `tlsClose(handle) -> Int` shuts down (`SSL_shutdown`), frees the SSL and CTX,
  closes the fd, and frees the session block.
- `tlsLastError() -> String` formats the captured OpenSSL error code
  (`ERR_get_error` at the failure point, stored in an `AtomicInt` cell) through
  `ERR_reason_error_string`.
- Helpers: `tcpConnect(host, port)` (libc socket/connect over a dotted-quad
  host), `useCaFile`/`caClear`, `cString`/`readNulString`/`readBytes`/`allocBuf`/
  `freeBuf`, `sleepMs`.

Verification is ON for the client by default; an insecure no-verify mode is not
offered in this part. Proofs in `tests/tls_pocket.rnx` spawn a python3 TLS echo
server over a self-signed cert generated with openssl (CN/SAN = localhost) and
prove: handshake + byte-exact write/read echo; a wrong-CA handshake failing as
an Err (handle 0, `lastError` set) rather than crashing; a read on the closed
connection returning clean EOF (`-6`) rather than crashing; and the Err-kind
mapping. The runtime suite goes 781 -> 785 (four new tests), all green.

Census: no new substrate C exports. The pocket is pure rnx over libssl/libcrypto
and libc decls, like the exec pocket, so `RtForeignDecls`/`RtFsForeignDecls` and
the trampoline map are unchanged (no `__rnx_tls_*` export was added).

## TLS server pocket: blocking server counterpart over libssl (landed, Part 15)

`RtTlsPocket` gains the blocking server counterpart, same pocket discipline as
the client (pure rnx over libssl/libcrypto and libc sockets, dlopen-resolved at
JIT/test runtime, no link-line dependency). New decls: `TLS_server_method`,
`SSL_CTX_use_certificate_chain_file`, `SSL_CTX_use_PrivateKey_file` (with
`SSL_FILETYPE_PEM = 1`), `SSL_CTX_check_private_key`, `SSL_accept` (libssl), and
`accept`/`bind`/`listen`/`setsockopt` (libc). All verified present on the VM
(OpenSSL 3.5.5) via the headers and `nm -D` before binding.

API:
- `tlsServerContext(certFile, keyFile) -> Int`: builds a server `SSL_CTX` from
  `TLS_server_method`, loads the cert chain and PEM private key, and sanity-checks
  that the key matches the cert (`SSL_CTX_check_private_key`). Returns the CTX
  handle, or 0 on failure (`tlsLastError`).
- `tlsServerListen(port) -> Int`: binds a listening socket on 127.0.0.1:port with
  `SO_REUSEADDR` and listens(backlog 8); returns the caller-owned listening fd, or
  -1.
- `tlsServerAccept(ctxHandle, listenerFd) -> Int`: `accept`s one client on the
  listening fd, completes the handshake (`SSL_accept`, blocking), and returns a
  session handle `{ ssl, ctx = 0, fd }`, or 0 on failure.
- `tlsServerClose(ctxHandle) -> Int`: frees the server CTX (`SSL_CTX_free`).
- `tlsRead`/`tlsWrite`/`tlsClose` are shared with the client (same session handle
  type), proving client/server interop in both directions.

CTX/session ownership: the server CTX is owned by its handle and freed via
`tlsServerClose`; accepted sessions carry `ctx = 0` in the session block so the
shared `tlsClose` does not free the server CTX (the client's per-connect CTX is
still freed by `tlsClose`). OpenSSL refcount semantics make this sound: `SSL_new`
increments the CTX refcount, `SSL_free` decrements it, and `SSL_CTX_free`
decrements and releases at zero, so the CTX outlives every session until the last
`SSL_free` runs; `tlsServerClose` is safe before or after the sessions close.
Recommended order: close sessions, then `tlsServerClose`.

FD ownership: the listening fd is caller-owned (created by `tlsServerListen`,
closed by the caller with `closeFd` when done accepting); each accepted fd is
owned by its session and closed by `tlsClose`, matching the client precedent.
Client authentication is OFF (the server never requests a client certificate);
ALPN and the SNI servername callback are not in this part (named follow-up).

Proofs in `tests/tls_pocket.rnx` (per-port `/tmp` scratch, openssl self-signed
cert, no stray servers): pocket server <-> python3 ssl client echo byte-exact in
both directions; pocket client <-> pocket server loopback full-stack (two threads
in one process — the server worker accepts/echoes while the main thread runs the
client — byte-exact); wrong key file and missing cert failing as Err handle 0, not
a crash; accept on a closed listener fd failing as Err (a libc EBADF, so no
OpenSSL error is queued; the proof is the Err handle). The runtime suite goes
785 -> 790 (five new tests), all green.

Census: no new substrate C exports. The new decls are rnx-side `from native`
declarations, not substrate exports, so `RtForeignDecls`/`RtFsForeignDecls` and
the trampoline map are unchanged; no census pin needed updating (the full suite
passed without any pin change).

Reactor follow-up (design only): the substrate's `__rnx_reactor_bind_tls_*`
contract takes `(handle, task)` for recv/send and `(handle, task)` for handshake,
submitting a bound reactor op. A `RtTlsPocket` session integrates by registering
its accepted fd with the reactor's mio poll set and, on readiness, driving
`SSL_read`/`SSL_write`/`SSL_accept`; the session's `WANT_READ` (-2) / `WANT_WRITE`
(-3) Err kinds tell the reactor which edge to wait on, mirroring how the substrate
`TlsSession` pumps rustls over mio. The session block already carries the fd, so
a reactor handle can wrap it; the bind-row replacement would swap the rustls
`try_tls`/`retry_tls` pump for the pocket's blocking `SSL_read`/`SSL_write` driven
from the poll loop. Not landed here.

## TLS extensions: ALPN + SNI readback + mutual client auth (landed, Part 16)

`RtTlsPocket` gains three bounded extensions over the system OpenSSL, same pocket
discipline (pure rnx over libssl/libcrypto and libc decls, dlopen-resolved, no
link-line dependency). New decls verified on the VM (OpenSSL 3.5.5) via the
headers and `nm -D`: `SSL_CTX_set_alpn_protos`,
`SSL_CTX_set_alpn_select_cb`, `SSL_get0_alpn_selected`, `SSL_get_servername`,
`SSL_get_verify_result`.

### ALPN

The client offers a protocol list and reads back the negotiated protocol; the
server selects. Two facts drove the design, both verified on the VM:

- `SSL_CTX_set_alpn_protos` returns 0 on success here (not 1), and installs the
  protos either way — confirmed by a client handshake negotiating `h2` against
  `openssl s_server`. The pocket treats any non-negative rc as success.
- OpenSSL's server-side ALPN selection is callback-driven: with
  `SSL_CTX_set_alpn_select_cb` NULL the server does not select (the docs: "When
  cb is NULL, ALPN is not used"). A python ssl server selecting `h2` proves the
  server default selection works when a callback is present. The pocket server
  therefore installs a select callback.

The callback is a machine-code stencil (exec-pocket precedent), not a Rust
trampoline. `tlsServerSetAlpnSelectFirstProto(ctx)` mmaps an RWX page (the heap
may be NX, which segfaulted the first attempt), writes a 14-byte x86_64 stencil
matching the `SSL_CTX_alpn_select_cb_func` ABI `int (SSL*, const unsigned char
**out, unsigned char *outlen, const unsigned char *in, unsigned inlen, void
*arg)` (rdi=ssl, rsi=out, rdx=outlen, rcx=in, r8=inlen, r9=arg), and installs it
via `SSL_CTX_set_alpn_select_cb`. The stencil reads the first offered protocol's
length from `in[0]`, points `*out` at the name (`in+1`), stores `*outlen`, and
returns 0 (`SSL_TLSEXT_ERR_OK`), so the server accepts the client's first offer.
The stencil page is leaked (bounded: one per server CTX) because OpenSSL retains
the callback pointer.

API:
- `tlsClientConnectEx(fd, serverName, certFile, keyFile, protocols)` — full client
  connect; `tlsClientConnect` delegates to it with empty cert/key/protocols. The
  `protocols` list is offered via `SSL_CTX_set_alpn_protos` (length-prefixed wire
  buffer built in rnx); `certFile`/`keyFile` (PEM) are loaded on the per-connect
  CTX for mutual TLS.
- `tlsSetAlpnProtos(ctx, protocols)` — set the ALPN list on any CTX (server).
- `tlsServerSetAlpnSelectFirstProto(ctx)` — install the accept-the-client's-first
  select callback.
- `tlsSessionAlpnSelected(session)` — the negotiated protocol (client or server),
  via `SSL_get0_alpn_selected`, or "" if none.

### SNI readback

`tlsSessionServerName(session)` reads the SNI host name the client sent, via
`SSL_get_servername(ssl, TLSEXT_NAMETYPE_host_name=0)`, callback-free, readable
after accept. The client already sends SNI (the Part 14 `SSL_ctrl` host-name
set), so a pocket or python client's `serverName`/`server_hostname` is readable
server-side. The per-connection servername callback (virtual-hosting CTX switch,
`SSL_CTX_set_tlsext_servername_callback`, a macro over `SSL_CTX_callback_ctrl`)
would need a C->rnx callback trampoline and is a named substrate proposal.

### Mutual client auth (mTLS)

- `tlsServerRequireClientCert(ctx, caFile)` — opt the server CTX into client auth:
  `SSL_CTX_set_verify(SSL_VERIFY_PEER | SSL_VERIFY_FAIL_IF_NO_PEER_CERT)`
  (0x01 | 0x02 = 0x03) plus `SSL_CTX_load_verify_locations(caFile)`. A client
  with no cert, or a cert the CA does not verify, fails `SSL_accept`.
- The client presents its cert+key through `tlsClientConnectEx`'s `certFile`/
  `keyFile` (loaded on the per-connect CTX before `SSL_connect`).
- `tlsSessionVerifyResult(session)` — `SSL_get_verify_result` (0 = X509_V_OK),
  introspecting the peer cert verification on either side.

### Proofs (`tests/tls_pocket.rnx`)

Per-port `/tmp` scratch, openssl self-signed certs, python3 where interop is
proven, no stray servers:

| Test | Scenario | Result |
| --- | --- | --- |
| `tlsAlpnNegotiatedBothEnds` | pocket client offers [h2, http/1.1], pocket server callback accepts the first (h2); both ends read `h2`, byte-exact echo | PASS |
| `tlsAlpnPythonClientInterop` | python3 ssl client offers [http/1.1], pocket server callback accepts http/1.1; python reads the echo and its negotiated protocol, server reads SNI localhost | PASS |
| `tlsAlpnWireDump` | the length-prefixed ALPN wire buffer for [h2, http/1.1] is byte-exact | PASS |
| `tlsSniServerNameReadable` | pocket client sends SNI sni.example.test (distinct cert), server reads it back | PASS |
| `tlsMTlsCorrectClientCertAccepted` | client cert signed by the server's client CA accepted; both sides verify (X509_V_OK), byte-exact echo | PASS |
| `tlsMTlsMissingClientCertRejected` | client presents no cert; server rejects (accept-failed), Err not crash | PASS |
| `tlsMTlsWrongCaClientCertRejected` | client presents a cert the CA does not verify; server rejects, Err not crash | PASS |

The runtime suite goes 790 -> 797 (seven new tests), all green.

Census: no new substrate C exports. The new decls are rnx-side `from native`
declarations, so `RtForeignDecls`/`RtFsForeignDecls` and the trampoline map are
unchanged; no census pin needed updating (the full suite passed without any pin
change).

Reactor follow-up unchanged (Part 15 note): the session fd + WANT_READ/WANT_WRITE
kinds map onto the `__rnx_reactor_bind_tls_*` contract by registering the fd with
the reactor's mio poll set and driving `SSL_read`/`SSL_write`/`SSL_accept` on
readiness. The ALPN select callback is the one piece that would benefit from a
Rust substrate trampoline (a shim matching the OpenSSL callback signature that
invokes a registered rnx closure via the closure registry and writes the
out-params); the machine-code stencil is the no-substrate-change equivalent landed
here.

## SNI servername callback trampoline (landed, Part 17)

The Part 16 STOP-proposal lands: a Rust substrate trampoline gives the pocket
server per-connection SNI dispatch. When a client sends `server_name` during the
handshake, OpenSSL invokes the trampoline, which selects behavior through an rnx
closure registered in the closure registry.

### The trampoline

`__rnx_tls_sni_cb(ssl, alert, arg) -> c_int` (collections.rs host_items) matches
the OpenSSL servername callback ABI `int (SSL *ssl, int *ad, void *arg)`. `arg`
carries the rnx closure fid packed as a pointer-sized word. The shim:

- resolves the fid through `closure_code`; an unregistered or retired fid yields
  `SSL_TLSEXT_ERR_NOACK` (3) so the handshake proceeds without SNI selection
  instead of crashing inside `SSL_accept` (the loud-safe stale-fid path);
- reads the client's server name via `SSL_get_servername(ssl, TLSEXT_NAMETYPE_host_name=0)`
  through the same foreign resolver (`resolve_foreign("ssl", ...)`) the pocket's
  `from native "ssl"` decls use, so the handler never needs the libssl symbol;
- dispatches the handler through `closure_call` with `(ssl, alert, servername)`
  delivered in GP registers (rdi/rsi/rdx);
- clamps the handler's return word to a valid `SSL_TLSEXT_ERR` code (tls1.h:
  OK 0, ALERT_WARNING 1, ALERT_FATAL 2, NOACK 3); a return outside that set is
  clamped to NOACK.

Reentrancy: `closure_code` holds the registry mutex only for the map read and
`closure_call` holds no lock during the invoke, so a handler that re-enters the
registry cannot deadlock. The callback runs on the thread calling `SSL_accept`.

`__rnx_tls_sni_cb_addr() -> u64` returns the trampoline's address so the pocket
installs it as the CTX callback. Both are substrate exports (host_exports.txt).

### Pocket wiring

- `tlsServerSetSniCallback(ctx, fid)` installs the trampoline via
  `SSL_CTX_callback_ctrl(ctx, 53, cb)` (the `SSL_CTX_set_tlsext_servername_callback`
  macro) and the fid via `SSL_CTX_ctrl(ctx, 54, 0, fid)` (the
  `SSL_CTX_set_tlsext_servername_arg` macro). The fid must be registered with
  `rnx_closure_register(fid, handler_addr)` first.
- `tlsServerClearSniCallback(ctx)` resets cb and arg to NULL (handler-less
  behavior: SNI is still parsed and readable via `tlsSessionServerName`).

Handler convention: the closure receives `(ssl, alert, servername)` as Int and
returns an `SSL_TLSEXT_ERR` code. A handler can be machine code (the exec-pocket
precedent) registered under a reserved fid; the tests use a first-byte name
compare that returns OK for one name and ALERT_FATAL for another.

### Proofs (`tests/tls_pocket.rnx`)

| Test | Scenario | Result |
| --- | --- | --- |
| `tlsSniCallbackAcceptsAndRejectsByServerName` | handler accepts names starting with 'a'; python client `alpha.test` handshakes + echoes (server-side SNI getter reads it), `beta.test` is rejected by the server's fatal alert (accept-failed, python prints REJECTED), no crash | PASS |
| `tlsSniCallbackStaleFidNoack` | fid unregistered after install; trampoline returns NOACK, handshake proceeds, echo completes | PASS |
| `tlsSniCallbackGarbageReturnClamped` | handler returns 999 (outside the TLSEXT set); clamped to NOACK, handshake proceeds | PASS |
| `tlsSniServerNameReadable` | Part 16 regression: handler-less ctx still accepts and reads SNI | PASS |

Rust unit tests (collections.rs): unregistered fid returns NOACK; registered
handlers dispatch with return values 0/2 passing through and a garbage return
(0x1234) clamped to NOACK.

The runtime suite goes 797 -> 800 (three new tests), all green. tls filter 28/0.

Census: two new substrate exports (`__rnx_tls_sni_cb`, `__rnx_tls_sni_cb_addr`)
added to host_exports.txt; the `host_exports_match_runtime_source` pin passes.
The pocket reaches `__rnx_tls_sni_cb_addr` through a direct `from native "c"`
declaration (the `rnx_closure_register` precedent), so no `RtForeignDecls` /
`RtReactorBindForeignDecls` census class changes.

Freestanding: a loud stub (`__rnx_tls_sni_cb` returns NOACK 3, per tls1.h) keeps
the part 12/13 export parity. The freestanding feature check is pre-existing
broken on the host target (263 errors on the unmodified tree: the `alloc`/no_std
plumbing in `native/mod.rs` is a submodule inner attribute that does not take
effect); the stub itself is core-type-only and adds no errors. The none-target
check fails cross-compiling the `winnow` dependency, also pre-existing.

Reactor follow-up unchanged: the session fd + WANT_READ/WANT_WRITE kinds still map
onto the `__rnx_reactor_bind_tls_*` contract. The SNI trampoline is now a real
substrate shim, so a reactor-driven server can install it the same way.

## epoll poll-driver pocket (landed, Part 18, first slice)

`RtPollPocket` is the rnx-native readiness core over the libc epoll decls, the
first slice of the no-Rust endgame for the reactor substrate. The substrate poll
driver today is permanent Rust (`compiler/runtime/src/reactor.rs`): a dedicated
reactor thread owns a `mio::Registry` (mio-over-epoll) for life, fds/queues/
token_map/OpSlots are Rust-locked, and the TLS collapse binds there. This pocket
mirrors the substrate's observable contract over raw epoll.

### Substrate contract (surveyed)

| Aspect | Substrate (reactor.rs) | RtPollPocket |
| --- | --- | --- |
| Poller | `mio::Registry` (mio-over-epoll: epoll_create1/ctl/wait) | raw libc epoll decls |
| Trigger | level-triggered (mio maps Interest to EPOLLIN/EPOLLOUT, never sets EPOLLET) | level-triggered default; EPOLLET available per-add, not exercised |
| Wait | reactor thread loops on `registry.wait` (epoll_wait) | `pollWait(epfd, timeoutMs, maxEvents)` = one bounded epoll_wait |
| Wake | `mio::Waker` = an eventfd registered at token 0 | none needed for the readiness core (wait blocks directly) |
| Token | `TokenIndex` maps mio::Token (u32) <-> handle i64, with recycling | caller u64 token rides in `epoll_data.u64`, round-trips; no pocket-side map |
| Completion | `OpSlot::complete(result)` + condvar, task woken | follow-up: OpSlot dispatch maps token -> task |
| Cross-thread register | `registry.register` from any thread (mio serializes; epoll_ctl is kernel thread-safe) | `epoll_ctl` thread-safe kernel-side; no pocket lock |
| Single-poller | substrate-internal invariant (one reactor thread owns the Registry) | pocket allows any number of poll fds; caller contract documented instead |

Deltas stated honestly: the substrate's single-poller invariant is substrate-internal
(one thread owns the Registry lock for life); the pocket imposes no such invariant
— the kernel allows many epoll fds and concurrent `epoll_ctl`, so the pocket
documents the caller contract rather than enforcing one poller. The substrate's
eventfd waker exists to wake its blocking `registry.wait` from other threads; the
pocket's `pollWait` is a direct blocking call, so no waker is needed for the
readiness core (a reactor follow-up would add the eventfd wake).

### Struct layout evidence

`struct epoll_event` is `__EPOLL_PACKED` on x86_64 Linux (`sys/epoll.h`):
`{ uint32_t events; epoll_data_t data; }`. A sizeof/offsetof probe on the VM
confirms `sizeof = 12`, `events` at offset 0, `data.u64` at offset 4 (no 8-byte
padding). `putEvent` lays a u64 at offset 0 (events zero-extends into bytes 0-3,
zeros into 4-7) then a u64 at offset 4 (the full token in bytes 4-11). `pollWait`
decodes each event at stride 12: mask = low 32 bits of the u64 at `i*12`, token =
the u64 at `i*12 + 4`.

Constants (`sys/epoll.h`): EPOLLIN 0x001, EPOLLOUT 0x004, EPOLLERR 0x008,
EPOLLHUP 0x010, EPOLLONESHOT 1<<30, EPOLLET 1<<31; EPOLL_CTL_ADD 1,
EPOLL_CTL_DEL 2, EPOLL_CTL_MOD 3. `epoll_wait` chosen over `epoll_pwait` (the
substrate's mio uses plain epoll_wait; pwait's signal-mask path is not needed —
a stray EINTR is retried up to eight times inside `pollWait` so a bounded timeout
is not cut short).

### API

- `pollCreate() -> Int` — epoll_create1(0); fd, or 0 on failure (lastError errno).
- `pollAddFd(epfd, fd, events, tokenId)` / `pollModFd(...)` / `pollDelFd(...)` —
  epoll_ctl ADD(1)/MOD(3)/DEL(2); 1 on success, 0 on failure.
- `pollWait(epfd, timeoutMs, maxEvents) -> Array<Int>` — flat (token, mask) pairs
  `[t0, m0, t1, m1, ...]`; empty on timeout or error (lastError errno). Bounded:
  maxEvents caps the decode loop; EINTR retried up to eight times.
- `pollClose(epfd)` — close; 1 on success, 0 on failure.

Error reporting uses errno via `__errno_location` (cell 518000110, namespaced away
from the TLS and hot-slot cells); `lastError()` returns "epoll errno N".

### Proofs (`tests/epoll_pocket.rnx`)

| Test | Scenario | Result |
| --- | --- | --- |
| `pollReadReady` | socketpair read-end EPOLLIN, peer writes a byte; wait(1000) returns token 4242 + EPOLLIN | PASS |
| `pollWriteReady` | write-end EPOLLOUT on an empty socket; wait returns token 777 + EPOLLOUT | PASS |
| `pollTimeoutEmpty` | registered fd, no activity; wait(200) returns 0 events, wall measured ~200ms (150..900ms bound) | PASS |
| `pollModDisableEnable` | mod mask 0 disables EPOLLIN (pending byte not watched, 0 events); mod back re-fires it level-triggered | PASS |
| `pollDelFd` | del one fd; wait fires only the other token (200 absent, 300 present) | PASS |
| `pollCloseThenWait` | close the poll fd; wait fails as an Err (empty, lastError EBADF), not a crash | PASS |
| `pollConcurrentRegister100` | 100 fds registered from two threads on one poll fd (epoll_ctl kernel thread-safe); all 100 wait-visible | PASS |

ET is not probed: the substrate is level-triggered (mio never sets EPOLLET), so the
pocket aligns to LT and ET is named rather than exercised.

Suite: 800 -> 807 (seven new tests), all green. tls filter 28/0 unchanged.

Census: the new decls are rnx-side native-c (epoll/socketpair/write/read in libc,
the mmap precedent), not substrate exports. host_exports.txt, the trampoline map,
`RtForeignDecls` (io/clock cluster, count 15), and `RtSocketForeignDecls`
(substrate rnx_net_*/rnx_dns_* cluster, count 20) are unchanged; the census tests
pass without any pin update.

Reactor integration (follow-up design only): an OpSlot completion would map a
waited token to its task — the poll fd's epoll_data.u64 carries the token, the
reactor loop decodes readiness, performs the op (accept/recv/send/TLS pump), and
calls the task's OpSlot::complete(result), waking the task future. The pocket's
`pollWait` replaces the substrate's `registry.wait` as the readiness source; the
eventfd waker would wake a blocking `pollWait` from registering threads.

Files changed: `compiler/selfhost/runtime/lib.rnx` (epoll decls + RtPollPocket),
`compiler/selfhost/runtime/tests/epoll_pocket.rnx` (new), README. No Rust
substrate edits, no reactor wiring.

## Reactor op-loop pocket (landed, Part 19, first slice)

`RtReactorPocket` is the rnx-native reactor loop over `RtPollPocket`: a dedicated
poll thread owns one epoll fd per reactor handle, tokens cycle through task
completions, and an eventfd waker interrupts an idle `pollWait` for shutdown. This
is the first slice of the no-Rust endgame for the substrate reactor.

### Substrate loop semantics (evidence from reactor.rs)

The substrate reactor is a process-lifetime `'static` singleton (`current_reactor()`,
`&'static Reactor`). Its poll thread (`ensure_reactor_thread`, reactor.rs:1084)
loops on `state.poll.poll(&mut events, timeout)` — a `mio::Registry` poll
(epoll_wait) with a timeout capped at 100ms (reactor.rs:1560). Per iteration it
`drain_queue`s, then for each event skips `WAKE_TOKEN` (0), computes readiness
(readable/writable/read_closed/write_closed/error), and calls `retry_handle` ->
`process_pending` -> `try_request`, which performs the IO inline (recv/send/accept)
and then `req.slot.complete(result)` (OpSlot::complete + condvar notify) so the
task future wakes with the result. Cross-thread submission (`submit_op_bound`)
enqueues + `bind_task` + `wake_if_idle` (the eventfd waker). The waker is a
`mio::Waker` (eventfd) registered at token 0.

Deltas the pocket adopts, stated:
- The substrate performs the IO inline in the loop; the pocket delivers readiness
  to a per-token closure with `(token, mask)` and the task code performs the IO
  afterward. Level-triggered readiness means the data is already buffered, so the
  task's read does not block.
- The substrate singleton has no clean shutdown (no Drop-completes-pending path);
  the pocket adds one: `close()` completes pending (unfired) tasks with an
  INTERRUPTED marker (mask -1).
- Token allocation: the substrate recycles u32 `mio::Token` through a `TokenIndex`
  for bind-row compat; the pocket uses a monotonic u64 per reactor (AtomicInt
  fetchAdd, no recycling), token 0 reserved for the waker (mirroring WAKE_TOKEN=0).
  The pocket is a standalone substrate replacement, so monotonic u64 is acceptable
  and documented; bind-row interop is follow-up.

### Pocket design

- Thread ownership: `create()` spawns the poll thread via an inline closure
  `(): Int => RtReactorPocket.runLoop(handle)` that captures the handle, so each
  thread deterministically runs its own reactor's loop (no shared spawn queue, no
  handle/thread mismatch — an earlier shared-queue version joined the wrong thread
  and hit the 30s join timeout). The handle keeps the join handle; `close()` joins
  it.
- Wake path: `create()` registers the eventfd at token 0 (EPOLLIN). `close()` sets
  the shutdown flag and writes 1 to the eventfd, so an idle `pollWait` returns
  promptly with a token-0 event; the loop drains the eventfd and re-checks the
  shutdown flag. Termination argument: each iteration's `pollWait` is bounded
  (100ms), the shutdown flag is checked every iteration, and the wake guarantees an
  idle loop returns — the loop never waits forever after close.
- Completion: `deliver()` bumps a completion counter, records the last
  token/mask/task in atomic cells, and invokes the task's closure with
  `(token, mask)` on the poll thread. Closures are `fn(Int, Int): Void` stored per
  token; the call dispatches through the closure registry (verified cross-thread).
- Cell namespace: handle counter 518000299; per-reactor base 518002000 + handle*8
  (shutdown, token, completion, last token/mask/task), kept clear of the TLS,
  poll, hot-slot, and reactor-test cells so a high handle never aliases another.

### API

- `create() -> Int` — reactor handle (epoll fd + eventfd waker + poll thread), or
  -1 on failure.
- `registerFd(handle, fd, events, taskId, clo) -> Int` — register fd with the event
  mask; `clo: fn(Int, Int): Void` is invoked with `(token, mask)` on readiness.
  Returns the monotonic token (from 1), or -1.
- `wake(handle)` — write the eventfd to interrupt an idle loop.
- `close(handle)` — shutdown, join, complete pending tasks with INTERRUPTED (mask
  -1), close fds. Returns 1 on success, 0 on failure or double-close.

### Proofs (`tests/reactor_pocket.rnx`, bounded waits everywhere)

| Test | Scenario | Result |
| --- | --- | --- |
| `reactorReadReadyClosure` | socketpair read-end EPOLLIN; peer writes; the poll thread fires the closure with (token, EPOLLIN) | PASS |
| `reactorCompletionCells` | reactor atomic cells record the completion (counter, last token/mask/task); LT re-fire climbs the counter until the data is consumed | PASS |
| `reactorWakerInterruptsIdle` | idle reactor shuts down promptly: close() wakes the eventfd, loop exits, wall < 1s | PASS (0.34ms) |
| `reactorRegisterFromOtherThread` | a foreign thread registers a fd (epoll_ctl kernel thread-safe); the idle loop detects readiness via epoll_wait and fires the closure with no poke beyond the register | PASS |
| `reactorShutdownPendingFate` | a fd with no activity never fires in-loop; close() completes the pending task with INTERRUPTED (mask -1) | PASS |
| `reactorTwoIndependent` | two reactors keep independent tokens/partitions: readiness on A fires only A's closure | PASS |
| `reactorThreadLifetime` | close() joins the poll thread cleanly (no leak); double-close is an Err, not a crash | PASS |
| `reactorPromiseFulfillment` | the poll thread fires a closure that settles a Promise; the awaiter observes it (foreign-thread settlement is safe: acquireSync guard + scheduler signal/poke) | PASS |

Level-triggered note: an unread ready fd re-fires every loop iteration (the data
stays buffered), so the completion counter climbs per delivery until the task
consumes the data or the reactor closes — matching the substrate's LT model.

Suite: 807 -> 815 (eight new tests), all green. tls filter 28/0, epoll 15/0
unchanged.

Futures integration verdict: WIRED. The Promise pocket's settlement
(`fulfill`/`rejectWith`, or `PromiseWithResolvers.resolve`) is foreign-thread safe
— it takes an acquireSync guard, clears the task list, then `__rnx_sched_signal` +
`__rnx_sched_poke` — so the poll thread can settle a Promise and an awaiter's
`wait()` (which polls `_state` via `__rnx_sched_drain` / `__rnx_sched_wait_activity`)
observes it. `reactorPromiseFulfillment` proves the loop thread settling a Promise
the main thread awaits.

Census: no substrate exports (compiler/runtime untouched). host_exports.txt, the
trampoline map, `RtForeignDecls` (io/clock cluster, 15), and `RtSocketForeignDecls`
(substrate rnx_net_*/rnx_dns_*, 20) are unchanged. The new "c" decls (eventfd,
rnx_clock_monotonic_nanos, socketpair, write, read, epoll_*) follow the mmap
precedent (rnx-side native-c, outside any census class). Census tests pass within
the 815 suite without any pin update.

Bind-row replacement follow-up: the substrate's `__rnx_reactor_bind_*` rows
(RtReactorBindForeignDecls) map a handle/task onto the substrate reactor's
register/submit/complete path. A pocket-backed reactor would replace those rows'
underlying pump: `registerFd` onto the pocket's epoll fd, readiness delivery via
the per-token closure, and OpSlot completion via the task's Promise/future settle.
The token (monotonic u64) would carry the task id through `epoll_data.u64`, the
same role the substrate's TokenIndex handle plays. Not landed here.

Files changed: `compiler/selfhost/runtime/lib.rnx` (RtReactorState +
RtReactorPocket + eventfd/clock decls), `compiler/selfhost/runtime/tests/
reactor_pocket.rnx` (new), `compiler/selfhost/runtime/tests/epoll_pocket.rnx`
(clock decl import moved to lib), README. No Rust substrate edits, no reactor.rs
changes, no stdlib edits.

## Reactor IO ops (landed, Part 20)

`RtReactorPocket` now performs socket IO inside the poll loop, completing the
substrate reactor replacement core: accept, connect, read, and write tasks run
inline on readiness (the substrate model where `try_request` does recv/send/accept
inline and completes the OpSlot with a result, byte count, or error). Each op
settles a `Promise<Int>` and fires its closure once with `(token, code)`.

### Substrate op semantics (evidence from reactor.rs)

| Op | Substrate behavior (cite) | Pocket mirror |
| --- | --- | --- |
| Connect | On EPOLLOUT readiness, `take_error()` (SO_ERROR); error completes with the raw os error code, success with 0; NotConnected requeues (try_request, reactor.rs:1164-1190) | getsockopt(SO_ERROR): 0 fulfills 0, nonzero rejects with the errno |
| Read | One `stream.read()` per readiness, cap `min(max, MAX_CHUNK=65536)`; WouldBlock requeues (LT re-fires); error completes -1 (try_request, reactor.rs:1192-1245) | One `recv(fd, buf, min(max, 65536))` per readiness; n>0 fulfills n, n==0 fulfills 0 (EOF), EAGAIN re-arms, other errors reject |
| Write | Loop fills write_buf to `WRITE_BUF_CAP`, `flush_entry_write` loops `stream.write` until drained or WouldBlock; partial re-arms EPOLLOUT; completes with the total count once drained (try_request reactor.rs:1247-1277, flush_entry_write reactor.rs:363) | `send` from offset until flushed or would-block; partial keeps the op registered (EPOLLOUT LT re-fires) and continues from the offset; fulfills the total length once fully flushed |
| Accept | One `listener.accept()` per readiness; WouldBlock parks (LT re-fires); success registers the stream READABLE and completes with the stream handle (try_accept, reactor.rs:1282-1345) | One `accept4(listener, SOCK_CLOEXEC\|SOCK_NONBLOCK)` per readiness; fulfills the new nonblocking conn fd; EAGAIN re-arms |

OpSlot completion is idempotent (done flag, reactor.rs:59-89); the pocket mirrors
this with the `opKind == -2` done guard so level-triggered re-fires never
double-complete. Cancellation completes with -4 (reactor.rs:91-109); the pocket's
close-interrupt rejects pending ops with "interrupted".

### API added

- `acceptOp(handle, listenerFd, taskId, clo) -> Promise<Int>` — fulfills the new
  nonblocking conn fd on EPOLLIN readiness.
- `connectOp(handle, fd, taskId, clo) -> Promise<Int>` — fd has connect() in
  progress; fulfills 0 on SO_ERROR 0, rejects with the errno otherwise.
- `readOp(handle, fd, buf, max, taskId, clo) -> Promise<Int>` — one recv per
  readiness; fulfills the byte count (0 for EOF).
- `writeOp(handle, fd, buf, len, taskId, clo) -> Promise<Int>` — sends until
  flushed; fulfills the total length once drained, partial flushes re-arm.

`clo: fn(Int, Int): Void` fires once on completion with `(token, code)`: code is
the fulfilled value (byte count, conn fd, 0 for connect) or -1 for an error or
close-interrupt. A partial write fires only when fully flushed.

### Nonblocking and would-block

The pocket sets O_NONBLOCK (fcntl F_SETFL=4, O_NONBLOCK=2048) on every fd at op
register time, for both listener and stream fds, so the loop's recv/send/accept4
return EAGAIN instead of blocking the poll thread. Would-block (EAGAIN/EWOULDBLOCK,
errno 11) and EINTR (4) re-arm level-triggered without completing: the next
readiness continues. This is the retry mechanism — no edge drain loop is needed
because level-triggered readiness re-fires while the condition holds (state: the
substrate is LT, mio never sets EPOLLET).

Partial IO decisions, with evidence:
- Read: one recv per readiness, not a drain loop (substrate try_request Op::Read
  does a single `stream.read`, reactor.rs:1212/1227). The caller submits another
  readOp for the next chunk.
- Write: loops `send` until flushed or would-block, completing with the total count
  once drained (substrate flush_entry_write loops `stream.write` until the buffer
  is empty, reactor.rs:363-405; Op::Write completes with `req.max`, the total,
  reactor.rs:1250/1260). A partial flush keeps the op registered and continues from
  the offset on the next EPOLLOUT readiness.

One active registration per fd: re-registering an fd already on the epoll set uses
EPOLL_CTL_MOD (update mask + data token) rather than failing EEXIST. This supports
sequential ops per fd; concurrent read+write on one fd needs the substrate's
per-handle op queue and is follow-up.

### Connect completion

connectOp registers EPOLLOUT|EPOLLERR|EPOLLHUP. On readiness, getsockopt(SOL_SOCKET=1,
SO_ERROR=4): 0 fulfills 0 (handshake complete, including the kernel completing the
TCP handshake into the listener's backlog without accept() being called), nonzero
rejects with the errno (ECONNREFUSED 111 for a refused connect). EPOLLERR or
EPOLLHUP-without-EPOLLOUT on a write rejects (peer gone).

### Cancellation on close

close() completes pending (unfired) ops with INTERRUPTED: the promise rejects with
"interrupted" and the closure fires -1, dropping the op's IO state consistently
(opKind set to -2). This matches the part 19 fate (pending tasks complete INTERRUPTED)
extended to ops. Double-complete is impossible: the op is marked done (opKind -2)
before settling, and deliver ignores done tokens on level-triggered re-fires.

### TLS reactor integration (design note, not implemented)

The pocket TLS sessions (parts 14-17) are blocking-fd based. Nonblocking TLS maps
onto the read/write ops: SSL_set_fd on a nonblocking fd, then SSL_read/SSL_write
returning WANT_READ/WANT_WRITE (kinds from parts 14-17) driven by the loop. The
integration shape: a TlsRead op registers the session's fd for EPOLLIN and, on
readiness, calls SSL_read in the loop; WANT_READ re-arms EPOLLIN, WANT_WRITE arms
EPOLLOUT and drives a TlsWrite op (SSL_write in the loop), WANT_DONE completes the
promise with the byte count, other errors reject. The substrate bind_tls rows
(`__rnx_reactor_bind_*` for TlsHandshake/TlsRead/TlsWrite, reactor.rs Op variants
165-174) would need a pocket op per TLS kind carrying the SSL* handle, with the
loop performing SSL_read/SSL_write inline and settling the task's promise. The
handshake op would drive SSL_connect across multiple EPOLLOUT/EPOLLIN readinesses
(WANT_READ/WANT_WRITE). Not landed this part.

### Proofs (tests/reactor_ops.rnx, bounded waits everywhere)

| Test | Scenario | Result |
| --- | --- | --- |
| `reactorOpsAcceptEcho` | accept task fires on client connect; conn fd usable for echo via read/write ops ("ping" in, "pong" out) | PASS 6.7ms |
| `reactorOpsConnectSoError` | connect completes on the listener's accept queue (SO_ERROR 0 path), fulfills 0 | PASS 2.6ms |
| `reactorOpsReadChunks` | writer writes 3 chunks with delays; reader collects via sequential readOps, each getting one chunk's exact bytes | PASS 42ms |
| `reactorOpsWritePartial` | 200KB buf exceeds the socket buffer with a slow reader; write op completes the full count eventually, bounded | PASS 2.5ms |
| `reactorOpsConnectRefused` | no listener: rejects with ECONNREFUSED (111), not a hang | PASS 2.5ms |
| `reactorOpsClosePendingInterrupted` | close with a pending read op: promise rejects "interrupted", closure fires -1 | PASS 50ms |
| `reactorOpsDoubleCompleteGuard` | single completion per op: level-triggered re-fire ignored (opKind -2), closure fires once | PASS 102ms |

All 7 pass. Bounded waits: closure-set cells polled with a cap, promises awaited
only after the cell signals settlement (so wait() returns immediately), loop waits
timeout-capped (100ms pollWait), joins bounded.

### Adoption sites (follow-up, not landed)

The substrate `__rnx_reactor_bind_*` rows (connect/recv/send/recv_buf/send_buf/
accept) and the `rnx_net_*` sync APIs (rnx_net_connect_start/wait, recv_or_wait,
send_or_wait, listener_bind/accept_start/accept_wait) are the consumer surface.
A pocket-backed reactor would replace their underlying pump: bind rows register
the op onto the pocket's epoll fd, readiness delivery performs the IO inline, and
OpSlot completion settles the task's promise. The `rnx_net_*` sync wrappers would
park on the pocket op's promise. Consumers adopt later; no stdlib reactor/net
wrapper edits this part.

### Census

No substrate exports (compiler/runtime untouched). The new "c" decls (recv, send,
accept4, fcntl, getsockopt) follow the mmap/eventfd precedent (rnx-side native-c,
outside the RtForeignDecls io/clock cluster of 15 and the RtSocketForeignDecls
rnx_net_*/rnx_dns_* cluster of 20). No pin updates demanded; census tests pass
within the suite.

Suite: 815 -> 822 (seven new tests), all green. tls 28/0, epoll 15/0, reactor
filter 65/0 unchanged.

Files changed: `compiler/selfhost/runtime/lib.rnx` (RtReactorPocket IO ops:
registerOp/acceptOp/connectOp/readOp/writeOp/performOp, op-state arrays, MOD
fallback, close-interrupt; recv/send/accept4/fcntl/getsockopt decls; Promise
import), `compiler/selfhost/runtime/tests/reactor_ops.rnx` (new), README. No Rust
substrate edits, no reactor.rs changes, no stdlib edits.

## Reactor TLS ops (landed, Part 21)

`RtReactorPocket` now drives nonblocking OpenSSL sessions from the poll loop:
`tlsHandshakeOp`, `tlsReadOp`, `tlsWriteOp`. This is the bind_tls substrate
replacement core (pocket-side; the Rust bind rows are untouched). The session
block `{ ssl@0, ctx@8, fd@16 }` is borrowed by the reactor op and never freed
here; `tlsClose` ownership stays with the caller.

### Substrate vs pocket TLS

The substrate (compiler/runtime/src/tls.rs) is rustls-based: `pump_handshake`,
`conn.read_tls` + `process_new_packets`, `drain_plaintext`, `flush_tls` (tls.rs:141-217).
TlsHandshake completes 0 when the pump is Done; TlsRead completes the plaintext
count (ZERO_RETURN EOF completes 0); TlsWrite completes the total once drained.
The pocket uses system OpenSSL (SSL_connect/SSL_accept/SSL_read/SSL_write on a
nonblocking fd), which returns WANT_READ/WANT_WRITE across readinesses instead of
rustls's pump. The observable contract matches: handshake completes 0, read
completes the byte count (clean EOF completes 0), write completes the total once
flushed.

### API added

- `tlsClientSessionNew(fd, serverName, certFile, keyFile, protocols) -> Int` — client
  session block (SSL_new, SSL_set_fd, SNI) without SSL_connect; the reactor drives
  the handshake. Optional mTLS cert/key and ALPN, same as tlsClientConnectEx.
- `tlsServerSessionNew(ctxHandle, acceptedFd) -> Int` — server session block
  (SSL_new from the server CTX, SSL_set_fd) without SSL_accept; ctx = 0 marks the
  server side.
- `tlsHandshakeOp(handle, sess, taskId, clo) -> Promise<Int>` — drives SSL_connect
  (client, ctx != 0) or SSL_accept (server, ctx == 0) across readinesses; fulfills 0
  on completion.
- `tlsReadOp(handle, sess, buf, max, taskId, clo) -> Promise<Int>` — one SSL_read per
  readiness; fulfills the byte count, clean EOF fulfills 0.
- `tlsWriteOp(handle, sess, buf, len, taskId, clo) -> Promise<Int>` — SSL_write partial
  loop; fulfills the total length once fully flushed.

opKinds extended: 4 handshake, 5 tlsRead, 6 tlsWrite (alongside part 20's 0 connect,
1 read, 2 write, 3 accept). `opSsl` carries the SSL* handle; the handshake op carries
the session block in `opBuf` so performOp reads ctx to pick SSL_accept vs SSL_connect.

### Per-op state machines

- Handshake (kind 4): registered EPOLLIN|EPOLLOUT (5). Each readiness calls
  SSL_connect/SSL_accept once. rc == 1 fulfills 0 (done). SSL_get_error: WANT_READ (2)
  re-arms EPOLLIN via MOD, WANT_WRITE (3) re-arms EPOLLOUT via MOD (only the wanted
  interest stays armed, so no spin); SYSCALL (5) rejects -5; ZERO_RETURN (6) rejects
  -6; other (SSL_ERROR_SSL, e.g. wrong CA) rejects -1. OpenSSL's driver is resumable,
  so repeated calls across readinesses complete the handshake. Termination: completion
  or a terminal error; WANT progress is driven only by readiness events.
- TLS read (kind 5): registered EPOLLIN|EPOLLHUP (17). One SSL_read per readiness, cap
  min(max, 65536). n in 1..2147483647 fulfills the count; clean EOF (ZERO_RETURN)
  fulfills 0; WANT_READ re-arms EPOLLIN, WANT_WRITE re-arms EPOLLOUT; SYSCALL rejects
  -5; other rejects -1.
- TLS write (kind 6): registered EPOLLOUT|EPOLLERR|EPOLLHUP (28). SSL_write from opOff
  until flushed or would-block; partial re-arms per WANT kind and continues from opOff;
  fulfills the total length once fully flushed. EPOLLERR/HUP-without-EPOLLOUT rejects.
  The caller's buffer is used in place (no copy) and must outlive the promise, the same
  lifetime contract as part 20's writeOp.

### C int zero-extension

OpenSSL returns C int, zero-extended into rnx Int: a negative result (-1 etc.) lands
>= 2147483648. A successful SSL_read/SSL_write count is 1..2147483647; anything
>= 2147483648 or <= 0 goes through SSL_get_error, not fulfilled as a count. (The raw
recv/send ops are unaffected: they return ssize_t, i64, directly.) This was a real bug:
the client's final read fulfilled 4294967295 (=-1 zero-extended) as a byte count until
the range check was added.

### Err-kind mapping preserved (part 14)

The blocking tlsRead/tlsWrite map SSL_ERROR_WANT_READ -> -2, SSL_ERROR_WANT_WRITE -> -3,
SSL_ERROR_SYSCALL -> -5, SSL_ERROR_ZERO_RETURN -> -6, other -> -1 (lib.rnx:31773-31778,
helpers wantRead/wantWrite/syscallErr/eof/otherErr). The reactor ops preserve this:
-2/-3 are internal retries that re-arm and never surface to the promise; -5 (syscall),
-6 (EOF on handshake/write), and -1 (other) surface as the rejection. Clean EOF on a
read fulfills 0 (substrate ZERO_RETURN semantics); the blocking API surfaces -6 for the
same condition.

### Op-table serialization (race fix)

The op-table arrays (tokList, opKind, opBuf, opPromise, ...) are mutated by registerOp/
registerFd on the caller thread and read by the poll thread in deliver/slotForToken/
performOp. An Array realloc during a concurrent read is a use-after-free; the two-
reactor TLS echo crashed 5/6 runs before the fix. A per-reactor Mutex (id 518003000 +
handle, clear of the cell and test namespaces) now serializes the op-table access:
registerOp/registerFd lock around the token alloc + epoll add/mod + pushes; deliver
locks around the slot lookup + performOp; close locks the pending-op iteration after
the join (not across it, to avoid deadlocking with the poll thread's deliver lock).
6/6 runs pass after the fix.

### Session ownership and SNI

Reactor ops borrow the session handle (ssl, fd) and never free it; tlsClose (caller/
pocket-client API) frees the SSL, CTX, fd, and session block. Op completion does not
close the session except on the EOF/error paths per substrate semantics. The handshake
op triggers the SNI servername callback trampoline (part 17) on the poll thread; the
callback invokes an rnx closure via the registry, which dispatches lock-free during
invoke (established part 17), so reentrancy on the poll thread is safe.

### Proofs (tests/reactor_tls.rnx, bounded waits everywhere)

| Test | Scenario | Result |
| --- | --- | --- |
| reactorTlsEcho | two pocket reactors echo over TLS: both handshakes, client "ping" / server reads, server "pong" / client reads, byte-exact | PASS ~106ms |
| reactorTlsHandshakeSplit | handshake driven across multiple readinesses (WANT re-arms); both fulfill 0; client reactor logged > 1 delivery | PASS ~108ms |
| reactorTlsReadEof | server closes (close_notify); client read gets clean EOF (ZERO_RETURN), fulfills 0 | PASS ~119ms |
| reactorTlsWrongCa | client with no CA trust: handshake fails at cert verification (SSL_ERROR_SSL), rejects -1, not a hang | PASS ~128ms |
| reactorTlsClosePendingInterrupted | close with a pending tlsReadOp: promise rejects "interrupted", closure fires -1 | PASS ~127ms |

All 5 pass. Bounded waits: closure-set cells polled with a cap, promises awaited only
after the cell signals settlement, handshake polling capped at 4000ms, loop pollWait
100ms-capped.

### bind-row adoption note (follow-up, not landed)

The substrate bind_tls rows (`__rnx_reactor_bind_handshake` and the TlsRead/TlsWrite
bind rows, tls.rs:303+, Op variants reactor.rs:165-174) submit a Request with an OpSlot
bound to a task; the substrate pumps rustls (pump_handshake/read_tls/drain_plaintext/
flush_tls) and completes the slot. A pocket-backed reactor would replace that pump:
the bind rows register a tlsHandshakeOp/tlsReadOp/tlsWriteOp onto the pocket's epoll
fd, readiness delivery performs SSL_connect/SSL_accept/SSL_read/SSL_write inline, and
OpSlot completion settles the task's promise (or signals the task). The session block's
SSL* handle carries through opSsl, the role the substrate's rustls connection plays.
The `rnx_net_*`-style sync TLS wrappers (tls_connect_start/handshake_start/wait,
tlsReadOrWait/tlsWriteOrWait) would park on the pocket op's promise. Consumers adopt
later; no stdlib reactor/net wrapper edits this part.

### Census

No new foreign decls (SSL_accept/SSL_connect/SSL_read/SSL_write/SSL_get_error/SSL_new/
SSL_set_fd and the CTX functions were declared in parts 14-17). compiler/runtime
untouched. RtForeignDecls (io/clock, 15) and RtSocketForeignDecls (rnx_net_*/rnx_dns_*,
20) unchanged; no pin updates demanded. Census tests pass within the suite.

Suite: 822 -> 827 (five new tests), all green. tls filter 33/0 (28 + 5), reactor
filter 70/0, epoll 15/0. The pre-existing upgradedRegistryConcurrentWorkers test is
load-flaky under the full suite (passes in isolation and on re-run); not a regression.

Files changed: `compiler/selfhost/runtime/lib.rnx` (tlsHandshakeOp/tlsReadOp/tlsWriteOp,
tlsClientSessionNew/tlsServerSessionNew, opSsl state, performOp TLS branches with C
int zero-extension handling, per-reactor op-table Mutex), `compiler/selfhost/runtime/
tests/reactor_tls.rnx` (new), README. No Rust substrate edits, no reactor bind-row
changes, no stdlib edits.

## Reactor spawn/task scheduling (landed, Part 22)

`RtReactorPocket.spawnTask(clo)` queues a cooperative task to run on the reactor poll
thread between IO dispatches — the substrate scheduler equivalent for reactor-bound
work. Each task settles a `Promise<Int>` with the closure's return; a throwing closure
rejects its promise and the loop thread survives.

### Substrate executor semantics (evidence)

- Tasks are owner-bound: "a task runs only on the thread that registered it: drain
  takes just the calling thread's owner id" (scheduler.rs:219-224). The reactor thread
  is an owner (`bind_owner`, reactor.rs:1021).
- `signal_int(task, result, err)` pushes the task to its owner's ready queue and pokes
  the owner (scheduler.rs:734-753). OpSlot completion calls `signal_task` -> `signal_int`
  (reactor.rs:86-88), so a completed op wakes its bound task on the owner thread.
- `__rnx_sched_drain(max)` runs the owner's ready closures via `rnx_closure_invoke_many`
  then `rnx_closure_release` (scheduler.rs:812-841). The owner thread drains its queue.
- `poll_step` order: epoll_wait -> `drain_queue` (cross-thread submissions) -> per-event
  `retry_handle`/`process_pending`/`try_request` (reactor.rs:1564-1586). The pocket maps
  task execution to after the readiness dispatch and before the next wait: pollWait ->
  deliver/performOp -> one task drain.
- Pool panic fate: the substrate exec pool wraps `exec_pool_task` in
  `std::panic::catch_unwind` and on panic completes the task with "pool task panicked",
  worker survives (native/sync.rs:1009-1013). The selfhost `RtThreadPoolSim.poolRunOneFrom`
  mirrors it (lib.rnx:14546+, panicked flag -> taskComplete with "pool task panicked").

### spawn API and lifecycle

`spawnTask(handle, clo: fn(): Int) -> Promise<Int>`:
- The closure is a plain rnx `fn(): Int` stored in the task queue and invoked directly on
  the poll thread (part 19 closure-dispatch precedent); no fid registry is needed for heap
  closures. The closure's own `throws` signature (a throwing task is
  `(): Int throws => { throw ... }`) is preserved on the closure object.
- `RtReactorState` gained `taskCbs: Array<fn(): Int>`, `taskPromises: Array<Promise<Int>>`,
  and `taskHead` (FIFO cursor), guarded by the per-reactor lock (part 21 Mutex).
- spawnTask locks, pushes the closure + promise, unlocks, then wakes the eventfd so an
  idle `pollWait` (100ms cap) returns promptly. Returns the promise.
- Lifecycle: pushed at spawn, drained at execution (one per iteration), compacted when
  the queue is fully drained (`taskCbs`/`taskPromises` reset, `taskHead = 0`) to bound
  growth. rnx ARC manages the closure heap object; no manual fid leak.

### Ordering contract

The loop iteration is: `pollWait` (timeout 0 while the task queue is non-empty so the loop
spins to drain tasks; 100ms when idle) -> readiness dispatch (deliver/performOp for every
event) -> drain ONE queued task. Fairness bound: one task slice per iteration; IO
readiness is processed in full each iteration, so a long task queue drains one task per
iteration interleaved with IO, never starving readiness. Tasks execute FIFO (taskHead
cursor). A task spawned while idle is woken by the eventfd and runs without waiting the
full 100ms cap (measured < 50ms).

### Panic fate

A throwing closure's throw is deferred by the `fn(): Int` call site to a pending error
that would escape as uncaught. `drainTask` invokes the closure through `__invokeTask`
(a `throws` context, `static fn __invokeTask(clo: fn(): Int): Int throws { return clo(); }`),
so the pending throw surfaces at `__invokeTask`'s return and reaches `drainTask`'s
try/catch. The promise rejects with the thrown message and the loop thread survives; the
next task still runs. This mirrors the substrate pool's catch_unwind fate (task completed
with an error, worker keeps running).

### Close and spawn-after-close

`close()` interrupts the queued (unrun) tasks: each pending task's promise rejects with
"interrupted" (consistent with the part 19/20 pending-op INTERRUPTED fate), and
`taskHead` is advanced past the queue. Spawning on a closed reactor rejects with
"reactor closed", not a hang.

### Pool division (boundary, not merged this part)

Reactor tasks (`spawnTask`) are IO-cooperative, reactor-bound work driven by readiness on
the poll thread; they must never block the loop (a blocking task stalls every fd on that
reactor). Blocking/CPU tasks belong on the thread pool: the substrate exec pool
(native/sync.rs `exec_pool_task`, catch_unwind) and its selfhost model `RtThreadPoolSim`
(lib.rnx:13983+, with the panicked-flag taskComplete fate), or plain `Thread.spawn`
workers (@std/sync). The division: reactor = IO-cooperative async work interleaved with
readiness dispatch; pool = blocking/CPU work on worker threads. The two are not merged
this part; a consumer picks reactor tasks for IO-completion work and pool tasks for
blocking work.

A loud guard for loop-blocking tasks is not added this part: the contract is that reactor
tasks must not block, and a blocking task is detectable as a stalled reactor (the completion
counter stops advancing while the queue is non-empty), but in-flight misuse detection is
follow-up.

### Proofs (tests/reactor_spawn.rnx, bounded waits everywhere)

| Test | Scenario | Result |
| --- | --- | --- |
| reactorSpawnFifo | three tasks execute in spawn order (seq 1/2/3), each fulfilling its distinct return (11/22/33) | PASS 2.4ms |
| reactorSpawnIoTaskInterleave | a read-ready fd fires its op (seq 1) before the spawned task runs (seq 2) in the same iteration | PASS 2.4ms |
| reactorSpawnWakeFromIdle | spawn while idle: eventfd wake runs the task < 50ms (not the 100ms cap) | PASS 17.6ms |
| reactorSpawnPanicSurvival | throwing closure rejects with its message; loop survives; the next task still runs (return 99) | PASS 2.5ms |
| reactorSpawnClosePendingInterrupted | a blocking task runs (fulfilled 1); tasks queued behind it reject "interrupted" at close | PASS 120ms |
| reactorSpawnAfterCloseErr | spawn on a closed reactor rejects "reactor closed" | PASS 0.4ms |

All 6 pass. Bounded waits: done-cells polled with a cap, promises awaited only after the
cell signals settlement, loop pollWait capped (100ms idle / 0 while tasks queued), joins
bounded.

Loop audit: the task drain runs one task per iteration; the queue is finite per wake cycle
and compacts when drained; pollWait is capped; shutdown is checked each iteration. A
wedged loop test fails loud via the done-cell poll cap, not a suite hang. The throwing
task's throw is caught by drainTask's try/catch (via __invokeTask), so the loop thread
never dies on a task panic.

### Census

No new foreign decls (spawnTask uses the existing Thread/Mutex/Promise/closure machinery;
the eventfd decl landed in part 19). compiler/runtime untouched. RtForeignDecls (io/clock,
15) and RtSocketForeignDecls (rnx_net_*/rnx_dns_*, 20) unchanged. No pin updates demanded;
census tests pass within the suite.

Suite: 827 -> 833 (six new tests), all green. reactor filter 76/0, tls 33/0, epoll 15/0.

Files changed: `compiler/selfhost/runtime/lib.rnx` (spawnTask/drainTask/__invokeTask,
task-queue state on RtReactorState, runLoop task-drain point + zero-timeout-while-queued,
close task-interrupt), `compiler/selfhost/runtime/tests/reactor_spawn.rnx` (new), README.
No Rust substrate edits, no futures/scheduler pocket rewrites, no stdlib edits.

## Bind-row shaped pocket API (landed, Part 23)

Pocket equivalents of the substrate `__rnx_reactor_bind_*` rows: register an op under a
caller-provided task id; the loop's completion settles a task slot with the op's result
code; `bindWait(taskId, timeoutMs)` polls it. This is the adoption bridge for Stage B -
stdlib net could call the rnx pocket instead of the Rust `__rnx_reactor_bind_*` exports.
No stdlib/Rust rewiring this part.

### Substrate bind-row contract (evidence)

| Row | Signature | Return codes | Task completion value |
| --- | --- | --- | --- |
| bind_connect | (handle, task) -> Int | 0 submitted, -1 enqueue fail (reactor.rs:2297) | 0 connect success, -1 SO_ERROR path |
| bind_recv | (handle, max, task) -> Int | 0/-1 (reactor.rs:2306) | byte count n>0, 0 EOF, -1 error |
| bind_send | (handle, byte, task) -> Int | 0/-1 (reactor.rs:2315) | byte count 1, -1 error |
| bind_recv_buf | (handle, buf, off, len, task, timeoutMs) -> Int | 0/-1 (reactor.rs:2324) | byte count; deadline -3 |
| bind_send_buf | (handle, buf, off, len, task, timeoutMs) -> Int | -1 buf==0/OOB; task==0 -> direct code (n, -2 wouldblock, -1); task!=0: direct != -2 -> signal_int(task, direct), return 0; else enqueue 0/-1 (reactor.rs:2352) | byte count; deadline -3 |
| bind_accept | (handle, task) -> Int | -1 listener missing/closed; 0 on enqueue or inline try_accept completion (reactor.rs:2493) | new stream handle, -1 error |
| bind_handshake | (handle, task) -> Int | -1 !tls_live; 0 (tls.rs:304) | 0 done, -1/-5/-6 error |
| bind_tls_recv | (handle, max, task) -> Int | -1 !tls_live; 0/-1 (tls.rs:325) | byte count, 0 EOF, -1 |
| bind_tls_send | (handle, byte, task) -> Int | -1 !tls_live; 0/-1 (tls.rs:338) | byte count 1, -1 |
| bind_dns | (slot, task) -> Int | 0 slot exists (bind_task), -1 missing (reactor.rs:2517) | 0 resolved, -1 failure |
| cancel_task | (task) -> Int | -1 task <= 0; 0 otherwise (reactor.rs:2428) | slot cancelled -> result -4 |

Threading: bind rows run on any thread (`submit_op_bound` + `wake_if_idle`,
reactor.rs:1600-1618). Task completion: OpSlot::complete sets the result once (later
completions skip, reactor.rs:64), signals the bound task via `signal_int` when task > 0
(reactor.rs:86-88); `signal_int` removes the task from the pending set (scheduler.rs:736),
so a second signal for the same task returns -1 with no observable effect. Cancel:
OpSlot::cancel yields result -4 (reactor.rs:102); the try_request tombstone path returns
-4 (reactor.rs:1144-1151). Late-bind: bind_task on an already-done, non-cancelled slot
signals immediately (reactor.rs:46-57).

### Pocket API

`RtReactorTaskSlot` (global table, mutex 518003900, taken after any per-reactor lock):
`id`, `done`, `result`, `cancelled`. Mirrors OpSlot: settle-once, cancel -> -4.

- `bindAccept(handle, listenerFd, task) -> Int`
- `bindConnect(handle, fd, task) -> Int`
- `bindRead(handle, fd, buf, max, task) -> Int`
- `bindWrite(handle, fd, buf, len, task) -> Int`
- `bindTlsHandshake(handle, sess, task) -> Int`
- `bindTlsRead(handle, sess, buf, max, task) -> Int`
- `bindTlsWrite(handle, sess, buf, len, task) -> Int`
- `bindCancel(task) -> Int`
- `bindWait(task, timeoutMs) -> Int`

Each bind row: validate handle (bad/closed -> -1), ensure the task slot, register the op
via the part 20/21 machinery with the caller's task id, wake the reactor, return 0. The
substrate rows take `(handle, task)` where handle resolves to a conn-table entry; the
pocket has no conn table, so each row carries the raw fd (stated divergence). TLS rows
return -1 for a null session (substrate tls_live check). Completion settles the task slot
with the op's result code (byte count, conn fd, 0, -1, -4) at every performOp completion
point. `close()` settles pending bound ops' tasks with -1 (substrate socket-close fate,
reactor.rs:2009 take_handle_all -> complete(-1)).

Stated divergences: bindRead/bindWrite carry an explicit buffer (the pocket has no
internal recv buffer to fetch from, unlike substrate bind_recv/bind_send_buf); bindWrite
always queues (no direct-send fast path for task==0); bindWait returns -1 on timeout
(the substrate OpSlot::park_timeout loops until done, deadlines complete with -3,
reactor.rs:310; the pocket has no deadline machinery for bind ops).

### Double-bind behavior (pinned)

Each bind creates its own op slot (substrate creates a new OpSlot per row). Both ops
complete, but the task slot settles once: the first completion signals, later ones skip
(`__signalTask` skips a done slot, mirroring OpSlot::complete's early return and
signal_int's task removal). `bindWait` returns the first completion's result. Proof:
reactorBindDoubleBind (two fds sharing task 918; task settles 3 from fd1; fd2's op still
fills its buffer but the task stays 3).

### Cancel (bindCancel)

`bindCancel(task)`: task <= 0 -> -1 (substrate cancel_task). Otherwise mark the slot
cancelled with result -4 (OpSlot::cancel). A pending op for the task completes when data
arrives but its signal is skipped (slot already done), so bindWait returns -4 - the
substrate try_request tombstone path. Proof: reactorBindCancelBeforeReadiness.

### Adoption note (stdlib net call sites that would switch)

`compiler/stdlib/src/net/lib.rnx` (decl block lines 80-89, calls):
- connect: `__rnx_reactor_bind_connect(h, task)` line 213 -> bindConnect
- read: `__rnx_reactor_bind_recv(h, max_bytes, task)` line 262 -> bindRead
- readInto: `__rnx_reactor_bind_recv_buf(...)` lines 316, 366 -> bindRead
- direct send: `__rnx_reactor_bind_send_buf(..., 0, timeoutMs)` lines 402, 442 -> bindWrite
- accept: `__rnx_reactor_bind_accept(h, task)` line 667 -> bindAccept
- TLS handshake: `__rnx_reactor_bind_handshake(t, task)` line 802 -> bindTlsHandshake
- TLS read: `__rnx_reactor_bind_tls_recv(h, max_bytes, task)` line 856 -> bindTlsRead
- DNS: `__rnx_reactor_bind_dns(slot, task)` line 1096 -> GAP (pocket has no dns bind row)
- write helper: `__rnx_reactor_bind_send_buf(...)` line 1222 -> bindWrite
- writeByte: `__rnx_reactor_bind_send(h, byte, task)` line 1262 -> bindWrite
- TLS writeByte: `__rnx_reactor_bind_tls_send(h, byte, task)` line 1311 -> bindTlsWrite

`compiler/stdlib/src/webserver/lib.rnx` (decl line 68, call line 3191):
`__rnx_reactor_bind_recv_buf(...)` -> bindRead.

The completion-callback pattern (`task = __rnx_sched_register(done)` then bind row, net
lines 208-217, 258-266) maps to the pocket task slot: the caller provides the task id,
the loop settles it, bindWait polls it. The substrate `__rnx_sched_cancel(task)` on bind
failure maps to bindCancel.

After stdlib rewires, the substrate bind exports become dead: __rnx_reactor_bind_connect/
recv/recv_buf/send/send_buf/accept/handshake/tls_recv/tls_send (dns remains - pocket gap),
plus __rnx_reactor_cancel_task (-> bindCancel) and __rnx_reactor_bind_existing (trampoline
target for dns). Census impact: the bind rows are substrate foreign exports today
(RtReactorBindForeignDecls, 10 rows, weakened class). The pocket bind API is rnx-internal
(static methods, no new foreign decls), so the census is unchanged this part. The substrate
rows become removable only after stdlib rewires; census reclassification (weakened ->
direct/removable) is follow-up with parent sequencing. Stated honestly: no census change
this part.

### Proofs (tests/reactor_bindrows.rnx, bounded waits everywhere)

| Test | Scenario | Result |
| --- | --- | --- |
| reactorBindAccept | bindAccept settles task with conn fd on client connect; accepted fd carries a bindRead ("hi") | PASS 2.9ms |
| reactorBindReadMatchesReadOp | bindRead delivers the same count (5) and buffer content as a direct readOp | PASS 2.6ms |
| reactorBindWrite | bindWrite settles the task with the total flushed count (5); peer receives "world" | PASS 1.4ms |
| reactorBindTlsEcho | client<->server TLS echo through bind rows only: handshake both, write/read/write/read, "ping"/"pong" | PASS 127ms |
| reactorBindClosedAndBadHandle | closed reactor -> -1 for all rows; bad handle -> -1; null TLS session -> -1 | PASS 0.4ms |
| reactorBindDoubleBind | two fds sharing one task: task settles with the first completion (3); second op runs but signal skipped | PASS 31.6ms |
| reactorBindCancelBeforeReadiness | bindCancel before readiness -> -4; op completes later but task stays -4; unsettled task -> -1 timeout | PASS 62.8ms |

All 7 pass. Bounded waits: bindWait is timeout-capped, done-cells polled with a cap, loop
pollWait capped (100ms idle / 0 while tasks queued).

Loop audit: bind rows dispatch through the existing part 20/21 performOp re-arm paths
(EAGAIN re-arms LT, TLS WANT_READ/WANT_WRITE re-arm via MOD), one op completion per
readiness, task slot settles once. bindWait is bounded by timeoutMs. No new spin paths;
runLoop is unchanged this part (only performOp completion points, close, and new statics).
Termination unchanged: shutdown flag checked each iteration, close() wakes the eventfd.

### Census

No new foreign decls (the bind API is rnx-internal static methods over the existing
registerOp/wake/Mutex/Promise machinery). compiler/runtime untouched. RtReactorBindForeignDecls
(10 substrate bind rows) unchanged. No pin updates demanded; census tests pass within the
suite (reactorBindForeignDecl* tests green).

Suite: 833 -> 840 (seven new tests), all green. reactor filter 83/0, tls 33/0, epoll 15/0,
spawn 6/0.

Files changed: `compiler/selfhost/runtime/lib.rnx` (RtReactorTaskSlot, bind
statics/bindCancel/bindWait/__signalTask, task-queue state untouched, performOp task
signaling at every completion point, close task settle), `compiler/selfhost/runtime/
tests/reactor_bindrows.rnx` (new), README. No Rust substrate edits, no stdlib edits,
no futures/scheduler pocket rewrites.

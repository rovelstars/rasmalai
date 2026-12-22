# Runtime in rnx (Phase 10a)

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

This slice (10a) delivers the survey, the staging plan, the prerequisite
designs, and one byte-verified logic port (`json_scanner`). It makes no
Rust compiler or runtime edits.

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
3. P1 layout intrinsics (`sizeof`/`alignof`/`offsetof`). Smallest
   prerequisite, no IR or backend change. Unblocks stating header
   sizes in rnx (`STR_HEADER`, `Value` size assert, byte-buffer state).
4. P2 TLS statics, substrate-backed first (slot table in the Rust
   runtime), native TLS as a follow-up. Unblocks `native/sync`,
   `native/error`, `native/common` per-thread caches, `guard.rs`
   bounds cache, `json_tape` intern cache.
5. P3 `#[GlobalAllocator]` registration, reusing the existing
   `rnx_set_allocator` hook. Unblocks `native/common` arena/freelist
   logic and `native/collections` representations.
6. P4 `#[PanicHandler]` registration. Unblocks faithful `rnx_panic`
   routing and the `native/error` backtrace-adjacent paths.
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

## Recommended 10b slice

Port `json_tape.rs` core (tape construction/accessors and
`parse_tape`) over the 10a scanner, with the intern-key cache taken as
an explicit parameter object instead of the Rust `thread_local!`.
Fixture corpus from `parse_tape` over the same generated documents
plus error cases (depth limit, malformed numbers, unterminated
strings), comparing tape words and `JsonError` fields byte for byte.
That sets up `machine/builtin_json.rs` and proves the pattern on a
1,787-line module before any prerequisite work starts. In parallel,
P1 (layout intrinsics) is the right first prerequisite slice: it is
the only one with zero backend risk, and `string.rs`/`collections.rs`
header work cannot be specified precisely without it.

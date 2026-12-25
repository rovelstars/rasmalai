---
title: "Toolchain CLI"
description: "One-binary rnx commands today, planned pipeline stage subcommands, memory and job flags, and current selfhost emitter coverage."
section: "Toolchain and Diagnostics"
icon: "Terminal"
---

# Toolchain CLI

One binary, `rnx`, handles checking, running, building, testing, formatting, linting, and documenting projects. The unified `rnx build` command runs the full pipeline in memory on the default path. Separate stage subcommands expose each stage directly: `lower` exists today, and `opt`, `emit`, and `link` are planned, so scripts, editors, and external build tools can invoke the stages they need.

The current driver reports version `0.5.1`, and the standard library pin shipped in the tree uses the same version. This page lists the core CLI verbs from the toolchain specification alongside their current status, explains the `--memory-cap` and `--jobs` controls, and summarizes what the in-house x86_64 code generator builds today. For manifest syntax, profiles, sysroots, and cache pruning details, see [Project and Toolchain](/manual/16-project-and-toolchain).

## Commands: existing vs planned

The table below distinguishes commands that exist today from commands that are planned. Planned commands are not available in current releases.

| Command | Purpose | Status |
| --- | --- | --- |
| `rnx build [--debug] [--lib] [--emit-obj] [--target T] [--jobs N] [--memory-cap N] [--mesh] [PATH]` | Run the full build pipeline in memory and emit a binary, library, or object. `--release` is accepted (hidden and deprecated; builds are optimized by default) and `-O` / `--opt-level` is hidden, defaults to `1`, and accepts `0` or `1` today. The specification design form `-O0..3` and `--format F` are not driver flags yet. | Exists |
| `rnx build --dev --watch [PATH]` | Dev loop using a copy-and-patch stencil JIT with HMR reload. (Note: `rnx dev` exists today using Cranelift.) | Planned |
| `rnx run [PATH] [-- args]` | Compile in memory and run once using the JIT, with no link step. | Exists (Cranelift today; stencil JIT planned) |
| `rnx repl` | Interactive JIT shell. | Exists (Cranelift today; stencil JIT planned) |
| `rnx check [--package P]` | Run lexer, parser, module, and type checks with no codegen. Early-cutoff hashing is part of the planned cache design. | Exists |
| `rnx test [PATH]` | Run `test fn` blocks. Distributed test sharding under `--mesh` is planned, not available today. | Exists |
| `rnx fmt` | Format `.rnx` source files. | Exists |
| `rnx lint` | Run static checks over `.rnx` source files. | Exists |
| `rnx doc` | Generate API documentation under `target/doc` (or serve with `--serve`). | Exists |
| `rnx lower IN.rnx -o OUT.lir` | Emit versioned LIR text for external frontends and tools. `-O` / `--opt-level` defaults to `1` and accepts `0` through `3`. `--target` accepts only `x86_64-unknown-linux-gnu` today; other valid triples fail loudly with `E108` until the LIR dump takes a target descriptor. `--entry` defaults to `Main`. | Exists |
| `rnx opt IN.lir -O2 -o OUT.lir` | Run the ownership-aware optimizer as a standalone stage. | Planned |
| `rnx emit IN.lir --target T -o OUT.o` | Run the backend only to emit an object file from LIR. | Planned |
| `rnx link OBJ... -o OUT [--format elf\|macho\|pe\|wasm]` | Run the in-house linker as a standalone CLI over object files. | Planned |
| `rnx mesh status\|workers\|tx` | Inspect distributed build status, peers, and transfers. (`rnx node` and `rnx build --mesh` exist today; see [Distributed Builds](/manual/26-distributed-builds).) | Planned |
| `rnx cache status\|prune\|gc\|verify` | Inspect and prune content-addressed and local caches. The specification lists `cache stats\|prune` as new; the current driver uses `status` in place of `stats`. | Exists |
| `rnx doctor` | Check toolchain environment, target packs, cache state, linker, and registry reachability. | Exists |

Target triples passed to `--target` select one built-in target descriptor. Use the full triples from the descriptor table, such as `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `wasm32-unknown-wasi`. The specification examples use short names such as `x86_64-linux-gnu` and `wasm32-wasi`; those are shorthand, not accepted `--target` values today. One exception is the LIR text header, which is hard-coded as `lir 1.0 target=x86_64-linux-gnu` until the dump takes a target descriptor.

## Quick examples

Each transcript below is an illustrative example of command shape and output. Timing numbers and counts are examples, not benchmark guarantees for your machine.

### Build

Example cold build, warm rebuild, and cross-target build (illustrative output modeled on the toolchain SRS):

```console
$ rnx build -O1 --target x86_64-unknown-linux-gnu ./app.rnx -o app
  parse   12.0 ms | lower 9.0 ms | opt 2.1 ms | emit 41.0 ms | link 18.0 ms
  total 96 ms | peak 210 MB | 1,204 units (1,198 cache hits)

$ rnx build -O1 --target x86_64-unknown-linux-gnu ./app.rnx -o app
  total 11 ms | peak 180 MB | 1,204 units (1,204 cache hits)

$ rnx build --target aarch64-unknown-linux-gnu ./app.rnx -o app-arm64
```

To opt in to distributed builds of missing cached products on a trusted LAN, add `--mesh` and an explicit memory cap:

```console
$ rnx build --mesh --memory-cap 24GB ./app.rnx -o app
```

See [Distributed Builds](/manual/26-distributed-builds) for what `--mesh` sends over the network and when it falls back locally.

### Run

`rnx run` compiles in memory and prints program output only. It does not echo the integer returned by `Main`.

<!-- rnx-example: fragment CLI-only example; the program runs through rnx run, not the standalone checker -->
```rnx
fn Main(): Int {
    println!("Hello from hello!");
    return 0;
}
```

Example output (illustrative):

```console
$ rnx run
Hello from hello!
```

Pass arguments to the program after `--`:

```sh
rnx run src/main.rnx -- --port 8080
```

### Test

`rnx test` runs `test fn` blocks in the project and prints its report at the end of the run. Per-test lines are grouped by file, and the run ends with a `tests:` summary line:

```console
$ rnx test
src/main.rnx
  ✓ addsUp  1.23 ms
  ✓ handlesEmpty  0.87 ms
  ✓ roundtripUtf8  2.41 ms

tests: 3 passed, 0 failed in 4.51 ms
```

Test names and timings in the example are illustrative. The summary form is `tests: <passed> passed, <failed> failed` in milliseconds, with a `, <skipped> skipped` segment added when any test is skipped.

## Memory and concurrency flags

Two flags control resource usage during a build. Both are accepted by `rnx build`, `rnx run`, `rnx test`, and `rnx bench`:

- `--memory-cap <bytes>` (or `RNX_MEMORY_CAP`) sets the memory budget for the build. By default, the budget derives from physical RAM: `min(50% of total RAM, 8 GiB)`. The CLI help writes the same ceiling as `8GB`, and the fallback is `4GB` when RAM size is unreadable. Values are bytes, or a `K` / `KB`, `M` / `MB`, or `G` / `GB` suffix (1024-based, case-insensitive). Binary suffixes such as `GiB` are not accepted by the current parser.
- `--jobs <n>` (or `RNX_JOBS`) sets the worker count. Today the default is available parallelism. The specification design defaults from both CPU cores and the active memory budget; that budget-aware defaulting is planned, not yet in the driver.

Both settings can also be stored in `Project.config` under `profiles.<mode>` as `memory_cap` and `jobs`. Precedence is: explicit CLI flag, then process environment, then `profiles.<mode>`, then `profiles.default`, then the built-in default.

## Planned: stage subcommands

> [!NOTE]
> `lower` exists today. `opt`, `emit`, and `link` are **planned**. The `lower` row in the table above is the current implementation; everything below describes the planned stages.

The planned stage subcommands expose the same in-process pipeline stages as standalone commands:

- `rnx lower IN.rnx -o OUT.lir`: lowers `.rnx` source to versioned LIR text (`lir 1.0 target=x86_64-linux-gnu`).
- `rnx opt IN.lir -O2 -o OUT.lir`: runs the static optimization pipeline (reachability, inlining, escape/SROA, local cleanups, ownership finalization) and writes optimized LIR.
- `rnx emit IN.lir --target T -o OUT.o`: compiles LIR to a target object file without running the linker.
- `rnx link OBJ... -o OUT [--format elf|macho|pe|wasm]`: links object files into an executable, library, or WebAssembly module using the in-house linker.

Planned staged invocation (the `opt`, `emit`, and `link` steps are not runnable today):

```sh
rnx lower ./app.rnx -o app.lir \
  && rnx opt app.lir -O2 -o app.opt.lir \
  && rnx emit app.opt.lir --target wasm32-unknown-wasi -o app.o \
  && rnx link app.o --format wasm -o app.wasm
```

In the planned design, each stage reads the same data formats used by the in-memory `rnx build` path, so scripts using Ninja, Make, or Bazel will not need a separate compiler implementation.

## What the selfhost codegen backend builds today

Today, default `rnx` builds still use host fallback backends: LLVM 23 for release/AOT builds and Cranelift 0.135.2 for dev JIT (`rnx run`, `rnx repl`, `rnx dev`, `rnx test`).

Alongside those host backends, the repository includes an in-progress selfhost backend (`compiler/selfhost/codegen`, x86_64 SysV assembly-text emitter). It turns a selfhost LIR `Module` into GAS intel-syntax assembly that `cc -c` assembles and links against `libruntime_native.a`. It is **not wired into the default `rnx build` path yet**, and any unsupported instruction fails loudly with `E108` naming the instruction and class.

### Supported in the x86_64 selfhost emitter today

- Constants (`Int`, `UInt`, `Bool`, `Null`, `Str`, and `F32`/`F64` float bit patterns) and `Copy` / scalar same-width `Cast` (plus proven concrete object moves, borrowed parameter upcasts with retaining copy or terminal retain, and `Any`-to-`Any` copies).
- Integer arithmetic, bitwise ops, shifts, comparisons, `Neg`, `Not`, and div/mod with explicit zero-divisor trap and `INT64_MIN / -1` guard.
- Scalar `F32`/`F64` arithmetic, comparisons, negation, `Fma` (via libm `fma`/`fmaf`), and SSE2 `FloatToInt`/`IntToFloat` conversions with saturation and unsigned `U64` support.
- Strings (`Concat`, `ToStr` for `I64`, `I8`, `U64`, `Any`, `F32`, `F64`).
- Objects (`ObjNew` with runtime metadata tracking), concrete scalar field access, and proven heap field loads and stores (including defer functions and qualifying multi-block and loop shapes).
- Enums (`EnumNew`, `EnumTag`, `EnumPayload`) for scalar and admitted heap payloads (`String`, object, admitted array, enum, closure).
- Arrays (`ArrayNew`, `Push`, `Len`, `Get`, `Set`) for 8-byte scalars, packed `F32` (4-byte stride), `String` elements, nested arrays, and `Any` elements.
- Calls: direct calls, checked throwing calls with `BrErr`, `Throw`, and in-function `Rethrow`, indirect closure calls (`ClosureNew` with `Int`, `I8`, `Bool`, `String`, closure, `F32`/`F64`, object, and admitted-array captures), `Call Dyn` dispatch on `Any` receivers, interface dispatch via runtime class ID switch, and SysV scalar foreign calls from libc/libm (including stack spill past register arguments).
- Flat tuple and range signatures up to seven slots.
- `GenRef` (`GenRefOf`, `GenRefGet`, `GenRefInvalidate`, `GenRefEmpty`) including `GenRef` returns, thread spawn/join, thread-pool submits, and parallel ranges.
- `Defer` and `RunDefers` for nested straight-line bodies.
- `Instr.Assert` (condition check plus uncaught `Throw` path).
- `Switch` over integers, enums, `Is` decisions, and integer `Range` arms.
- `AddrOf`, `StaticLoad`/`StaticStore`, `PtrLoad`/`PtrStore` (non-volatile), and ELF `section`/`align` plus `asmExport` renaming.

### Still deferred in the x86_64 selfhost emitter

These shapes are not emitted by the selfhost backend yet and fail loudly with `E108`:

- Object-element arrays, typed `ArrayPop` (the `__rnx_array_pop` builtin shape works), and `Any` enum payloads.
- Vector/SIMD instructions (`VecNew`, `Splat`, `Extract`, `Insert`, `VecArith`, `Unary`, `Dot`) and `Vec` signatures, plus `RangeLo`/`RangeHi`/`RangeStep`, `Stride`, and `Extract` (the LLVM path rejects these too).
- `InlineAsm`, `StackAlloc`, and `ObjNewArena`.
- `Instr.Panic` (`PanicIf!` lowers to `Throw` and is supported).
- Checked foreign calls, `Pointer`/`Any` foreign parameters, native libraries outside libc/libm, and foreign calls inside defer bodies.
- Checked indirect closure calls, closures inside defer bodies, and `Any`/`U64`/`Null`/decayed-`this` captures.
- Defer bodies that contain terminators, checked calls, or asm labels.
- Heap field loads and stores outside the proven shapes above.
- Volatile pointer loads/stores, general ARC dispatch, `naked` functions, per-function target features, and Mach-O/PE section syntax.

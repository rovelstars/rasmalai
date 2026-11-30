---
title: "The 15-Minute Systems Crash Course"
description: "Memory, dual-engine builds, SIMD, and FFI for experienced systems engineers."
track: "fast-track"
---

# The 15-Minute Systems Crash Course

You already ship systems code. Here is the whole model, densely.

## Memory: deterministic reclamation

ARC by default. The compiler inserts atomic retains/releases; non-escaping
arguments pass as borrows with no traffic. Cyclic edges use `GenRef<T>`
generational handles (`.get()` yields `null` after the owner frees).
Intentional strong cycles opt out per field with `#[Allow(CyclicReference)]`
plus manual clearing. Destructors synthesize recursively; locals drop at scope
end. Raw pointers and C-ABI calls live in `unsafe {}` only.

## Builds: two engines

The dev loop runs on the Cranelift JIT: `rnx run` executes with no AOT
step, and `rnx check` answers with no codegen at all. For a native artifact
there are two build modes, and both are charted on the homepage. The `dev`
mode is `rnx build --debug`, which emits an unoptimized object with native
debug info. The `rel` mode is `rnx build`, which runs LLVM `-O3` over
per-function sections and links with section garbage collection. The chart
reads `/api/benchmarks` at runtime. The monthly
`.github/workflows/benchmarks.yml` job measures the suite on the first of the
month (cron `0 0 1 * *`) and also accepts `workflow_dispatch`; it posts the
snapshot to that API. `benches/data/benchmarks.json` is the harness scratch
file, and git ignores it by design.

```sh
rnx run sim.rnx            # Cranelift JIT, no artifact
rnx build --debug sim.rnx  # unoptimized AOT build, charted as dev
rnx build sim.rnx          # optimized AOT build, charted as release
```

## SIMD: lanes, not intrinsics

`Vec4f` is a 128-bit value type with no heap allocation and no ARC traffic.
Construct it, combine it with plain operators, read lanes back out. Vectors
cross function boundaries as params and returns on all three backends:

```rnx
import { Vec4f } from "@std/simd";

fn dbl(v: Vec4f): Vec4f {
    return v * Vec4f.splat(2.0);
}

println!(dbl(new Vec4f(1.0, 2.0, 3.0, 4.0)).get(2));
```

## C-ABI: headers in, symbols out

`rnx build --lib` compiles top-level `export fn` items to C-ABI wrappers in a
static archive plus a `<basename>.h` header, with no binding generator, wrapper crate, or build script:

```sh
rnx build physics.rnx --lib
```

Integers, floats, bools, and `String` (as `const char*`) cross the boundary.
Anything else in a `pub` signature fails with `E108`.

## Diagnostics and tooling

One binary: `check`, `run`, `build`, `test` (per-test timings, tree-hook
failure boxes), `bench`, `lint --fix`, `fmt`, `doc --json`, `lsp`,
`explain <code>`. Errors render as tree-hook codeframes with `▲` pointers
and `got:`/`expected:` lines.

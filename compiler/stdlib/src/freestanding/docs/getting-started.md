---
title: Getting started with @std/freestanding
description: Write a pure compute program for a none target with only foundation names ambient.
section: Getting started
order: 10
---

# Getting started with @std/freestanding

You do not import this package. A build with `--target x86_64-unknown-none` or `--target aarch64-unknown-none` selects it as the prelude, so the foundation names are already in scope in every file.

## Copy this

Save it as `src/main.rnx` in a project that lists a none target, then build with that target:

```rnx
fn Main(): Int {
    let xs = [40, 2];
    let total = xs.reduce<Int>(0, (acc: Int, x: Int): Int => acc + x);
    return total;
}
```

That returns `42` without printing, reading a clock, or touching the environment. On a none target the build still needs a target pack for the runtime archive, so a build without one installed stops at the pack check with `E124` before it writes any output. The compiler front end accepts the program either way, which is the point of the smaller prelude: pure computation no longer fails at `@std/time` for a `clock` capability the target never claimed.

## What stays gated

Importing `@std/time`, `@std/io`, or `@std/log` in the program still fails with `E108` naming `clock`, `console`, or `log`, because the none descriptors declare only `alloc`. `RnxHost` from `@std/env` is ambient here, as in the stock prelude. Reading arguments or variables through it calls the runtime `env` shims, so it needs the same target pack as any other runtime call.

```rnx
fn Main(): Int {
    let host = new RnxHost();
    return host.args.length();
}
```

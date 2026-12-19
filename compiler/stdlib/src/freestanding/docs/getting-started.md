---
title: Getting started with @std/freestanding
description: Write a pure compute program for a none target with only foundation names ambient.
section: Getting started
order: 10
---

# Getting started with @std/freestanding

`@std/freestanding` is the prelude selected for `x86_64-unknown-none` and `aarch64-unknown-none`. In scope, with no import: the foundation catalog from `@std/foundation` (`Int`, `Float`, `String`, `Array`, `Map`, `Result`, and the rest), `RnxHost` from `@std/env`, and a `Date` catalog stub with no members. Deliberately absent: `Date` from `@std/time`, the promise types from `@std/async`, the print family from `@std/io`, and the log family from `@std/log`, because none descriptors declare only the `alloc` capability.

## Pure computation

Pure code needs no clock, console, or log package, so it builds here without failing at a capability the target never claimed:

```rnx
fn Main(): Int {
    let xs = [40, 2];
    let total = xs.reduce<Int>(0, (acc: Int, x: Int): Int => acc + x);
    assert(total == 42, "total");
    return 0;
}
```

That checks the total is `42` and returns 0, without printing or touching the environment. A build still needs the target pack for the runtime archive; without one it stops at the pack check with `E124`.

## What stays gated

Naming `@std/time`, `@std/io`, or `@std/log` in a program still loads that package, and the capability gate rejects it with `E108` naming `clock`, `console`, or `log`. There is no silent substitute:

```rnx
fn Main(): Int {
    let host = new RnxHost();
    return host.args.length();
}
```

`RnxHost` is ambient here as in the stock prelude. Reading arguments through it calls the runtime `env` shims, so it needs the same target pack as any other runtime call.

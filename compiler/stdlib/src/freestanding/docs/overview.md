---
title: Freestanding prelude
description: The ambient names for none targets, with no clock, console, or log packages.
section: Overview
order: 0
---

# Freestanding prelude

`@std/freestanding` is the prelude for `x86_64-unknown-none` and `aarch64-unknown-none`, whose descriptors declare only the `alloc` capability. In scope: the foundation catalog from `@std/foundation` (`Int`, `Float`, `String`, `Array`, `Map`, `Result`, and the rest), `RnxHost` from `@std/env`, and a local `Date` stub with no members.

```rnx
fn Main(): Int {
    let xs = [1, 2, 3];
    assert(xs.length() == 3, "len");
    return 0;
}
```

The stock prelude re-exports more, and each extra name pulls in a package the none targets cannot serve: `Date` and the clocks from `@std/time` need the `clock` capability, the print family from `@std/io` needs `console`, and the log family from `@std/log` needs `log`. This prelude re-exports none of those packages. A program that imports one directly still loads it, and the capability gate rejects it with `E108` naming the missing capability.

Async functions are in the same position. The promise types are not re-exported here, so an `async fn` on a none target fails to resolve the promise type the lowering synthesizes instead of silently using a stub.

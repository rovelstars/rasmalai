---
title: "Getting started with @std/prelude"
description: "The ambient names in scope with no import: foundation catalog, macros, and catalog stubs."
section: Getting started
order: 10
---

# Getting started with @std/prelude

The prelude is the set of names already in scope in every file, with no import. It re-exports the foundation catalog (`Int`, `Float`, `String`, `Array`, `Map`, `Result`, `Error`, and the rest) from `@std/foundation`, plus `Date` from `@std/time`, the promise types from `@std/async`, `RnxHost` from `@std/env`, the print macros from `@std/io`, and the log macros from `@std/log`. `Thread` and `ThreadPool` are catalog stubs the compiler lowers (`Thread.spawn`, `ThreadPool.new`/`byId`, and the pool methods). `IO` is a prelude class whose static methods (`print`, `println`, `readLine`, and friends) delegate to `@std/io`; the print macros from `@std/io` work the same way.

## Ambient names

```rnx
println!("no import needed");
let found = [1, 2, 3].find((n: Int): Bool => n > 1);
println!(found ?? -1);
assert("abc".contains("b"), "prelude");
```

```text
no import needed
2
```

`find` returns the first value above 1, so `?? -1` gives `2`. `assert` succeeds silently.

## Shadowing

An explicit declaration or an import always shadows a prelude name. That is how the real `Map` from `@std/collections` replaces the ambient catalog stub:

```rnx
import { Map } from "@std/collections";

let ore = new Map<String, Int>();
ore.set("iron", 12);
println!(ore.get("iron") ?? 0);
```

```text
12
```

## What a prelude does not provide

`Pointer` and `Address` are compiler builtins, not prelude exports, and `Null`, `assert`, and `typeOf` need no declaration. A target can replace this package: the UEFI target selects `@std/uefi`, the WASI target selects `@std/wasi`, and none targets select `@std/freestanding`, each with a smaller set. [Custom preludes](guides/custom-prelude) covers the selection rules and the names a replacement must declare. [Ambient names](guides/ambient-names) lists the catalog in full.

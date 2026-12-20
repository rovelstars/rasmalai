---
title: "Ambient names"
description: "What the prelude puts in scope, what is a compiler builtin, and how shadowing works."
section: Names
order: 20
---

# Ambient names

Every file starts with a set of names already resolved, so common code types without imports. A target replaces the set when the platform has no host console or file system. Redeclaring one of the names in your file shadows the ambient one.

## The catalog

The prelude re-exports these foundation names:

`Int`, `Float`, `FastFloat`, `Float32`, `FastFloat32`, `Float64`, `FastFloat64`, `Bool`, `String`, `Char`, `Array`, `Map`, `Set`, `Error`, `Any`, `Void`, `GenRef`, `Result`, `Iterator`, `Iterable`, `ArrayIter`, `Arch`, `OS`, `CPU`, and `Target`.

It adds `Date`, `Promise`, `PromiseResult`, `PromiseWithResolvers`, and `RnxHost`. It also exports the output macros from `@std/io` and the log macros from `@std/log`. `Thread` and `ThreadPool` are catalog stubs declared in the prelude, so the compiler can lower thread and pool creation without a library import. `IO` is a reserved catalog stub with no callable members today; `IO.print(...)` and friends are not implemented, and the print macros above are the working surface.

`Pointer` and `Address` stay compiler builtins. `Null` is a language builtin with no declaration, so a prelude does not need to declare it. `assert` and `typeOf` are compiler intrinsics rather than prelude exports, so they also stay available without an import and are not part of the catalog a replacement must declare.

## Shadowing

A declaration in your file wins over the prelude name. So does an import. This is normal and useful when a package provides a richer version of a catalog name:

```rnx
import { Map } from "@std/collections";

let ore = new Map<String, Int>();
ore.set("iron", 12);
println!(ore.get("iron") ?? 0);
```

The ambient `Map` is only a catalog stub. Importing `Map` from `@std/collections` brings the table implementation with `set`, `get`, `has`, and the rest.

You can shadow a type name with your own declaration too:

```rnx
class Date {
    let label: String;

    init(label: String) {
        this.label = label;
    }
}

println!(new Date("today").label);
```

The local `Date` wins, and the program prints `today`. The re-exported `Date` from `@std/time` is no longer visible under that name in this file.

## What to reach for

Use the ambient names for ordinary code. Import `Map` and `Set` from `@std/collections` when you need their methods. Import a type explicitly when your own declaration or another package has shadowed it, or when you want the reader to see where a name comes from.

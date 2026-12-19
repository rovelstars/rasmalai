---
title: "Getting started with @std/foundation"
description: "The core types every target shares: values, Result, and iteration."
section: Getting started
order: 10
---

# Getting started with @std/foundation

`@std/foundation` declares the core types (`Int`, `Float`, `Bool`, `String`, `Array`, `Map`, `Set`), `Result`, the `Iterator`/`Iterable` interfaces, and the array and string extension methods. Ordinary programs get these through `@std/prelude`; import the package directly when writing a prelude or a library that must not pull in console or logging code.

## `Result`

`Result<T, E>` is `Ok(payload)` or `Err(error)`. Return one when failure is part of the contract and the caller should decide what to do.

```rnx
import { Result } from "@std/foundation";

fn parseSeven(text: String): Result<Int, String> {
    if text == "7" {
        return Result.Ok<Int, String>(7);
    }
    return Result.Err<Int, String>("not a number: " + text);
}

println!(parseSeven("7").unwrapOr(0));
println!(parseSeven("x").unwrapOr(0));
```

Run with `rnx run src/main.rnx`; this prints `7` and `0`.

## Searching an array

The extension methods in this package add search and fold helpers to every `Array`. `find` takes a predicate closure and returns the first match or `null`.

```rnx
let hit = [1, 2, 3].find((n: Int): Bool => n == 2);
println!(hit ?? -1);
```

That prints `2`.

## Iterating an array

`ArrayIter` walks an array by cursor; `next()` yields the next item or `null` at the end, which is what `for..in` drives.

```rnx
import { ArrayIter } from "@std/foundation";

let it = new ArrayIter<Int>([2, 4]);
println!(it.next() ?? 0);
println!(it.next() ?? 0);
println!(it.next() == null);
```

That prints `2`, `4`, and `true`.

## Using foundation in a prelude

A custom prelude re-exports the foundation names (`Int`, `Float`, `FastFloat`, `Bool`, `String`, `Char`, `Array`, `Map`, `Set`, `Error`, `Any`, `Void`, `GenRef`, `Result`, `Iterator`, `Iterable`, `ArrayIter`) and adds only the types its target provides. See [Custom preludes](/docs/@std/prelude/guides/custom-prelude) for the full catalog requirement.

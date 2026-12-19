---
title: "@std/foundation"
description: "The core value types, results, iteration, and array and string helpers shared by every Rasmalai target."
section: Overview
order: 0
---

# @std/foundation

`@std/foundation` declares the types the language and the rest of the standard library build on, plus the `Array` and `String` extension methods. Most programs see these names through `@std/prelude`; import the package directly for a target prelude, or for a library that must not depend on the host console and logging surface (it imports only the native `bytes`/`core` runtime shims).

## Value types

`Int`, `Float`, `FastFloat`, `Bool`, `String`, and `Char` are the scalar types; `Array`, `Map`, and `Set` are the container catalog, with the `Map`/`Set` bodies living in `@std/collections`. See [Numbers and booleans](guides/numbers), [Arrays](guides/arrays), and [Strings](guides/strings).

## Results and iteration

`Result<T, E>` carries an `Ok` payload or an `Err` error as a value. `Iterator<T>`/`Iterable<T>` with `ArrayIter` drive `for..in`. `GenRef<T>` is the back-edge type in a graph: `GenRef.of(x)` points without retaining, and `.get()` gives `null` once the owner is gone, so a cycle through `GenRef` never keeps itself alive. `Any` is the untyped escape hatch (cast before use), `Void` marks effect-only functions, and `Error` is a catalog stub: `throw` raises a `String` message.

```rnx
import { Result } from "@std/foundation";

fn parseSeven(text: String): Result<Int, String> {
    if text == "7" {
        return Result.Ok<Int, String>(7);
    }
    return Result.Err<Int, String>("not a number: " + text);
}

let xs = [4, 9, 16];
println!(parseSeven("7").unwrapOr(0));
println!(parseSeven("x").unwrapOr(0));
println!(xs.find((x: Int): Bool => x > 5) ?? -1);
println!(xs.join(","));
```

That prints `7`, `0`, `9`, and `4,9,16`. See [Results](guides/results) and [Iteration](guides/iteration) for the helpers.

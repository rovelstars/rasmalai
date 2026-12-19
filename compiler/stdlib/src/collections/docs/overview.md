---
title: "@std/collections"
description: "Insertion-ordered Map and Set with hashable keys, plus stable array sorting."
section: Overview
order: 0
---

# @std/collections

`Map<K, V>` maps hashable keys to values and `Set<T>` keeps distinct members, both in insertion order. Reach for them when lookup or deduplication replaces a scan over an array.

## Maps and sets

A `Set<T>` is a `Map<T, Bool>` whose values are always `true`, so both follow the same key rules: `Int`, `Float`, `Bool`, `String`, or a heap object compared by identity. An entry keeps the position its key was first given; deleting a key and setting it again moves it to the end. Both iterate with `for..in`.

```rnx
import { Map, Set } from "@std/collections";

let ore = new Map<String, Int>();
ore.set("iron", 12);
ore.set("coal", 7);
println!(ore.get("iron") ?? 0);

let seen = new Set<String>();
seen.add("iron");
seen.add("iron");
println!(seen.len(), seen.values().join(", "));
```

That prints `12`, then `1 iron`. `Map` and `Set` appear in the prelude as catalog stubs; import them here for the table methods. See [Maps](guides/maps), [Sets](guides/sets), and [Keys and ordering](guides/keys-and-order) for the operations and key rules.

## Sorting arrays

`sortBy(xs, cmp)` returns a new sorted array and leaves `xs` alone; `sortInPlaceBy(xs, cmp)` sorts `xs` itself. The stable merge sort keeps the input order of elements the comparison calls equal.

```rnx
import { sortBy } from "@std/collections";

let xs = [3, 1, 2];
let sorted = sortBy(xs, (a: Int, b: Int): Int => a - b);
println!(sorted.join(","), xs.join(","));
```

That prints `1,2,3 3,1,2`. See [Sorting](guides/sorting) for the comparison rules.

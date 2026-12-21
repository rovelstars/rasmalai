---
title: "@std/collections"
description: "Insertion-ordered Map and Set with hashable keys, sorted key snapshots, plus stable array sorting."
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

## Sorted keys

`sortedKeys()` returns the keys in sorted order instead of insertion order: `String` keys by character code, `Int` keys numerically, and `Bool` keys with `false` first. Two maps holding the same entries give the same sorted array whatever order they were filled in, so output built from it is reproducible. Read the entries in that order by looping over the sorted keys and calling `get` on each one. `keysWithPrefix(prefix)` returns the sorted `String` keys that start with `prefix`, and `Set.sortedValues()` is the sorted snapshot for a set. Each call sorts afresh in O(n log n) and nothing is cached in the map.

```rnx
import { Map } from "@std/collections";

let ore = new Map<String, Int>();
ore.set("iron", 12);
ore.set("coal", 7);
println!(ore.sortedKeys().join(", "));
println!(ore.keysWithPrefix("i").join(", "));
```

That prints `coal, iron`, then `iron`. Keys of other kinds (`Float`, heap objects, mixed types) have no natural order here and keep their insertion order; use `sortBy` with your own comparison for those. See [Keys and ordering](guides/keys-and-order) for composite keys and the determinism rules.

## Sorting arrays

`sortBy(xs, cmp)` returns a new sorted array and leaves `xs` alone; `sortInPlaceBy(xs, cmp)` sorts `xs` itself. The stable merge sort keeps the input order of elements the comparison calls equal.

```rnx
import { sortBy } from "@std/collections";

let xs = [3, 1, 2];
let sorted = sortBy(xs, (a: Int, b: Int): Int => a - b);
println!(sorted.join(","), xs.join(","));
```

That prints `1,2,3 3,1,2`. See [Sorting](guides/sorting) for the comparison rules.

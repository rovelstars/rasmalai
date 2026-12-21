---
title: "Getting started with @std/collections"
description: "Store values in a Map and members in a Set, in insertion order."
section: Getting started
order: 10
---

# Getting started with @std/collections

`Map<K, V>` stores values under hashable keys and `Set<T>` keeps distinct members. Both iterate in insertion order, so reach for them when lookup or deduplication replaces a linear scan.

## Storing and reading

`set(key, value)` stores an entry; `get` reads it back and `keys()` lists the keys in the order they were first set.

```rnx
import { Map, Set } from "@std/collections";

let m = new Map<String, Int>();
m.set("a", 1);
m.set("b", 2);
println!(m.keys().join(","));
println!(m.get("a") ?? -1);
```

Run with `rnx run src/main.rnx`; this prints `a,b` and `1`. A missing key reads as `null`, so `?? -1` supplies the default.

## Membership

`add(value)` inserts a member (adding one twice keeps one copy), and `has(value)` answers whether it is present.

```rnx
import { Set } from "@std/collections";

let s = new Set<String>();
s.add("x");
println!(s.has("x"));
```

That prints `true`. Keys and members must be hashable (`Int`, `Float`, `Bool`, `String`, or a heap object by identity); see [Keys and ordering](guides/keys-and-order).

## Sorted keys

Insertion order depends on the order entries arrived in. When the output order must not depend on that, use `sortedKeys()`: it sorts `String` keys by character code, `Int` keys numerically, and `Bool` keys with `false` first, and a key deleted then set again goes back to its sorted slot rather than the end. `keysWithPrefix(prefix)` gives the sorted keys starting with a prefix, and `Set.sortedValues()` does the same job for a set.

```rnx
import { Map } from "@std/collections";

let m = new Map<String, Int>();
m.set("iron", 12);
m.set("coal", 7);
m.set("iron", 14);
println!(m.keys().join(","));
println!(m.sortedKeys().join(","));
println!(m.keysWithPrefix("c").join(","));
for name in m.sortedKeys() {
    println!(name, m.get(name) ?? 0);
}
```

That prints `iron,coal`, then `coal,iron`, then `coal`, then `coal 7` and `iron 14`. The sorted result is a fresh snapshot each call, sorted afresh in O(n log n), so later writes to the map never change an array you already took. Keys of other kinds (`Float`, heap objects, mixed types) keep their insertion order in these snapshots; see [Keys and ordering](guides/keys-and-order) for the full rules, including how to encode a pair of values as one `String` key.

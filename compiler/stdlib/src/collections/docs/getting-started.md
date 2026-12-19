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

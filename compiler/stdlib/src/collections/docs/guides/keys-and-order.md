---
title: "Keys and ordering"
description: "Which types can be keys, how identity works, and how insertion order and threading behave."
section: Keys
order: 40
---

# Keys and ordering

Keys decide how entries match: scalar keys compare by value, heap objects by identity, and `Int` never collides with `Float`. Insertion order survives updates; deleting and resetting a key moves it to the end.

## Hashable keys

Keys must be `Int`, `Float`, `Bool`, `String`, or a heap object compared by identity. Arrays and `null` are not hashable. Passing one aborts the interpreter with `unhashable key type`, so keep keys to the supported types.

`Int` and `Float` never mix. A map that accepts both has two separate entries, not one:

```rnx
import { Map } from "@std/collections";

let mixed = new Map<Any, Any>();
mixed.set(1, "int");
mixed.set(1.0, "float");
println!(mixed.len());
```

The program prints `2`. The key `1` and the key `1.0` are different keys.

Float keys compare by bit pattern. That makes `0.0` and `-0.0` different keys, while every `NaN` counts as one key.

## Objects compare by identity

Two class instances with equal fields are still different keys. Store an object and look it up with the same reference.

```rnx
import { Map } from "@std/collections";

class Tag {
    let name: String;

    init(name: String) {
        this.name = name;
    }
}

let first = new Tag("ore");
let second = new Tag("ore");
let tags = new Map<Tag, Int>();
tags.set(first, 1);
println!(tags.has(first), tags.has(second));
```

The program prints `true false`. `first` and `second` hold the same text, but they are distinct objects, so only the stored reference finds the entry.

## Insertion order

An entry keeps the position its key was first given. Setting an existing key leaves that position alone. Deleting a key and setting it again moves it to the end. `keys()` and `values()` line up index by index, and each call returns a fresh array, so writes to the map never change an array you already took.

A `Set` follows the same rules. Adding a member that is already present keeps one copy and leaves its position alone.

## Sorted order

`sortedKeys()` returns a fresh snapshot of the keys in sorted order. The order is defined for three key kinds: `String` keys by character code, with a shorter key first when one key is a prefix of another (`"a"`, `"ab"`, `"abc"`); `Int` keys in numeric order; `Bool` keys with `false` before `true`. For those keys the result depends only on which entries the map holds. Two maps filled in different orders give byte-identical sorted output, and deleting a key then setting it again puts it back in its sorted slot even though `keys()` shows it at the end. That is the property to lean on when output order has to be reproducible.

Walk the entries in sorted order by looping over the snapshot and reading each value back with `get`. `keysWithPrefix(prefix)` returns the sorted `String` keys starting with `prefix` (the empty prefix returns every `String` key, sorted), and `Set.sortedValues()` is the sorted snapshot for a set; to keep only the set members with a prefix, filter `sortedValues()` with `startsWith`.

```rnx
import { Map } from "@std/collections";

let dep = new Map<String, Int>();
dep.set("rustdep/b", 2);
dep.set("rustc/a", 1);
dep.set("rustdep/a", 3);
for name in dep.keysWithPrefix("rustdep/") {
    println!(name, dep.get(name) ?? 0);
}
```

That prints `rustdep/a 3` and then `rustdep/b 2`, whatever order the entries were set in.

Keys of other kinds have no order here. `Float` keys, heap-object keys, and maps mixing key types keep their insertion order in `sortedKeys()` instead of sorting, so the snapshot is only reproducible for `String`, `Int`, and `Bool` keys. (Rust has no `BTreeMap<f64, _>` either: `f64` is not ordered there, so nothing is lost.) For a custom order, sort the `keys()` snapshot with `sortBy` and your own comparison.

Each `sortedKeys()` call sorts afresh in O(n log n) comparisons and holds no cache in the map, so a snapshot you took earlier never changes when the map does. `keysWithPrefix` filters first and sorts only the matches, so a selective prefix is cheaper than sorting the whole map. For very large maps that you sort on every iteration, take one snapshot and keep it, rather than calling `sortedKeys()` inside the loop.

## Composite keys as strings

There is no tuple key. Arrays are unhashable, and a class instance key matches only itself, so a pair of values cannot be a key directly. Encode the pair as one `String` instead: join the parts with a separator that none of the parts can contain, and `split` on that separator to recover them. With `"/"` as the separator, join `crate` and `item` as `crate + "/" + item`; the parts round-trip through `split("/")` as long as neither part contains `/`. Pick a separator the parts cannot contain (a character outside the part alphabet, or the same separator discipline you would use in a path), and every lookup rebuilds the same string.

```rnx
import { Map } from "@std/collections";

let index = new Map<String, Int>();
index.set("b" + "/" + "a", 3);
index.set("a" + "/" + "z", 2);
index.set("a" + "/" + "y", 1);
println!(index.sortedKeys().join(","));
let parts = index.sortedKeys()[0].split("/");
println!(parts[0], parts[1], index.get(parts[0] + "/" + parts[1]) ?? 0);
```

That prints `a/y,a/z,b/a`, then `a y 1`. When no part can contain the separator, sorting the encoded keys sorts by the first part, then the second, which is the order a sorted map over pairs would give.

## Ownership

The map owns a reference to every key and value it holds. The count goes up on `set` and down when an entry is overwritten, deleted, cleared, or when the map itself is deinitialized. Keys and values need no cleanup of their own. A set owns its members the same way.

## Threads

One lock guards the table, so a single map or set can be shared between threads. A read-modify-write pair such as `get` then `set` is still two separate operations. Hold a `Mutex` from `@std/sync` around the pair when threads race.

## Printing

`println!` renders a map as `{k: v, ...}` in insertion order through the `@std/io` pretty renderer. Read the contents with `keys()` or `values()` when you need the pieces as values.

---
title: Realms, subscriptions, and emitters
description: One live instance lifecycle, scoped registrations, and typed event delivery.
section: Overview
order: 0
---

# Realms, subscriptions, and emitters

A `Realm` is one live instance of a plugin or driver as a domain: the object graph it built, the capability scope it runs under, and the registrations it made while live. Reach for it when a host loads instances that must tear down together, in reverse order.

## `Realm` and unload

Teardown steps register with `onUnload`, each returning a `Subscription` that cancels just that step when disposed. `unload` marks the realm inactive first, then runs every step newest first:

```rnx
import { Realm } from "@std/realm";

let realm = Realm.create();
realm.onUnload((): Void => println!("first registered"));
realm.onUnload((): Void => println!("second registered"));
realm.unload();
println!(realm.isActive());
```

This prints `second registered`, `first registered`, then `false`. A step that throws does not stop the steps after it: every step runs, every registration is disposed, and the first error met is thrown after the last step returns. A later `unload` does nothing, and registering on an inactive realm throws `Realm.onUnload: realm has already unloaded`.

## `Realm.replace`

`replace(old, makeNew)` builds the new realm first, then unloads the old one, so there is never a gap with no live instance. If `makeNew` throws, the old realm stays active and untouched:

```rnx
import { Realm } from "@std/realm";

let log: Array<String> = [];
let old = Realm.create();
old.onUnload((): Void => log.push("old unloaded"));
let fresh = Realm.replace(old, (): Realm => {
    log.push("new created");
    return Realm.create();
});
println!(log.join(","), old.isActive(), fresh.isActive());
```

This prints `new created,old unloaded false true` on one line.

## `Emitter<T>`

A typed event source: `on(handler)` registers a handler for every value, `once(handler)` for the next value only (removed before it runs, so a re-entrant emit cannot call it again), and each returns the `Subscription` that removes it. `emit(value)` calls handlers in registration order from a snapshot taken at entry: a handler added during an emit is not called for that emit, and one disposed during an emit still runs for that emit if its turn has not come. If a handler throws, the rest still run and the first error is thrown afterward. `clear()` removes every listener and disposes every outstanding subscription; `listenerCount()` reports how many are live:

```rnx
import { Emitter } from "@std/realm";

let e = new Emitter<String>();
let sub = e.on((v: String): Void => println!(v));
e.once((v: String): Void => println!("once " + v));
e.emit("one");
e.emit("two");
sub.dispose();
e.emit("three");
println!(e.listenerCount());
```

This prints `one`, `once one`, `two`, then `0`: the `once` handler fired on the first emit only, and after `dispose` the third emit reaches nobody. Tie an emitter to a realm with `trackEmitter<U>(emitter)`, which registers one unload step calling `clear()`; the type argument is written out, as with `Promise.withResolvers`, or write `realm.onUnload((): Void => e.clear())` by hand.

## Containers, seam registry, and digest check

`ContainerWriter` and `ContainerReader` build and read a sectioned byte container whose magic and format policy belong to your project, `SeamRegistry` keeps several versions of each seam and resolves the highest satisfying one, and `verifySha256` checks a buffer against an expected hex digest. Whether a digest is required before loading is the loader program's policy; these are the mechanisms.

### Container layout

Every integer is an unsigned 32-bit little-endian value. Layout, byte for byte:

```text
offset  size  field
0       4     magic bytes (exactly 4 ASCII characters, chosen by the project)
4       4     format version (written as 1)
8       4     section count
12      ...   sections, back to back
```

Each section is a 4-byte kind, a 4-byte payload length, then the payload. Kind 0 is reserved for named sections, whose payload is a 4-byte name length, the UTF-8 name bytes, then the data; integer-kind sections carry their payload raw. Write with `addSection(kind, data)` (kinds from 1) or `addNamedSection(name, data)`, then `build()`:

```rnx
import { ContainerWriter, ContainerReader } from "@std/realm";
import { ByteBuffer } from "@std/bytes";

let w = ContainerWriter.create("DMOD");
w.addSection(1, ByteBuffer.fromString("text payload"));
w.addNamedSection("meta", ByteBuffer.fromString("v1"));
let bytes = w.build();

let opened = ContainerReader.open(bytes);
if opened.isOk() {
    let r = opened.unwrap();
    println!(r.magic(), r.formatVersion(), r.sectionCount());
    println!(r.section(1)?.length());
    println!(r.namedSection("meta")?.length());
    println!(r.section(9) == null);
}
```

`open` bounds-checks every length field before reading through it. A short header, truncated section, malformed named section, or trailing bytes come back as `Err` naming the entry and offset; corrupt input never traps the program. The reader does not judge the magic or format version (`magic()` and `formatVersion()` report what is stored), first match wins for a repeated kind or name, and `section()`/`namedSection()` hand back copies.

### `SeamRegistry`

Register providers under a seam name at a version; several versions coexist, and re-registering the same name and version replaces the provider. `resolve(name, range)` returns the highest version satisfying the range, or `null`:

```rnx
import { SeamRegistry } from "@std/realm";

let reg = new SeamRegistry();
reg.register("codec", "1.4.0", "codec-1.4");
reg.register("codec", "2.1.0", "codec-2.1");
reg.register("codec", "2.0.0", "codec-2.0");
println!(reg.resolve("codec", "^2.0.0") as String);
println!(reg.resolve("codec", "1") as String);
println!(reg.versions("codec").join(","));
```

This prints `codec-2.1`, `codec-1.4`, then `1.4.0,2.0.0,2.1.0`. Versions compare by encoded form (`major * 1000000 + minor * 1000 + patch`), so registration order never decides the winner. Range forms are `"M"` (same major), `"M.m"` (same major and minor), `"M.m.p"` (exact), and `"^M.m.p"` (at least M.m.p, below (M+1).0.0). `parseVersion` returns -1 on malformed input, and `versionSatisfies` answers false for it.

### `verifySha256`

Hashes the buffer and compares against the expected hex digest, trimmed and lowercased first. A wrong length or non-hex characters give `false`; the check never throws:

```rnx
import { verifySha256 } from "@std/realm";
import { ByteBuffer } from "@std/bytes";

let ok = verifySha256(
    ByteBuffer.fromString("abc"),
    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
);
println!(ok);
```

This prints `true`.

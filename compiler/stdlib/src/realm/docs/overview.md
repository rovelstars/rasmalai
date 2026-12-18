---
title: Realms, subscriptions, and emitters
description: One live instance lifecycle, scoped registrations, and typed event delivery.
section: Overview
order: 0
---

# Realms, subscriptions, and emitters

`@std/realm` covers the life of one live instance of a plugin or driver. A `Realm` is that instance as a domain: the object graph it built, the capability scope it runs under, and the registrations it made while live. Teardown steps are registered with `onUnload`, and `unload` runs them in reverse registration order, newest first, so a step can rely on everything registered before it still being in place. Each registration returns a `Subscription` handle. Disposing a subscription cancels its registration, and disposing it twice does nothing.

```rnx
import { Realm } from "@std/realm";

let realm = Realm.create();
realm.onUnload((): Void => println!("first registered"));
realm.onUnload((): Void => println!("second registered"));
realm.unload();
println!(realm.isActive());
```

That prints `second registered`, then `first registered`, then `false`. The realm is marked inactive before the first step runs. A step that throws does not stop the steps after it: every step runs, every registration is disposed, and the first error met in run order is thrown after the last step returns. A later `unload` call does nothing, and registering a step on an inactive realm throws.

Replacing an instance goes through `Realm.replace(old, makeNew)`. It calls `makeNew` first, then unloads the old realm, then returns the new one. Unloading first and loading after would leave a gap with no live instance. With `replace` there is no gap: the new realm exists before the old one tears down. If `makeNew` throws, the old realm stays active and untouched.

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

That prints `new created,old unloaded false true` on one line.

`Emitter<T>` is a typed event source. `on(handler)` registers a handler for every value and returns the subscription that removes it. `once(handler)` registers a handler that is removed before its first call, so it runs at most once even if it emits on the same emitter while running. `emit(value)` calls handlers in registration order from a snapshot taken at the start of the call: a handler added during an emit is not called for that emit, and a handler disposed during an emit still runs for that emit if its turn has not come yet. If a handler throws, the remaining handlers still run and the first error is thrown after the last one returns. Emitting with no listeners does nothing. `clear()` removes every listener and disposes every outstanding subscription, and `listenerCount()` reports how many listeners are live.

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

That prints `one`, `once one`, `two`, then `0`. The `once` handler fired on the first emit only. After `dispose`, the `on` handler is gone, so the third emit reaches nobody.

An emitter tied to a realm can be cleared by the realm itself. `trackEmitter` registers one unload step that calls `emitter.clear()`, which disposes every listener subscription on it. The emitter type argument is written out, as with `Promise.withResolvers`: `realm.trackEmitter<String>(e)`. The same thing can be written by hand with `realm.onUnload((): Void => e.clear())` when an explicit type argument is not wanted.

---
# Module containers and seam registry

`@std/realm` has three pieces. `ContainerWriter` and `ContainerReader` build and read a sectioned byte container whose magic and format policy belong to your project, not to this package. `SeamRegistry` keeps several versions of a named provider side by side and resolves the highest version that satisfies a range. `verifySha256` checks a buffer against an expected hex digest.

## Container layout

Every integer in the container is an unsigned 32-bit little-endian value.

```text
offset  size  field
0       4     magic bytes (exactly 4 ASCII characters, chosen by the project)
4       4     format version (written as 1)
8       4     section count
12      ...   sections, back to back
```

Each section is a 4-byte kind, a 4-byte payload length, and then the payload. Kind 0 is reserved for named sections. A named section payload is a 4-byte name length, the name bytes (UTF-8), and then the section data. Integer-kind sections carry their payload raw.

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

`ContainerReader.open` checks every length field before reading through it. A short header, a truncated section, a malformed named section, or trailing bytes after the last section come back as `Err` with a message that names the entry and offset. Corrupt input never traps the program. The reader does not judge the magic or the format version: `magic()` and `formatVersion()` report what is stored, and your program decides which values to accept. When a kind or a name appears twice, `section()` and `namedSection()` return the first match. Both hand back a copy.

## Seam registry

A host program registers providers under a seam name at a version. Several versions coexist. `resolve` returns the provider with the highest version that satisfies the range, or `null` when none does.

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

That prints `codec-2.1`, then `codec-1.4`, then `1.4.0,2.0.0,2.1.0`. Resolution compares encoded versions (`major * 1000000 + minor * 1000 + patch`), so the winner never depends on registration order. Registering the same name and version again replaces the provider. Range forms are `"M"` (same major), `"M.m"` (same major and minor), `"M.m.p"` (exact), and `"^M.m.p"` (at least M.m.p and below (M+1).0.0). `parseVersion` encodes a version string and returns -1 on malformed input; `versionSatisfies` tests one version against a range and answers `false` for malformed input.

## Digest check

`verifySha256(data, expectedHex)` hashes the buffer and compares the digest, trimmed and lowercased, against the expected hex. A digest of the wrong length or with non-hex characters gives `false`. The helper checks the digest only. Whether a digest is required, and what a loader does when one is missing, is the loader program's policy.

```rnx
import { verifySha256 } from "@std/realm";
import { ByteBuffer } from "@std/bytes";

let ok = verifySha256(
    ByteBuffer.fromString("abc"),
    "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
);
println!(ok);
```

That prints `true`.

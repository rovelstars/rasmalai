---
title: Getting started with @std/realm
description: Create a realm, register teardown and listeners, then unload in reverse order.
section: Getting started
order: 10
---

# Getting started with @std/realm

The module ships inside the compiler, so there is nothing to install. Import what you need:

```rnx
import { Emitter, Realm, Subscription } from "@std/realm";
```

## Copy this

Save it as `src/main.rnx` in a project, or paste it into the playground:

```rnx
import { Emitter, Realm } from "@std/realm";

fn Main(): Int {
    let realm = Realm.create();
    let clicks = new Emitter<String>();
    clicks.on((v: String): Void => println!("click " + v));
    realm.trackEmitter<String>(clicks);
    realm.onUnload((): Void => println!("realm closed"));
    clicks.emit("save");
    realm.unload();
    println!(clicks.listenerCount(), realm.isActive());
    return 0;
}
```

That prints `click save`, then `realm closed`, then `0 false`. The click handler runs while the realm is live. At unload, steps run newest first: the closing message prints, then the tracked emitter is cleared, which disposes its listener subscriptions. After that the count is 0 and the realm reports inactive.

## What to know first

`onUnload` returns a `Subscription`. Disposing it before unload cancels that one step and leaves the others in place. Disposing any subscription more than once is harmless: the cleanup runs on the first call only.

`once` removes its handler before the handler runs. A handler that emits on its own emitter does not call itself again. `emit` works from a snapshot, so handlers added or disposed during an emit take effect from the next emit.

A throwing handler or unload step does not block the rest. The remaining handlers or steps still run, then the first error met is thrown. Errors here are the usual string messages: `throw` raises a string and a catch binds it.

To swap an instance without a gap, build the new realm before unloading the old one:

```rnx
import { Realm } from "@std/realm";

let old = Realm.create();
let fresh = Realm.replace(old, (): Realm => Realm.create());
println!(old.isActive(), fresh.isActive());
```

That prints `false true`: the replacement was created first, then the old realm unloaded.

---
# Getting started with @std/realm

The module ships inside the compiler, so there is nothing to install. Import what you need:

```rnx
import { ContainerWriter, ContainerReader, SeamRegistry, verifySha256 } from "@std/realm";
import { ByteBuffer } from "@std/bytes";
```

## Copy this

Save it as `src/main.rnx` in a project, or paste it into the playground:

```rnx
import { ContainerWriter, ContainerReader, SeamRegistry, verifySha256 } from "@std/realm";
import { ByteBuffer } from "@std/bytes";

fn Main(): Int {
    let w = ContainerWriter.create("DMOD");
    w.addSection(1, ByteBuffer.fromString("text payload"));
    w.addNamedSection("meta", ByteBuffer.fromString("v1"));
    let bytes = w.build();

    let opened = ContainerReader.open(bytes);
    if opened.isOk() {
        let r = opened.unwrap();
        println!(r.magic(), r.formatVersion(), r.sectionCount());
        println!(r.section(1)?.length(), r.namedSection("meta")?.length());
        println!(r.kinds().join(","), r.hasKind(1), r.hasKind(0));
        println!(r.section(9) == null, r.namedSection("gone") == null);
    }

    let reg = new SeamRegistry();
    reg.register("codec", "1.4.0", "codec-1.4");
    reg.register("codec", "2.1.0", "codec-2.1");
    reg.register("codec", "2.0.0", "codec-2.0");
    println!(reg.resolve("codec", "^2.0.0") as String);
    println!(reg.resolve("codec", "1") as String);
    println!(reg.resolve("codec", "2.9.0"));
    println!(reg.versions("codec").join(","));

    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    println!(verifySha256(ByteBuffer.fromString("abc"), digest));
    println!(verifySha256(ByteBuffer.fromString("abc"), "0000"));
    return 0;
}
```

That prints:

```text
DMOD 1 2
12 2
1,0 true true
true true
codec-2.1
codec-1.4
null
1.4.0,2.0.0,2.1.0
true
false
```

## What to know first

The magic is your project's choice and must be exactly 4 ASCII characters. `ContainerWriter.create` throws on anything else. Section kinds start at 1; kind 0 is written by `addNamedSection` and read back with `namedSection(name)`, never with `section(0)`.

`ContainerReader.open` returns a `Result`, not a throwing function. Check `isOk()` before `unwrap()`, or print the `Err` message for truncated and corrupt buffers. Expected failures to look for are a header under 12 bytes, a section whose payload runs past the end of the buffer, a named section whose name length runs past its payload, and extra bytes after the last section. The reader reports the stored magic and format version without judging them, so compare `magic()` against your own format name in the loader.

For the registry, resolution always takes the highest satisfying version, so registration order does not matter. A range with no match resolves to `null`. `parseVersion` returns -1 on malformed text such as `"a.b"` or `"1.1000.0"`; use `versionSatisfies` when malformed input should simply not match.

`verifySha256` answers `true` or `false` and never throws, including for a digest of the wrong length or with non-hex characters. Upper-case hex is accepted.

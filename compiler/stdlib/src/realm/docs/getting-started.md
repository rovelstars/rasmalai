---
title: Getting started with @std/realm
description: Create a realm, register teardown and listeners, then unload in reverse order.
section: Getting started
order: 10
---

# Getting started with @std/realm

A `Realm` owns the registrations made while one instance of a plugin or driver is live. `unload` runs the registered teardown steps in reverse registration order, newest first, so each step can rely on everything registered before it still being in place.

## The unload sequence

Register teardown with `onUnload`, and emitters to clear at unload with `trackEmitter`. The realm is marked inactive before the first step runs:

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

This prints `click save`, then `realm closed`, then `0 false`. At unload the closing message runs first (newest step), then the tracked emitter is cleared, which disposes its listener subscriptions.

## `Subscription`

`onUnload` returns a `Subscription`. Disposing it before unload cancels that one step and leaves the others in place; disposing twice does nothing, because the cleanup runs on the first call only:

```rnx
import { Realm } from "@std/realm";

let realm = Realm.create();
let sub = realm.onUnload((): Void => println!("step ran"));
sub.dispose();
realm.unload();
println!(realm.isActive());
```

The step never prints (only `false`, the `isActive` result, appears): it was cancelled. A throwing step or handler does not block the rest either; every step runs, then the first error is thrown.

## `Realm.replace`

Swap an instance with no gap by building the new realm before unloading the old one. If `makeNew` throws, the old realm stays active and untouched:

```rnx
import { Realm } from "@std/realm";

let old = Realm.create();
let fresh = Realm.replace(old, (): Realm => Realm.create());
println!(old.isActive(), fresh.isActive());
```

This prints `false true`.

## Containers

`ContainerWriter` builds a sectioned byte container and `ContainerReader` reads it back. The magic is your project's format name and must be exactly 4 ASCII characters; `create` throws `container magic must be exactly 4 ASCII characters` on anything else. Section kinds start at 1, and kind 0 is reserved for named sections:

```rnx
import { ContainerWriter, ContainerReader } from "@std/realm";
import { ByteBuffer } from "@std/bytes";

let w = ContainerWriter.create("DMOD");
w.addSection(1, ByteBuffer.fromString("text payload"));
w.addNamedSection("meta", ByteBuffer.fromString("v1"));
let opened = ContainerReader.open(w.build()).unwrap();
println!(opened.magic(), opened.sectionCount());
println!(opened.section(1)?.length(), opened.namedSection("meta")?.length());
println!(opened.section(9) == null, opened.kinds().join(","));
```

This prints `DMOD 2`, then `12 2`, then `true 1,0`. `open` returns a `Result` and never traps on corrupt input: a truncated buffer comes back as `Err` naming the entry and offset. Read named sections with `namedSection(name)`, never `section(0)`, which always returns `null`.

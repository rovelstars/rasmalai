---
title: Getting started with Sync
description: Run a shared atomic counter and see registry state survive the whole process.
section: Getting started
order: 10
---

# Getting started with Sync

`AtomicInt.byId(id)` opens the cell registered under `id`. Two handles with the same id, built in any threads, read and write the same 64-bit cell.

## The counter

`set` stores a value, `fetchAdd` adds and returns the old value, and `get` reads the cell:

```rnx
import { AtomicInt } from "@std/sync";

let counter = AtomicInt.byId(7);
counter.set(40);
counter.fetchAdd(2);
println!(counter.get());
```

This prints `42`: `set(40)` stores 40, `fetchAdd(2)` makes it 42, and `get()` reads it back.

## One id, one cell

A second handle built from id 7 reaches that same cell, with no registration step in between:

```rnx
import { AtomicInt } from "@std/sync";

let first = AtomicInt.byId(12);
let second = AtomicInt.byId(12);
first.set(41);
second.fetchAdd(1);
println!(first.get());
```

This prints `42`, because `second` updated the cell `first` reads.

## Lifetime and ids

The first handle for an id creates the object in its zero state (an `AtomicInt` cell starts at 0), and the entry then lives until the process exits; there is no unregister step. Registry state is per process, so a new run starts again at 0. Pick ids no other code in the program uses, because reusing an id for an unrelated counter silently shares the cell.

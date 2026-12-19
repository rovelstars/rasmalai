---
title: Atomic counters and CAS
description: Use AtomicInt for race-free counters and compare-and-swap updates.
section: Atomics
order: 30
---

# Atomic counters and CAS

A value updated in separate read and write steps loses updates when two threads interleave: both read the old value, add one, and write back. `AtomicInt` does the read and the write in one indivisible step.

## `fetchAdd`

`fetchAdd(delta)` adds and returns the value that was there first; a negative delta subtracts. Two threads adding 100 each:

```rnx
import { AtomicInt, Thread } from "@std/sync";

fn bump(): Int {
    let counter = AtomicInt.byId(21);
    let i = 0;
    while i < 100 {
        counter.fetchAdd(1);
        i = i + 1;
    }
    return 0;
}

let counter = AtomicInt.byId(21);
counter.set(0);

let first = Thread.spawn(bump);
let second = Thread.spawn(bump);
first.join();
second.join();
println!(counter.get());
```

This prints `200`. Returning the old value also makes `fetchAdd` a way to hand out unique numbers from a counter.

## `cas`

`cas(expected, newVal)` stores `newVal` only when the cell holds `expected`, and reports whether the swap happened:

```rnx
import { AtomicInt } from "@std/sync";

let slot = AtomicInt.byId(8);
slot.set(1);
println!(slot.cas(1, 2));
println!(slot.cas(1, 3));
println!(slot.get());
```

This prints `true`, `false`, then `2`. The first call finds 1 and stores 2; the second still expects 1, so it leaves the cell alone. When `cas` returns false, read the cell again to see the current value.

## Scope of atomicity

Only the cell itself is atomic; an ordinary object field is not covered, even through a handle. If several fields must change together, put them behind a `Mutex` (see [Locks and condition variables](locks)). Every operation is sequentially consistent, so a value stored with `set` is visible to the next `get` from any thread.

---
title: Threads and barriers
description: Start native threads with Thread.spawn, collect results with join, and release a group with Barrier.
section: Threads
order: 60
---

# Threads and barriers

`Thread.spawn` starts a native thread running a zero-argument function, and `join` waits for it and returns its value as a `Result`. `Barrier` runs the other direction: several threads wait until all of them have arrived.

## `Thread.spawn` and `join`

The spawned function returns an `Int`, `Bool`, `Float`, `String`, or null; the checker rejects any other return type at the call site:

```rnx
import { Thread } from "@std/sync";

fn worker(): Int {
    return 40 + 2;
}

let workers: Array<Thread> = [];
workers.push(Thread.spawn(worker));
let result = workers[0].join();
println!(result.unwrapOr(0));
```

This prints `42`. `join` waits up to 30 seconds, merges the thread's output into yours, and consumes the handle, so joining it again reports a dead thread. Keep the handle if you need the result later: a bare `Thread.spawn(worker)` expression discards it and leaves the thread unjoined.

## Sharing data through ids

A spawned body does not see the parent's locals, and ordinary objects are not shared. Pass a registry id, then open a handle on the other side:

```rnx
import { AtomicInt, Thread } from "@std/sync";

fn bump(): Int {
    let counter = AtomicInt.byId(21);
    counter.fetchAdd(1);
    return 0;
}

let counter = AtomicInt.byId(21);
counter.set(0);
let worker = Thread.spawn(bump);
worker.join();
println!(counter.get());
```

This prints `1`.

## Join failures

A spawned function that throws is captured and surfaces as an `Err` from `join`, as do a panic, a reused dead handle, and a thread that never started; the message names the cause. A thread still running after 30 seconds yields `Err(thread N join timed out after 30s)`, and since `join` consumed the handle, there is nothing left to wait on after a timeout.

## `Barrier`

Every party blocks in `wait` until the count-th party arrives; the whole generation is then released and resets, returning true for exactly one leader. Use the leader flag to elect one thread per generation, for work such as merging results:

```rnx
import { Barrier } from "@std/sync";

let solo = Barrier.byId(61, 1);
println!("first generation:", solo.wait());
println!("gate resets:", solo.wait());
```

This prints `true` and `true`: a barrier of one never blocks and is the leader on every call. For a real gate every thread must build its handle with the same count, because the first party to arrive sets the threshold; a thread that exits early leaves the others parked forever. A count of 0 or negative stops the program with a fatal assertion (`Barrier parties must be greater than 0, got N`), so validate a count that comes from outside the program. `Thread.byId` is not callable from Rasmalai source, since the compiler claims every `Thread.<name>` call; hold the handle `spawn` returns instead.

---
title: Handles and registry ids
description: How byId shares one cell, queue, or lock between threads, and how to choose ids safely.
section: Sharing
order: 20
---

# Handles and registry ids

Threads do not share ordinary objects, so `@std/sync` puts the shared object in a process-wide registry and hands each thread a handle that names it by number. Passing the `Int` id is how shared state crosses to another thread.

## One id, one object

A handle carries nothing except a number. Build two handles from the same id and they reach the same object:

```rnx
import { AtomicInt } from "@std/sync";

let first = AtomicInt.byId(12);
let second = AtomicInt.byId(12);
first.set(41);
second.fetchAdd(1);
println!(first.get());
```

This prints `42`. There is no copy of the cell in `second` and no registration call between the two handles.

The same mechanism hands state to a spawned thread: the worker builds its own handle for the id and updates the cell the parent reads:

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

## Registries are separate per type

An id identifies an object only inside one registry. The same number in two registries names two unrelated objects:

```rnx
import { AtomicInt, Mutex } from "@std/sync";

let cell = AtomicInt.byId(5);
cell.set(9);

let lock = Mutex.byId(5);
println!(cell.get(), lock.tryLock());
lock.unlock();
```

This prints `9 true`. The mutex at id 5 is not holding the atomic cell at id 5.

## Zero state and lifetime

The first handle for an id creates the object in its zero state: a cell at 0, an empty channel, an unlocked mutex, a released rwlock, a condvar with no waiters. A barrier takes its party count from the `byId` call. The entry then stays registered until the process exits; there is no unregister step, and `Channel.close` releases queued values without unregistering the id.

Reuse an id only when you mean to reopen the same object: id 5 used for two unrelated counters gives them one shared cell.

## Choosing ids

Pick numbers that no other code in the program uses, because the registries are shared with every dependency in the process and a fixed small id can collide with a library that picked the same number. Keeping one subsystem's ids together, allocated from a counter at startup, is the usual pattern; the registry offers no allocation or name lookup.

## Blocking calls

`Mutex.lock`, `RwLock.readLock`, `RwLock.writeLock`, `Channel.recv`, `Condvar.wait`, `Barrier.wait`, and `Thread.join` park the calling thread until the condition is met. Their polling partners (`tryLock`, `tryReadLock`, `tryWriteLock`, `tryRecv`) return a value reporting absence instead of waiting, and `Condvar.waitTimeout` waits up to a millisecond count, then returns.

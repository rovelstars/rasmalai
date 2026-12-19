---
title: Sync
description: Share atomics, channels, locks, and threads through process-wide registry ids.
section: Overview
order: 0
---

# Sync

Every shared primitive in `@std/sync` is a handle around a registry id, and `Thread` wraps a native thread slot. Two handles built with the same id point at the same cell, queue, or lock, even when the threads that built them never met.

## Handles and registries

A thread needs only the number to reach the object, so an `Int` id is what you pass between threads. Registries are separate per type: `AtomicInt.byId(5)` and `Mutex.byId(5)` are unrelated objects. The first handle for an id creates it in its zero state, and it stays registered for the rest of the run.

```rnx
import { AtomicInt, Channel } from "@std/sync";

let hits = AtomicInt.byId(1);
hits.set(0);
hits.fetchAdd(5);

let queue = Channel.byId(2);
queue.send("job");

println!(hits.get());
println!(queue.len(), queue.recv());
```

This prints `5`, then `1 job`.

## The types

- `AtomicInt`: a shared 64-bit integer with atomic read, write, add, and compare-and-swap.
- `Channel`: an unbounded first-in-first-out queue.
- `Mutex`: one holder at a time.
- `RwLock`: many readers or one writer.
- `Condvar`: park and wake threads that wait on a mutex.
- `Barrier`: release a group once every party arrives.
- `Thread`: the handle returned by `Thread.spawn`.

## Blocking and polling

Blocking calls park the calling thread until the condition is met: `Channel.recv`, `Mutex.lock`, `RwLock.readLock`, `RwLock.writeLock`, `Condvar.wait`, `Barrier.wait`, and `Thread.join`. Most have a polling partner (`tryRecv`, `tryLock`, `tryReadLock`, `tryWriteLock`) that reports absence in its return value instead of parking; `Condvar.waitTimeout` is the bounded partner.

Locks are not reentrant and record no owner, so locking twice from one thread parks forever and unlocking an unheld lock aborts the program. Give every `lock` exactly one matching `unlock` on every path out of the critical section.

## Guides

- [Handles and registry ids](guides/handles): sharing, lifetimes, and id choice.
- [Atomic counters and CAS](guides/atomics): `AtomicInt`.
- [Channels](guides/channels): queued values and producer threads.
- [Locks and condition variables](guides/locks): `Mutex`, `RwLock`, and `Condvar`.
- [Threads and barriers](guides/threads): `Thread.spawn`, `join`, and `Barrier`.

---
title: Locks and condition variables
description: Guard shared state with Mutex and RwLock, and park threads with Condvar.
section: Locks
order: 50
---

# Locks and condition variables

A lock makes a group of statements run as one critical section, protecting shared structures that an `AtomicInt` cannot: arrays, maps, or several fields that must change together.

## `Mutex`

One thread holds a `Mutex` at a time; others park in `lock` until it is released. `tryLock` takes it only when free and reports the outcome instead of waiting:

```rnx
import { Mutex } from "@std/sync";

let m = Mutex.byId(31);
m.lock();
m.unlock();
println!(m.tryLock());
m.unlock();
```

This prints `true`. Release with `unlock` only when `lock` or `tryLock` actually took the lock. The lock is not reentrant and carries no owner: locking it again from the holding thread parks forever, and unlocking an unheld lock aborts the program, so every `lock` needs exactly one matching `unlock` on each path out, including error paths. Keep sections short, since holding the lock during slow I/O serializes every other thread that needs it.

## `RwLock`

Many readers may hold an `RwLock` at once, or one writer exclusively, never both. It fits a structure read far more often than it changes:

```rnx
import { RwLock } from "@std/sync";

let r = RwLock.byId(41);
r.writeLock();
println!("read while writer:", r.tryReadLock());
println!("second writer:", r.tryWriteLock());
r.writeUnlock();
println!("read when free:", r.tryReadLock());
r.readUnlock();
```

This prints `read while writer: false`, `second writer: false`, and `read when free: true`. Readers never wait for each other; a writer waits for the last reader too, so keep read sections short when writers need progress. There is no upgrade from a held read lock to a write lock (the thread would wait for its own read access to end), and `readUnlock`/`writeUnlock` with nothing held abort the program, exactly as `Mutex.unlock` does.

## `Condvar`

A `Condvar` carries no state; it only parks and wakes threads, so the condition being waited on lives behind the mutex handed to `wait`. `wait` releases that mutex while parked and retakes it before returning, so no thread can slip between the test and the sleep:

```rnx
import { Condvar, Mutex } from "@std/sync";

let m = Mutex.byId(51);
let c = Condvar.byId(51);
m.lock();
println!("woken:", c.waitTimeout(m, 30));
m.unlock();
c.notifyAll();
println!("notify with no waiters is a no-op");
```

This prints `woken: false`, because nothing notified within 30 milliseconds, then the no-op line. The usual shape is a loop: take the mutex, test the condition, wait while it still says not ready, and re-test after every wake, because a notify sent before the sleep is missed. `waitTimeout` returns true when a notify woke the thread and false on timeout (a negative timeout counts as 0). `notifyOne` wakes one waiter and `notifyAll` every waiter; both do nothing when nobody waits. Calling `wait` or `waitTimeout` without holding the mutex aborts the program.

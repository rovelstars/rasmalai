---
title: "Settlement"
description: "Resolve, reject, attach handlers, and wait for a promise to settle."
section: Settlement
order: 20
---

# Settlement

A promise is pending, fulfilled, or rejected, and it leaves pending exactly once: the first settlement wins. Manual settlement is for values that arrive from a worker thread, an OS callback, or an I/O handler rather than an `async fn`.

## `Promise.resolve` and `Promise.reject`

These build an already-settled promise, useful in tests and as fallbacks. `wait()` reads the outcome as `Ok(payload)` or `Err(reason)`:

```rnx
let ok: Result<Int, String> = Promise.resolve(41).wait();
println!(ok.unwrap());

let bad: Result<Int, String> = Promise.reject<Int>("boom").wait();
println!(bad.isErr());
```

This prints `41`, then `true`.

## `Promise.withResolvers`

This returns a pending promise plus the calls that settle it. Keep the handles with the code that produces the value:

```rnx
let wr = Promise.withResolvers<Int>();
wr.resolve(42);
println!(wr.promise.wait().unwrap());
```

This prints `42`. Calling `resolve` or `reject` after settlement changes nothing.

## `attach`

`attach(onFulfilled, onRejected)` registers one handler per outcome. On a pending promise the pair becomes a scheduler task, run when the scheduler drains it; on an already-settled promise the matching handler runs at once on the calling thread:

```rnx
let wr = Promise.withResolvers<Int>();
wr.resolve(7);
wr.promise.attach(
    (v: Int): Void => println!("got", v),
    (e: String): Void => println!("bad", e)
);
```

This prints `got 7` immediately, because the promise had already settled. Only one handler ever runs. The instance methods `fulfill(value)` and `rejectWith(reason)` sit behind the handles; settlement clears the handler and task lists, so nothing keeps captures alive.

## `settled`

`settled()` reports whether the promise has left pending, without blocking. It does not say which outcome happened; use `wait()` for that:

```rnx
let wr = Promise.withResolvers<Int>();
println!(wr.promise.settled());
wr.resolve(7);
println!(wr.promise.settled());
```

This prints `false`, then `true`.

## `wait`

`wait()` parks the calling OS thread until settlement, pumping ready scheduler callbacks between sleeps so timers and reactor completions can settle the promise:

```rnx
let wr = Promise.withResolvers<Int>();
wr.resolve(8);
let r: Result<Int, String> = wr.promise.wait();
println!(r.unwrap());
```

This prints `8`. `wait()` has no deadline: a promise nothing settles keeps it parked. It is fine in a plain function or a `Thread.spawn` body, and a compile error inside an `async fn`.

## `cancel`

`cancel(reason)` rejects a pending promise with `reason`. After settlement it does nothing, so the first settlement still wins:

```rnx
let wr = Promise.withResolvers<Int>();
wr.promise.cancel("stopped");
wr.resolve(5);
println!(wr.promise.wait().unwrapOr(0));
```

This prints `0`, because the cancel landed first and the later `resolve` is ignored.

## Binding a native future

A promise from a Rust `async fn` may be bound to a native future. Generated wrappers call `bindFuture(id)`; application code normally never does:

```rnx
let wr = Promise.withResolvers<Int>();
wr.promise.bindFuture(987654321);
wr.promise.cancel("stopped");
println!(wr.promise.wait().unwrapOr(0));
```

The fake id is not in the runtime table, so cancelling it is a safe no-op and the promise still rejects. `cancel` releases a bound future before rejecting, and `deinit` does the same when the last reference to a pending promise drops.

## `Promise.timeout`

`Promise.timeout<T>(ms)` rejects after `ms` milliseconds, with the deadline in the scheduler's timer queue rather than a sleeping thread. Race it against work to bound how long the work may take:

```rnx
let wr = Promise.withResolvers<Int>();
let ps: Array<Promise<Int>> = [wr.promise, Promise.timeout<Int>(50)];
let r: Result<Int, String> = Promise.race<Int>(ps).wait();
println!(r.unwrapOr(0));
```

This prints `0`: the timeout rejected with `Promise timed out after 50ms` before the pending promise settled. A non-positive `ms` rejects at once.

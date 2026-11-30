---
title: "Settlement"
description: "Resolve, reject, attach handlers, and wait for a promise to settle."
section: Settlement
order: 20
---

# Settlement

A promise has three states: pending, fulfilled, and rejected. It moves out of pending once. The first settlement wins, and later calls are ignored. Most code gets a promise from an `async fn`, but sometimes the value arrives from a worker thread, an OS callback, or an I/O handler. That is when the manual handles matter.

## Already settled promises

`Promise.resolve(value)` builds a fulfilled promise. `Promise.reject(reason)` builds a rejected one. Both are useful in tests and as fallbacks.

```rnx
let ok: Result<Int, String> = Promise.resolve(41).wait();
println!(ok.unwrap());

let bad: Result<Int, String> = Promise.reject<Int>("boom").wait();
println!(bad.isErr());
```

The first line prints `41`. The second prints `true`. `wait()` returns `Ok(value)` for a fulfillment and `Err(reason)` for a rejection.

## Settle a pending promise by hand

`Promise.withResolvers<T>()` returns a pending promise plus the calls that settle it. Keep the handles with the code that produces the value.

```rnx
let wr = Promise.withResolvers<Int>();
wr.resolve(42);
println!(wr.promise.wait().unwrap());
```

The program prints `42`. `wr.promise` is the pending `Promise<Int>`, `wr.resolve(value)` fulfills it, and `wr.reject(reason)` rejects it. Calling either one after the promise has settled changes nothing.

## Attach both continuations

`attach(onFulfilled, onRejected)` registers one handler for each outcome. A pending promise registers the pair as a scheduler task and stores its id. A promise that has already settled runs the matching handler at once on the calling thread, so synchronous chains settle without a scheduler pump.

```rnx
let wr = Promise.withResolvers<Int>();
wr.promise.attach(
    (v: Int): Void => println!("got", v),
    (e: String): Void => println!("bad", e)
);
wr.resolve(7);
```

The program prints `got 7`. `resolve` settles the promise and posts its task to the scheduler. The entry driver, or a blocking `wait()` on the main thread, drains that task and runs the fulfillment handler. Only one of the two handlers runs for a given promise.

`fulfill(value)` and `rejectWith(reason)` are the instance methods behind the handles. They signal registered scheduler tasks after releasing the guard, never while holding it. Settlement clears both handler arrays and the task list, so a settled promise does not keep its handlers, captures, or suspended frames alive. Later calls to `attach` see a settled promise and run the matching handler at once instead of registering a task.

## Check whether a promise has settled

`settled()` returns a `Bool` without blocking. It is `false` while the promise is pending and `true` after either `resolve` or `reject` wins. It does not tell you which outcome happened; use `wait()` for that.

```rnx
let wr = Promise.withResolvers<Int>();
println!(wr.promise.settled());
wr.resolve(7);
println!(wr.promise.settled());
```

The program prints `false` and then `true`. `settled()` is a plain method, so it works on any `Promise<T>` in a synchronous function or in an `async fn`. It suits a loop that waits for outstanding work without setting a hidden deadline.

## Block with wait

`wait()` parks the calling OS thread until the promise settles. It has no deadline of its own: a promise that never settles keeps `wait()` parked. Between sleeps it pumps ready scheduler callbacks, so a timer or reactor completion can settle the promise. It sleeps on a condition variable, so it does not spin.

```rnx
let wr = Promise.withResolvers<Int>();
wr.resolve(8);
let r: Result<Int, String> = wr.promise.wait();
println!(r.unwrap());
```

This program prints `8`. If nothing ever settled `wr.promise`, the call would not return.

`wait()` is fine in a plain function or a `Thread.spawn` body. Inside an `async fn` it is a compile error, because parking an event-loop task would deadlock.

## Cancel a pending promise

`cancel(reason)` rejects a promise with `reason` while it is still pending. Once the promise has settled, `cancel` does nothing, so the first settlement still wins. No hooks run. If the promise has a bound native future, `cancel` releases that future before rejecting, so a producer that was still running is stopped.

```rnx
let wr = Promise.withResolvers<Int>();
wr.promise.cancel("stopped");
wr.resolve(5);
println!(wr.promise.wait().unwrapOr(0));
```

This prints `0`, because the cancel rejected the promise first and the later `resolve` is ignored.

## Bind a native future

A promise returned by a Rust `async fn` is bound to one native future. Generated wrappers call `bindFuture(id)` with the id returned by the runtime. The id is stored only while the promise is pending. Settlement clears the id without cancelling, because the runtime has already removed a future that delivered its outcome.

`cancel(reason)` is the explicit way to stop a bound future. The `deinit` block on `Promise` does the same when the last reference to a pending promise goes away, so dropping the promise does not leave a native future behind. A settled promise holds no id and deinit does nothing. The id is an integer, so binding a future adds no object edge and creates no reference cycle.

```rnx
let wr = Promise.withResolvers<Int>();
wr.promise.bindFuture(987654321);
wr.promise.cancel("stopped");
println!(wr.promise.wait().unwrapOr(0));
```

The fake id in this example is not in the runtime table, so cancellation is a safe no-op and the promise still rejects with `stopped`. Real ids come from the generated wrapper, not from application code.

## Add a deadline with timeout

`Promise.timeout<T>(ms)` returns a promise that rejects after `ms` milliseconds. The deadline lives in the scheduler's timer queue, so no thread sleeps for the duration. Race it against work to bound how long the work may take. A non-positive `ms` rejects at once.

```rnx
let wr = Promise.withResolvers<Int>();
let ps: Array<Promise<Int>> = [wr.promise, Promise.timeout<Int>(5000)];
let r: Result<Int, String> = Promise.race<Int>(ps).wait();
```

Here `r` holds the work's payload if it settles within five seconds, or a rejection with the reason `Promise timed out after 5000ms` if it does not. The deadline lives in the explicit `Promise.timeout` call, not in `wait()`.

---
title: "Getting started with @std/async"
description: "Import Promise, await an async function, and bridge to synchronous code with wait."
section: Getting started
order: 10
---

# Getting started with @std/async

A `Promise<T>` settles exactly once: fulfillment carries a payload, rejection a string reason. Reach for `@std/async` when a function cannot answer now, or when several later answers must combine.

## Settlement

`Promise.resolve` and `Promise.reject` build an already-settled promise. `wait()` reads the outcome as a `Result`:

```rnx
import { Promise } from "@std/async";

println!(Promise.resolve(41).wait().unwrapOr(0));
println!(Promise.reject<Int>("boom").wait().unwrapOr(0));
```

This prints `41`, then `0`. The first settlement wins, so later `resolve` or `reject` calls on a pending promise change nothing.

## Awaiting in an `async fn`

Inside another `async fn`, `await` suspends until the promise settles and resumes with the payload:

```rnx
async fn compute(): Promise<Int> {
    return 42;
}

async fn total(): Promise<Int> {
    return await compute() + 1;
}

println!(await total());
```

This prints `43` at the top level of the entry file. Calling `wait()` instead inside an `async fn` is a compile error, because parking an event-loop task deadlocks.

## Bridging with `wait()`

Ordinary synchronous code bridges with `wait()`, which parks the calling thread until settlement:

```rnx
import { Promise } from "@std/async";

async fn answer(): Promise<Int> {
    return 42;
}

fn Main(): Int {
    println!(answer().wait().unwrapOr(0));
    return 0;
}
```

This prints `42`. `wait()` sets no deadline of its own, so a promise that never settles keeps it parked forever.

## Deadlines and cancellation

Bound a wait by racing the work against `Promise.timeout(ms)`, which rejects after `ms` milliseconds. Race a pending promise against a 50 ms timeout to see the deadline fire:

```rnx
let pending = Promise.withResolvers<Int>();
let ps: Array<Promise<Int>> = [pending.promise, Promise.timeout<Int>(50)];
println!(Promise.race<Int>(ps).wait().unwrapOr(0));
```

This prints `0`. To reject a pending promise right away instead, call `cancel(reason)` on it; on a settled promise `cancel` does nothing.

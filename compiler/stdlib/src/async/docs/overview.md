---
title: "@std/async"
description: "One-shot promises, settlement handles, chaining helpers, and combinators."
section: Overview
order: 0
---

# @std/async

`@std/async` owns the `Promise<T>` type, the manual settlement handles from `Promise.withResolvers`, and the `PromiseResult` records returned by `Promise.allSettled`. A promise settles once. Fulfillment carries a payload. Rejection carries a string reason.

`Promise` is the type an `async fn` returns and the value `await` settles. The stock prelude re-exports `Promise`, `PromiseResult`, and `PromiseWithResolvers`, so programs on the stock prelude need no import. A prelude that does not declare `Promise` disables async lowering, and the compiler reports `E108` naming the prelude and the missing name.

```rnx
async fn answer(): Promise<Int> {
    return 42;
}

fn Main(): Int {
    println!(answer().wait().unwrapOr(0));
    return 0;
}
```

The program prints `42`. `answer()` returns a fulfilled promise, `wait()` blocks for the settlement, and `unwrapOr(0)` supplies a default for a rejection.

The package has three jobs. It creates promises through `Promise.resolve`, `Promise.reject`, and `Promise.withResolvers`. It chains work with `then`, `catchReject`, and `finallyDo`. It runs several promises together with `all`, `allSettled`, `race`, and `any`. Every combinator returns a new promise and leaves its inputs untouched.

`wait()` blocks until settlement and sets no deadline of its own. `settled()` reports whether that settlement has happened without blocking. `cancel(reason)` rejects a pending promise, and `Promise.timeout(ms)` builds a promise that rejects after `ms` milliseconds so you can race it against work. Deadlines are always explicit calls.

A promise may be bound to a native future from a Rust `async fn`. The generated wrapper calls `bindFuture(id)` with the runtime id. `cancel(reason)` releases that future before rejecting the promise. If the last reference to a pending promise goes away, `Promise.deinit` releases the future too. Settlement clears the id without cancelling, because a future that delivered the outcome has already been removed. The id is only an integer and adds no object edge.

Settlement clears both the fulfillment and rejection handler arrays. A settled promise runs the matching handlers once and drops both arrays, so queued closures cannot keep their captures or suspended frames alive.

## Guides

[Settlement](guides/settlement) covers the promise states, manual handles, `attach`, and `wait`. [Chaining](guides/chaining) covers `then`, `catchReject`, and `finallyDo`. [Combinators](guides/combinators) covers `all`, `allSettled`, `race`, and `any`. [Async functions](guides/async-functions) covers `async fn`, `await`, and the language rules around them.

---
title: "@std/async"
description: "One-shot promises, settlement handles, chaining helpers, and combinators."
section: Overview
order: 0
---

# @std/async

A promise settles once, with a payload on fulfillment or a string reason on rejection. `@std/async` provides the `Promise<T>` type, the manual handles that settle one from outside, and the combinators that join several into one.

## Creating promises

`Promise.resolve` and `Promise.reject` make a settled promise. `Promise.withResolvers()` makes a pending one plus the `resolve`/`reject` calls that settle it, for values that arrive from a worker thread or an OS callback:

```rnx
let wr = Promise.withResolvers<Int>();
wr.resolve(42);
println!(wr.promise.wait().unwrapOr(0));
```

This prints `42`. The stock prelude re-exports `Promise`, `PromiseResult`, and `PromiseWithResolvers`, so programs on it need no import. A prelude that does not declare `Promise` disables async lowering (`E108`).

## Chaining and combining

`then` transforms a fulfillment, `thenCatch` handles both outcomes in one call, `catch` turns a rejection back into a value, and `finally` runs cleanup on either outcome. Each returns a new promise and leaves the original alone. `Promise.try` calls a function at once and settles with its result or its thrown message. `all`, `allSettled`, `race`, and `any` take an array of promises and return one promise for the combined outcome. See [Chaining](guides/chaining) and [Combinators](guides/combinators).

Names follow MDN `Promise`. `catch`, `finally`, and `try` are rnx keywords, and member positions (after a dot, or as a method name) accept them, so `Promise.catch`, `Promise.finally`, and `Promise.try` keep their MDN names. The MDN two-argument `then` is `thenCatch`.

## Waiting, deadlines, and cancellation

`wait()` parks the calling thread until settlement and sets no deadline. `settled()` reports whether settlement happened without blocking. `cancel(reason)` rejects a pending promise, and racing against `Promise.timeout(ms)` is how a wait gets a deadline. Inside an `async fn`, use `await` instead of `wait()`. See [Settlement](guides/settlement) and [Async functions](guides/async-functions).

## Native futures

A promise returned by a Rust `async fn` can be bound to a native future with `bindFuture(id)`, which generated wrappers call. `cancel` releases that future before rejecting, and dropping a pending promise releases it through `deinit`. Settlement clears the id without cancelling, because a future that delivered its outcome is already gone. The id is a plain integer, so binding adds no object edge.

Settlement also clears both handler lists, so a settled promise does not keep captured closures or suspended frames alive.

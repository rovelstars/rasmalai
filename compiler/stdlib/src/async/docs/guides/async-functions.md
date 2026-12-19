---
title: "Async functions"
description: "Write async fn, await a promise, and know when to bridge with wait."
section: Async functions
order: 50
---

# Async functions

An `async fn` runs its body as a promise, and `await` suspends the current task until that promise settles. Suspension resumes the task when the value is ready; `Thread.spawn` plus `join()` instead blocks a whole OS thread.

## `async fn` and `await`

`await` resumes with the payload. A rejection from the awaited promise rejects the awaiting `async fn` in turn:

```rnx
async fn compute(): Promise<Int> {
    return 42;
}

async fn total(): Promise<Int> {
    let value: Int = await compute();
    return value + 1;
}

println!(await total());
```

This prints `43`.

## Top-level `await`

Loose statements in the entry file run inside a synthesized `async fn Main`, so top-level `await` works there and nowhere else outside an `async fn`:

```rnx
async fn compute(): Promise<Int> {
    return 42;
}

println!(await compute());
```

This prints `42`. A top-level `return <Int>` sets the process exit code, and falling through returns `0`. Files reached through `import` stay declarative: an executable statement there is an error.

## `wait` from synchronous code

`wait()` bridges from ordinary code: it blocks the calling OS thread and returns `Result<T, String>`, with no deadline of its own. Race against `Promise.timeout(ms)` for a cutoff, or `cancel(reason)` to reject early. Inside an `async fn`, calling `wait()` is a compile error, because parking an event-loop task would deadlock.

`await` outside an `async fn` is `E109`, except at the top level of the entry file. Direct `.poll()` calls are `E111`; the polling model is retired.

## The prelude must declare `Promise`

Async lowering needs the selected prelude to declare `Promise`. A prelude that omits it makes `async fn` and `await` fail with `E108`, naming the prelude and the missing name. The stock prelude provides it.

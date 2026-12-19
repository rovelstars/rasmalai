---
title: "Chaining"
description: "Transform a fulfillment, recover from a rejection, and run cleanup with then, catchReject, and finallyDo."
section: Chaining
order: 30
---

# Chaining

`then` transforms a fulfillment, `catchReject` turns a rejection back into a value, and `finallyDo` runs cleanup on either outcome. Each method returns a new promise and leaves the original alone, so a chain settles independently at every link.

## `then`

The closure runs on a fulfillment and its result becomes the new payload. A rejection skips the closure and reaches the new promise unchanged:

```rnx
let a: Result<Int, String> = Promise.resolve(20).then<Int>((v: Int): Int => v + 1).wait();
println!(a.unwrap());

let b: Result<Int, String> = Promise.reject<Int>("bad").then<Int>((v: Int): Int => v + 1).wait();
println!(b.isErr());
```

This prints `21`, then `true`: the second chain is still rejected, which is why `catchReject` exists.

## `catchReject`

A fulfillment passes through with its payload untouched. A rejection runs the closure, and the new promise fulfills with its result:

```rnx
let r: Result<Int, String> = Promise.reject<Int>("x").catchReject<Int>((e: String): Int => 99).wait();
println!(r.unwrap());
```

This prints `99`. Put the recovery where a failure has a sensible fallback value.

## `finallyDo`

The closure runs on either outcome, before the new promise settles, and the original settlement carries forward:

```rnx
let r: Result<Int, String> = Promise.resolve(7).finallyDo(() => println!("done")).wait();
println!(r.unwrap());
```

This prints `done`, then `7`. Because the closure runs first, its output lands before whatever `wait()` reads.

The three compose in order: `load().then(f).catchReject(g).finallyDo(h)` transforms, recovers, then cleans up, each step settling its own new promise.

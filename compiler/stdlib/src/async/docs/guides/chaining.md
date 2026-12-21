---
title: "Chaining"
description: "Transform a fulfillment, recover from a rejection, and run cleanup with then, thenCatch, catch, and finally."
section: Chaining
order: 30
---

# Chaining

`then` transforms a fulfillment, `thenCatch` handles both outcomes in one call, `catch` turns a rejection back into a value, and `finally` runs cleanup on either outcome. Each method returns a new promise and leaves the original alone, so a chain settles independently at every link.

## Names against MDN `Promise`

Most names match MDN `Promise` exactly. `catch`, `finally`, and `try` are rnx keywords, and member positions (after a dot, or as a method name) accept them, so they keep their MDN names too:

| MDN | rnx |
| --- | --- |
| `promise.catch(onRejected)` | `promise.catch(onRejected)` |
| `promise.finally(onFinally)` | `promise.finally(onFinally)` |
| `Promise.try(callback)` | `Promise.try(callback)` |
| `promise.then(onFulfilled)` | `promise.then(onFulfilled)` |
| `promise.then(onFulfilled, onRejected)` | `promise.thenCatch(onFulfilled, onRejected)` |

The two-argument `then` has its own name because a generic method cannot leave a trailing handler optional. `wait()` has no MDN counterpart. It is the rnx blocking bridge back to ordinary code.

## `then`

The closure runs on a fulfillment and its result becomes the new payload. A rejection skips the closure and reaches the new promise unchanged:

```rnx
let a: Result<Int, String> = Promise.resolve(20).then<Int>((v: Int): Int => v + 1).wait();
println!(a.unwrap());

let b: Result<Int, String> = Promise.reject<Int>("bad").then<Int>((v: Int): Int => v + 1).wait();
println!(b.isErr());
```

This prints `21`, then `true`: the second chain is still rejected, which is why `catch` and `thenCatch` exist. A handler that throws rejects the new promise with the thrown message.

## `thenCatch`

`thenCatch` is the two-argument MDN `then`. A fulfillment runs the first closure; a rejection runs the second closure instead of passing through, so one call both transforms and recovers:

```rnx
let a: Result<Int, String> = Promise.resolve(20).thenCatch<Int>((v: Int): Int => v + 1, (e: String): Int => 99).wait();
println!(a.unwrap());

let b: Result<Int, String> = Promise.reject<Int>("bad").thenCatch<Int>((v: Int): Int => v + 1, (e: String): Int => 99).wait();
println!(b.unwrap());
```

This prints `21`, then `99`.

## `Promise.try`

`Promise.try(callback)` calls `callback` at once. A normal return fulfills the promise with the result; a synchronous throw rejects it with the thrown message:

```rnx
let ok: Result<Int, String> = Promise.try<Int>((): Int => 41).wait();
println!(ok.unwrap());

let bad: Result<Int, String> = Promise.try<Int>((): Int throws => { throw "boom"; }).wait();
println!(bad.isErr());
```

This prints `41`, then `true`. Use it to turn a throwing call into a promise the rest of a chain can handle.

## `catch`

This is MDN `catch`. A fulfillment passes through with its payload untouched. A rejection runs the closure, and the new promise fulfills with its result. A closure that throws rejects the new promise with the thrown message:

```rnx
let r: Result<Int, String> = Promise.reject<Int>("x").catch<Int>((e: String): Int => 99).wait();
println!(r.unwrap());
```

This prints `99`. Put the recovery where a failure has a sensible fallback value.

## `finally`

This is MDN `finally`. The closure runs on either outcome, before the new promise settles, and the original settlement carries forward. If the closure throws, the new promise rejects with the thrown message instead, on either path:

```rnx
let r: Result<Int, String> = Promise.resolve(7).finally(() => println!("done")).wait();
println!(r.unwrap());
```

This prints `done`, then `7`. Because the closure runs first, its output lands before whatever `wait()` reads.

The methods compose in order: `load().then(f).catch(g).finally(h)` transforms, recovers, then cleans up, each step settling its own new promise.

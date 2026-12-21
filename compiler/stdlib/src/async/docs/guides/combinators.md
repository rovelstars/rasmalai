---
title: "Combinators"
description: "Run several promises with all, allSettled, race, and any."
section: Combinators
order: 40
---

# Combinators

A combinator takes an array of promises and returns one promise for the combined outcome, leaving the inputs untouched. The four differ in the question they answer: did every input succeed, what did each input do, which settled first, and which succeeded first.

## `Promise.all`

Fulfills with the payloads in input order, whatever order the inputs settle in. The first rejection rejects the result, later settlements are ignored, and an empty array fulfills with an empty array:

```rnx
let ps: Array<Promise<Int>> = [Promise.resolve(1), Promise.resolve(2)];
let all: Result<Array<Int>, String> = Promise.all<Int>(ps).wait();
let got: Array<Int> = all.unwrap();
println!(got.join(","));
```

This prints `1,2`. The order comes from the input array, not from settlement order.

## `Promise.allSettled`

Never rejects. It fulfills with one `PromiseResult<T>` per input, in input order: `status` is `"fulfilled"` or `"rejected"`, `value` holds the payload (or `null` on rejection), and `reason` holds the message (or `""` on fulfillment):

```rnx
let ps: Array<Promise<Int>> = [Promise.resolve(5), Promise.reject<Int>("bad")];
let all: Result<Array<PromiseResult<Int>>, String> = Promise.allSettled<Int>(ps).wait();
let got: Array<PromiseResult<Int>> = all.unwrap();
println!(got[0].status);
println!(got[1].reason);
```

This prints `fulfilled`, then `bad`. An empty array fulfills with an empty array.

## `Promise.race`

Settles with whichever input settles first, fulfillment or rejection alike; later settlements are ignored. The losing inputs keep running, so do not hand `race` work that must stop when it loses:

```rnx
let ps: Array<Promise<Int>> = [Promise.resolve(1), Promise.resolve(2)];
println!(Promise.race<Int>(ps).wait().unwrap());
```

This prints `1`. An empty array never settles, so `wait()` on its result blocks forever. Bound a race by adding a timeout as one input; the pending promise below never settles, so the 50 ms timeout wins:

```rnx
let pending = Promise.withResolvers<Int>();
let ps: Array<Promise<Int>> = [pending.promise, Promise.timeout<Int>(50)];
let r: Result<Int, String> = Promise.race<Int>(ps).wait();
println!(r.unwrapOr(0));
```

This prints `0`, rejected with `Promise timed out after 50ms`.

## `Promise.any`

Fulfills with the first payload to arrive. It rejects only once every input has rejected, with one aggregate message holding every reason in input order (`"AggregateError: 2 errors: a | b"` for reasons `a` and `b`); an empty array rejects at once with `"AggregateError: no promises"`. Rejection reasons are strings across this package, so the MDN `AggregateError` travels as that message rather than as an error object:

```rnx
let mixed: Array<Promise<Int>> = [Promise.reject<Int>("no"), Promise.resolve(5)];
println!(Promise.any<Int>(mixed).wait().unwrap());
```

This prints `5`, because one rejection does not stop a later fulfillment from winning.

When every input rejects, the reasons ride along in input order:

```rnx
let doomed: Array<Promise<Int>> = [Promise.reject<Int>("a"), Promise.reject<Int>("b")];
let last: Result<Int, String> = Promise.any<Int>(doomed).wait();
switch last {
case .Ok(v): println!(v); pass;
case .Err(e): println!(e); pass;
}
```

This prints `AggregateError: 2 errors: a | b`.

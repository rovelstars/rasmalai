---
title: Getting started with @std/random
description: Import Rng, seed two streams, and confirm they produce the same values.
section: Getting started
order: 10
---

# Getting started with @std/random

`Rng` is a seeded Xoshiro256++ stream: the same seed and the same calls replay the same draws. `CryptoRng` draws from the operating system and has no seed. Reach for `Rng` in tests and simulations, and for `CryptoRng` when nobody may predict the value.

## Seeded streams

`next()` returns one raw signed 64-bit word and advances the state. `int(min, max)` draws from the inclusive range. Equal seeds give equal streams.

```rnx
import { Rng } from "@std/random";

let a = Rng.seeded(7);
let b = Rng.seeded(7);
let x = a.next();
let y = b.next();
println!(x == y);
println!(a.int(1, 10), b.int(1, 10));
```

The first line is `true`, and the last line prints two equal numbers, because both streams started at seed `7` and received the same calls in the same order.

## OS entropy

`CryptoRng.int()` returns one OS-provided word per call. There is no seed to replay and no state to save.

```rnx
import { CryptoRng } from "@std/random";

println!(CryptoRng.int() == CryptoRng.int());
```

That prints `false` in practice: two calls draw two independent words. Use it for keys, tokens, and salts. [Seeded streams](guides/seeded-streams) covers ranges, `bool()`, and why a seeded stream is never a substitute for OS entropy.

On freestanding targets there is no entropy source, and `CryptoRng.int()` returns 0 on every call. Two calls then compare equal, which is the tell. Do not use `CryptoRng` for secrets in a freestanding build; `Rng.seeded(seed)` still works there, because it is plain arithmetic with no runtime source behind it.

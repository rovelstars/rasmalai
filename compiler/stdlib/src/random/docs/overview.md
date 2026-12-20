---
title: Random streams
description: Reproducible seeded streams for tests and OS entropy for security-sensitive values.
section: Overview
order: 0
---

# Random streams

`@std/random` gives you a seeded `Rng` that replays the same draws for the same seed, and `CryptoRng` for OS entropy with no seed. Use `Rng` in tests and simulations where a failure must reproduce; use `CryptoRng` for keys, tokens, and salts.

`Rng` is a Xoshiro256++ stream. `next()` returns one raw signed 64-bit word and advances the state. `int(min, max)` returns an integer in the inclusive range, and `bool()` returns a coin flip. `CryptoRng.int()` is a static call that returns one OS-provided word.

```rnx
import { Rng, CryptoRng } from "@std/random";

let r = Rng.seeded(7);
println!(r.int(1, 6));
println!(r.bool());
println!(CryptoRng.int());
```

The first two lines repeat on every run for seed `7`. The third does not.

Use `Rng.seeded` in tests, simulations, and procedural generation where you need to replay a sequence. Use `CryptoRng` whenever an attacker must not predict the value. A seeded stream is not a substitute for OS entropy.

`Rng` is plain integer arithmetic, so it draws the same sequence on every target, freestanding included. `CryptoRng` needs an entropy source in the runtime, and freestanding targets have none: there every draw returns 0. Never use `CryptoRng` for keys, tokens, or salts in a freestanding build. Repeated 0 draws mean no entropy is available (a real source returns 0 about once in 2^64 draws). Approving the `random` capability does not create a source where the target has none. `@std/crypto` `randomBytes` detects a constant-zero source and throws instead of filling predictable bytes.

## Guide

[Seeded streams](guides/seeded-streams) covers reproducibility, ranges, and the difference between the two generators.

---
title: Testing
description: Keep benchmark work from being optimized away and assert allocation balance in tests.
section: Overview
order: 0
---

# Testing

@std/testing has two functions outside normal program runs. `blackBox(v)` returns its argument through the backend's black-box barrier, so an optimizing backend cannot delete the work that produced it; `liveCount()` returns the runtime's live object-plus-array count, for snapshot-and-compare leak checks.

```rnx
import { blackBox } from "@std/testing";

println!(blackBox(40 + 2));
```

This prints `42`.

## Tests are not in this module

`test fn` blocks, the `assert(cond, message)` builtin, and the `rnx test`
runner are part of the language and toolchain. You do not import @std/testing
to write a test. Import it when a test needs an allocation snapshot, or when
a benchmark needs a black-box fence.

`bench` blocks are timed by `rnx bench` and need no `Main` and no test registration.

## Guides

- [Benchmarking](guides/benchmarking) covers `blackBox`, `bench` blocks,
  and the limits of the return type.
- [Leak checks](guides/leak-checks) covers `liveCount` and the shape of an
  allocation-balance test.

Start with [Getting started](getting-started) for a runnable program.

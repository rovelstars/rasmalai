---
title: Getting started with Testing
description: Run blackBox in a small program and see the value come back unchanged.
section: Getting started
order: 10
---

# Getting started with Testing

`@std/testing` has two functions. `blackBox(v)` passes a value through the backend's black-box barrier unchanged, so optimizing backends cannot delete the work that produced it. `liveCount()` returns the runtime's live object-plus-array count, for snapshot-and-compare leak checks. Tests themselves are language features (`test fn` blocks, `assert`, `rnx test`); this package only supports them.

## blackBox

The result is typed `Any`: arithmetic works, assigning it to a narrower binding does not.

```rnx
import { blackBox } from "@std/testing";

let total = blackBox(40) + blackBox(2);
println!(total);
```

```text
42
```

In a benchmark the call goes on the result of the measured work, inside a `bench` block. [Benchmarking](guides/benchmarking) covers `bench` blocks and that return-type rule.

## liveCount

Snapshot before and after the code under test, and assert the counts balance. The absolute count depends on the backend and surrounding code, so compare two snapshots, never a fixed number:

```rnx
import { liveCount } from "@std/testing";

fn useArray(): Int {
    let values = [1, 2, 3];
    return values.len();
}

let before = liveCount();
useArray();
println!(liveCount() >= before);
```

[Leak checks](guides/leak-checks) shows the same shape inside a `test fn`.

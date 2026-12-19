---
title: "Getting started with @std/simd"
description: "Import Vec4f and Vec4i and run a first vector program."
section: Getting started
order: 10
---

# Getting started with @std/simd

`Vec4f` holds four 32-bit floats and `Vec4i` holds four signed 32-bit ints, each in one 128-bit register value. Building one, combining two, or reading a lane allocates nothing. Reach for them when four related values move together: a position, a color, a row of samples.

## Vec4f

`splat(v)` broadcasts one value to all four lanes. `+`, `-`, `*`, and `/` apply per lane and return a new vector. Lane order is `x`, `y`, `z`, `w`.

```rnx
import { Vec4f } from "@std/simd";

let v = Vec4f.splat(2.0);
println!(v.x() == 2.0, v.w() == 2.0);
let sum = v + Vec4f.splat(3.0);
println!(sum.z());
```

```text
true true
5.0
```

`x()`, `y()`, `z()`, and `w()` read a fixed lane. `get(lane)` reads a lane chosen at run time, for indices a loop supplies. Vectors have no `==`; extract lanes and compare those.

## Vec4i

`Vec4i` lanes are signed 32-bit and wrap instead of growing. Reading a lane sign-extends, so `-1` reads back as `-1`:

```rnx
import { Vec4i } from "@std/simd";

let a = new Vec4i(1, 2, 3, 4);
let b = Vec4i.splat(10);
println!((a + b).x() == 11, (a + b).w() == 14);
```

```text
true true
```

`min`, `max`, `dot`, and `sqrt` belong to `Vec4f` only. [Float vectors](guides/float-vectors) and [Integer vectors](guides/integer-vectors) cover the rest. [Portability](guides/portability) covers lane traps and NaN rules.

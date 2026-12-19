---
title: "Getting started with @std/math"
description: "Import Math and Vec2 and run a first numeric program."
section: Getting started
order: 10
---

# Getting started with @std/math

`@std/math` provides scalar `Float` helpers on `Math` and the `Vec2` type for 2D positions, offsets, and directions. Reach for it when geometry or trigonometry shows up in ordinary code.

## Vec2

`Vec2` is a plain record: `x` and `y` are public and mutable, and nothing is normalized or range-checked. `dot`, `lengthSq`, and `length` read the current fields.

```rnx
import { Math, Vec2 } from "@std/math";

let v = new Vec2(3.0, 4.0);
println!(v.length());
println!(Math.sin(Math.PI() / 2.0));
```

```text
5.0
1.0
```

The first line is the length of `(3.0, 4.0)`. Compare squared lengths with `lengthSq()` when you only need to know which vector is longer.

## Angles are radians

Every trigonometric call takes radians. Convert degrees once at the edge with `value * Math.PI() / 180.0`:

```rnx
import { Math } from "@std/math";

let deg = 90.0;
println!(Math.sin(deg * Math.PI() / 180.0) == 1.0);
println!(Math.cos(Math.PI()) == 0.0 - 1.0);
println!(Math.atan2(1.0, 1.0) * 180.0 / Math.PI());
```

`atan2` takes y first, then x. [Scalar math](guides/scalar-math) covers rounding, powers, roots, and NaN behavior. [Trigonometry](guides/trigonometry) and [Vectors](guides/vectors) go deeper on angles and `Vec2`.

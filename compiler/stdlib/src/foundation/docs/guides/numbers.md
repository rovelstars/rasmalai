---
title: "Numbers and booleans"
description: "Work with Float, FastFloat, and Bool values and their built-in methods."
section: Numbers
order: 20
---

# Numbers and booleans

`Float` is the strict IEEE-754 double for measurements and fractions; `FastFloat` is the same storage with relaxed optimization rules for hot numeric code. The methods below are compiler builtins and need no import.

## Float round trips

A `Float` converts to text with `toString()`. `toBits()` gives the raw bit pattern as an `Int`, and `Float.fromBits(bits)` rebuilds the value.

```rnx
let c: Float = 10.5 * 2.0 + 20.25;
println!(c);
println!(Float.fromBits(c.toBits()) == c);
```

The first line prints `41.25`. The second prints `true`, because the bits rebuild the same value.

`Float.nan()` builds a NaN, and `Float.isNaN(x)` tests for one:

```rnx
let missing = Float.nan();
println!(Float.isNaN(missing));
println!(Float.isNaN(0.0));
```

The lines print `true` and `false`. `Float.fma(a, b, c)` computes `a * b + c` as one fused multiply-add.

## FastFloat needs a conversion

`Float` and `FastFloat` never mix in one expression. The mix is `E305`, so name the conversion you mean. `asFast()` goes to relaxed mode and `asStrict()` comes back.

```rnx
let c: Float = 10.5 * 2.0 + 20.25;
let scaled = c.asFast() * 2.0.asFast();
println!(scaled == 82.5.asFast(), scaled.asStrict());
```

That one line prints `true 82.5`: the comparison is `true` because both sides are `FastFloat`, and `asStrict()` reads the same value back as a strict `Float`. A comparison between a `Float` and a `FastFloat` needs one side converted first.

## Wrapping integer arithmetic and bit helpers

An `Int` is a signed 64-bit two's-complement value, and the plain operators wrap on overflow: `9223372036854775807 + 1` gives `-9223372036854775808`. The `wrapping*` extension methods state the same wrap on purpose, so hash and bit-mixing code reads as deliberate: `wrappingAdd`, `wrappingSub`, `wrappingMul`, `wrappingDiv`, `wrappingRem`, `wrappingShl`, and `wrappingShr`. Division truncates toward zero, the minimum value divided by -1 wraps back to itself, and division or remainder by zero traps with `division by zero`, the same error `/` and `%` raise. Shift amounts are taken modulo 64, negative amounts included, and `wrappingShr` sign-extends like `>>`.

The bit helpers work on the 64-bit pattern: `countOnes()` counts the 1 bits (64 for -1), `leadingZeros()` and `trailingZeros()` count zeros at either end (64 for 0), and `rotateLeft(bits)` and `rotateRight(bits)` rotate by the amount modulo 64, so a full turn of 64 returns the value unchanged.

```rnx
println!(9223372036854775807.wrappingAdd(1));
println!((0 - 1).countOnes(), 1.rotateRight(1));
```

The lines print `-9223372036854775808` and `64 -9223372036854775808`.

## Booleans render as words

`Bool.toString()` prints `true` or `false` rather than a number:

```rnx
println!((1 < 2).toString());
println!((1 > 2).toString());
```

The lines print `true` and `false`.

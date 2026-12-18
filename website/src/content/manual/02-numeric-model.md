---
title: "Numeric Model"
description: "Unified 64-bit semantics: integers, floats, bitwise ops, and conversions."
section: "Syntax and Primitives"
icon: "Sigma"
---

# Numeric Model

Rasmalai has no platform-dependent arithmetic. Every numeric type has a fixed width on all four backends (interpreter, Cranelift JIT, LLVM, AOT). `Int` and strict `Float` are additionally bit-identical across backends; `FastFloat` permits reassociation, so its last bits may differ between backends. This chapter states them exactly.

## Integers: signed and unsigned

`Int` is a 64-bit two's-complement signed integer on every platform. Unsigned values use `UInt`, `UInt64`, `UInt32`, `UInt16`, and `UInt8`. `Byte` is the one-byte unsigned type used by byte buffers and C interfaces.

| Type | Width | Range |
|---|---|---|
| `Int8` | 8 | -128..127 |
| `Byte`, `UInt8` | 8 | 0..255 |
| `Int16` | 16 | -32768..32767 |
| `UInt16` | 16 | 0..65535 |
| `Int32` | 32 | -2147483648..2147483647 |
| `UInt32` | 32 | 0..4294967295 |
| `Int`, `Int64` | 64 | -9223372036854775808..9223372036854775807 |
| `UInt`, `UInt64` | 64 | 0..18446744073709551615 |

All unsigned types are stored as 64-bit values. Their declared width controls literal range checks and what `as` casts keep.

- **Overflow wraps** modulo 2^64 for `Int` and `UInt`. There is no overflow trap and no undefined behavior.
- **Division and remainder use the declared signedness.** `17 / 5` is signed division; `18446744073709551615 / 2` is unsigned division. Division and remainder by zero are runtime fatals.
- **Literals** can reach the full `UInt` range: decimal (`18446744073709551615`), hex (`0xFFFFFFFFFFFFFFFF`), and binary, with `_` digit separators. A literal above `u64::MAX` is `E306`.
- **Initialization**: a non-negative integer literal can initialize an unsigned variable when it fits the declared width. A negative or out-of-range literal is `E306`.
- **No implicit mixing.** A `UInt` value and an `Int` value cannot be combined in one expression without a conversion. A plain integer literal adopts the unsigned type of the other operand, so `max / 2` works. `UInt(x)` and `Int(x)` convert explicitly by reinterpreting the bits. `E306` reports any other mix.
- **`as` casts truncate** to the target width. `4294967296 as UInt8` is `0`.

```rnx
let max: UInt = 18446744073709551615
let half = max / 2
println!(max, half);
let small: UInt8 = 255
let wrapped = 4294967296 as UInt8
println!(small, wrapped);
```

## Bitwise operators

`&`, `|`, `^`, and unary `~` operate on `Int` or `UInt` with C-style precedence (`~` tightest, then `&`, `^`, `|`, all above equality). Both operands must use the same signedness. For `UInt`, `>>` shifts in zero bits just like `>>>`. Combined with hex literals they express bit patterns directly:

```rnx
let flags = 0b1010;
println!(flags & 0b0010);
println!(flags | 0b0101);
println!(flags ^ 0b1111);
println!(~0 & 0xFF);
```

## Operator precedence and conversion reference

Arithmetic binds in this order, tightest first: unary (`-x`, `~x`), `*` `/` `%`, `+` `-`, shifts (`<<` `>>` `>>>`), bitwise `&`, `^`, `|`, comparisons, equality. Parentheses override. Mixing `Float` and `FastFloat` in one expression without an explicit conversion is an `E305` error; `Int` operands inside `Float` arithmetic convert implicitly. Mixing `Int` and `UInt` values is an `E306` error.

| Expression | Result | Rule |
|---|---|---|
| `17 / 5` | `3` | integer division truncates toward zero |
| `17 % 5` | `2` | remainder keeps the dividend sign |
| `Int(3.9)` | `3` | truncates toward zero |
| `Int(-3.9)` | `-3` | truncates toward zero, not floor |
| `Float(7) / 2.0` | `3.5` | `Int` converts implicitly |
| `1 << 67` | `8` | shift amount masks to 6 bits (shifts by 3) |
| `(-8) >> 2` | `-2` | arithmetic right shift sign-extends |
| `(-1) >>> 1` | `9223372036854775807` | logical right shift zero-fills |

```rnx
assert(17 / 5 == 3 && 17 % 5 == 2, "divmod");
assert(Int(3.9) == 3 && Int(-3.9) == -3, "trunc");
assert((1 << 67) == 8, "mask");
assert(((-8) >> 2) == -2, "arith shift");
```

Division or remainder by zero aborts with a fatal diagnostic on every backend. It never yields a value. Overflow wraps modulo 2^64 with no trap.

## Math intrinsic reference

`Math.sqrt`, `Math.sin`, `Math.floor`, `Math.log`, and related intrinsics take and return `Float`:

| Call | Result | Edge input |
|---|---|---|
| `Math.sqrt(2.0)` | `1.414...` | negative input yields NaN |
| `Math.floor(3.9)` | `3.0` | negative values round toward negative infinity |
| `Math.log(0.0)` | negative infinity | negative input yields NaN |
| `Float.nan()` | canonical `0x7FF8000000000000` | — |
| `Float.isNaN(x)` | `Bool` | true only for NaN; `x != x` is also true for NaN |
| `x.toBits()` / `Float.fromBits(b)` | `Int` / `Float` | exact bit round-trip |

```rnx
import { Math } from "@std/math";

assert(Float.isNaN(Math.sqrt(-1.0)), "sqrt neg");
assert(Float.isNaN(Math.log(-1.0)), "log neg");
assert(Math.floor(-3.2) == -4.0, "floor neg");
let bits = 1.5.toBits();
assert(Float.fromBits(bits) == 1.5, "bits round-trip");
```

Shifts work on `Int`: `<<` (left), `>>` (arithmetic right, sign-extending), `>>>` (logical right, zero-fill). They bind tighter than comparisons but looser than `+`/`-`, and the shift amount masks to 6 bits (`1 << 67` shifts by 3). Compound forms `<<=`, `>>=`, `>>>=` update in place:

```rnx
println!(1 << 3);
println!((-8) >> 2);
println!((-1) >>> 1);
```

## Floats: strict by default, fast by consent

`Float` is IEEE-754 double precision with strict evaluation order: `0.1 + 0.2` behaves exactly as the standard says, identically on every backend. `FastFloat` is the same 64 bits with the optimizer permitted to reassociate, which can change the last bit of a result. Both widths come in both flavors: `Float32` and `FastFloat32` are IEEE-754 single precision (4 bytes in an `Array<Float32>`), and `Float64`/`FastFloat64` are explicit spellings of the 64-bit types. Mixing widths in one expression widens to `Float` (a float literal takes the other operand's width instead), and assigning a wider value to a `Float32` variable rounds it to single precision at the assignment.

The type system enforces the distinction: mixing `Float` and `FastFloat` in one expression without an explicit conversion is a compile error.

- `.asFast()` / `.asStrict()` are zero-cost marker conversions. They change the type rules, not the bits.
- `Float(x)` converts an `Int` to `Float`.
- Scientific notation needs no decimal point: `1e16`, `2E+8`, and `5e-3` are `Float` literals, exactly as written.
- `Math.sqrt`, `Math.sin`, `Math.floor`, `Math.log`, and related intrinsics take and return `Float`; negative `sqrt` input yields NaN per IEEE-754, `Math.log(0.0)` yields negative infinity, and `Math.log` of a negative input yields NaN.
- NaN is native IEEE-754 hardware NaN: sign and payload bits are implementation-defined and may differ between backends, matching C and Rust. `Float.isNaN(x)` tests for it; `x != x` is also true for NaN. (`Float.nan()` constructs the canonical `0x7FF8000000000000`.)
- The compiler never fuses `a * b + c` on its own for `Float`. For
  `FastFloat`, a multiply whose only use feeds an addition fuses into a
  single-rounding hardware FMA on every backend. But reassociation means
  the backends may fuse *different* multiplies (LLVM can strength-reduce
  `x + x` to `2 * x` first, Cranelift does not), so `FastFloat` results
  can differ in the last bits between dev and release. Only `Float` is
  reproducible. Spelled-out fusion is `Float.fma(a, b, c)`, one rounding,
  no intermediate overflow.
- Bit accessors: `Float.nan()` returns canonical NaN, `x.toBits()` reinterprets a `Float` as `Int` bits, `Float.fromBits(bits)` builds a `Float` back with bits preserved exactly.

```rnx
import { Math } from "@std/math";

let strict: Float = 0.5;
let fast = strict.asFast();
println!(fast * 2.0.asFast());
println!(Math.sqrt(2.0) > 1.4);
println!(Float(7) / 2.0);
let single: Float32 = 16777217.0;
println!(single, single.toString());
```

## Interop lanes

`ByteBuffer` (`@std/bytes`) exposes the bit-level view: integer lanes read as 64-bit `Int` (signed lanes sign-extend, unsigned lanes zero-extend) and float lanes read as 64-bit `Float`. Out-of-bounds lane access aborts. This is the sanctioned path for float bitcasting and wire formats (see [Hardware and FFI](/manual/13-hardware-and-ffi)). For a sequence of same-width numbers, wrap the buffer in a packed view such as `UInt8View` or `Float64View`; see [Packed Buffers](/manual/23-packed-buffers).

```rnx
import { ByteBuffer } from "@std/bytes";

let buf = ByteBuffer.allocate(16);
buf.writeFloat64BE(0, 1.5);
println!(buf.readFloat64BE(0));
buf.writeInt32BE(8, 0x01020304);
println!(buf.readInt32BE(8));
```

## Summary

- `Int`: 64-bit signed, wrapping overflow, fatal divide-by-zero, `Int(x)` truncates.
- `UInt`: 64-bit unsigned with `UInt8`/`UInt16`/`UInt32` width tags. Unsigned division and comparisons use the full range. `E306` covers range errors and implicit mixing.
- `Float`: strict IEEE-754 double. `FastFloat`: reassociation allowed, explicit `.asFast()` boundary required. `Float32`/`FastFloat32`: the same rules at single precision, 4 bytes per array element. `Float64` is `Float` spelled out.
- Bitwise ops on `Int` or `UInt` with C precedence; literal bases `0x`/`0b` with `_` separators.
- Bit-level reinterpretation goes through `ByteBuffer` lanes.

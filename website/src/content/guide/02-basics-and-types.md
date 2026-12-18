---
title: "Basics and Types"
description: "Bindings, unified 64-bit numbers, strings, and operators."
icon: "Hash"
---

# Basics and types

Two topics, learned together: giving names to values, and numbers that mean exactly what they say. Nearly every beginner surprise lives in this chapter, so read it even if the rest of the guide feels familiar.

## Naming values with let and const

`let` declares a binding you can reassign; `const` declares one you cannot. Names must be declared before use. There are no implicit globals, so a typo fails fast instead of becoming mystery state:

```rnx
let score = 0;
score = score + 10;
const label = "score:";
println!(label, score);
```

That prints `score: 10`. Type annotations are optional on bindings but always allowed. Put them where they document intent:

```rnx
const maxRetries: Int = 3;
let attempt = 0;
while attempt < maxRetries {
    attempt = attempt + 1;
}
println!("tried", attempt, "times");
```

> [!NOTE]
> `let` is mutable by default, the opposite of Rust. Reach for `const` when you mean it: the compiler rejects any later assignment, which turns whole classes of accidents into compile errors.

**Common mistake:** reassigning a `const`, or assigning a different type to a `let`. Bindings keep the type they are born with: `let a = 2; a = "hello";` does not compile. When you see a type error on assignment, check the first line, not the failing one.

## Integers: Int and UInt

`Int` is always a signed 64-bit whole number on every platform. There is no platform-dependent `int` and no `long` that changes size between operating systems. The range is roughly ±9.2e18.

`UInt` holds unsigned 64-bit values from 0 to 18446744073709551615. `UInt32`, `UInt16`, and `UInt8` name narrower ranges and still store 64-bit values. A literal can initialize any of them as long as it fits:

```rnx
let max: UInt = 18446744073709551615
let small: UInt8 = 255
println!(max, small);
```

Signed and unsigned values do not mix on their own. A plain literal adopts the other operand's type, so `max / 2` works, but `signedValue + unsignedValue` is `E306`. Use `UInt(x)` or `Int(x)` to convert. An `as` cast truncates to the target width.

Arithmetic wraps on overflow with two's-complement semantics. Division or remainder by zero is a runtime fatal. You get an abort, never undefined behavior or a quietly wrong answer:

```rnx
println!(41 + 1);
println!(7 / 2);
println!(7 % 3);
```

That prints `42`, `3` (integer division truncates), and `1`. Convert a float with `Int(x)`, which truncates toward zero, and render a number with `toString()`:

```rnx
println!(Int(2.9));
println!(Int(-2.9));
```

Both print as you would expect: `2` and `-2`.

> [!WARNING]
> `Int()` on a `String` is an error, not a parse. Convert explicitly before doing arithmetic on CLI arguments or parsed text. There is no silent string-to-number coercion anywhere in the language.

## Float types, strict and fast

`Float` is an IEEE-754 double, the strict, predictable default. `FastFloat` is the same storage with relaxed optimization rules for hot numeric code. You opt in explicitly, and the two never mix in one expression. `Float32` is the same pair at single precision (4 bytes per array element) for dense numeric data, and `Float64` spells the double width out:

```rnx
let c: Float = 10.5 * 2.0 + 20.25;
println!(c);
let scaled = c.asFast() * 2.0.asFast();
println!(scaled == 82.5.asFast(), scaled.asStrict());
```

`asFast()` moves to relaxed mode, `asStrict()` comes back. If the compiler complains about mixing `Float` and `FastFloat` (error `E305`), name the conversion you mean instead of guessing. That explicitness is the whole point.

Handy extras on `Float`: `Float.nan()`, `Float.isNaN(x)`, `Float.fma(a, b, c)` for a fused multiply-add, and `toBits()` / `Float.fromBits(bits)` for bit-level round trips.

## Strings and interpolation

`String` holds UTF-8 text. `${...}` inside a string evaluates an expression inline, and `+` concatenates. `{...}` interpolates the same way. The two forms are interchangeable, so pick one per file and stay with it. A literal brace is `\{`:

```rnx
let name = "ore";
let level = 7;
println!("player ${name} reached level ${level + 1}");
println!("sum {level + 1}");
println!("ab" + "cd");
```

`+` with a `String` on either side concatenates, converting the other operand: `"5" + 1` is `"51"`, not `6`. Useful measurements on strings: `length()` (characters, not bytes), `slice(start, end)`, `indexOf(needle)`, `trim()`, and `charCodeAt(index)`. The full toolkit (`contains`, `split`, `replace`, and friends) lives in [Collections](/guide/06-collections). For now, interpolation plus `print` covers most programs.

## Truth values

`Bool` has exactly two values, `true` and `false`, and conditions demand it. Comparison operators (`==`, `!=`, `<`, `<=`, `>`, `>=`) produce `Bool`, and `&&`, `||`, `!` combine them:

```rnx
let hp = 30;
let shielded = false;
if hp > 0 && !shielded {
    println!("vulnerable");
}
```

**Common mistake:** writing `if 1 { }` or `if name { }` out of habit from C or Python. rnx conditions take a `Bool` and nothing else. Say what you mean (`if hp > 0`, `if name != ""`).

## Operators at a glance

| Group | Operators |
|---|---|
| Arithmetic | `+ - * / %` (with unary `-`) |
| Comparison | `== != < <= > >=` |
| Boolean | `&& \|\| !` |
| Bitwise | `& \| ^ ~` |
| Null-safe | `?? ?. postfix ?` (see [Error Handling](/guide/07-error-handling)) |
| Ternary | `cond ? a : b` (see [Control Flow](/guide/03-control-flow)) |

Next: [Control Flow](/guide/03-control-flow): branches, loops, pattern matching with `switch`, and `defer`.

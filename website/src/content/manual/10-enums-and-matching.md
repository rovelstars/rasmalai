---
title: "Enums and Matching"
description: "Tagged unions, payload binding, and exhaustive pattern matching."
section: "Type System and Object Model"
icon: "Dices"
---

# Enums and Matching

## Declaring variants

Each variant names a shape, optionally carrying payloads in parentheses. Type parameters are permitted and are erased at runtime.

```rnx
enum Shape { Circle(Float), Rect(Float, Float), Point }
```

Construction mirrors the declaration: `Shape.Circle(2.0)`, `Color.Green`, `Result.Err("x")`. Unit variants are bare idents; payload variants call like functions. Qualified construction always uses a dot: `Result.Ok` and `Result.Err`, never `::`.

A leading dot works wherever the surrounding code already names the enum type: in a variable annotation, in a call argument whose parameter type the signature writes, in a `return` from a function with a declared return type, in an assignment to a variable or field with a declared type, in a field initializer, in a `==` or `!=` comparison against an enum-typed operand, in the elements of an array literal whose element type an annotation names, in the branches of a ternary whose type the context names, and in a payload slot of another leading-dot variant (`.Wrap(.A)` where `Wrap` carries an `Inner` value).

```rnx
let r: Result<Int, String> = .Err("bad");
println!(r.isErr());
```

Argument inference reaches the same way through a method, a `static fn`, and an `init` parameter:

```rnx
enum Color { Red, Green, Blue }

fn paint(c: Color): Int {
    switch c {
        case .Red: return 1;
        case .Green: return 2;
        case .Blue: return 3;
    }
}

class Canvas {
    let mode: Color;
    init(c: Color) { this.mode = c; }
    fn setMode(c: Color): Int { return paint(c); }
    static fn withColor(c: Color): Int { return paint(c); }
}

let canvas = new Canvas(.Blue);
println!(paint(.Green), canvas.setMode(.Red), Canvas.withColor(.Green));
```

That prints `2 1 2`. A name the enum does not declare is a compile-time `error[E108]: unknown variant`, and the message names both the variant and its enum. `let bg: Color = .Nope;` and `paint(.Nope)` both fail that way, with a pointer at the dot.

Library enums infer the same way. File modes in `@std/fs` take `OpenMode` and `WriteMode`, so call sites pass only the variant:

```rnx
import { File } from "@std/fs";

let w = File.create("/tmp/rnx-dot.txt", .Overwrite);
w.writeText("hi");
w.close();
let r = File.open("/tmp/rnx-dot.txt", .Read);
println!(r.readText().unwrapOr("?"));
r.close();
```

That prints `hi`.

The same inference covers returns, assignments, field initializers, comparisons, and annotated array elements:

```rnx
enum Color { Red, Green, Blue }

fn pick(flag: Bool): Color {
    if flag { return .Red; }
    return .Blue;
}

class Canvas {
    let mode: Color = .Green;
    init() { this.mode = .Blue; }
}

let canvas = new Canvas();
let colors: Array<Color> = [.Red, .Green];
println!(pick(true) == .Red, canvas.mode == .Blue, colors[1] == .Green);
```

That prints `true true true`. A leading dot with no enum type in context is still an error: `let x = .Green;` fails with `error[E108]: implicit member `.Green` needs an enum type context`, so qualify the name (`Color.Green`) when nothing around the value names the enum.

## Matching exhaustively

`switch` over an enum value pairs each shape with behavior. Variant patterns lead with a dot and bind payloads to names. Covering every variant with unguarded cases needs no `default`: the checker proves exhaustiveness, and adding a variant later without updating the `switch` fails compilation naming the missing case.

```rnx
enum Shape { Circle(Float), Rect(Float, Float), Point }

fn area(s: Shape): Float {
    switch s {
        case .Circle(r): return 3.14 * r * r;
        case .Rect(w, h): return w * h;
        case .Point: return 0.0;
    }
}

println!(area(Shape.Circle(2.0)));
println!(area(Shape.Rect(3.0, 4.0)));
```

Guards narrow a case further (`case .Circle(r) if r > 0`) and observe payload bindings; `default` catches everything the listed patterns miss. Payload arity is checked at construction: `Circle(1.0, 2.0)` against a one-payload variant fails immediately.

## Union types

`A | B` in a type position is shorthand for a small generated enum. It works in parameter, return, `let`, and field annotations, and inside `Array<...>`. The `|` operator in an expression still means bitwise or.

Each distinct member list in a program becomes one generated enum. Its variants are named after the member types: `String | Int | Bool` gets variants `String`, `Int`, and `Bool`, each carrying a value of that type. Assigning a member value to a union variable wraps it in the matching variant, and `switch` unwraps it again. Member order matters for identity: `Int | String` and `String | Int` are different generated enums. Nested unions flatten, so `(Int | String) | Bool` is the same generated enum as `Int | String | Bool`.

```rnx
fn describe(v: String | Int | Bool): String {
    switch v {
        case .String(s): return "text:" + s;
        case .Int(n): return "int";
        case .Bool(b): return "bool";
    }
}

println!(describe("cfg"), describe(42), describe(true));
if describe(42) is String {
    println!("text");
}
```

Pattern bindings carry the member type, so `n` in `.Int(n)` is an `Int` and arithmetic works on it directly. `case is Int:` matches the same variant, and `x is Int` narrows `x` to `Int` in the guarded block. A `switch` that misses a variant fails at compile time naming the missing case, exactly as with a declared enum.

There are limits. A union member cannot be a function type, a tuple type, a nullable type, `Void`, or `Any`. A union cannot appear inside a generic declaration or inside another type's arguments, `Array<...>` aside: `Map<String, Int | String>` is an error, while `Array<Int | Float>` is fine. There is no syntax for naming a union and reusing the name; when a shape needs a name, declare an enum. Each assignment into a union allocates one enum value to hold the tag and payload, so this form suits values that cross boundaries, such as configuration and parsed input. Inside a hot loop over plain numbers, a member-typed array does the same work without the allocation.

## Matching beyond enums

The same statement matches literal ranges and dispatches on error values. Type tests use `if value is Type`, which branches on the runtime type, including the payload bound in a `catch` block, where a passing test narrows the binding so fields are accessible:

```rnx
fn kind(code: Int): String {
    switch code {
        case 0..=99: return "info";
        case 200..=299: return "ok";
        default: return "other";
    }
}

println!(kind(42), kind(404));
```

```rnx
class IoError {
    let message: String;
    init(message: String) { this.message = message; }
}

fn Main(): Int {
    let e = new IoError("disk gone");
    if e is IoError {
        println!("io");
    }
    try {
        throw new IoError("disk gone");
    } catch (err) {
        switch err {
            case is IoError:
                println!("caught io");
                pass;
            default:
                println!("caught other");
                pass;
        }
    }
    return 0;
}
```

## Destructuring in for bindings

`for (a, b) in pairs` destructures each element: array elements by index, record and struct elements by field name. Anything else at runtime is a fatal error, and `for (a, b)` over a range is a compile error rather than a silent misread.

## Enum reference

Leading-dot inference applies in exactly these positions. Everywhere else, qualify with the enum name:

| Position | Example | Rule |
|---|---|---|
| variable annotation | `let r: Result<Int, String> = .Err("bad");` | annotation names the enum |
| call argument | `paint(.Green)` | parameter type names the enum |
| method argument | `canvas.setMode(.Red)` | receiver signature names the enum |
| `static fn` argument | `Canvas.withColor(.Green)` | signature names the enum |
| `init` argument | `new Canvas(.Blue)` | `init` parameter names the enum |
| library enum argument | `File.create(p, .Overwrite)` | `OpenMode`/`WriteMode` parameter names the enum |
| return statement | `return .Err("bad");` | declared return type names the enum |
| assignment | `this.mode = .Blue;` | variable or field type names the enum |
| field initializer | `let mode: Color = .Green;` | field annotation names the enum |
| comparison operand | `algorithm == .Sha384` | the other operand has enum type |
| array element | `let colors: Array<Color> = [.Red];` | `Array` element type names the enum |
| ternary branch | `flag ? .Red : .Blue` | branch type from context or the other branch |
| nested payload | `show(.Wrap(.A))` | payload type of the outer variant names the enum |

Exhaustiveness rules:

| Match shape | Needs `default`? | Rule |
|---|---|---|
| every variant, unguarded cases | no | checker proves it; adding a variant later fails compilation naming the missing case |
| every variant, one case guarded | yes | a guard may reject, so the match is no longer proven |
| subset of variants | yes | `default` catches the rest |
| non-enum scrutinee (literals, ranges) | yes | always carry `default` |

```rnx
enum Shape { Circle(Float), Rect(Float, Float), Point }

fn area(s: Shape): Float {
    switch s {
        case .Circle(r): return 3.14 * r * r;
        case .Rect(w, h): return w * h;
        case .Point: return 0.0;
    }
}

assert(area(Shape.Circle(1.0)) > 3.0, "payload bind");
assert(area(Shape.Point) == 0.0, "unit variant");
```

Payload arity is checked at construction: `Circle(1.0, 2.0)` against the one-payload variant fails immediately, and a name the enum does not declare fails as `error[E108]: unknown variant` naming both the variant and its enum. Query methods on `Result` (`isOk`, `isErr`, `unwrap`, `unwrapOr`) are specified in [Prelude and Intrinsics](/manual/01a-prelude-and-intrinsics).

## Summary

- Enums declare shapes with payloads; construction mirrors declaration with dot qualification.
- `switch` with leading-dot patterns, guards, auto-break, and provable exhaustiveness.
- `is Type` tests for mixed values; destructuring `for` bindings for pairs.

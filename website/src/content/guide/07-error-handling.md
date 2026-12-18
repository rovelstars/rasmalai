---
title: "Error Handling"
description: "Absence with null and T?, Result, throws and try/catch, and the null-safe operators."
icon: "TriangleAlert"
---

# Error handling

Failures come in four shapes in rnx. Pick the smallest channel that fits, and keep one contract per function instead of mixing them.

## Kinds of failure

- **Absence (`null` / `T?`)**: a lookup missed, an optional config is unset. No stack, no handler; the type itself says "might be missing". Use this when missing is ordinary.
- **`Result<T, E>`**: a computation failed but the program continues: parsing, validation, division. The error travels as a value with an explicit type, and the caller decides what to do. This is the default for recoverable failures in library APIs.
- **`throws` + `try`/`catch`**: a fault should skip intermediate layers and land at a boundary that can retry, fall back, or abort with context. A synchronous function that can raise a catchable fault declares `throws`. Inside an `async fn`, a `throw` rejects the returned `Promise` instead.
- **Fatal traps**: division by zero, out-of-bounds indexing, a failed `assert`, invalid `JSON.parse`, or documented API misuse such as reading a streaming `Response` with a synchronous reader. Fatals stop the program by design: they mean a bug, not a condition to handle. Don't try to catch them; fix the caller.

The checker enforces the `throws` side: a `throw` statement needs an enclosing `try`/`catch` or a `throws` function, and a call to a `throws` function needs the same. The entry function `Main` may let a throw escape; that prints `Uncaught exception: <value>` and exits with status 1.

## Choosing a channel

| Situation | Use |
|---|---|
| The value may simply not exist | `null` / `T?` |
| The caller is expected to inspect or transform the failure | `Result<T, E>` |
| The failure should bypass layers to one handler, or the API already rejects promises | `throws` or Promise rejection |
| The program is broken (bug, invariant violated, impossible input) | Fatal trap such as `assert` |

## Absence is null

A missing value is `null` (type `Null`). A type written `T?` holds either a `T` or `null`, so absence is visible in the type. Map lookups, `find`, and `pop` all return nullables:

```rnx
let nums = [10, 20];
let first = nums.find((n) => n > 5) ?? -1;
println!(first);
let missing: Int? = null;
println!(missing ?? 8080);
let empty: Array<Int> = [];
println!(empty.pop() ?? -1);
```

That prints `10`, `8080`, and `-1`. `lhs ?? rhs` yields `lhs` when it is not `null` and evaluates `rhs` otherwise. `rhs` never runs when `lhs` is present, so fallbacks chain: `a ?? b ?? 8080`.

`?.` reaches through a chain, short-circuiting the whole thing on `null`:

```rnx
record Profile(name: String)
record User(profile: Profile?)

let u = User(Profile("Al"));
println!(u?.profile?.name ?? "anonymous");
let ghost = User(null);
println!(ghost?.profile?.name ?? "anonymous");
```

That prints `Al` and `anonymous`. The chain yields `null` (not a wrapper) when any link is missing, so the final `?? default` is the idiomatic landing.

> [!NOTE for TypeScript Devs]
> `?.` looks like optional chaining and mostly behaves like it, except there is no `Option` type and no `Some`/`None`. Write the nullable type directly (`String?`, `Int?`, `Profile?`).

Test for presence with `!= null`, which narrows the binding to the payload type inside the block:

```rnx
let s: String? = "hi";
if s != null {
    println!(s.length());
}
```

That prints `2`. Inside the branch, `s` is a plain `String`. The early-return form is `guard let`, which binds the payload or diverges through `else`:

```rnx
import { Map } from "@std/collections";

fn greet(m: Map<String, Int>, key: String): Int {
    guard let v = m.get(key) else {
        println!("missing");
        return -1;
    }
    return v + 1;
}

fn Main(): Int {
    let m = new Map<String, Int>();
    m.set("ore", 7);
    println!(greet(m, "ore"));
    println!(greet(m, "dust"));
    return 0;
}
```

That prints `8`, then `missing` and `-1`. After the `guard`, `v` is a plain `Int` for the rest of the function, without extra nesting.

## Failure is Result

A function that can fail returns `Result<T, E>`: `Ok` carries the value, `Err` carries the error. Both live in the prelude, so no import is needed:

```rnx
fn div(a: Int, b: Int): Result<Int, String> {
    if b == 0 {
        return Result.Err("zero");
    }
    return Result.Ok(a / b);
}

let r = div(10, 2);
if r.isOk() {
    println!(r.unwrap());
}
let bad = div(1, 0);
println!(bad.isErr());
println!(bad.unwrapOr(-1));
```

That prints `5`, `true`, and `-1`. `unwrap` yields the payload and aborts on `Err`. Only call it when you have checked first. `unwrapOr` yields the payload or the fallback. Postfix `?` unwraps inside a function that itself returns a `Result`, returning the `Err` early to the caller:

```rnx
fn div(a: Int, b: Int): Result<Int, String> {
    if b == 0 {
        return Result.Err("zero");
    }
    return Result.Ok(a / b);
}

fn calc(): Result<Int, String> {
    let v = div(10, 2)?;
    return Result.Ok(v + 1);
}

println!(calc().unwrapOr(-1));
```

That prints `6`. The `?` unwrapped `5`, added one, and re-wrapped. `?` binds tighter than binary operators. Using it on a non-`Result` value is a compile error.

`?` is also the bridge from `Result` to `throws`. When the enclosing function does not return that `Result`, a `throws` function, a `try` block, or `Main` throws `Err` instead of returning it early:

```rnx
fn parsePort(text: String): Result<Int, String> {
    if text == "8080" {
        return Result.Ok(8080);
    }
    return Result.Err("bad port: " + text);
}

fn serve(text: String): Int throws {
    let port = parsePort(text)?;
    return port;
}

fn Main(): Int {
    try {
        println!(serve("8080"));
        println!(serve("nope"));
    } catch (err) {
        println!("failed: " + err);
    }
    return 0;
}
```

That prints `8080` and `failed: bad port: nope`. A `Result`-returning function keeps the early-return behavior; a `throws` function throws the same `Err` payload.

## Failure is throws

A synchronous function whose catchable faults propagate marks `throws`, bare, with no error set. Callers must be inside `try` or declare `throws` themselves, and the checker enforces it (`Main` is the outer boundary and an `async fn` rejects its Promise instead):

```rnx
fn load(ok: Bool): Int throws {
    if ok { return 42; }
    throw 0;
}

fn Main(): Int {
    try {
        println!(load(true));
    } catch (err) {
        println!("failed");
    }
    try {
        println!(load(false));
    } catch (err) {
        println!("failed");
    }
    return 0;
}
```

That prints `42` and then `failed`. `throw` carries any value. A bare `throw;` rethrows the current error, and is legal only directly inside `catch`.

Handle the error at the boundary where a useful decision exists (retry, default, abort) and propagate everywhere else. Dispatch on the caught value with `is` checks, which narrow the binding to the tested type inside the arm:

```rnx
class ParseError {
    let message: String;
    init(message: String) { this.message = message; }
}

fn first(): String throws {
    throw new ParseError("bad header");
}

fn Main(): Int {
    try {
        println!(first());
    } catch (err) {
        if err is ParseError {
            println!("parse problem");
        } else {
            println!("unknown");
        }
    }
    return 0;
}
```

That prints `parse problem`. Not every function should handle what it can fail at. Declaring `throws` and letting the value propagate keeps intermediate layers free of plumbing they have nothing to add to.

To convert a throwing call back into `Result` at a boundary, catch it and wrap the payload:

```rnx
fn load(ok: Bool): Int throws {
    if !ok {
        throw "missing";
    }
    return 7;
}

fn loadResult(ok: Bool): Result<Int, String> {
    try {
        return Result.Ok(load(ok));
    } catch (err) {
        return Result.Err(err as String);
    }
}

println!(loadResult(true).unwrapOr(-1));
println!(loadResult(false).unwrapOr(-1));
```

That prints `7` and `-1`. Do this once at the boundary that owns the decision. Catching and rethrowing unchanged in the middle adds noise; use bare `throw;` only when adding context or cleanup.

## Common errors and how to fix them

**A nullable where a plain value was expected.** You passed a `T?` to something wanting `T`. The fix is almost always `?? default`, `guard let`, or an `if x != null` check at the boundary. Do not sprinkle `unwrap()` everywhere. Reserve `unwrap` for places you have proven non-null.

**`?` in the wrong context.** Postfix `?` works in a function returning `Result`, in a `throws` function (where it throws the `Err` payload), or inside `try`/`catch`. Anywhere else it is a compile error. Handle the `Result` with `unwrapOr` or `if r.isOk()` instead.

**A `throw` or throwing call outside `try`.** The checker requires a `throws` function signature or an enclosing `try` that has a `catch`. `Main` is the outer boundary and may let the throw escape as an uncaught exception. If you see this error inside a helper, add `throws` to the helper or handle the failure where the decision belongs.

**Catching fatals.** Division by zero, out-of-bounds indexing, failed asserts, and documented misuse fatal traps. These stop the program, full stop. If your program dies on one, the fix is in your logic (check the divisor, check the length), not in a handler.

**Swallowing errors silently.** An empty `catch (err) { }` hides the very information you need next week. At minimum, `print` the error; better, handle it or propagate it. Future you will thank present you.

Next: [Modules and Packages](/guide/08-modules-and-packages) covers imports, the standard library tour, and the project manifest.

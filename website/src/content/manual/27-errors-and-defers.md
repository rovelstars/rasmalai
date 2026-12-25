---
title: "Errors and Defers"
description: "Three failure kinds: Result values, throws, and fatal traps. Checked calls, defer rules, and uncaught error reporting."
section: "Syntax and Primitives"
icon: "TriangleAlert"
---

# Errors and Defers

This page pulls the failure rules from [Functions and Closures](/manual/05-functions-and-closures), [Control Flow](/manual/04-control-flow), and [Prelude and Intrinsics](/manual/01a-prelude-and-intrinsics) into one place, and adds the rules those pages leave to the reader: what a defer may and may not contain, and what happens when an error escapes `Main`.

## Three kinds of failure

Rasmalai has three failure kinds. Pick one contract per function and keep it; do not mix two contracts in one function's failure surface without documenting the boundary.

| Kind | Carried by | Handled by | Typical source |
| --- | --- | --- | --- |
| Expected failure | `Result<T, E>` (or `T?` for plain absence) | Caller inspects `isOk`/`isErr`, or `?` propagates | Library APIs, parsing, I/O |
| Catchable fault | `throws` functions, `throw` statements | Nearest `catch`, dispatched with `switch` + `is` | Faults that bypass intermediate layers |
| Fatal trap | Runtime stops, assertions, bounds and div/mod-by-zero checks | No handler: abort, exit `1` | Programmer errors |

Ordinary absence is not an error: `null` and `T?` mean "not there", and `??` supplies a fallback. `Result<T, E>` is the default for expected, recoverable failures in library APIs. `throws`/`try`/`catch` is for a fault that must travel to one handler, or for an `async fn` whose body rejects its `Promise`. Fatal traps mark misuse: division or remainder by zero, an array index out of bounds, a failed `assert`, or a `PanicIf!` that fires.

## throws and try/catch

A function whose catchable faults propagate marks `throws`, bare, with no error set. `throw` must sit inside a `try` with a `catch`, or inside a function declared `throws`; calling a `throws` function follows the same rule. The checker enforces the contract, except at the entry boundary: `Main` may let a throw escape, which prints `Uncaught exception: <value>` and exits with status `1`. An `async fn` reports a throw by rejecting its returned `Promise`, so it does not need a `throws` signature. A bare `throw;` rethrows the current error and is legal only directly inside `catch`.

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
fn load(ok: Bool): Int throws {
    if ok { return 42; }
    throw 0;
}

try {
    println!(load(true));
} catch (err) {
    println!("failed");
}
```

Calling a `throws` function from another function propagates through a per-thread error slot; the nearest enclosing `catch` receives the payload. Thrown class instances keep their identity: `is` checks match (including ancestors) and narrow the binding, so fields are accessible in the arm.

`try` takes one optional `catch (id)` and one optional `finally`. There is no multi-catch and no typed catch clause; dispatch on error type inside `catch` with `switch` + `is` patterns, in source order. The `finally` block runs on normal exit, error return, and nested rethrow alike; it desugars to a synthetic `defer` and shares those exact semantics. `defer` blocks registered between a `throw` and its `catch` run first, innermost first.

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
fn Main(): Int {
    let log: Array<String> = [];
    try {
        defer log.push("inner");
        throw "down";
    } catch (err) {
        log.push("caught: " + err);
    }
    println!(log[0]);
    println!(log[1]);
    return 0;
}
```

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
class IoError {
    let message: String;
    init(message: String) { this.message = message; }
}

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
        switch err {
            case is IoError:
                println!("caught io");
                pass;
            case is ParseError:
                println!("caught parse");
                pass;
            default:
                println!("caught other");
                pass;
        }
    }
    return 0;
}
```

Functions that cannot usefully decide an error declare `throws` and propagate; handling belongs at the boundary where retry, default, or abort-with-context is available.

## Result and the `?` operator

`Result` is a generic enum merged into every program: `Ok` carries a payload and `Err` carries an error. Its query methods (`isOk`, `isErr`, `unwrap`, `unwrapOr`) lower to discriminant checks. `unwrap` on `Err` aborts with a fatal diagnostic; `unwrapOr` takes a fallback instead.

`Result` values unwrap with postfix `?`. `Ok` yields the payload. On `Err`, the result depends on the enclosing function:

| Enclosing function | `Err` behavior |
| --- | --- |
| Returns the same `Result<T, E>` | Returns the error early, with the same variant |
| Declared `throws`, inside `try`, or `Main` | Throws the error payload |
| Anywhere else | Compile error (`E108`) |

That makes `?` the bridge from `Result`-returning helpers into a throwing boundary. The reverse bridge is just as plain: catch a `throw` and return `Result.Err` from the handler. `?` binds tighter than binary operators and never steals ternary colons. Applying `?` to a non-`Result` value is a compile error.

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
fn read(): Result<Int, String> {
    return Result.Ok(42);
}

fn scale(): Result<Int, String> {
    let v = read()?;
    return Result.Ok(v * 2);
}
```

Null channels sit beside `Result`. `lhs ?? rhs` yields `lhs` when it is not `null` and evaluates `rhs` otherwise; `rhs` never runs when `lhs` is present, and fallbacks chain. `target?.field` and `target?.method(args)` short-circuit a chain: a `null` anywhere yields `null` without touching the rest.

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
let port: Int? = null;
assert((port ?? 8080) == 8080, "fallback");
let a: Int? = null;
let b: Int? = 42;
assert((a ?? b ?? 8080) == 42, "chain");
```

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
record Profile(name: String)
record User(profile: Profile?)

let user = User(Profile("Al"));
assert(user?.profile?.name == "Al", "chain");
let ghost = User(null);
assert((ghost?.profile?.name ?? "anonymous") == "anonymous", "fallback");
```

## defer

`defer` schedules a block to run when the current scope exits: fallthrough, explicit `return`, `throw`, `break` or `continue` out of loops, and early returns through postfix `?`. Multiple defers run last-in, first-out. A `defer` inside a branch registers only when the branch executes; in a loop it registers on every iteration. A single statement is accepted without braces.

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
defer { println!("closed"); }
defer { println!("flushed"); }
println!("working");
```

Output order is `working`, `flushed`, `closed`.

### What a defer body may not do

A defer body is straight-line only. It may not contain `return`, `throw`, or a branch, and it may not call a `throws` function. Either shape is a compile error (`E108`): a checked call has no error-branch terminator to keep its control flow, so there is no way to route its failure through the drain. Plain calls, assignments, and prints are fine.

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
fn load(): Int throws {
    defer {
        throw "late";
    }
    return 1;
}
```

The body above is rejected. The same rule rejects a checked call inside a defer body. `finally` blocks are not subject to this rule: they desugar to a synthetic `defer` around the `try`/`catch` scope and run on every exit, including nested rethrow.

## Fatal traps and the panic handler

Fatal traps are not catchable. Division and remainder by zero abort with a fatal diagnostic and never yield a value. An array index out of bounds raises a runtime panic. `PanicIf!(cond, msg)` panics with the message when the condition holds, and a failed `assert` takes the same uncaught path. There is no bare `panic()` function.

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
PanicIf!(false, "unreached");
println!("alive");
```

A `#[PanicHandler]` function, when one is registered, runs instead of the default print-and-abort path:

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
#[PanicHandler]
fn onPanic(msg: String): Void {
    println!("panic caught: {}", msg);
}
```

Only one function in a program may carry the attribute, and it must be a plain top-level function with exactly that signature: no type parameters, no `throws`, not `async`, and no parameter default. The handler receives only the message: there is no source location and no thread identity in it. A `throw` that no `catch` handles is a different path and does not go through the panic handler.

## Uncaught errors

When a `throw` escapes all handlers and reaches the entry call, the runtime reports it and the process exits `1`:

<!-- rnx-example: fragment multi-function snippet; throwing forms, skipped by the standalone checker -->
```rnx
fn fail(): Void throws {
    throw "codegen uncaught";
}

fn Main(): Int {
    fail();
    return 0;
}
```

The report goes to stderr, not stdout: `Uncaught exception: <value>`, followed by a bounded error trace controlled by `--backtrace`, `RNX_BACKTRACE`, or `diagnostics.backtrace`. Strings print by bytes; class payloads print by class name; `Int`, `Float`, and `Bool` payloads stringify at the throw edge. Exit `0` is success; exit `1` covers compile errors, thrown errors, and fatals. `rnx run` prints only program output; the `Main` return value becomes the exit code and is not echoed.

## Summary

- Expected failures travel as `Result<T, E>` (or `null`/`T?` for plain absence); `?` returns `Err` in a `Result` function or throws it in a `throws` function, `try` block, or `Main`.
- Catchable faults travel as `throws` + `throw`, handled by one `catch (id)`; dispatch inside with `switch` + `is`; bare `throw;` rethrows, only inside `catch`.
- Fatal traps (`assert`, bounds, div/mod by zero, `PanicIf!`) are not catchable: abort, exit `1`, `fatal:` report, or the `#[PanicHandler]` path.
- `defer` runs LIFO on every exit path, but its body is straight-line only: no `return`, no `throw`, no branch, no checked call.
- Uncaught `throw` in `Main`: `Uncaught exception: <value>` on stderr, exit `1`.

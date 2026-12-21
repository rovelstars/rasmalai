---
title: "Getting started with @std/regex"
description: A first program that compiles a pattern, reads named groups, and rewrites a string.
section: Getting started
order: 10
---

# Getting started with @std/regex

Compile a pattern once with `Pattern.compile`, then test, search, replace, and split strings with it. A compiled pattern is immutable, so store it in a `static` and reuse it for the life of the program.

## Compile once

In a string literal, write a pattern backslash doubled: source `"\\d+"` is the pattern `\d+`. Compile on every call pays the compile cost every time, so keep the pattern in a `static`:

```rnx
import { Pattern } from "@std/regex";

let orderId = Pattern.compile("(?<id>\\d+)");
println!(orderId.isMatch("order 42"));
```

This prints `true`.

## Capture groups

`search` returns the first match, and `groupNamed` reads a named group from it. No match is `null`, never a trap:

```rnx
import { Pattern } from "@std/regex";

let orderId = Pattern.compile("(?<id>\\d+)");
println!("order 42 shipped".search(orderId)?.groupNamed("id"));
```

This prints `42`.

## Replacing

`replaceAllMatches` rewrites every match, expanding `$1`-style group references in the replacement:

```rnx
import { Pattern } from "@std/regex";

println!(Pattern.compile("\\s+").replaceAllMatches("a  b\tc", " "));
```

This prints `a b c`.

## Engine notes

The pattern engine runs entirely in Rasmalai code, so the same behavior holds on hosted and freestanding targets. Search is worst-case linear in the input length for a fixed pattern: nested quantifiers such as `(a+)+$` cannot hang on hostile input. Lookaround and backreferences are not supported and fail to compile with an `invalid regex:` message, through `tryCompile` or as a compile error for a literal pattern.

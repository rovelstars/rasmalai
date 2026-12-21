---
title: "@std/regex"
description: Compile a pattern once, then test, search, replace, and split strings with it.
section: Overview
order: 0
---

# @std/regex

`Pattern.compile(source)` builds an immutable compiled pattern; `isMatch`, `search`, `findMatches`, `replaceFirst`, `replaceAllMatches`, and `splitMatches` then run it against strings (the `String` extensions `matches`, `search`, `findMatches`, `replaceFirst`, `replaceAllMatches`, and `splitMatches` take the pattern as an argument). All positions count characters, not bytes, matching `String.indexOf` and `String.slice`, and a capture group that did not participate is `null`, never an empty string.

```rnx
import { Pattern } from "@std/regex";

let digits = Pattern.compile("[0-9]+");
println!(digits.isMatch("abc123"));
println!(digits.replaceAllMatches("a1b22c", "#"));
```

## Compiled patterns

A pattern may be shared across threads and stored in a `static`. Build one from untrusted text with `Pattern.literalText`, which quotes every metacharacter so the text matches itself. `RegexOptions` carries the compile flags (`caseInsensitive`, `multiLine`, `dotAll`, `ignoreWhitespace`, `unicode`) and the size guardrails. See [Matching and replacing](guides/matching-and-replacing) for search, groups, replacement, and splitting.

## Engine limits

The engine is written in pure Rasmalai code in this package. A parser builds an AST, a compiler lowers it to a Thompson NFA program, and a PikeVM simulation runs it with parallel threads, never backtracking. Search time is worst-case linear in the input length for a fixed pattern, on every target including freestanding ones. A pattern such as `(a+)+$` against a long run of `a` characters that ends in something else finishes at once instead of hanging. There is no lookaround, no backreferences, and no atomic groups, so patterns written for PCRE, JavaScript, or Oniguruma habits sometimes fail to compile here. A literal pattern that does not parse is a compile error with a span; a pattern built at run time fails through `tryCompile`, or aborts with `invalid regex: <reason>` from `compile`. Unicode classes (`\d`, `\w`, `\s`, `\b`, and `\p{...}` properties) use compact range tables in this package rather than full Unicode data files, so they cover the common scripts and categories and approximate the rarer ones.

## When not to use a pattern

Plain substring work (`contains`, `startsWith`, `indexOf`, `split`, `replace`) needs no pattern and stays faster without one. Reach for a pattern when the shape varies: character classes, quantifiers, anchors, and groups.

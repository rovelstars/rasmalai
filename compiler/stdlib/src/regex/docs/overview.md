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

Search is worst-case linear on any input. There is no lookaround and no backreferences, so patterns written for PCRE, JavaScript, or Oniguruma habits sometimes fail to compile here. A literal pattern that does not parse is a compile error with a span; a pattern built at run time fails through `tryCompile`, or aborts with `invalid regex: <reason>` from `compile`. Freestanding targets have no pattern engine: `tryCompile` answers `Err` with `pattern engine unavailable on this target` for every pattern there, and `compile` stops the program.

## When not to use a pattern

Plain substring work (`contains`, `startsWith`, `indexOf`, `split`, `replace`) needs no pattern and stays faster without one. Reach for a pattern when the shape varies: character classes, quantifiers, anchors, and groups.

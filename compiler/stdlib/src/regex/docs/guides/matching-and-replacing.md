---
title: "Matching and replacing"
description: Search for matches, read capture groups, replace through group references or a closure, and split on matches.
section: Matching
order: 20
---

# Matching and replacing

`search` returns the first match at or after a character index, and `findMatches` returns every match. Both report the whole-match text, its character span, and every capture group by index and by name.

## `search` and `findMatches`

`groups[0]` repeats the whole match. Anchors still read the whole string: `^` matches at the start of the text, not at the search index:

```rnx
import { Pattern } from "@std/regex";

let p = Pattern.compile("(?<year>\\d+)-(?<month>\\d+)");
let m = p.search("released 2026-12");
println!(m?.text, m?.start, m?.end);
println!(m?.groupNamed("month"));
println!(m?.group(1));
```

This prints `2026-12 9 16`, then `12`, then `2026`. An empty match is reported once per position by `findMatches`, then the search moves one character past it.

## Groups that did not match

An optional group that did not take part is `null`, which keeps "matched empty" apart from "did not match":

```rnx
import { Pattern } from "@std/regex";

let m = Pattern.compile("(a)(b)?").search("xa");
println!(m?.group(2) == null);
```

This prints `true`.

## Replacing by reference and by closure

Replacement strings expand `$1`, `${name}`, and `$$` for a literal dollar sign. When the replacement depends on the matched text in a way references cannot express, pass a closure to `replaceAllBy`:

```rnx
import { Pattern, RegexMatch } from "@std/regex";

let p = Pattern.compile("\\d+");
println!(p.replaceAllBy("a1 b22", (m: RegexMatch): String => "[" + m.text + "]"));
```

This prints `a[1] b[22]`. `replaceFirst` rewrites only the first match, and `replaceAllMatches` every match, both through the same group references.

## Splitting on matches

`splitMatches` cuts around matches the way `String.split` cuts around a literal needle, except a match at either end leaves an empty piece there. Both `findMatches` and `splitMatches` take a limit where `0` means no limit; a positive limit stops early and bounds the result size on untrusted input:

```rnx
import { Pattern } from "@std/regex";

println!(Pattern.compile("\\s+").splitMatches("a b  c").join("|"));
```

This prints `a|b|c`.

## Quoting untrusted text

A pattern built from outside text is a compile risk: quote it first. `Pattern.literalText` escapes every metacharacter, so the text matches itself:

```rnx
import { Pattern } from "@std/regex";

let p = Pattern.literalText("a.b");
println!(p.isMatch("a.b"), p.isMatch("axb"));
```

This prints `true false`.

## Pattern limits

Search runs in worst-case linear time for a fixed pattern, including on freestanding targets, where this package carries its own engine. Patterns that need lookaround, backreferences, or atomic groups do not compile: `tryCompile` answers `Err` with an `invalid regex:` message for them, and a literal pattern in source is a compile error. Greedy and lazy quantifiers, counted repetitions, named groups, inline flags, POSIX classes inside `[...]`, class intersection with `&&`, and unicode properties such as `\pL` are all supported.

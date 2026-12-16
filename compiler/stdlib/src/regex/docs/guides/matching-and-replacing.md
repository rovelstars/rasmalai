---
title: "Matching and replacing"
description: Search for matches, read capture groups, replace through group references or a closure, and split on matches.
section: Matching
order: 20
---

# Matching and replacing

`search` returns the first match, `findMatches` returns every match,
and both report capture groups as character spans into the haystack:

```rnx
import { Pattern } from "@std/regex";

let p = Pattern.compile("(?<year>\\d{4})-(?<month>\\d{2})");
let m = p.search("released 2026-12");
println!(m?.text, m?.start, m?.end);
println!(m?.groupNamed("month"));
println!(m?.group(1));
```

An optional group that did not take part is `null`, which keeps
"matched empty" apart from "did not match":

```rnx
import { Pattern } from "@std/regex";

let m = Pattern.compile("(a)(b)?").search("xa");
println!(m?.group(2) == null);
```

Replacement strings expand `$1`, `${name}`, and `$$` for a literal
dollar sign. When the replacement needs computation instead, pass a
closure to `replaceAllBy`:

```rnx
import { Pattern, RegexMatch } from "@std/regex";

let p = Pattern.compile("\\d+");
println!(p.replaceAllBy("a1 b22", (m: RegexMatch): String => "[" + m.text + "]"));
```

`splitMatches` cuts around matches the way `String.split` cuts around
a literal needle, except a match at either end leaves an empty piece
there. Both `findMatches` and `splitMatches` accept a limit where
`0` means no limit; a positive limit stops early and bounds the
result size.

A pattern built from untrusted text is a compile risk worth quoting
first: `Pattern.literalText` escapes every metacharacter so the text
matches itself.

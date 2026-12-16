---
title: "@std/regex"
description: Compile a pattern once, then test, search, replace, and split strings with it.
section: Overview
order: 0
---

# @std/regex

`@std/regex` matches strings against regular expressions. Compile a
pattern once with `Pattern.compile`, then test, search, replace, and
split with it. A compiled pattern is immutable, so store it in a
`static` and reuse it for the life of the program.

```rnx
import { Pattern } from "@std/regex";

fn Main(): Int {
    static let ORDER_ID: Pattern = Pattern.compile("(?<id>\\d+)");
    println!("order 42 shipped".search(ORDER_ID)?.groupNamed("id"));
    return 0;
}
```

All positions count characters, not bytes, matching `String.indexOf`
and `String.slice`. A search that finds nothing returns `null`, and a
capture group that did not participate is `null`, never an empty
string.

The engine guarantees worst-case linear search time on any input. It
does not support lookaround or backreferences, so patterns written
for PCRE, JavaScript, or Oniguruma habits sometimes fail to compile
here. A literal pattern that does not parse is a compile error with a
span. A pattern built at run time fails through `tryCompile` or the
`invalid regex:` abort from `compile`.

Plain substring work (`contains`, `startsWith`, `indexOf`, `split`,
`replace`) needs no pattern and stays faster without one. Reach for a
pattern when the shape itself varies: character classes, quantifiers,
anchors, and groups.

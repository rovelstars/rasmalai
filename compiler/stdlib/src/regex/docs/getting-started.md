---
title: "Getting started with @std/regex"
description: A first program that compiles a pattern, reads named groups, and rewrites a string.
section: Getting started
order: 10
---

# Getting started with @std/regex

No install step: the module ships inside the compiler. Import the
types:

```rnx
import { Pattern } from "@std/regex";
```

## Copy this

Save it as `main.rnx` in a project and run `rnx run main.rnx`:

```rnx
import { Pattern } from "@std/regex";

fn Main(): Int {
    static let ORDER_ID: Pattern = Pattern.compile("(?<id>\\d+)");
    println!(ORDER_ID.isMatch("order 42"));
    println!("order 42 shipped".search(ORDER_ID)?.groupNamed("id"));
    println!(Pattern.compile("\\s+").replaceAllMatches("a  b\tc", " "));
    return 0;
}
```

The program prints:

```text
true
42
a b c
```

In a string literal, write a pattern backslash doubled: source
`"\\d+"` is the pattern `\d+`. Compile once and keep the pattern in a
`static` when you search many strings with it; compiling on every
call pays the compile cost every time.

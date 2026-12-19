---
title: Getting started with @std/io
description: Write values with io.write, and read terminal size and color tier.
section: Getting started
order: 10
---

# Getting started with @std/io

`@std/io` writes values to stdout and stderr, reads stdin, and reports terminal size and color. Use `io.write(value)` for one value; the `println!` macro joins its arguments with spaces.

`io.write` pretty-prints one value and appends a newline, through the same renderer the print macros use.

```rnx
import io from "@std/io";

io.write("hello");
io.write([1, 2, 3]);
```

Run with `rnx run src/main.rnx`; this prints `hello` and `[1, 2, 3]`.

## Terminal size and color

`width()`/`height()` report the terminal size in columns and rows, and `colorProfile()` returns the `ColorLevel` for stdout. Both depend on where the program runs: a pipe gives the `80` by `24` fallback, and the color tier follows `NO_COLOR`/`TERM`.

```rnx
import io, { ColorLevel } from "@std/io";

println!("width", io.width(), "height", io.height());
println!(io.colorProfile() == ColorLevel.Ascii);
```

The first line reports the size the current output device has. The second is `true` only when the environment resolves to plain output.

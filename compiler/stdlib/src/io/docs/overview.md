---
title: Terminal input and output
description: Standard streams, pretty-printed output, line input, terminal size, colors, and raw mode.
section: Overview
order: 0
---

# Terminal input and output

`@std/io` owns the terminal: standard streams, pretty-printed output, line input, terminal size, color tiers, and raw mode. File and directory work stays in `@std/fs`.

The namespace is the default import (`import io from "@std/io"`), holding the free functions below; `ColorLevel` is a named import. The print macros (`print!`, `println!`, `eprint!`, `eprintln!`) live here too and are re-exported by the prelude, so most programs call them without importing anything.

## Writing values

`io.write(value)` pretty-prints one value to stdout with a trailing newline: arrays as `[a, b]`, maps as `{k: v}`, class instances as `Name{field: value}`, results as `Ok(v)`/`Err(e)`, strings unquoted. Nesting deeper than 3 becomes `...`, cycles become `<cycle>`, and escapes appear only when stdout is a terminal and the color profile allows them.

```rnx
import io, { ColorLevel } from "@std/io";

io.write("hello");
println!("width", io.width(), "height", io.height());
println!(io.colorProfile() == ColorLevel.Ascii);
```

`hello` is fixed. The size and color lines depend on the terminal and environment, so their values differ between a terminal, a pipe, and the playground. For raw bytes, stderr, and colors, see [Writing output](guides/writing-output); for placeholders and argument joining, see [Print formatting](guides/formatting); for reading lines and raw mode, see [Reading input](guides/reading-input).

---
title: Getting started with Env
description: Read arguments, write a variable, and print the working directory from one small program.
section: Getting started
order: 10
---

# Getting started with Env

`Env` reads this process's argument list, environment variables, and working directory, and ends the process with `Env.exit(code)`. Nothing here reads a `.env` file: values are what the process inherited, plus what `Env.set` writes after that.

## Arguments

Index 0 is the program path as typed on the command line; user arguments follow it. The path itself varies by machine and invocation, so this program prints checks on it rather than the value:

```rnx
import { Env } from "@std/env";

let args = Env.args();
println!("has program path:", args.len() > 0);
println!("arguments:", args.len() - 1);
```

```text
has program path: true
arguments: 0
```

Arguments passed after `--` land at index 1 onward.

## Variables

A name that is not set reads as `""`, so `get` cannot tell unset from set-to-empty. `has(key)` makes that distinction. `set` writes into this process only; a child started with `Process.spawn` or `Process.run` does not inherit the write.

```rnx
import { Env } from "@std/env";

Env.set("MODE", "demo");
println!(Env.get("MODE"));
println!(Env.has("MODE"), Env.has("NOT_SET_ANYWHERE"));
```

```text
demo
true false
```

## Working directory

`cwd()` returns an absolute path, or `""` if the directory was deleted under the process. The value depends on where the program was started, so test it rather than printing it:

```rnx
import { Env } from "@std/env";

println!(Env.cwd().len() > 0);
```

```text
true
```

[Arguments](guides/arguments) covers the ambient `rnx` object. [Environment variables and the working directory](guides/environment) covers `exit` and child-process inheritance.

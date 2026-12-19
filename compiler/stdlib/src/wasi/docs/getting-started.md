---
title: "Getting started with @std/wasi"
description: Build and run a first WASI command module with rnx and a preview 1 runner.
section: Getting started
order: 10
---

# Getting started with @std/wasi

`@std/wasi` is the prelude for `wasm32-unknown-wasi`: the foundation catalog and `Date` are ambient, and `println!` is already in scope with no import. There is no host process to inherit; output leaves through `wasi_snapshot_preview1` `fd_write` (descriptor 1 for stdout, 2 for stderr). `@std/io`, `@std/log`, `@std/fs`, `@std/process`, `@std/net`, and `@std/sync` are deliberately absent. An explicit import of `println` from this package is not accepted on this target.

## Hello from a command module

```rnx
fn Main(): Int {
    println!("one line");
    return 0;
}
```

Build with the WASI target. The artifact is a command module with `_start` and `memory` exports, importing only `fd_write` and `proc_exit`:

```sh
rnx sysroot add wasm32-unknown-wasi
rnx build --target wasm32-unknown-wasi --release
```

Node and Deno no longer run a `.wasm` file as WASI directly; both expose preview 1 through `node:wasi`. One small runner serves both:

```js
import { WASI } from "node:wasi";
import { readFile } from "node:fs/promises";
const wasi = new WASI({ version: "preview1", args: [], env: {} });
const bytes = await readFile(process.argv[2]);
const module = await WebAssembly.compile(bytes);
const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
process.exit(wasi.start(instance));
```

```sh
node runner.mjs build/release/app.wasm
```

```text
one line
```

The process exits with the value `Main` returned.

## Streams and string functions

`eprintln!` writes to descriptor 2. `printLine`, `printText`, `printErrorLine`, and `printErrorText` write a string you already have, with or without the newline:

```rnx
fn Main(): Int {
    let name = "wasi";
    print!("hello ");
    println!(name);
    eprintln!("warning: " + name);
    return 0;
}
```

Stdout receives `hello wasi`; stderr receives `warning: wasi`; the exit status is 0. Arguments to the macros join with one space. `Int`, `Bool`, `Float`, and `String` render their value; containers render as a placeholder, so print scalar fields. [Console streams](guides/streams) covers descriptor behavior and limits.

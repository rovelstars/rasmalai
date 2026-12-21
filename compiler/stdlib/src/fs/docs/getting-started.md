---
title: Getting started with @std/fs
description: Create a directory, write and read a file, and check its size.
section: Getting started
order: 10
---

# Getting started with @std/fs

One-shot calls take a path and do a whole operation: `writeText` stores a file, `readText` reads it back as a `Result`. Reach for one-shots for small files; reach for a `File` handle when you need a cursor.

## One-shot reads and writes

`mkdirAll` creates a directory and its missing parents, and `stat` reports metadata such as `size` in bytes. Paths are relative to the working directory, so run this from a scratch directory:

```rnx
import fs, { Path } from "@std/fs";

let path = Path.join("demo", "hello.txt");
fs.mkdirAll("demo");
fs.writeText(path, "hello", .Overwrite);
println!(fs.readText(path).unwrapOr("missing"));
println!(fs.stat(path).unwrap().size);
```

This prints `hello`, then `5`. `readText` returns a `Result`, so `unwrapOr` supplies the fallback for a missing file instead of trapping. Remove the tree with `fs.removeAll("demo")` when done; in a longer program, check that call's `Result` instead of ignoring it.

## Write modes

`writeText` takes an explicit mode, with no default, because overwriting by accident is worse than typing one more word. `.CreateNew` fails when the file exists, `.Create` keeps existing content, `.Overwrite` truncates, and `.Append` writes at the end:

```rnx
import fs from "@std/fs";

fs.writeText("notes.txt", "first", .Overwrite);
println!(fs.writeText("notes.txt", "again", .CreateNew).isErr());
println!(fs.readText("notes.txt").unwrapOr(""));
```

This prints `true`, then `first`: the second write was refused and the file is unchanged.

## Paths under `rnx test`

Paths are relative to the working directory, except under the test runner. `rnx test` gives each worker unit its own sandbox directory and sets `RNX_TEST_SANDBOX` for that worker, so a relative path like `"notes.txt"` lands inside the sandbox instead of the package tree: parallel tests can use the same relative names without colliding, and the runner removes each sandbox when its unit finishes. A `#[Serial]` group shares one sandbox across its tests. `..` segments clamp at the sandbox root, and absolute paths are never redirected. When the variable is unset (a normal `rnx run`), paths resolve against the working directory exactly as above.

## Resolved paths

`fs.canonicalize(path)` returns the absolute path with symlinks, `.`, and `..` resolved, as a `Result`. `Path.canonicalize(path)` is the same lookup returning `""` for a missing path. `Path.components(path)` only splits the string, on `/`, and never touches the disk:

```rnx
import fs, { Path } from "@std/fs";

println!(Path.components("/a/b").join(","));
println!(Path.components("../x").join(","));
println!(fs.canonicalize("missing.txt").isErr());
```

This prints `/,a,b`, then `..,x`, then `true`. `components` drops empty and `.` segments and keeps `..`, so `components("/")` is `["/"]` and `components("a/b/")` is `["a", "b"]`. Under the test sandbox, `canonicalize` resolves the sandboxed path, so a relative name comes back under the sandbox root; `components` does no sandbox resolution because it does no IO.

## Locking a file against other processes

`lockSync` coordinates threads in one process. When other processes must stay out, take the OS lock instead: `lockExclusive()` blocks until the lock is free, `tryLockExclusive()` answers `Ok(false)` while another holder has it, and `close()` releases it. `fs.lockFile(path)` creates the file when missing, locks it, and hands back the handle:

```rnx
import fs from "@std/fs";

let held = fs.lockFile("build.lock");
println!(held.isOk());
held.unwrap().close();
```

Keep the handle open while the lock must be held. Closing it, or exiting the process, releases the lock.

## Async twins

`readTextAsync` and its siblings run on a process-wide worker pool and return a `Promise`. At the top level, `await` them directly:

```rnx
import fs from "@std/fs";

fs.writeText("report.txt", "ok", .Overwrite);
let text: Result<String, String> = await fs.readTextAsync("report.txt");
println!(text.unwrapOr("missing"));
```

This prints `ok`. The sync form blocks the calling thread; reach for the async twin when the wait belongs off that thread.

---
title: One-shot reads and writes
description: Store whole files as text or bytes, choose a write mode, and move the work off the main thread.
section: Files
order: 20
---

# One-shot reads and writes

A one-shot call takes a path and does a whole operation, returning a `Result`, so a missing file becomes a value you can handle instead of a trap. For a small file, that is all the bookkeeping there is.

## Text one-shots

`writeText` stores a string and returns the byte count written; `readText` reads a whole file back. `Append` writes at the end:

```rnx
import fs from "@std/fs";

fs.writeText("greeting.txt", "hello", .Overwrite);
println!(fs.readText("greeting.txt").unwrapOr("missing"));
println!(fs.writeText("greeting.txt", " world", .Append).unwrapOr(0));
println!(fs.readText("greeting.txt").unwrapOr(""));
```

This prints `hello`, `6`, and `hello world`.

## Write modes

`writeText` and `writeBytes` take a required `WriteMode` with no default, because overwriting a file by accident is worse than typing one more word:

- `.CreateNew` fails when the file already exists.
- `.Create` creates a missing file and opens an existing one without truncating it.
- `.Overwrite` creates a missing file and truncates an existing one.
- `.Append` creates a missing file and writes at the end.

## Bytes

Byte files use `ByteBuffer` from `@std/bytes`. The buffer holds the bytes and the call returns the count written:

```rnx
import fs from "@std/fs";
import { ByteBuffer } from "@std/bytes";

let bytes = ByteBuffer.fromArray([1, 2, 3]);
fs.writeBytes("data.bin", bytes, .Overwrite);
let back = fs.readBytes("data.bin").unwrap();
println!(back.length(), back.readUInt8(0));
```

This prints `3 1`.

## Directories, copy, and removal

`mkdir(path)` creates one directory and fails when the parent is missing; `mkdirAll(path)` creates every missing parent. `remove(path)` removes a file, symlink, or empty directory, and `removeAll(path)` removes a tree; both report `Ok(false)` when the path was already missing.

`copy(src, dst, mode)` takes `.Overwrite` or `.SkipExisting`. `move(src, dst)` falls back to copy plus remove across filesystems, while `rename(src, dst)` does not fall back and fails across devices. `truncate(path, len)` resizes, padding with zeros when growing. `chmod(path, mode)` sets Unix permission bits, for example `493` for `0o755`. `symlink(target, link)` stores `target` in a new link and `readLink(path)` returns the stored path. `fsync(path)` forces a file to durable storage.

## The `*Async` pool

The blocking calls stop the calling thread. Their `Async` twins return a `Promise` and run on a process-wide worker pool; at the top level of the entry file, `await` works directly:

```rnx
import fs from "@std/fs";

fs.writeText("report.txt", "ok", .Overwrite);
let text: Result<String, String> = await fs.readTextAsync("report.txt");
println!(text.unwrapOr("missing"));
```

This prints `ok`. The pool defaults to the CPU count capped at 8. `fs.setWorkers(n)` clamps `n` into `1..8`, but call it only when no async operation is in flight, because resizing stops the old pool and queued work never settles. `fs.fsPoolSize()` reports the current size and `fs.fsWorkers()` the count the next ensure will use.

---
title: Files and paths
description: One-shot file reads and writes, cursor handles, directory listing, path helpers, and memory maps.
section: Overview
order: 0
---

# Files and paths

`@std/fs` covers whole files, open handles with a cursor, directory listing and globs, metadata, symlinks, permission bits, path locks, and memory maps. Reach for a one-shot (`readText`, `writeText`, `copy`, `remove`) for a small file; reach for `File` when position within the file matters.

```rnx
import fs, { Path } from "@std/fs";

let path = Path.join("demo", "hello.txt");
fs.mkdirAll("demo");
fs.writeText(path, "hello", .Overwrite);
println!(fs.readText(path).unwrapOr("missing"));
println!(fs.stat(path).unwrap().size);
```

## Sync and async

Most names are synchronous and blocking on the calling thread. The async twins (`readTextAsync`, `writeTextAsync`, `readBytesAsync`, `writeBytesAsync`, `statAsync`, `readDirAsync`, `globAsync`, `copyAsync`, `moveAsync`, `renameAsync`) return a `Promise` and run on a process-wide worker pool. See [One-shot reads and writes](guides/reading-and-writing) for both forms.

## Errors

Fallible operations return `Result<T, String>`; a missing file is an `Err` with the OS message, not a trap. The exception is `File.open` and `File.create`: a refused open returns a handle whose `isOpen` is `false`, so check that field before reading or writing.

## Types

- `File`: an open handle with a cursor, for partial reads, appends, seeks, and advisory locks.
- `FileStat`: the metadata snapshot `stat` returns (`size`, `isFile`, `isDir`, `isLink`, `modified`, `mode`).
- `Path`: pure string helpers (`join`, `dir`, `base`, `ext`, `isAbs`) plus the read-only disk checks `exists`, `isFile`, and `isDir`.
- `Mmap`: a live memory mapping, built by `mmap` or `mmapAnon`.
- `OpenMode`, `WriteMode`, `CopyMode`: the mode enums for handles, one-shot writes, and copies.

## Guides

- [Getting started](getting-started): a first write, read, and stat.
- [One-shot reads and writes](guides/reading-and-writing): whole-file text and bytes, write modes, and the async twins.
- [File handles](guides/file-handles): cursors, seeking, appending, locks, and memory maps.
- [Paths and globs](guides/paths-and-globs): `Path` helpers, `readDir`, and pattern matching.

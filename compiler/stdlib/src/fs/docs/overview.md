---
title: Files and paths
description: One-shot file reads and writes, cursor handles, directory listing, path helpers, and memory maps.
section: Overview
order: 0
---

# Files and paths

`@std/fs` covers whole files, open handles with a cursor, directory listing and globs, metadata, symlinks, permission bits, in-process and OS file locks, and memory maps. Reach for a one-shot (`readText`, `writeText`, `copy`, `remove`) for a small file; reach for `File` when position within the file matters.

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

## Test sandbox

When `RNX_TEST_SANDBOX` names a directory, relative paths in this module resolve under it instead of the working directory. `.` and `..` segments normalize lexically, and `..` clamps at the sandbox root, so a relative path never escapes. Absolute paths pass through untouched, `File.open` and `File.create` resolve at open time, and the target stored by `symlink` stays verbatim (only the link path resolves). The `rnx test` runner sets the variable per worker unit and deletes the directory when the unit finishes: parallel tests get isolated scratch space, and a `#[Serial]` group shares one sandbox. Unset the variable and every path behaves as it always has. Code that must share files across test workers, or that a harness reads back from the package tree, should use absolute paths, which the sandbox never redirects.

## File locks and resolved paths

Two lock families exist. `lockSync` and `tryLockSync` coordinate threads inside one process. `File.lockExclusive()` takes the OS lock (`flock` on Unix, `LockFileEx` on Windows), so it also excludes other processes; `tryLockExclusive()` is the non-blocking form and answers `Ok(false)` while another holder has it. `close()` releases the OS lock, and `fs.lockFile(path)` opens a lock file (creating it when missing) and returns a handle already holding the lock. `fs.canonicalize(path)` returns the absolute path with symlinks resolved, and `Path.components(path)` splits a path lexically without touching the disk. See [File handles](guides/file-handles) and [Paths and globs](guides/paths-and-globs).

`FileStat.modified` is whole seconds since the Unix epoch, with the sub-second part discarded. Two writes inside one second read equal, so build cache keys from something else (size, content hash) when files change that fast.

## Errors

Fallible operations return `Result<T, String>`; a missing file is an `Err` with the OS message, not a trap. The exception is `File.open` and `File.create`: a refused open returns a handle whose `isOpen` is `false`, so check that field before reading or writing.

## Types

- `File`: an open handle with a cursor, for partial reads, appends, seeks, and advisory locks.
- `FileStat`: the metadata snapshot `stat` returns (`size`, `isFile`, `isDir`, `isLink`, `modified`, `mode`).
- `Path`: pure string helpers (`join`, `dir`, `base`, `ext`, `isAbs`, `components`) plus the disk-touching checks `exists`, `isFile`, `isDir`, and `canonicalize`.
- `Mmap`: a live memory mapping, built by `mmap` or `mmapAnon`.
- `OpenMode`, `WriteMode`, `CopyMode`: the mode enums for handles, one-shot writes, and copies.

## Guides

- [Getting started](getting-started): a first write, read, and stat.
- [One-shot reads and writes](guides/reading-and-writing): whole-file text and bytes, write modes, and the async twins.
- [File handles](guides/file-handles): cursors, seeking, appending, locks, and memory maps.
- [Paths and globs](guides/paths-and-globs): `Path` helpers, `readDir`, and pattern matching.

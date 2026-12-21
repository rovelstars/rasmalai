---
title: File handles
description: Read part of a file, append, seek, lock a path, and map anonymous pages.
section: Handles
order: 30
---

# File handles

A `File` keeps the OS handle, the path, and a cursor, for work that does not fit a whole-file read: a header at an offset, several writes in sequence, or an advisory lock shared by threads.

## Opening a `File`

`File.open(path, mode)` opens an existing file and `File.create(path, mode)` creates or truncates one. `OpenMode` offers `.Read`, `.Write`, `.Append`, and `.ReadWrite`. `seek` moves the cursor to a byte offset, `tell` reports it, and `readBytes` fills a buffer from the cursor (returning 0 at end of file):

```rnx
import fs, { File } from "@std/fs";
import { ByteBuffer } from "@std/bytes";

fs.writeText("log.txt", "first\nsecond\n", .Overwrite);
let f = File.open("log.txt", .Read);
println!(f.isOpen);
println!(f.seek(6).unwrapOr(0));
println!(f.tell());
let buf = ByteBuffer.allocate(6);
println!(f.readBytes(buf).unwrapOr(0));
println!(buf.readString(0, 6));
f.close();
```

This prints `true`, `6`, `6`, `6`, and `second`.

## Writing, flushing, and resizing

`writeText` and `writeBytes` write at the cursor and return the byte count. `File.create(path, .Overwrite)` truncates and leaves the cursor at the start; `.Append` opens for writing at the end:

```rnx
import fs, { File } from "@std/fs";

let out = File.create("log.txt", .Append);
out.writeText("third\n");
out.flush();
out.close();

println!(fs.readText("log.txt").unwrapOr(""));
```

`flush()` pushes buffered writes to the OS, `sync()` then asks the OS to make them durable and returns a `Result`, and `len()` flushes and reports the size. `truncate(n)` resizes the file, padding with zeros when it grows.

## `isOpen` and closed handles

A refused open (a missing file with `.Read`, say) leaves `isOpen` false instead of trapping; check it once after opening, because every operation on that handle, or after `close()`, returns an `Err` without touching the disk. `close()` is safe to call twice, and always close what you open.

`File.fromHandle(fd, label, mode)` wraps an existing descriptor, which is how `@std/io` builds `stdin()`, `stdout()`, and `stderr()`. A from-handle file never owns the descriptor: closing it detaches the handle while the descriptor stays usable.

## Advisory locks

`lockSync()` blocks until the lock for this path is free, `tryLockSync()` returns true only when it took the lock, and `unlockSync()` releases it. The lock is shared by every handle on the same path across threads:

```rnx
import fs, { File } from "@std/fs";

let counter = File.create("counter.txt", .Overwrite);
counter.lockSync();
counter.writeText("1");
counter.unlockSync();
counter.close();
println!(fs.readText("counter.txt").unwrapOr(""));
```

This prints `1`. The lock is not reentrant, so do not lock twice from one thread without unlocking, and the path hash means two unrelated paths can rarely share a lock; treat it as advisory coordination, not a security boundary.

### OS locks across processes

`lockExclusive()` takes the OS file lock (`flock` on Unix, `LockFileEx` on Windows) on the open handle. It blocks until the lock is free, excludes other processes as well as other handles, and is released by `unlockExclusive()`, by `close()`, or when the process exits. `tryLockExclusive()` never blocks: it answers `Ok(true)` when it took the lock and `Ok(false)` while another holder has it. `fs.lockFile(path)` opens a lock file (creating it when missing, content untouched), locks it, and returns the handle, which is the shape a build cache lock usually wants:

```rnx
import fs, { File } from "@std/fs";

let held = fs.lockFile("build.lock").unwrap();
let contender = File.open("build.lock", .ReadWrite);
println!(contender.tryLockExclusive().unwrapOr(true));
held.close();
println!(contender.tryLockExclusive().unwrapOr(false));
contender.unlockExclusive();
contender.close();
```

This prints `false`, then `true`. The path resolves through the test sandbox like every other `fs` entry point, so a relative lock path lands under `RNX_TEST_SANDBOX` during `rnx test`.

## `Mmap`

`fs.mmapAnon(len)` maps zeroed pages backed by nothing on disk, and `fs.mmap(path, mode)` maps a file; `mmap` is unsafe because the address is raw memory. Both return `Result<Mmap, String>` (an `Err` on WebAssembly, which has no mapping support). After `close()`, every pointer taken from `address()` is invalid:

```rnx
import fs from "@std/fs";

let pages = fs.mmapAnon(4096).unwrap();
println!(pages.len(), pages.isOpen);
pages.flush();
pages.close();
println!(pages.isOpen);
```

This prints `4096 true`, then `false`. `len()` reports the mapped size (fixed at build time, still readable after `close()`), and `flush()` writes dirty pages of a file map back to disk; it is a no-op for anonymous and read-only maps. A file map must exist and be non-empty, so size it with `writeText`, `writeBytes`, or `truncate` first, and never truncate a file while it is mapped: the OS delivers SIGBUS on POSIX, which no `Result` catches.

---
title: Child pipes
description: Read and write exact bytes with ByteBuffer, and avoid blocking on a full pipe.
section: Child I/O
order: 50
---

# Child pipes

Some commands speak in bytes, not whole lines: a binary request on stdin, a frame whose length matters. The pipe methods take and fill `ByteBuffer` values from `@std/bytes`, so you control the offset and the length.

## `readStdout` and `readStderr` into a `ByteBuffer`

`readStdout(buf, offset, len)` blocks until the child writes or closes the stream, then returns the bytes placed (0 at end of input, -1 when stdout was not piped or the pipe was already consumed by `wait`). The buffer is written from `offset`, `len` limits how much of it to use, and -1 fills the rest:

```rnx
import { Process } from "@std/process";
import { ByteBuffer } from "@std/bytes";

let child = Process.spawn("echo", ["abc"]);
let buf = ByteBuffer.allocate(3);
println!(child.readStdout(buf));
println!(buf.readString(0, 3));
println!(child.wait());
```

This prints `3`, `abc`, and `0`. `readStderr` is the same call on the stderr pipe:

```rnx
import { Process } from "@std/process";
import { ByteBuffer } from "@std/bytes";

let child = Process.spawn("sh", ["-c", "echo bad 1>&2"]);
let buf = ByteBuffer.allocate(16);
println!(child.readStderr(buf));
println!(child.wait());
```

This prints `4` (for `bad` plus its newline), then `0`. Reading both streams takes two buffers and careful ordering: a child that fills one pipe blocks until it is drained, so waiting on the other stream can deadlock. `Process.run` drains stdout on a helper thread while draining stderr inline, which keeps both moving.

## Writing bytes to stdin

`writeStdinText` encodes a string as UTF-8 and writes it in one call; `writeStdin` takes a `ByteBuffer` with the same optional offset and length. A short write is normal on a pipe with a small buffer: loop until the total matches, then close the pipe so a child reading to end of input sees EOF:

```rnx
import { Process } from "@std/process";

let child = Process.spawn("cat", []);
println!(child.writeStdinText("hi"));
child.closeStdin();
println!(child.readStdoutText());
println!(child.wait());
```

This prints `2`, `hi`, and `0`. The return value is the byte count accepted, and -1 means stdin is closed or was not piped.

## Whole-stream text reads

`readStdoutText` and `readStderrText` loop in 4096-byte chunks until the pipe closes and decode the result as UTF-8, blocking as long as the child keeps the stream open and returning an empty string when the stream was not piped. Use the buffer methods for binary data, a read cap, or chunk-by-chunk processing; use the text methods when the child writes text and you want it all.

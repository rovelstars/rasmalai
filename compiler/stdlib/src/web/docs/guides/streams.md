---
title: "Byte streams"
description: Read and write bounded byte queues with ByteStream, ByteSink, and pipe.
section: "HTTP"
order: 55
---

# Byte streams

`ByteStream` is the readable end of a bounded byte queue and `ByteSink`
is its writable end. This is the stream shape server handlers and
client code share: a transport frames bytes into a stream, and
application code reads chunks from it without knowing where they came
from.

```rnx
import { ByteStream } from "@std/web";
import { ByteBuffer } from "@std/bytes";

let src = new ByteStream(2);
let sink = src.sink();
await sink.write(ByteBuffer.fromString("one"));
await sink.write(ByteBuffer.fromString("two"));
await sink.close();

let first: ByteBuffer = await src.read();
println!(first.readString(0, first.length()));
println!(await src.text());
```

```text
one
two
```

## Reads, writes, and the bound

`read()` settles with the next queued chunk. Once the writer has
closed and the reader has caught up, it settles with an empty buffer.
That empty buffer is how end of stream is spelled everywhere in this
module, including the loops in `collect()`, `text()`, and `pipe()`.

The constructor bound counts chunks, not bytes, and measures how far
the writer may run ahead of the slowest live reader. A `write()` that
would pass the bound stays pending until a `read()` frees a slot or
the stream is cancelled or closed. A sink that nobody drains parks
its writer by design. `cancel()` or an abort signal is the way out,
not a timeout nobody asked for. An empty chunk writes nothing and
resolves at once, so empty chunks never look like end of stream.

A stream built with an abort signal registers for the abort itself.
When the signal fires, the shared queue is cancelled at once, so a
read or a write that is already parked rejects with the abort reason
instead of waiting for the next chunk. A stream built with a signal
that already fired is cancelled from the start. The registration holds
the shared queue state, not the stream itself, and the queue's reader
views are generational references, so holding a stream and its signal
together does not form a cycle that outlives both.

One sequencing note for code that lives in a single task: when a
`read()` is already pending and the same task then writes, hold the
write promise and await the read first, or make any other call (for
example `buffered()`) between the write and the read await. The
scheduler wakes the pending read at its next drain point.

## Closing and cancelling

`close()` on the sink lets queued chunks drain and then answers empty
reads. Writes still parked on the bound reject with "ByteStream
closed". `cancel(reason)` is final from either end: pending and later
reads and writes reject with the reason, which defaults to
"aborted".

```rnx
import { ByteStream } from "@std/web";

let src = new ByteStream();
src.cancel("reader went away");
println!(src.cancelled());
println!(await src.read().catchReject<String>((e: String): String => e));
```

## Tee and pipe

`tee()` splits a stream into two branches that each receive every
chunk from the current position on, including chunks already queued.
The original stream is locked afterwards and its reads reject. The
bound then measures against the slower branch.

`pipe(source, dest)` moves bytes until the source ends, closes the
sink, and returns the byte count. It checks its optional abort signal
between chunks, and on any failure it cancels both ends and rejects
with that reason.

```rnx
import { ByteStream, pipe } from "@std/web";

let src = ByteStream.fromString("copied bytes");
let dst = new ByteStream(1);
let n: Int = await pipe(src, dst.sink());
println!(n, await dst.text());
```

## Streams with responses and requests

`Response.stream(source)` builds a response with a streaming body, and
`Response.bodyStream()` hands that stream out. `Request` accepts a
stream through its constructor and drains it on the first promise
reader. The requests guide covers the single use rules for those
bodies.

`ByteStream.fromString()`, `ByteStream.fromBytes()`, and
`ByteStream.empty()` build closed streams over data already in hand,
which is the handy shape for tests and for materialized bodies.

---
title: "Byte streams"
description: Read and write bounded byte queues with ByteStream, ByteSink, and pipe.
section: "HTTP"
order: 55
---

# Byte streams

`ByteStream` is the readable end of a bounded chunk queue and `ByteSink`
its writable end, the shape server handlers and client code share. A
transport frames bytes into the stream and application code reads chunks
out without knowing where they came from.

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

## The bound

`read()` settles with the next queued chunk, or an empty buffer once the
writer has closed and the reader has caught up. That empty buffer spells
end of stream everywhere in this module, including the loops in `collect()`,
`text()`, and `pipe()`.

The constructor bound counts chunks, not bytes. It measures how far the
writer may run ahead of the slowest live reader. A `write()` that would pass
the bound stays pending until a `read()` frees a slot, the stream closes, or
it is cancelled. An empty chunk resolves at once and never looks like end of
stream.

A stream built with an abort signal cancels its shared queue the moment the
signal fires, so a parked read or write rejects with the reason. A stream
built with a signal that already fired is cancelled from the start. In a
single task, hold a write promise and await a pending read first, or make
another call such as `buffered()` in between, or the write can settle that
read in the wrong order.

## Closing and cancelling

`close()` on the sink lets queued chunks drain, then answers empty reads.
Writes still parked on the bound reject with "ByteStream closed".
`cancel(reason)` is final from either end and defaults to "aborted".

```rnx
import { ByteStream } from "@std/web";

let src = new ByteStream();
src.cancel("reader went away");
println!(src.cancelled());
println!(await src.read().catchReject<String>((e: String): String => e));
```

## tee() and pipe()

`tee()` splits a stream into two branches that each receive every chunk from
the current position on, including chunks already queued. The original
stream is locked afterwards and its reads reject, and the bound then
measures against the slower branch.

```rnx
import { ByteStream } from "@std/web";
import { ByteBuffer } from "@std/bytes";

let src = new ByteStream(4);
let sink = src.sink();
await sink.write(ByteBuffer.fromString("both"));
let branches = src.tee();
await sink.close();
println!(await branches[0].text(), await branches[1].text());
```

```text
both both
```

`pipe(source, dest)` copies until the source ends, closes the sink, and
returns the byte count. It checks its optional abort signal between chunks,
and on any failure it cancels both ends and rejects with that reason.

```rnx
import { ByteStream, pipe } from "@std/web";

let src = ByteStream.fromString("copied bytes");
let dst = new ByteStream(1);
let n: Int = await pipe(src, dst.sink());
println!(n, await dst.text());
```

## Responses and requests

`Response.stream(source)` builds a response with a streaming body, and
`Response.bodyStream()` hands that stream out. `Request` accepts a stream
through its constructor and drains it on the first promise reader; the
[requests guide](requests) covers the single-use rules for those bodies.
`ByteStream.fromString()`, `ByteStream.fromBytes()`, and
`ByteStream.empty()` build closed streams over data already in hand, which
is the handy shape for tests and materialized bodies.

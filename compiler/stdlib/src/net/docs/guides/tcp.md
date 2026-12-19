---
title: "TCP sockets"
description: Connect, accept, read, write, and frame data on TCP streams.
section: "Sockets"
order: 20
---

# TCP sockets

TCP delivers a byte stream, not messages, and `TcpStream` exposes it as it
is: one `read()` can return half a request, three messages, or an empty
array after the peer closes. Framing belongs to the protocol you speak, so
code that assumes one read equals one message works in a test and fails on a
network.

## Binding and connecting

`bind()` returns a listener directly because binding never waits, and it
throws on failure. `connect()` and `accept()` wait inside the call, so by
the time they return a promise it is already settled and `await` resolves or
rejects at once.

```rnx
import { TcpListener, TcpStream } from "@std/net";

let listener = TcpListener.bind("127.0.0.1", 0);
let client: TcpStream = await TcpStream.connect("127.0.0.1", listener.port());
let server: TcpStream = await listener.accept();

println!(await client.write([104, 105]));
println!(await server.read(2));

client.close();
server.close();
listener.close();
```

```text
2
[104, 105]
```

## Reading to end of stream

`read()` parks until at least one byte arrives and returns whatever the
socket had, up to the cap clamped into 1 to 65536 bytes. An empty array
means the peer closed its end, and later reads keep returning empty arrays
until you close the stream.

```rnx
import { TcpListener, TcpStream } from "@std/net";

let listener = TcpListener.bind("127.0.0.1", 0);
let client: TcpStream = await TcpStream.connect("127.0.0.1", listener.port());
let server: TcpStream = await listener.accept();

await client.write([1, 2, 3]);
client.close();

let total = 0;
let chunk: Array<Int> = await server.read(64);
while chunk.length() > 0 {
    total = total + chunk.length();
    chunk = await server.read(64);
}
println!(total);

server.close();
listener.close();
```

```text
3
```

That loop works when the peer closes after sending. A protocol that keeps
the connection open needs its own boundary (a length prefix, a delimiter,
or a fixed-size header), which you parse out of the byte array yourself,
because the socket does not preserve write boundaries.

## Writing

`write()` sends a whole array through steps of at most 64 KiB and resolves
with the byte count. Each value is truncated to its low 8 bits, so `300`
travels as `44`. Backpressure is automatic: a full send buffer parks the
caller until the peer drains it.

## Limits

There is one reader and one writer per stream. The reactor keeps a single
read buffer per socket, so two readers race for the same bytes and two
writers interleave theirs; move a stream to one thread rather than sharing
it.

There is no timeout anywhere in this package. A peer that connects and goes
quiet parks the calling thread for as long as it holds the socket open.
Closing the stream, or the listener for a parked `accept()`, from another
thread is the way out and makes the parked call reject.

`bind()` follows platform defaults. On Unix it sets address reuse, so a
port a previous socket left behind can be rebound, while a port another
process is listening on still fails. The accept backlog is fixed.

## Addresses and DNS

`connect()` and `bind()` resolve their host before the socket starts. An IP
literal is used as written. A hostname goes through the system resolver on
the calling thread and blocks until it returns, with IPv4 preferred when a
name has both families. Use `Dns.lookup()` to run that lookup on a worker
thread instead.

```rnx
import { Dns } from "@std/net";

println!(await Dns.lookup("127.0.0.1"));
println!(await Dns.lookup("::1"));
println!(await Dns.lookup("localhost"));
```

`Dns.lookup()` returns one address as text, with no cache, no TTL, no way to
ask for a family, and no reverse, SRV, MX, or TXT lookup. A literal comes
back normalized, so `"0:0:0:0:0:0:0:1"` resolves to `"::1"`.

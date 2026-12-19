---
title: "Getting started with @std/net"
description: A first program that binds a listener and exchanges bytes over TCP.
section: Getting started
order: 10
---

# Getting started with @std/net

`@std/net` is the socket layer: `TcpListener` waits for a peer and
`TcpStream` reads and writes bytes on the connection. Reach for it when you
open a TCP connection yourself; for HTTP, use `@std/web`'s `fetch()`.

## Listening

`TcpListener.bind(host, port)` binds synchronously and throws on failure;
the exact failure is in its documentation. Port `0` asks the OS for a free
port, and `port()` reads it back.

```rnx
import { TcpListener } from "@std/net";

let listener = TcpListener.bind("127.0.0.1", 0);
println!(listener.port() > 0);
listener.close();
```

```text
true
```

## Connecting and accepting

`TcpStream.connect(host, port)` opens the client end and `listener.accept()`
returns the server end. `write()` resolves with the byte count sent, and
`read(n)` resolves with whatever arrived, up to `n` bytes, as an array of
byte values.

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

Run a snippet with `rnx run main.rnx`. Both ends run in one process here; a
real client and server use the same calls across a network. Close every
socket when you are done with it.

The [TCP sockets](guides/tcp) guide covers the read loop, framing, and what
happens while a thread waits.

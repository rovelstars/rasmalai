---
title: "@std/net"
description: TCP sockets, TLS sessions, DNS lookups, and HTTP message shaping.
section: Overview
order: 0
---

# @std/net

`@std/net` provides TCP sockets, TLS client sessions, and DNS lookups over
a background reactor. Use it when you speak a byte protocol yourself;
`@std/net/http` only shapes the HTTP lines.

## TcpListener and TcpStream

`TcpListener.bind()` waits for incoming connections and `accept()` hands out
each one as a `TcpStream`, while `TcpStream.connect()` opens an outgoing
connection. Bind port `0` and read `port()` back when the OS should pick the
port.

```rnx
import { TcpListener } from "@std/net";

let listener = TcpListener.bind("127.0.0.1", 0);
println!(listener.port() > 0);
listener.close();
```

Bytes are `Int` values from 0 to 255, one per octet, and nothing here
decodes text or frames messages: encode before `write()`, decode after
`read()`, and let your protocol own the boundaries. The sockets are
non-blocking but the calls wait: a call that has to wait parks the calling
thread while the reactor thread tracks the sockets, and there is no timeout,
so close the stream from another thread to unblock a parked call. Failures
reject with a `String` message such as `connect failed: ...`; `bind()` is
the exception and throws instead, since binding never waits. None of this
exists on WebAssembly, where there is no reactor.

## TlsStream

`TlsStream.connect()` upgrades a connected `TcpStream` to TLS and takes over
its socket, so the original stream must not be used again. Certificates are
verified against the runtime's root set with no way to skip verification
from Rasmalai code.

## Dns

`Dns.lookup()` resolves one name to one address on a worker thread, so the
calling thread parks without blocking the reactor. An IP literal comes back
normalized and costs no network use; a name with both IPv4 and IPv6 results
returns the IPv4 address.

## @std/net/http

`encodeRequestLine()` builds a request line, `statusCode()` reads a response
status line, and `isSuccess()` tests the 2xx range, all as pure string work
with no sockets. For a complete client over TCP and TLS, use `@std/web`'s
`fetch()`.

## Guides

- [TCP sockets](guides/tcp): binding, accepting, reading, writing, and framing.
- [TLS sessions](guides/tls): the upgrade from a plain stream and certificate verification.
- [HTTP message shaping](guides/http): the `@std/net/http` helpers and how they fit with a socket.

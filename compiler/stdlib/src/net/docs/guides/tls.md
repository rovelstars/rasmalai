---
title: "TLS sessions"
description: Upgrade a TCP stream to TLS, verify the server certificate, and exchange encrypted bytes.
section: "TLS"
order: 30
---

# TLS sessions

`TlsStream` upgrades a connected `TcpStream` to TLS: handshake, certificate
verification, then encrypted reads and writes. The socket handle moves into
the session, so the original stream is dead afterwards, whether the
handshake succeeded or failed.

## Upgrading a stream

`TlsStream.connect(stream, domain)` takes over the TCP socket. `domain` is
the name the certificate has to match, and it is also sent as SNI when it is
a DNS name. An IP literal is not sent as SNI, so a server presenting a
certificate for an IP address needs a matching IP subject alternative name.

```rnx
import { TcpStream, TlsStream } from "@std/net";

let raw: TcpStream = await TcpStream.connect("example.com", 443);
let tls: TlsStream = await TlsStream.connect(raw, "example.com");
println!(tls.handleOf() >= 0);
tls.close();
```

```text
true
```

This example needs a reachable TLS server for that name. The handshake parks
the calling thread until it finishes, with no timeout.

## Reading and writing

`read()` returns plaintext with record boundaries and padding removed, up to
the same 1 to 65536 byte cap as a plain stream. `write()` encrypts each byte
in turn. One reader and one writer per session, as on `TcpStream`.

## A local test server

Certificates are verified against the Mozilla root set that ships with the
runtime, and there is no way to skip that check or add a private authority
from Rasmalai code. Pointing `RNX_TEST_TLS_CA_DER` at a DER-encoded CA file
replaces the root set with that one certificate, which is how a test reaches
a local server with a self-signed certificate. This example needs such a
server on `localhost:8443` presenting a certificate for `localhost`.

<!-- rnx-example: host-example: needs a local TLS server on localhost:8443 -->
```rnx
import { TcpStream, TlsStream } from "@std/net";

let raw: TcpStream = await TcpStream.connect("localhost", 8443);
let tls: TlsStream = await TlsStream.connect(raw, "localhost");
let reply: Array<Int> = await tls.read(4096);
println!(reply.length() > 0);
tls.close();
```

Set the variable before the process starts, because the root store is built
once per process and the first TLS call fixes it:

```sh
RNX_TEST_TLS_CA_DER=/path/to/ca.der rnx run main.rnx
```

Client certificates are not supported. A handshake that cannot verify the
server rejects before the request is written.

## Closing

`close()` queues a `close_notify` alert, then drops the socket without a
final flush, so a peer may never receive the alert. Treat a clean shutdown
as best effort. Parked operations reject, later ones reject as well, and
closing twice does nothing.

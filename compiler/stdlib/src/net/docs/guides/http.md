---
title: "HTTP message shaping"
description: Build HTTP/1.1 request lines and read status lines with the @std/net/http submodule.
section: "HTTP"
order: 40
---

# HTTP message shaping

`@std/net/http` shapes HTTP/1.1 lines as text: `encodeRequestLine()` builds
a request line and `statusCode()` reads a response status line. It opens no
sockets, so send the bytes with `TcpStream.write()`.

## Request and status lines

`encodeRequestLine(method, target)` joins its arguments to the HTTP/1.1
version and terminates the result with CRLF. `statusCode()` returns `-1`
for anything that is not a version, a space, and three ASCII digits, and it
does not throw, so callers branch on the sentinel. `isSuccess()` tests 200
to 299 and returns false for `-1`.

```rnx
import { encodeRequestLine, statusCode, isSuccess } from "@std/net/http";

println!(encodeRequestLine("GET", "/health"));
println!(statusCode("HTTP/1.1 200 OK"));
println!(statusCode("not a status line"));
println!(isSuccess(200), isSuccess(404));
```

```text
GET /health HTTP/1.1

200
-1
true false
```

## HttpTarget

`HttpTarget(host, port, path)` holds the three parts a client needs: the
host to dial, the port, and the origin-form path for the request line.

```rnx
import { HttpTarget, encodeRequestLine } from "@std/net/http";

let target = HttpTarget("example.com", 80, "/health");
let req = encodeRequestLine("GET", target.path)
    + "Host: " + target.host + "\u{D}\u{A}"
    + "Connection: close" + "\u{D}\u{A}"
    + "\u{D}\u{A}";

println!(req);
```

```text
GET /health HTTP/1.1
Host: example.com
Connection: close


```

The final blank line ends the header block. `TcpStream.write()` wants bytes,
not text, so encode the string first: `@std/web` exports `strBytes()` for
that and `bytesToString()` for the reply. Dial with
`TcpStream.connect(target.host, target.port)`, write the encoded request,
then read until the response framing says the body is complete.

This submodule only shapes text. It does not parse header fields, follow
redirects, or decide body length. For a complete client over TCP and TLS,
use `@std/web`'s `fetch()`.

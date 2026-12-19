---
title: "Getting started with @std/webserver"
description: Write a handler, parse wire bytes, and serve a real socket.
section: Getting started
order: 10
---

# Getting started with @std/webserver

`@std/webserver` is the HTTP/1.1 layer for a server written in rnx: it parses wire bytes into a core `Request`, calls one handler, and frames the `Response` it returns. Reach for it when a program has to answer HTTP requests itself, on a socket or off one.

## The handler shape

A handler has the shape `fn(Request): Promise<Response>`. It reads the core `Request` from `@std/web` and returns a plain core `Response` built as `(status, statusText, headers, body)`. Call one directly, with no socket open:

```rnx
import { Headers, Request, Response } from "@std/web";

async fn app(req: Request): Promise<Response> {
    if req.method == "POST" && req.url.pathname() == "/echo" {
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), req.body);
    }
    if req.url.pathname() == "/ping" {
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
    }
    return new Response(404, "Not Found", new Headers(), "");
}

let ping: Response = await app(new Request("GET", "/ping"));
println!(ping.status, ping.text());

let echo: Response = await app(new Request("POST", "/echo", null, "hello"));
println!(echo.status, echo.text());

let missing: Response = await app(new Request("GET", "/nope"));
println!(missing.status);
```

The program prints:

```text
200 pong
200 hello
404
```

The handler decides what each request means by branching on the method and `req.url.pathname()`, and builds each answer as a plain `Response` with `(status, statusText, headers, body)`. Routing is not in `@std/webserver`: there is no route table and no response helper in this package. A third-party package can supply those on top of the same handler shape.

When the handler runs under the listener, a throw or a rejected promise becomes a `500` response with an empty body, and the error text stays out of the response. `invokeHandler(handler, req)` from `@std/webserver` applies the same rule when a program calls a handler directly.

## Parse wire bytes without a socket

`HttpRequestParser` is the same code the listener uses, exposed for tests and for embedding in another transport. Feed it chunks as they arrive. A partial message answers `NeedMore`; a finished one answers `Done` with the request.

```rnx
import { HttpRequestParser, ParseState } from "@std/webserver";
import { ByteBuffer } from "@std/bytes";

let parser = new HttpRequestParser();
let wire = "POST /echo HTTP/1.1\u{D}\u{A}Host: x\u{D}\u{A}Content-Length: 5\u{D}\u{A}\u{D}\u{A}hello";
let first = parser.feed(ByteBuffer.fromString(wire), 0, 20);
println!(first.state == ParseState.NeedMore);
let rest = wire.slice(20, wire.length());
let done = parser.feed(ByteBuffer.fromString(rest), 0, rest.length());
println!(done.state == ParseState.Done, done.request?.body ?? "none", done.keepAlive);
```

The program prints:

```text
true
true hello true
```

Bodies may also arrive chunked (`Transfer-Encoding: chunked`). When a request with `Expect: 100-continue` finishes its head before its body, the parser answers `WantContinue` once: write the interim `100` response, then keep feeding. Malformed input answers `Error` with the status to send back (`400`, `413`, `417`, `431`, `501`, or `505`) instead of throwing. `serializeResponse()` frames a `Response` for the way back, with `Content-Length` by default.

## Serve a real socket

`Server.listen` binds the listener. `serve(handler)` starts the accept loop as a task and returns a promise that settles at shutdown, so other code keeps running while the server serves. `shutdown()` closes the listener and, after the grace period in the options, aborts whatever is still in flight.

```rnx
import { Server } from "@std/webserver";
import { TcpStream } from "@std/net";
import { ByteBuffer } from "@std/bytes";
import { Headers, Request, Response } from "@std/web";

async fn app(req: Request): Promise<Response> {
    if req.url.pathname() == "/ping" {
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
    }
    return new Response(404, "Not Found", new Headers(), "");
}

let server = Server.listen("127.0.0.1", 0);
let served = server.serve((req: Request): Promise<Response> => app(req));

let client: TcpStream = await TcpStream.connect("127.0.0.1", server.port());
let wire = "GET /ping HTTP/1.1\u{D}\u{A}Host: x\u{D}\u{A}\u{D}\u{A}";
let out = ByteBuffer.fromString(wire);
await client.writeBuf(out, 0, out.length());
let buf = ByteBuffer.allocate(4096);
let n: Int = await client.readInto(buf, 0, 4096);
println!(buf.readString(0, n));
client.close();

server.shutdown();
await served;
```

The response head and body print on separate lines because the wire text holds its own line endings. Programs that call `Server.listen` need the `net` capability in their project configuration, the same grant a `fetch` call needs. The example binds loopback (`127.0.0.1`) on port `0`, so the OS picks a free port and no other local service is touched. Binding a public interface is a deployment choice, not something to copy from an example.

Timeouts and size bounds are fields on `ServerOptions`: `headTimeoutMs`, `bodyTimeoutMs`, `keepAliveTimeoutMs`, `maxHeadBytes`, `maxBodyBytes`, `maxConnections`, `keepAlive`, `chunkedResponses`, and `shutdownGraceMs`. Change a field on a fresh value and pass it as the third argument to `Server.listen` when the defaults are not the policy you want. `0` or less disables a timeout.

## Stream bodies in both directions

A handler can answer with a streaming body. The listener drains it chunk by chunk: chunked on HTTP/1.1, raw until close on HTTP/1.0 without a known length, or under a `Content-Length` the handler set. Return the stream before filling it past its bound, or preload it. Off-socket, `serializeResponseStream()` assembles the same wire bytes in memory:

```rnx
import { serializeResponseStream } from "@std/webserver";
import { ByteStream, Headers, Request, Response } from "@std/web";
import { ByteBuffer } from "@std/bytes";

async fn app(req: Request): Promise<Response> {
    if req.url.pathname() == "/events" {
        let src = new ByteStream(4);
        let sink = src.sink();
        sink.write(ByteBuffer.fromString("data: one\u{D}\u{A}\u{D}\u{A}"));
        sink.write(ByteBuffer.fromString("data: two\u{D}\u{A}\u{D}\u{A}"));
        sink.close();
        return Response.stream(src, Headers.fromPairs([["Content-Type", "text/event-stream"]]));
    }
    return new Response(404, "Not Found", new Headers(), "");
}

let res: Response = await app(new Request("GET", "/events"));
let wire: ByteBuffer = await serializeResponseStream(res, true);
println!(wire.readString(0, wire.length()).contains("data: two"));
```

The program prints:

```text
true
```

For the request side, set `streamRequestBodies = true` on a `ServerOptions` value and pass it to `Server.listen`. The handler then starts at the head and reads the arriving body while the connection keeps feeding it. In this mode read the body with `text()`, `bytes()`, `json()`, `formData()`, or `bodyStream()`; the `body` field only fills in after a reader drains the stream. A handler that answers without reading its body still gets its response written, and the connection closes instead of being reused.

## Keep going

Read the [overview](overview) next. It covers the handler contract, the full wire rules, and what this package deliberately leaves out: routing, middleware, response helpers, HTTP/2, in-process TLS, and protocol switching for upgrades.

---
title: "@std/webserver"
description: HTTP/1.1 serving over the @std/web core types: a handler contract, an incremental request parser, a response serializer, and a reactor listener.
section: Overview
order: 0
---

# @std/webserver

`@std/webserver` is protocol plumbing built on the `@std/web` core. It parses wire bytes into a core `Request`, frames a core `Response` back into wire bytes, and, when a program asks for it, binds those pieces to a listener socket. It does not route requests and it does not build responses for you. A program writes one handler, branches on the request itself, and returns plain `Response` values.

```rnx
import { Headers, Request, Response } from "@std/web";

async fn app(req: Request): Promise<Response> {
    if req.url.pathname() == "/ping" {
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
    }
    return new Response(404, "Not Found", new Headers(), "");
}

let res: Response = await app(new Request("GET", "/ping"));
println!(res.status, res.text());
```

This program prints `200 pong`. No socket opened: the request is a core `Request` value, the same value the parser builds from a request line, headers, and a body.

## The handler contract

A handler has the shape `fn(Request): Promise<Response>`. It reads `req.method`, `req.url`, `req.headers`, `req.body`, and `req.signal` off the core `Request`, decides what the request means, and returns a core `Response`. The `Response` constructor takes `(status, statusText, headers, body)`, so there is no helper to learn: set a status and reason phrase, pass headers such as `Content-Type` through `Headers.fromPairs([...])`, and pass the body text.

There is no routing in this package and no response-construction sugar. Branching on `req.url.pathname()` and `req.method` with `if` statements is the whole routing machinery here, including the `404` answer the example above builds by hand. Route tables, pattern matching, middleware, and helpers that build common response shapes belong in third-party packages built on this handler shape. A program that wants those opinions imports that package and adapts its handler to `fn(Request): Promise<Response>`.

A handler that throws, or whose promise rejects, gets a `500` response with an empty body. The listener applies that rule to every request it serves, and `invokeHandler(handler, req)` applies it to any handler value called directly. Handler error text stays out of the response. When keep-alive allows it, the connection stays usable after a `500`, so the next request on the same socket is handled normally.

## The wire layer

`HttpRequestParser` turns bytes into requests one feed at a time, with no socket involved. Feed chunks as they arrive with `feed(buffer, offset, length)`. Each call answers with a `ParseResult`: `NeedMore` while the message is partial, `WantContinue` when a complete head asked for `100-continue` and the body is still arriving, `Done` with the parsed `Request`, or `Error` with the status to answer before closing.

The parser accepts HTTP/1.0 and HTTP/1.1. Header lines may end in CRLF or a bare LF, and empty lines before the request line are skipped. Bodies frame by `Content-Length` or by chunked `Transfer-Encoding`, with chunk extensions and trailers consumed. A body with neither framing has length zero. Repeating `Content-Length` is fine when every value agrees and malformed when they differ, and content length together with chunked encoding is always malformed. On `Done` the result also reports whether the connection may be reused (`keepAlive`), whether the request was HTTP/1.0, and whether it carried an `Upgrade` header. The request URL comes from an absolute-form target as written, or from the `Host` header plus an origin-form target.

Malformed input gets a status, not a thrown parser error: `400` for a bad request line, bad header syntax, bad framing, a second `Host` header, or a body cut short by the feed ending mid-chunk; `413` when a body passes the configured cap; `417` for an `Expect` value other than `100-continue`; `431` when a head passes its cap; `501` for a `Transfer-Encoding` with codings before `chunked`, which this server does not decode; `505` for an `HTTP/` version other than 1.0 or 1.1. After a `Done` result the parser keeps pipelined bytes it already holds. Call `beginRequest(signal)` for the next request, then feed an empty window to parse what is buffered before reading more from a socket.

With `streamRequestBodies` set in the options, the feed that completes the head answers `HeadDone` instead: the request is in the result with its body still arriving on `bodyStream()`. Later feeds push each body piece into that stream and answer `NeedMore` until the framing completes, which `bodyComplete()` then reports (and the stream closes). A framing error or cap failure cancels the stream and `bodyFailed()` reads true; an embedding transport can also end a body early with `cancelBody(reason)`. Feeds answer `NeedMore` after completion until `beginRequest()` starts the next request. Repeated header lines keep every value in both modes, so `headers.getAll("set-cookie")` reads each one.

`serializeResponse(response, keepAlive)` frames a response the other way. Materialized bodies go out with `Content-Length` by default, or chunked when the `chunked` argument is true, except on HTTP/1.0 where chunked framing falls back to `Content-Length` because 1.0 has no chunked encoding. Headers the handler set for framing (`Content-Length`, `Transfer-Encoding`, `Connection`) are dropped and recomputed, because writing them as given would corrupt the frame. A header whose name is not a token, or whose value holds control bytes, is skipped. Responses to HEAD requests and `204`, `304`, and informational statuses carry no body bytes. `ChunkedEncoder` and `chunkFrame` frame a body produced in pieces, for writers that stream to a sink over time.

A response built with `Response.stream(source)` is written chunk by chunk, not through `serializeResponse()`: the listener drains the stream and frames each piece before reading the next. A handler `Content-Length` header, when present and valid, frames raw bytes under that length (a stream that ends short or runs long closes the connection instead of corrupting the next response). Without a known length, HTTP/1.1 responses go out chunked, and HTTP/1.0 responses go out raw until the end with `Connection: close`, because 1.0 has neither length knowledge nor chunked framing to reuse the connection on. The same framing is available off-socket as `serializeResponseStream(response, ...)`, which assembles the wire bytes in memory, and on any socket as `writeResponse(sock, response, ...)`, which reports whether the connection may be reused. A producer the handler awaits before returning parks at the stream bound, since nothing drains it until the handler returns, so return the stream and fill it from a task, or preload it with `ByteStream.fromString()` or `fromBytes()`.

The request body reaches a handler whole by default: the parser accumulates body bytes incrementally under a size cap and hands over the finished `Request` with the body text and the exact raw bytes. With `streamRequestBodies` set, the handler starts at the head and reads the arriving body from `bodyStream()` (or through `text()`, `bytes()`, `json()`, and `formData()`, which drain it) while the connection task keeps feeding the socket, under the same cap and the body idle timeout. A handler that answers before its body finished still gets its response written promptly; the connection then closes rather than reusing a socket with unread body bytes. A body error (framing, cap, timeout, or peer close) cancels the stream, so reads reject, and the error status is answered when the handler settles.

## The listener

`Server.listen(host, port, options)` is declared `throws`: it binds a socket and raises on bind failure, like `TcpListener.bind` in `@std/net`. `serve(handler)` runs the accept loop as a scheduler task. Each accepted connection gets one handler task whose bulk reads and writes are bound to reactor completions, so an idle connection holds no thread. `shutdown()` closes the listener; the `serve()` promise settles after in-flight requests finish or pass the grace period in the options, when their request signals abort and their sockets close.

```rnx
import { Server } from "@std/webserver";
import { Headers, Request, Response } from "@std/web";

async fn app(req: Request): Promise<Response> {
    if req.url.pathname() == "/ping" {
        return new Response(200, "OK", Headers.fromPairs([["Content-Type", "text/plain"]]), "pong");
    }
    return new Response(404, "Not Found", new Headers(), "");
}

let server = Server.listen("127.0.0.1", 0);
let served = server.serve((req: Request): Promise<Response> => app(req));
println!(server.port() > 0);
server.shutdown();
await served;
```

Per connection, the listener answers parser errors with the error status and closes, writes a `100 Continue` interim response when a request asks for one, invokes the handler, and writes the framed response. It then loops on the same socket for keep-alive requests until the client closes, a timeout fires, or shutdown aborts it. A project that calls `Server.listen` needs the `net` capability, the same grant a `fetch` call needs. Importing this package opens no socket.

Timeouts and bounds live in `ServerOptions`, one value shared by listener and parser. The defaults are a 10 second total budget for a request head, 30 seconds idle between body chunks, 5 seconds waiting for the next request on a kept-alive connection, a 16 KiB head cap, a 1 MiB body cap, and 1024 connections held at once. Request bodies are materialized unless `streamRequestBodies` is set, in which case the stream queue holds `streamChunkCapacity` chunks (16 by default) ahead of the reader. A timeout of `0` or less disables that deadline. These defaults are server policy in this package, not core policy: set the fields on a fresh `ServerOptions` and pass it to `Server.listen` or `HttpRequestParser` to change them. A read that times out ends the connection without an answer; in streaming mode it also cancels the body stream so a handler reading it wakes with the timeout reason.

## What is not in this package

Routing is not in this package. Neither are middleware, a context object, or response helpers. Those are framework opinions, and they belong in third-party packages built on `fn(Request): Promise<Response>`, where they can be replaced without touching the plumbing.

The listener speaks HTTP/1.1 only. There is no HTTP/2 and no in-process TLS; a reverse proxy or the hosting platform terminates both, and forwarded headers are treated as plain headers, never trusted implicitly. An `Upgrade` request parses like any other request and the parser reports `isUpgrade` and `upgradeProtocol`, but this package does not switch protocols after the handler answers, so WebSocket serving over a native socket is not available yet.

## Inside the package

The surface is `Server` with `Server.listen`, `serve`, `shutdown`, `port`, `isShutdown`, and `connectionCount`, configured by `ServerOptions`; the wire layer `HttpRequestParser`, `ParseResult`, and `ParseState`; `serializeResponse`, `serializeResponseStream`, `writeResponse`, `ChunkedEncoder`, and `chunkFrame`; and `invokeHandler`, which applies the throw-or-reject-to-`500` rule to one handler call.

---
title: "@std/web"
description: URL, query string, header, status, and HTTP request primitives.
section: Overview
order: 0
---

# @std/web

`@std/web` covers the text side of HTTP. Parse a URL, resolve a relative
reference, edit a query string, store case-insensitive headers, map status
codes, or send a request with `fetch()`. The URL, header, status, and query
helpers are pure string and table work, so they give the same answer on every
backend and never open a socket. The request helpers do use a socket through
`@std/net`.

```rnx
import { URL } from "@std/web";

let u = new URL("../guide?page=2", "https://example.com/docs/manual/index.html");
println!(u.href());
println!(u.hostname(), u.pathname());
```

`URL` keeps the parts apart and serializes them again. `URLSearchParams`
owns query parameters as ordered name/value pairs. `Headers` folds names to
lowercase so `Content-Type` and `content-type` are one header, and a name
may hold several values (`append()`, `getAll()`, entries, and iteration
all keep them separate). `HttpStatus`
names the common status codes, and `statusCode()`, `statusReason()`, and
`statusFromCode()` move between a variant and its wire form.

`Response` holds a status, headers, and a body that is already read or a
stream. Build one yourself to test code that consumes responses, or receive
one from `fetch()`. `RequestOptions` carries the method, extra headers, body
or body bytes, an abort signal, and a redirect policy for a request.
`fetch()` reads a response whole; `fetchStream()` settles at the
headers and hands back a streaming body that applies backpressure
while nobody reads it.
`Request` is the incoming counterpart: method, URL, headers, an abort signal,
and a body that is already read or a stream, with promise-shaped `text()`,
`bytes()`, `json()`, and `formData()` readers. `AbortController` fires the
signal that `Request` carries, and passing that signal through options or
into a stream wires cancellation into the work. `FormData` holds posted form
fields in order and parses urlencoded and multipart bodies given as text;
file parts are skipped for now. `URLPattern` matches a path against
literals, `:name` segments, and a trailing `*` segment, and captures the
named parts; it can also require a method and a query spec, and match a
whole `Request`. `parseCookieHeader()` and `serializeCookie()` cover the
cookie header text. `parseAcceptHeader()` and `negotiateContentType()`
cover `Accept` negotiation: the available type a header prefers, with
`q=0` ranges ruling types out.

Bodies move as bounded byte queues: `ByteStream` reads chunks,
`ByteSink` writes them under backpressure, `tee()` splits a stream for
two readers, and `pipe()` copies one stream into a sink. The same types
serve a server handler draining a request body and a client draining a
response.

The package also carries a native DOM core in pure rnx: `Event`,
`CustomEvent`, and `EventTarget` with capture, bubble, once, passive,
and signal listener options, plus `Node`, `Element`, `Text`,
`DocumentFragment`, and `Document` trees with attributes, classes,
`textContent`, simple selector queries, and HTML serialization. No
JavaScript engine is involved.

The package declares the `net` capability because `fetch()` connects through
`@std/net`. The URL, header, status, and query helpers themselves do no I/O.
`WebSocket` is not part of the package yet.

## What is inside

The main types are `URL`, `URLSearchParams`, `Headers`, `Response`,
`RequestOptions`, `Request`, `FormData`, `AbortSignal`, `AbortController`,
`URLPattern`, `ByteStream`, `ByteSink`, `Event`, `CustomEvent`,
`EventTarget`, `Node`, `Element`, `Text`, `DocumentFragment`, `Document`,
and `DOMException`. `HttpStatus` is the status enum. `UrlParts` is the holder
the parser fills in; use `URL` instead of building one directly.

The free functions cover status codes (`statusCode()`, `statusReason()`,
`statusFromCode()`, `isSuccess()`, `isClientError()`, `isServerError()`),
percent encoding (`encodeComponent()`, `decodeComponent()`), ASCII folding
(`lowerAscii()`), URL resolution (`parseAbsolute()`, `parseAuthority()`,
`removeDotSegments()`, `mergePaths()`, `defaultPort()`), and the byte helpers
`fetch()` uses to read a socket.

## Guides

- [URLs](guides/urls) covers parsing, resolving, and editing a `URL`.
- [Query strings](guides/query-strings) covers `URLSearchParams` and percent
  encoding.
- [Headers and status codes](guides/headers) covers `Headers`, `HttpStatus`,
  and the status helpers.
- [Requests and responses](guides/requests) covers `RequestOptions`,
  `Response`, and `fetch()`.
- [Byte streams](guides/streams) covers `ByteStream`, `ByteSink`, `tee()`,
  and `pipe()`.
- [DOM core](guides/dom) covers events and the node tree.

---
title: "@std/web"
description: URL, query string, header, status, and HTTP request primitives.
section: Overview
order: 0
---

# @std/web

`@std/web` covers HTTP text and one-message exchanges: parsing URLs, editing
query strings and headers, mapping status codes, and sending a request with
`fetch()`. Everything except `fetch()` is pure in-memory work with the same
answer on every backend.

## URL, query strings, and headers

`URL` keeps the parts of a URL apart and serializes them again, resolving a
second argument as a relative reference against the first.

```rnx
import { URL } from "@std/web";

let u = new URL("../guide?page=2", "https://example.com/docs/manual/index.html");
println!(u.href());
println!(u.hostname(), u.pathname());
```

```text
https://example.com/docs/guide?page=2
example.com /docs/guide
```

`URLSearchParams` holds query parameters as ordered pairs where a name may
repeat, and `encodeComponent()`/`decodeComponent()` handle percent escapes.
`Headers` folds names to lowercase, and `append()`/`getAll()` keep several
values under one name separate. `HttpStatus` names the common codes, with
`statusCode()`, `statusReason()`, and `statusFromCode()` moving between a
variant and its wire form.

## Requests and responses

`Response` holds a status, headers, and a body already read or streaming;
build one by hand to test response-consuming code, or receive one from
`fetch()`. `RequestOptions` carries method, headers, body or body bytes, an
abort signal, and a redirect policy into `fetch()`, which reads the response
whole, while `fetchStream()` settles at the headers and streams the body
under backpressure. `fetch()` connects through `@std/net`, so a project that
calls it needs the `net` capability; `WebSocket` is not part of the package
yet.

`Request` is the incoming counterpart, with promise-shaped `text()`,
`bytes()`, `json()`, and `formData()` readers, and `FormData` parses posted
fields (file parts are skipped). An `AbortController` signal passed through
options or a stream wires cancellation into the work. `URLPattern` matches
paths and captures named parts, optionally requiring a method and a query
spec. `parseCookieHeader()`/`serializeCookie()` handle cookie text, and
`parseAcceptHeader()`/`negotiateContentType()` pick the available type an
`Accept` header prefers.

## Byte streams

`ByteStream` reads chunks from a bounded queue and `ByteSink` writes them
under backpressure, `tee()` splits a stream for two readers, and `pipe()`
copies one stream into a sink and closes it. The same types serve a server
handler draining a request body and a client draining a response.

## DOM core

`Event`, `CustomEvent`, and `EventTarget` dispatch through capture, target,
and bubble phases with `capture`, `once`, `passive`, and `signal` listener
options. `Node`, `Element`, `Text`, `DocumentFragment`, and `Document` form
a tree with attributes, classes, `textContent`, simple selector queries, and
HTML serialization, with no JavaScript engine involved.

## Guides

- [URLs](guides/urls): parsing, resolving, and editing a `URL`.
- [Query strings](guides/query-strings): `URLSearchParams` and percent encoding.
- [Headers and status codes](guides/headers): `Headers`, `HttpStatus`, and the status helpers.
- [Requests and responses](guides/requests): `RequestOptions`, `Response`, and `fetch()`.
- [Byte streams](guides/streams): `ByteStream`, `ByteSink`, `tee()`, and `pipe()`.
- [DOM core](guides/dom): events and the node tree.

---
title: "Requests and responses"
description: Build a Response by hand, describe a request with RequestOptions, and send it with fetch.
section: "HTTP"
order: 50
---

# Requests and responses

`Response` holds one reply: status, reason phrase, headers, and a body.
`RequestOptions` plus `fetch()` send a request and return one, and `Request`
is the incoming form a server handler receives.

## Response

Nothing is validated, so any status number and an empty body are allowed.
That makes a hand-built `Response` the shortest way to test code that
consumes one.

```rnx
import { Response, Headers, isSuccess } from "@std/web";

let r = new Response(
    404,
    "Not Found",
    Headers.fromPairs([["Content-Type", "text/plain"]]),
    "no such page"
);

println!(r.status, r.statusText, isSuccess(r.status));
println!(r.headers.get("content-type") ?? "");
println!(r.text());
```

```text
404 Not Found false
text/plain
no such page
```

`text()` returns the stored body. `bytes()` returns the original socket
bytes for a `fetch()` result and UTF-8 of `body` otherwise. `json()` aborts
the program on a parse failure, so check the status and body first, or use
`jsonAsync()`, which rejects instead.

The promise readers `textAsync()`, `bytesAsync()`, and `jsonAsync()` are the
ones to use on a streaming body from `Response.stream(source)`: the first
promise read drains the stream once and caches the bytes, so the synchronous
readers work afterwards, while a second promise read rejects with
"Response body already used". The synchronous readers abort on a streaming
body, since reading one cannot wait. `bodyStream()` hands out the stream
itself, and `clone()` tees a streaming body so two readers each get every
chunk.

Factories cover the common shapes: `Response.textBody(text, status,
headers)`, `Response.bytesBody(bytes)`, `Response.jsonBody(value, status)`,
`Response.redirect(to, status)`, and `Response.stream(source, headers,
status)`. Every response also carries `ok` (status 200 to 299),
`redirected`, and `url`; `url` is the final URL for a fetch result and ""
for a hand-built value.

## Request

`Request` readers are promise-shaped, so you `await` them like a `fetch()`
result. A body that is not JSON rejects the `json()` promise instead of
aborting the program.

```rnx
import { Request, Headers, FormData } from "@std/web";

let h = Headers.fromPairs([["Content-Type", "application/x-www-form-urlencoded"]]);
let req = new Request("POST", "https://a.com/submit", h, "name=ada&tag=x");
println!(req.method, req.url.hostname());
println!(await req.text());
let form: FormData = await req.formData();
println!(form.get("name") ?? "");
```

A request can carry its body as a `ByteStream` through the `streamBody`
constructor argument. The first promise reader drains it into the
materialized fields and later readers serve from there. `bodyStream()`
returns that stream, or a fresh closed stream over the materialized bytes
on every call.

`Request.textBody(url, body)` and `Request.jsonBody(url, value)` build a
POST request with the matching content type. `FormData` also parses a body
on its own with `parseUrlEncodedBody()` or `parseMultipartBody(body,
boundary)`, keeping field order and repeated names and skipping malformed
parts. Text fields only for now: a multipart part with a `filename` is a
file part and reads as an absent field.

## Aborting

An `AbortController` owns the signal a request carries. `abort()` sets its
state and reason and runs `onAbort()` callbacks in order; poll with
`aborted()` or stop at a checkpoint with `throwIfAborted()`. Passing the
signal in `RequestOptions.signal` makes `fetch()` check it before connecting
and between socket reads, close the socket so a parked read wakes, and
reject with the reason. A byte stream built with a signal cancels itself the
moment it fires, so parked reads and writes reject at once.

## Cookies

`parseCookieHeader()` reads a `Cookie` header into a name to value table.
`serializeCookie()` writes one `Set-Cookie` value. The `expires` text is
written as given, so pass a ready HTTP date string, and `maxAge` is a count
of seconds (`0` expires the cookie now, a negative value omits it).

```rnx
import { parseCookieHeader, serializeCookie } from "@std/web";

let cookies = parseCookieHeader("session=abc; theme=dark");
println!(cookies.get("theme") ?? "");
println!(serializeCookie("theme", "dark", "/", "", true, true, "Lax"));
```

## URLPattern

`URLPattern` compiles a path pattern for matching only; route tables and
method dispatch live in the packages that build on it. A `:name` segment
captures one segment, a trailing `*name` segment captures the rest of the
path, and `match()` returns the captures or null while `test()` answers yes
or no.

```rnx
import { URLPattern } from "@std/web";

let route = new URLPattern("/users/:id/posts/:post");
let found = route.match("/users/42/posts/7");
if found != null {
    println!(found.get("id") ?? "", found.get("post") ?? "");
}
```

A pattern can also carry a query spec after `?` and an optional method. In
the spec, `name=value` requires that decoded value (any of the parameter's
values may match), `name=:capture` captures the first decoded value, and a
bare `name` or `name=*` requires the parameter to be present.
`matchRequest(req)` checks the method exactly as compiled, then matches path
and query against the request URL. Patterns without a query spec ignore any
query on the matched text, and path captures keep their percent encoding.

```rnx
import { Request, URLPattern } from "@std/web";

let route = new URLPattern("/users/:id?tab=:tab", "GET");
let found = route.matchRequest(new Request("GET", "https://a.com/users/42?tab=posts"));
if found != null {
    println!(found.get("id") ?? "", found.get("tab") ?? "");
}
println!(route.testRequest(new Request("POST", "https://a.com/users/42?tab=posts")));
```

```text
42 posts
false
```

## Content negotiation

`parseAcceptHeader()` reads an `Accept` header into `MediaRange` values in
preference order. Sorting is by quality descending, then specificity (exact
type, then a type wildcard, then the any-any wildcard), then parameter
count, then header order. A malformed piece or a bad `q` value is skipped.

`negotiateContentType(accept, available)` picks one entry from the types a
handler can send. It comes back exactly as written in `available`. Each
available type is governed by its most specific matching range, and a
governing `q=0` rules it out. An absent or empty `Accept` header means any
type is fine, so the first available entry wins.
`mediaTypeAccepted(accept, type)` answers the yes or no form for a single
type.

```rnx
import { negotiateContentType, parseAcceptHeader } from "@std/web";

let ranges = parseAcceptHeader("text/html;q=0.5, application/json");
println!(ranges[0].mediaType, ranges[1].mediaType);
let picked = negotiateContentType("text/html;q=0, application/json;q=0.9", ["text/html", "application/json"]);
println!(picked ?? "none");
```

```text
application/json text/html
application/json
```

## fetch

`fetch(url, options?)` sends an absolute `http://` or `https://` URL and
resolves with the response. Omit the options for a GET with no extra headers
and no body. The examples here talk to a server on `127.0.0.1:8080`.

<!-- rnx-example: host-example: needs a local server on 127.0.0.1:8080 -->
```rnx
import { fetch, RequestOptions, Response, isSuccess } from "@std/web";

let opts = new RequestOptions("POST");
opts.headers.set("Content-Type", "application/json");
opts.body = "\{\"name\":\"ada\"}";

let r: Response = await fetch("http://127.0.0.1:8080/api/people", opts);
if isSuccess(r.status) {
    println!(r.text());
} else {
    println!("request failed:", r.status, r.statusText);
}
```

`fetch()` writes `Host`, `Connection: close`, `User-Agent: Rasmalai/1.0`,
and `Accept: */*`, then your headers. It adds `Content-Length` when the body
is not empty. The method string is sent as written, so use uppercase.

For binary bodies, set `bodyBytes` to a `ByteBuffer` instead of the text
`body` field. Those exact bytes go out untouched, and an explicitly empty
buffer sends `Content-Length: 0`.

<!-- rnx-example: host-example: needs a local server on 127.0.0.1:8080 -->
```rnx
import { fetch, RequestOptions, Response } from "@std/web";
import { ByteBuffer } from "@std/bytes";

let opts = new RequestOptions("POST");
opts.bodyBytes = ByteBuffer.fromArray([0, 1, 2, 255]);
let r: Response = await fetch("http://127.0.0.1:8080/upload", opts);
println!(r.status);
```

A 4xx or 5xx status resolves normally. Rejections before connecting (an
unsupported scheme, a URL with no host, a bad port) and transport and
framing failures are listed in `fetch()`'s documentation. There is no
timeout, so a server that accepts and never answers leaves the call
waiting.

The client speaks HTTP/1.1 over TCP and TLS, with keep-alive disabled, no
cookies, no decompression, and no HTTP/2. Every call opens a fresh
connection.

Redirects follow the `redirect` option, which defaults to `"manual"`: a 3xx
response comes back for you to handle. `"follow"` chases 301, 302, 303, 307,
and 308 responses with a `Location` header, up to 20 hops, rewriting POST to
GET after a 303 and after a 301 or 302 to a non-GET method. The final
response then has `redirected` true and `url` set to the last URL. `"error"`
rejects when a redirect response arrives, and any other value rejects
before connecting.

## fetchStream

`fetchStream()` settles as soon as the response headers arrive. The response
then carries a streaming body: read it with `bodyStream()`, or let
`textAsync()`, `bytesAsync()`, or `jsonAsync()` drain it once and cache the
result. Nothing past the headers is read until you read, and the background
reader parks at the stream bound while nobody drains, so a slow consumer
applies backpressure to the socket. Firing the abort signal or cancelling
the body stream stops the reader and closes the connection. A body that
ends early fails the stream reads with "fetch: truncated body" or "fetch:
bad chunked body" instead of failing the call. Redirect modes work as in
`fetch()`, except that a followed or blocked redirect drains its body first
so the hop connection closes cleanly.

<!-- rnx-example: host-example: needs a local server on 127.0.0.1:8080 -->
```rnx
import { fetchStream, Response } from "@std/web";

let r: Response = await fetchStream("http://127.0.0.1:8080/data");
println!(r.status, r.headers.get("content-type") ?? "");
println!(await r.textAsync());
```

## Lower-level helpers

`fetchInner()`, `fetchOverTcp()`, and `fetchOverTls()` are for code that
already has a prepared request string. `strBytes()`, `sliceBytes()`,
`bytesToString()`, `readMore()`, `readHeaders()`, and `readBodyInto()` are
the byte helpers `fetch()` uses internally. Most programs should call
`fetch()` and skip them.

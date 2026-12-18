---
title: "Requests and responses"
description: Build a Response by hand, describe a request with RequestOptions, and send it with fetch.
section: "HTTP"
order: 50
---

# Requests and responses

A response is more than a body. Code that reads one needs the status, the
reason phrase, the headers, and a body that is already complete. `Response`
holds all four. `RequestOptions` holds the parts of a request that vary:
method, extra headers, body or body bytes, an abort signal, and a redirect
policy. `fetch()` ties them to a socket.

## Build a response without a server

Constructing a `Response` is the shortest way to test code that consumes one.
Nothing is validated, so any status number and an empty body are allowed.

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

`text()` returns the stored body. `bytes()` returns the original socket bytes
when the response came from `fetch()`, and otherwise encodes `body` as UTF-8.
`json()` parses the body with `@std/json`; check the status and body first if
the payload might not be JSON, because a parse failure aborts rather than
returning an error value.

The promise shaped `textAsync()`, `bytesAsync()`, and `jsonAsync()` readers
work on every response. On a materialized body they resolve at once and can
be called again; `jsonAsync()` rejects on a parse failure instead of
aborting. They are the readers to use for a streaming body, built with
`Response.stream(source)`: a stream is drained once, the drained bytes are
cached into `body` and `raw` so the synchronous readers work afterwards,
and a second promise read rejects with "Response body already used". The
synchronous readers stop fatally on a streaming body, since reading one
cannot wait and the call is misuse. The synchronous names stay for
materialized bodies, which existing code and `@std/webserver` rely on; use
the `*Async` names where a promise is needed. `bodyStream()` hands out the stream itself and marks the body
used. `clone()` tees a streaming body so two readers each get every chunk.

Hand built responses have constructors for the common shapes:
`Response.textBody(text, status, headers)`, `Response.bytesBody(bytes)`,
`Response.jsonBody(value, status)`, `Response.redirect(to, status)`, and
`Response.stream(source, headers, status)`. Every response also carries
`ok` (status 200 to 299), `redirected`, and `url` fields; `url` is the
final URL for a fetch result and "" for a hand built value.

## Incoming requests and form fields

`Request` holds an incoming request: method, URL, headers, an abort signal,
and a body that is already read. Its readers are promise shaped, so you
`await` them like a `fetch()` result. A body that is not JSON rejects the
`json()` promise instead of aborting the program.

```rnx
import { Request, Headers, FormData } from "@std/web";

let h = Headers.fromPairs([["Content-Type", "application/x-www-form-urlencoded"]]);
let req = new Request("POST", "https://a.com/submit", h, "name=ada&tag=x");
println!(req.method, req.url.hostname());
println!(await req.text());
let form: FormData = await req.formData();
println!(form.get("name") ?? "");
```

A request can also carry its body as a `ByteStream` through the
`streamBody` constructor argument; the first promise reader drains it
into the materialized fields, and later readers serve from there.
`bodyStream()` returns that stream, or a fresh closed stream over the
materialized bytes on every call.

`Request.textBody(url, body)` and `Request.jsonBody(url, value)` build a POST
request with the matching content type set. `FormData` also parses a posted
body on its own: `parseUrlEncodedBody()` for urlencoded text and
`parseMultipartBody(body, boundary)` for multipart text. Both keep field
order and repeated names, and malformed parts are skipped. Text fields only
for now: a multipart part with a `filename` is a file part and is skipped, so
read it as an absent field.

An `AbortController` owns the signal a request carries. Calling `abort()`
sets the signal state and its reason, and callbacks registered with
`onAbort()` run in order. The signal is plain state you can poll with
`aborted()` or check with `throwIfAborted()`. Passing it in
`RequestOptions.signal` wires it into `fetch()` and into byte streams:
fetch checks it before connecting and between socket reads, closes the
socket from the abort callback so a parked read wakes, and rejects with
the abort reason. A stream built with a signal cancels itself the
moment the signal fires, so a read or write parked on it wakes and
rejects with the abort reason right away.

## Cookies and path patterns

`parseCookieHeader()` reads a `Cookie` header into a name to value table.
`serializeCookie()` writes one `Set-Cookie` value with optional `Path`,
`Domain`, `Expires`, `Max-Age`, `HttpOnly`, `Secure`, and `SameSite`
attributes. The `expires` text is written as given, so pass a ready HTTP
date string, and `maxAge` is a count of seconds (`0` expires the cookie
now, a negative value omits the attribute).

```rnx
import { parseCookieHeader, serializeCookie } from "@std/web";

let cookies = parseCookieHeader("session=abc; theme=dark");
println!(cookies.get("theme") ?? "");
println!(serializeCookie("theme", "dark", "/", "", true, true, "Lax"));
```

`URLPattern` compiles a path pattern and matches paths against it. A
`:name` segment captures one segment, and a trailing `*name` segment
captures the rest of the path. `match()` gives the captured names, or null
when the path does not match, and `test()` answers the yes or no question.
Matching only: route tables and method dispatch live in the higher packages
that build on this.

A pattern can also carry a query spec after `?` and an optional method.
In the spec, `name=value` requires that decoded value (any of the
parameter's values may match), `name=:capture` captures the first
decoded value, and a bare `name` or `name=*` requires the parameter to
be present. `matchRequest(req)` checks the method exactly as compiled
and then matches path and query against the request URL. Patterns
without a query spec ignore any query on the matched text, as before,
and path captures keep their percent encoding either way.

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

```rnx
import { URLPattern } from "@std/web";

let route = new URLPattern("/users/:id/posts/:post");
let found = route.match("/users/42/posts/7");
if found != null {
    println!(found.get("id") ?? "", found.get("post") ?? "");
}
```

## Content negotiation

`parseAcceptHeader()` reads an `Accept` header into `MediaRange` values
in preference order: the `type/subtype` pair lowercased, the `q`
quality, the other parameters, and the entry order. Sorting is by
quality descending, then specificity (exact type, then a type wildcard,
then the any-any wildcard), then parameter count, then header order. A
malformed piece or a bad `q` value is skipped instead of failing the
whole header.

`negotiateContentType(accept, available)` picks one entry from the
types a handler can send. Each available type is governed by its most
specific matching range, and a governing `q=0` rules the type out even
when a broader wildcard would allow it. The winner is the acceptable
type with the highest governing quality, then the most specific
governing range, then the earliest governing range, then the earliest
entry in `available`; it comes back exactly as written there. An absent
or empty `Accept` header means any type is fine, so the first available
entry wins. `mediaTypeAccepted(accept, type)` answers the yes or no
form for a single type.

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

## Send a request

`fetch()` accepts an absolute `http://` or `https://` URL and an optional
`RequestOptions`. Passing null or omitting the options sends a GET with no
extra headers and no body.

```rnx
import { fetch, RequestOptions, Response, isSuccess } from "@std/web";

let opts = new RequestOptions("POST");
opts.headers.set("Content-Type", "application/json");
opts.body = "\{\"name\":\"ada\"}";

let r: Response = await fetch("https://example.com/api/people", opts);
if isSuccess(r.status) {
    println!(r.text());
} else {
    println!("request failed:", r.status, r.statusText);
}
```

`fetch()` writes `Host`, `Connection: close`, `User-Agent: Rasmalai/1.0`,
and `Accept: */*`, then the headers from the options. It adds
`Content-Length` when the body is not empty and sends the body after a blank
line. The method string is sent as written, so use uppercase.

For binary bodies, set `bodyBytes` to a `ByteBuffer` instead of the text
`body` field. Fetch sends those exact bytes and writes their length, so
payloads that are not valid text survive intact. An explicitly empty
buffer sends `Content-Length: 0`.

```rnx
import { fetch, RequestOptions, Response } from "@std/web";
import { ByteBuffer } from "@std/bytes";

let opts = new RequestOptions("POST");
opts.bodyBytes = ByteBuffer.fromArray([0, 1, 2, 255]);
let r: Response = await fetch("http://127.0.0.1:8080/upload", opts);
println!(r.status);
```

A 4xx or 5xx status resolves normally. A request that cannot be formed
rejects before it connects: an unsupported scheme, a URL with no host, or a
bad port. Transport and framing failures reject too: DNS or connect failure,
a short write, a closed connection before the headers, a malformed status
line or content length, an unsupported transfer encoding, and a truncated
body. There is no timeout, so a server that accepts and never answers leaves
the call waiting.

The client supports HTTP/1.1 over TCP and TLS. It disables keep-alive on every
request, sends no cookies, does not decompress bodies, and has no HTTP/2
support. Every call opens a fresh connection.

Redirects follow the `redirect` option, which defaults to `"manual"` and
so preserves the behaviour fetch() always had: a 3xx response comes back
for you to handle. Set `"follow"` to chase 301, 302, 303, 307, and 308
responses that carry a `Location` header, up to 20 hops; a 303, and a 301
or 302 to a non-GET method, rewrite the request to GET without a body.
The final response then has `redirected` true and `url` set to the last
URL. Set `"error"` to reject when a redirect response arrives. Any other
value rejects before connecting.

`fetchStream()` is the lazy form of the same call. Its promise settles
as soon as the response headers arrive, and the response carries a
streaming body instead of a read-to-the-end one: read it chunk by chunk
with `bodyStream()`, or let `textAsync()`, `bytesAsync()`, or
`jsonAsync()` drain it once and cache the result, as with
`Response.stream()`. Nothing past the headers is read until the caller
reads, and the background reader parks at the stream bound while nobody
drains, so a slow consumer applies backpressure to the socket. Firing
the request abort signal, or cancelling the body stream, stops the
reader and closes the connection. A body that ends early fails the
stream reads with "fetch: truncated body" or "fetch: bad chunked body"
instead of failing the call. Redirect modes work as in `fetch()`, except
that a followed or blocked redirect drains its body first so the hop
connection closes cleanly.

```rnx
import { fetchStream, Response } from "@std/web";

let r: Response = await fetchStream("http://127.0.0.1:8080/data");
println!(r.status, r.headers.get("content-type") ?? "");
println!(await r.textAsync());
```

## Lower-level pieces

`fetchInner()`, `fetchOverTcp()`, and `fetchOverTls()` are exported for code
that already has a prepared request string. The byte helpers `strBytes()`,
`sliceBytes()`, `bytesToString()`, `readMore()`, `readHeaders()`, and
`readBodyInto()` are the same functions `fetch()` uses. Most programs should
call `fetch()` and skip them.

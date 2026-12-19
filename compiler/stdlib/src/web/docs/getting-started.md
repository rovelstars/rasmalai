---
title: "Getting started with @std/web"
description: A first program that parses a URL, stores a header, and reads a status code.
section: Getting started
order: 10
---

# Getting started with @std/web

`@std/web` handles the text side of HTTP. Use it to parse URLs and headers
in memory, or to send a request with `fetch()`.

## URL

`new URL(text)` parses once and each accessor returns one part. The port
stays `8080` here because it is not the `https` default.

```rnx
import { URL } from "@std/web";

let u = new URL("https://example.com:8080/a/b?x=1#frag");
println!(u.href());
println!(u.hostname(), u.port(), u.pathname());
```

```text
https://example.com:8080/a/b?x=1#frag
example.com 8080 /a/b
```

Run a snippet with `rnx run main.rnx`.

## Headers

`Headers` folds names to lowercase, so a lookup in any case finds the same
entry. `get()` returns null for an absent name, hence the fallback.

```rnx
import { Headers } from "@std/web";

let h = new Headers();
h.set("Content-Type", "text/plain");
println!(h.get("content-type") ?? "missing");
```

```text
text/plain
```

## Status codes

`statusCode()` and `statusReason()` convert an `HttpStatus` variant to its
wire number and phrase. `statusFromCode()` goes the other way and returns
null for a code the enum does not name.

```rnx
import { HttpStatus, statusCode, statusReason } from "@std/web";

println!(statusCode(HttpStatus.NotFound), statusReason(HttpStatus.NotFound));
```

```text
404 Not Found
```

Next: the [URLs guide](guides/urls) for relative resolution, and
[Requests and responses](guides/requests) for `fetch()`.

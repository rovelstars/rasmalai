---
title: "URLs"
description: Parse absolute URLs, resolve relative references, and edit the parts of a URL.
section: "URLs"
order: 20
---

# URLs

`URL` parses a URL string once and returns each part through an accessor, so
you do not cut ports, queries, and fragments out by hand. Pass a second
argument to resolve a relative reference against a base.

## Parsing

```rnx
import { URL } from "@std/web";

let u = new URL("https://example.com:8080/a/b?x=1#frag");
println!(u.protocol(), u.host(), u.pathname());
println!(u.search(), u.hash());
println!(u.origin());
```

```text
https: example.com:8080 /a/b
?x=1 #frag
https://example.com:8080
```

Parts keep the URL as written. `port()` returns `"8080"`, or an empty string
when the text had no port. `host()` adds a port only when it differs from the
scheme default, and `origin()` returns the string `"null"` (not a null
value) for a relative URL or one with no host.

## Resolving relatives

A second argument is the base. Resolution follows RFC 3986: the reference
can replace the path, borrow scheme and authority, or change only the query
or fragment.

```rnx
import { URL } from "@std/web";

let base = new URL("https://example.com/docs/manual/index.html");
println!(new URL("../guide", base.href()).href());
println!(new URL("//cdn.example.com/lib.js", base.href()).href());
println!(new URL("?page=2", base.href()).href());
println!(new URL("#top", base.href()).href());
```

```text
https://example.com/docs/guide
https://cdn.example.com/lib.js
https://example.com/docs/manual/index.html?page=2
https://example.com/docs/manual/index.html#top
```

Resolution removes `.` and `..` segments. Parsing an absolute URL does not,
so `new URL("https://a.com/a/../b").pathname()` stays `/a/../b`.

## Editing parts

`setPathname()`, `setSearch()`, and `setHash()` update a parsed URL in place
and accept the value with or without its leading separator.
`setProtocol()`, `setHost()`, `setHostname()`, and `setPort()` edit the
authority the same way, and `setHref()` replaces the whole URL by parsing
new text against the current one as its base.

```rnx
import { URL } from "@std/web";

let u = new URL("https://example.com/old?x=1");
u.setPathname("new");
u.setSearch("?page=2");
u.setHash("#top");
println!(u.href());
```

```text
https://example.com/new?page=2#top
```

A path set on a hosted URL gains a leading slash if it lacks one, and an
empty path becomes `/`. The setters do not remove dot segments.

## Limits

Percent escapes stay exactly as written; call `decodeComponent()` when you
need decoded text. Hosts fold ASCII case only: no IDNA, no IPv6 literal
parsing, no credentials. `WebSocket` URLs parse as ordinary URLs, but the
package has no WebSocket client.

For the parts without a `URL`, `parseAbsolute()` fills a `UrlParts`;
`defaultPort()` gives a scheme default and `removeDotSegments()` normalizes
a path on its own.

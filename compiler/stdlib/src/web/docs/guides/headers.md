---
title: "Headers and status codes"
description: Store case-insensitive headers and convert between status variants and numeric codes.
section: "HTTP"
order: 40
---

# Headers and status codes

Header names are case-insensitive, so `Headers` folds every name to
lowercase on the way in and a lookup in any case finds the one entry.
`HttpStatus` names the common codes, and `statusCode()`/`statusReason()`
convert a variant to its wire form.

## Headers

`set()` replaces every value for a name without moving it, and `delete()`
reports whether anything was removed. `get()` returns null when the name is
absent and `""` when it is present but empty, so a `??` fallback tells the
two cases apart.

```rnx
import { Headers } from "@std/web";

let h = Headers.fromPairs([
    ["Content-Type", "text/plain"],
    ["X-Request-Id", "abc"]
]);

println!(h.len(), h.keys().join(","));
println!(h.get("CONTENT-TYPE") ?? "missing");

h.set("content-type", "text/html");
println!(h.get("Content-Type") ?? "");
println!(h.delete("x-request-id"), h.has("X-Request-Id"));
```

```text
2 content-type,x-request-id
text/plain
text/html
true false
```

A name can hold several values: `append()` adds one at the end, `getAll()`
reads them separately, and `get()` joins them with `", "`. `len()` counts
entries, so two appended values count twice, while `keys()` lists the name
once. `entries()` gives every `[name, value]` pair in insertion order, and
iterating a `Headers` value walks the same pairs. That is how repeated
header lines survive parsing: a response can carry two `Set-Cookie` values
and both stay readable with `getAll("set-cookie")`.

```rnx
import { Headers } from "@std/web";

let h = new Headers();
h.append("X-Tag", "a");
h.append("x-tag", "b");
println!(h.getAll("X-Tag").join(","), h.get("x-tag") ?? "", h.len());
for pair in h {
    println!(pair[0], pair[1]);
}
```

```text
a,b a, b 2
x-tag a
x-tag b
```

Build a table with `Headers.fromPairs()`, which reads the first two elements
of each pair and skips shorter ones, or `Headers.fromMap()` from a `Map`.

## Status codes

`statusFromCode()` goes the other way and returns null for a code the enum
does not name. `isSuccess()`, `isClientError()`, and `isServerError()` take
a number instead of a variant, and work on codes the enum does not name, so
use them when a response carries an uncommon code. Feed `response.status`
to either form depending on whether you want the variant or just its class.

```rnx
import {
    HttpStatus,
    statusCode,
    statusReason,
    statusFromCode,
    isSuccess,
    isClientError,
    isServerError
} from "@std/web";

println!(statusCode(HttpStatus.NotFound), statusReason(HttpStatus.NotFound));
println!(statusFromCode(201) == HttpStatus.Created);
println!(statusFromCode(418) == null);
println!(isSuccess(204), isClientError(404), isServerError(503));
```

```text
404 Not Found
true
true
true true true
```

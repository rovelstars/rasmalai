# @std/web

`@std/web` is the text side of HTTP: URLs, query strings, headers, and
status codes, plus `fetch()` for sending a request. Reach for it when you
build or inspect HTTP text, or when you need a `Response` without a server.

```rnx
import { URL, Headers, HttpStatus, statusCode } from "@std/web";

let u = new URL("https://example.com:8080/a/b?x=1#frag");
println!(u.hostname(), u.port(), u.pathname());

let h = new Headers();
h.set("Content-Type", "text/plain");
println!(h.get("content-type") ?? "missing");
println!(statusCode(HttpStatus.NotFound));
```

Read the [overview](/docs/@std/web/overview) or open the [API reference](/docs/@std/web/api).

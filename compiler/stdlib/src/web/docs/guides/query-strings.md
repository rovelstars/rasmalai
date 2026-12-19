---
title: "Query strings"
description: Read, edit, and encode URL query parameters with URLSearchParams.
section: "URLs"
order: 30
---

# Query strings

`URLSearchParams` holds query pairs in order, lets a name repeat, and stores
names and values decoded. Use it when a query is faulty text to edit rather
than a string to concatenate.

## Reading parameters

`get()` returns the first value for a name or null, and `getAll()` returns
every value, which is how a repeated key stays visible.

```rnx
import { URLSearchParams } from "@std/web";

let p = new URLSearchParams("?tag=a&tag=b&q=x+y");
println!(p.size(), p.getAll("tag").join(","));
println!(p.get("q") ?? "");
```

```text
3 a,b
x y
```

`x+y` reads back as `x y` because values are stored decoded. `has()` tests
membership, `delete()` removes every entry for a name, `size()` counts
entries, and `keys()`, `values()`, and `entries()` return copies in
insertion order.

## Editing parameters

`set()` drops earlier entries for a name and appends one value; `append()`
keeps them. `toString()` re-encodes with form rules and has no leading `?`,
so add that yourself when writing a URL.

```rnx
import { URLSearchParams } from "@std/web";

let p = new URLSearchParams("?tag=a&tag=b&q=x+y");
p.set("page", "2");
p.append("tag", "c");
println!(p.toString());
```

```text
tag=a&tag=b&q=x+y&page=2&tag=c
```

`sort()` orders by name and keeps duplicate names in the order they were
added.

## Building from a map

`URLSearchParams.fromMap()` copies a `Map` in its own order, taking values
as decoded text, so a value containing `%` is not decoded a second time.
`URL.searchParams()` returns a snapshot of a URL's query, not a live view:
change the snapshot, then write it back with `setSearch()`.

```rnx
import { URL, URLSearchParams } from "@std/web";
import { Map } from "@std/collections";

let m = new Map<String, String>();
m.set("q", "rasmalai");
m.set("page", "2");

let p = URLSearchParams.fromMap(m);
let u = new URL("https://example.com/search");
u.setSearch(p.toString());
println!(u.href());
```

```text
https://example.com/search?q=rasmalai&page=2
```

## Encoding text

`encodeComponent()` and `decodeComponent()` are the primitives under the
table. Pass `form: true` for query-string rules (space becomes `+`) and
`false` for URL rules (space becomes `%20`). Decoding never throws: a
malformed escape is copied through as a literal percent sign.

```rnx
import { encodeComponent, decodeComponent } from "@std/web";

println!(encodeComponent("a b&c=d", false));
println!(encodeComponent("a b&c=d", true));
println!(decodeComponent("%E2%9C%93", false).length());
println!(decodeComponent("a+b", true));
println!(decodeComponent("a%2Gb", false));
```

```text
a%20b%26c%3Dd
a+b%26c%3Dd
1
a b
a%2Gb
```

---
title: "Getting started with @std/json"
description: Parse JSON, read object fields with parseObject, and write canonical text.
section: Getting started
order: 10
---

# Getting started with @std/json

`JSON` parses documents into plain values and writes them back as canonical text: no spaces, object keys in byte-sorted order. Reach for it when data arrives as JSON text or has to leave as JSON text.

## Parsing

`parse()` accepts any top-level value. Numbers with no fraction or exponent decode as `Int`; every other number decodes as `Float`.

```rnx
import { JSON } from "@std/json";

println!(JSON.stringify(JSON.parse("12345")));

let obj = JSON.parseObject("\{\"count\": 41}");
println!(obj.get("count"));
println!(obj.len(), obj.keys().join(","));
```

```text
12345
41
1 count
```

An object decodes to an opaque handle. `parseObject()` wraps that handle in a `Map<String, Any>` that owns the document, so fields read with `get`, and keys arrive in byte-sorted order.

## Writing JSON text in source

Braces inside a Rasmalai string need `\{` and `\}` so they are not read as interpolation.

## Failures abort

Malformed input aborts with `json parse error: <reason> at offset <n>`; more than 64 levels of nesting aborts with `json max depth exceeded`. There is no `Result` form, so parse trusted input. [Parsing](guides/parsing) covers arrays, typed decoding into a struct, and those errors. [Objects and maps](guides/objects) covers `asMap`. [Serialization](guides/serialization) covers writing into a byte buffer.

---
title: The @std/config package
description: Parse and write the sandboxed .config document format without touching the filesystem.
section: Overview
order: 0
---

# The @std/config package

`@std/config` reads and writes the `.config` document format used by `Project.config` and `Project.deplock`: `const` bindings plus one `export default` object over strings, integers, booleans, objects, and arrays. It is data, not code, and the parser never touches the filesystem; read text with `@std/fs` and hand it in.

## Parsing

`Config.parse(text)` evaluates a document against the host target and returns the root object. Nothing in the document runs.

```rnx
import { Config } from "@std/config"

let text = "export default \{ app: \{ name: \"demo\", port: 8080 } }"
let doc = Config.parse(text)
println!(doc.object("app")?.text("name"), doc.object("app")?.number("port"))
```

That prints `demo 8080`.

## Values

Objects decode to `ConfigObject`, arrays to `ConfigList`, and scalars stay `String`, `Int`, and `Bool`. Both containers keep document order. The typed accessors return `null` for a missing field or a type mismatch; `get` returns the raw value, and `set`/`remove`/`push` mutate in place.

```rnx
import { Config } from "@std/config"

let doc = Config.parse("export default \{ ports: [8080, 8081], debug: true }")
let ports = doc.list("ports")
println!(ports?.number(0), doc.flag("debug"))
```

## Branching on `target`

Documents may read `target.os`, `target.arch`, and `target.env`. `parse` fills them from the host; `parseWith(text, os, arch, env)` takes them explicitly, which is what reproducible tooling should use.

```rnx
import { Config } from "@std/config"

let text = "const lib = target.os == \"windows\" ? \"zlibstatic\" : \"z\"\nexport default \{ native: lib }"
let doc = Config.parseWith(text, "windows", "x86_64", "msvc")
println!(doc.text("native"))
```

That prints `zlibstatic`.

## TOML

`Config.parseToml(text)` reads a TOML 1.0 document into the same `ConfigObject` values. Key-value pairs, dotted keys, `[table]` headers, and `[[array.of.tables]]` headers build nested objects and lists in document order. Strings (basic, literal, and multiline), integers in decimal, hex, octal, and binary with underscore separators, floats, and booleans decode to `String`, `Int`, `Float`, and `Bool`; read a float with the `decimal` accessors. Datetime values pass through as the exact `String` the document wrote. `Config.tryParseToml(text)` returns the same parse as a `Result`, with errors in the `toml parse error at line <line>, column <column>: <message>` form.

```rnx
import { Config } from "@std/config"

let doc = Config.parseToml("[server]\nhost = \"localhost\"\nport = 8080\n")
println!(doc.object("server")?.text("host"), doc.object("server")?.number("port"))
```

That prints `localhost 8080`. One limit: `Config.stringify` renders a TOML float as a number, but the `.config` parser accepts no floats, so a document holding a TOML float does not parse back through `Config.parse`.

## Writing and errors

`Config.stringify(root)` renders a canonical document (resolved values, four-space indent, keys in order) that parses back to an equal value. Invalid documents make `parse`/`parseWith` throw `config parse error at line <line>, column <column>: <message>` (see `@throws` on `Config`); `tryParse` returns that message as an `Err` value instead.

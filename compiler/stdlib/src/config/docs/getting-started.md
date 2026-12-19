---
title: Getting started with @std/config
description: Parse a .config document, read and change its fields, and write it back.
section: Getting started
order: 1
---

# Getting started with @std/config

`@std/config` parses the sandboxed `.config` subset (`const` bindings plus one `export default` object) into plain values. Reach for it when configuration arrives as text that must not run as code.

`Config.parse(text)` evaluates a document into a `ConfigObject`. The parser takes text only; read files with `@std/fs`.

```rnx
import { Config } from "@std/config"

let text = "const version = \"0.4.0\"\nexport default \{ project: \{ name: \"colony\", version: version } }"
let doc = Config.parse(text)
let project = doc.object("project")
println!(project?.text("name"), project?.text("version"))
```

Run with `rnx run src/main.rnx`; this prints `colony 0.4.0`. An invalid document makes `parse` throw `config parse error at line <line>, column <column>: <message>`; use `tryParse` when the caller should receive that as a `Result` instead (see `@throws` on `Config.parse`).

## Reading fields

The typed accessors (`text`, `number`, `flag`, `object`, `list`) return `null` for a missing field or a type mismatch, so `?.` and `??` supply defaults without aborting.

```rnx
import { Config } from "@std/config"

let doc = Config.parse("export default \{ server: \{ host: \"127.0.0.1\", port: 9000 } }")
let server = doc.object("server")
println!(server?.text("host") ?? "localhost")
println!(server?.number("port") ?? 8080)
```

## Changing a document

Parsed objects and lists are mutable. `Config.stringify` renders the canonical document with resolved values.

```rnx
import { Config, ConfigList } from "@std/config"

let doc = Config.parse("export default \{ name: \"demo\" }")
doc.set("version", "0.2.0")
let list = new ConfigList()
list.push("linux")
doc.set("targets", list)
println!(Config.stringify(doc))
```

The writer uses bare keys where the grammar allows them, quotes the rest, and escapes strings so the result parses back to the same values.

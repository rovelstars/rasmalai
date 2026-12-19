# @std/fs

Whole-file reads and writes, cursor handles, directory listing, path helpers, and memory maps. Bare `fs` names are synchronous; each fallible call also has an `*Async` twin returning a `Promise` on a worker pool.

```rnx
import fs, { Path } from "@std/fs";

let path = Path.join("demo", "hello.txt");
fs.mkdirAll("demo");
fs.writeText(path, "hello", .Overwrite);
println!(fs.readText(path).unwrapOr("missing"));
println!(fs.stat(path).unwrap().size);
fs.removeAll("demo");
```

Paths are relative to the working directory, so run examples like this one from a scratch directory.

Read the [overview](/docs/@std/fs/overview) or open the [API reference](/docs/@std/fs/api).

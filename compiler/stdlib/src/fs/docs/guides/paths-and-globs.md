---
title: Paths and globs
description: Join and split paths without touching the disk, then list or match real files.
section: Paths
order: 40
---

# Paths and globs

`Path` does the small pure string operations, and `fs.readDir` and `fs.glob` answer the questions that need the disk and sort their answers, so builds stay deterministic.

## `Path` strings

`join` adds a `/` between segments (returning the other side when one is empty), `dir` and `base` split around the last separator, `ext` returns the suffix from the last dot including it, and `isAbs` checks for a leading `/`:

```rnx
import { Path } from "@std/fs";

println!(Path.join("assets", "tile.png"));
println!(Path.dir("assets/tile.png"));
println!(Path.base("assets/tile.png"));
println!(Path.ext("assets/tile.png"));
println!(Path.isAbs("/tmp"));
```

This prints `assets/tile.png`, `assets`, `tile.png`, `.png`, and `true`. `join` does not normalize `.` or `..` and does not check existence. `dir`, `base`, and `ext` ignore trailing slashes; `dir` returns `.` with no separator and `/` for a top-level absolute path; `ext` returns `""` when the final name has no dot past its first character. On Windows these helpers still use `/`, so do not use them to build native `C:\` paths.

`Path.exists`, `Path.isFile`, and `Path.isDir` do touch the disk and return `Bool`. For full metadata, `fs.stat(path)` returns a `FileStat` with `size`, `isFile`, `isDir`, `isLink`, `modified`, and `mode` (Unix permission bits, or 0 where there are none). `modified` is whole seconds since the epoch, or 0 when unknown: the sub-second part is discarded, so two writes in one second read equal and `modified` alone is not a safe cache key for fast-changing files. A symlink reports itself: `isLink` is true and `size` is the stored target path length.

`Path.components(p)` splits a path the way `dir` and `base` do, on `/` only (a backslash is an ordinary character), and stays purely lexical: no disk, no sandbox resolution. Empty and `.` segments drop out, `..` stays, and a leading `/` becomes a first component `/`. So `components("/")` is `["/"]`, `components("a/b/")` is `["a", "b"]`, `components("../x")` is `["..", "x"]`, `components("C:/x")` is `["C:", "x"]`, and `components("")` is `[]`.

When a path must go through the disk, `fs.canonicalize(path)` returns the absolute path with symlinks, `.`, and `..` resolved, as a `Result`. `Path.canonicalize(p)` returns the same string, or `""` when the path is missing. Both resolve the test sandbox first, so under `rnx test` a relative path canonicalizes to a path under the sandbox root.

## `readDir`

Returns entry names (not full paths), sorted lexicographically, because directory order is not stable across filesystems:

```rnx
import fs, { Path } from "@std/fs";

fs.mkdirAll("src/util");
fs.writeText("src/main.rnx", "", .Overwrite);
fs.writeText("src/util/strings.rnx", "", .Overwrite);
let names = fs.readDir("src").unwrap();
println!(names.join(","));
```

This prints `main.rnx,util`. Join each name with the directory when you need a path.

## `glob`

Returns matching paths, sorted. `*` and `?` match within one path component and `**` matches any depth; a pattern with no match returns an empty array, not an error:

```rnx
import fs from "@std/fs";

fs.mkdirAll("src/util");
fs.writeText("src/main.rnx", "", .Overwrite);
fs.writeText("src/util/strings.rnx", "", .Overwrite);
let top = fs.glob("src/*.rnx").unwrap();
let nested = fs.glob("src/**/strings.rnx").unwrap();
println!(top.join(","));
println!(nested.join(","));
```

This prints `src/main.rnx`, then `src/util/strings.rnx`. Both `readDir` and `glob` have async twins, `readDirAsync` and `globAsync`, returning `Promise<Result<Array<String>, String>>`.

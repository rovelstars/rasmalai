---
title: Testing
description: Keep benchmark work from being optimized away and assert allocation balance in tests.
section: Overview
order: 0
---

# Testing

@std/testing has two functions outside normal program runs. `blackBox(v)` returns its argument through the backend's black-box barrier, so an optimizing backend cannot delete the work that produced it; `liveCount()` returns the runtime's live object-plus-array count, for snapshot-and-compare leak checks.

```rnx
import { blackBox } from "@std/testing";

println!(blackBox(40 + 2));
```

This prints `42`.

## Tests are not in this module

`test fn` blocks, the `assert(cond, message)` builtin, and the `rnx test`
runner are part of the language and toolchain. You do not import @std/testing
to write a test. Import it when a test needs an allocation snapshot, an
assertion helper, or when a benchmark needs a black-box fence.

The runner owns discovery, grouping, and reporting. A plain function in a
test file can carry `#[BeforeAll]`, `#[BeforeEach]`, `#[AfterEach]`, or
`#[AfterAll]` to run as a hook, and a test function can carry
`#[Ignore("reason")]`, `#[ShouldThrow("text")]`, or `#[Serial]`. A
`tests/setup.rnx` file with a `setup()` function runs once per test file
before its hooks. `rnx test --bench` smoke-runs bench blocks after the tests.

Tests run in parallel by default, each in its own worker process.
`#[Concurrent]` is accepted and redundant. A run of consecutive
`#[Serial]` tests in a file instead forms one group: the group runs
sequentially in a single worker and shares state across its tests, for
a create, update, delete sequence on the same folder, while still
running concurrently with the other tests in the file. Give parallel
tests their own scratch directories with `tempDir()` from
`@std/testing/snapshot`, which returns a fresh, uniquely named
directory on every call. `#[BeforeEach]` and `#[AfterEach]` wrap every
test in its worker, `#[BeforeAll]` and `#[AfterAll]` run once per
worker process, and `setup()` runs once per file.

This module's helpers for tests: `expectEq(actual, expected, label)` with a
line diff, `expectThrow(body, needle, label)`, and the closure `Spy`.
`tempDir()` and the snapshot asserts live in the `@std/testing/snapshot`
submodule, since they read and write files: `assertSnapshot(name, value)` and
`assertFileSnapshot(path, bytes)` compare against goldens and never write on
a plain run; `rnx test -u` is the only writer. `assertInlineSnapshot(value)`
compares against a string literal the runner rewrites in place under `-u`.

`bench` blocks are timed by `rnx bench` and need no `Main` and no test registration.

## Selecting tests

`rnx test` discovers `test fn` blocks in the package's `src/` and `tests/` trees and does not descend into a directory with its own `Project.config`, since that is a separate package. Useful selection flags:

- A positional substring filters by test name; `--exact` matches the full qualified name.
- `--skip <pattern>` excludes tests whose qualified name contains the pattern. Repeatable.
- `--list` prints the selected tests as `file > name` lines without running them. `--list --json` prints schema 1 JSON: an array of `{package, file, name, ignored, serial, concurrent}` objects.
- From a workspace root, name projects positionally (`rnx test @std/fs`), with `-p`/`--package`, or with the repeatable `--project`, which accepts `*` wildcards and `!` negation.

A filter or `--skip` set that matches nothing exits 1; `--list` in the same situation prints an empty list and exits 0.

## Guides

- [Benchmarking](guides/benchmarking) covers `blackBox`, `bench` blocks,
  and the limits of the return type.
- [Leak checks](guides/leak-checks) covers `liveCount` and the shape of an
  allocation-balance test.

Start with [Getting started](getting-started) for a runnable program.

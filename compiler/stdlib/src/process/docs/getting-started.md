---
title: Getting started with Process
description: Run one command, read its exit code, and print the captured output.
section: Getting started
order: 10
---

# Getting started with Process

`Process.run(command, args)` starts a program found through `PATH`, closes its stdin, drains both output pipes, waits, and returns a `ProcessOutput`: `exitCode` plus the captured `stdout` and `stderr` buffers.

## `Process.run`

Arguments go as an array and never through a shell, so pass each argument as its own element. `stdoutText()` decodes the captured bytes as UTF-8:

```rnx
import { Process } from "@std/process";

let out = Process.run("echo", ["hello"]);
println!(out.exitCode);
println!(out.stdoutText());
println!(out.stderrText().length());
```

This prints `0`, then `hello` with a blank line after it, then `0`. The blank line is real: the child's stdout already ends in a newline, and `println!` adds another. The last `0` is stderr's length, because `echo` writes nothing there.

## Exit codes and stderr

The exit code and the two buffers are independent, so a failing command still gives you whatever it wrote. A shell feature such as a pipe needs an explicit shell (`sh -c` on Unix):

```rnx
import { Process } from "@std/process";

let out = Process.run("sh", ["-c", "echo hi; echo bad 1>&2; exit 3"]);
println!(out.exitCode);
println!(out.stdoutText());
println!(out.stderrText());
```

This prints `3`, then `hi` and `bad`, each followed by a blank line from the child's own trailing newline. A missing program aborts the process instead of returning an error, so check names that come from outside the program.

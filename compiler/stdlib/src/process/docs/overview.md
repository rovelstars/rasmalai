---
title: Process
description: Control the host process and run child processes, with captured output or live pipes.
section: Overview
order: 0
---

# Process

`@std/process` reads and changes the running program's own state (arguments, environment, working directory, pid, exit) and starts child processes. Reach for `Process.run` to run a command to completion; reach for `Process.spawn` when the parent drives the child.

## Two ways to start a child

`Process.run` waits, captures stdout and stderr, and returns a `ProcessOutput` with the exit code. `Process.spawn` returns immediately with a `ChildProcess` handle, and the caller owns waiting, reading, and killing:

```rnx
import { Process } from "@std/process";

let out = Process.run("echo", ["hello"]);
println!(out.exitCode);
println!(out.stdoutText());
```

This prints `0`, then `hello` (with the child's own trailing newline, so `println!` adds a blank line). With `spawn`, drain the pipes before `wait()`: a child that fills a pipe blocks until the parent drains it, so `wait` alone can deadlock.

## Children start clean

A child does not inherit the parent environment; only `PATH` (and `SYSTEMROOT` on Windows) is forwarded, and everything else goes in the `SpawnOptions.env` table. The same options set the child working directory and wire each stream separately as `Stdio.Inherit`, `Stdio.Piped`, or `Stdio.Null`. With no options all three streams are piped, which is what `Process.run` wants.

In a locked project, spawning needs a `sys:exec` grant; without it the runtime stops the program with `[S401]: Unapproved Child Process`. A command that cannot be started aborts the process.

## Types

- `Stdio`: per-stream wiring, `Inherit`, `Piped`, or `Null`.
- `ProcessOutput`: exit code plus buffered stdout and stderr from `Process.run`.
- `SpawnOptions`: child working directory, environment table, and the three stream modes.
- `ChildProcess`: a live child with pipe reads and writes, `wait`, `tryWait`, and `kill`.
- `Process`: static host calls plus `run` and `spawn`.

## Guides

- [Host process](guides/host): arguments, environment, directory, process id, and exit.
- [Running commands](guides/running-commands): `Process.run`, `SpawnOptions`, and captured output.
- [Spawning a child](guides/spawning): `spawn`, `wait`, polling, and signals.
- [Child pipes](guides/child-io): `ByteBuffer` reads and writes.

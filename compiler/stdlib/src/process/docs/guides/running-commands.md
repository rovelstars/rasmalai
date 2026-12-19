---
title: Running commands
description: Capture exit code and output with Process.run, and wire streams or environment per call.
section: Running commands
order: 30
---

# Running commands

`Process.run` starts a command, closes its stdin, drains stdout and stderr (stdout on a helper thread, stderr inline, so neither pipe can stall the child), waits, and returns a `ProcessOutput`.

## `ProcessOutput`

`exitCode` is 0 to 255 normally; on Unix a signal gives `128 + signal`, so a child killed by `SIGTERM` reports 143. `stdout` and `stderr` are `ByteBuffer` fields with the exact bytes, and `stdoutText()`/`stderrText()` decode them as UTF-8. Only piped streams are captured; an inherited or null stream contributes an empty buffer:

```rnx
import { Process } from "@std/process";

let out = Process.run("sh", ["-c", "echo hi; echo bad 1>&2; exit 3"]);
println!(out.exitCode);
println!(out.stdoutText());
println!(out.stderrText());
```

This prints `3`, then `hi` and `bad`, each followed by a blank line from the child's own trailing newline.

## `SpawnOptions` and `Stdio`

`SpawnOptions` sets the working directory, the environment table, and each of the three streams, defaulting all streams to `Stdio.Piped`. Pass `Stdio.Null` to throw a stream away or `Stdio.Inherit` to share the parent's descriptor. Arguments after `cwd` need their leading arguments too, so spell out the defaults before the one you change:

```rnx
import { Process, SpawnOptions, Stdio } from "@std/process";

let opts = new SpawnOptions(null, null, Stdio.Piped, Stdio.Null, Stdio.Piped);
let out = Process.run("sh", ["-c", "echo hidden; echo shown 1>&2"], opts);
println!(out.stdoutText().length());
println!(out.stderrText());
```

This prints `0` and `shown` (plus a blank line): stdout went to the null device, so its captured buffer is empty.

## Environment and working directory

A child starts from a cleared environment with `PATH` forwarded. Put everything else in a `Map<String, String>` (a key mapped to null becomes `KEY=`):

```rnx
import { Process, SpawnOptions, Stdio } from "@std/process";
import { Map } from "@std/collections";

let env = new Map<String, String>();
env.set("GREETING", "hi");
let opts = new SpawnOptions(null, env, Stdio.Piped, Stdio.Piped, Stdio.Piped);
let out = Process.run("sh", ["-c", "echo $GREETING"], opts);
println!(out.stdoutText());
```

This prints `hi` (plus a blank line). The first `SpawnOptions` argument is the child working directory; `null` keeps the parent's, and `"/tmp"` runs the child there, so `Process.run("pwd", [], new SpawnOptions("/tmp"))` reports `/tmp` on a system where it exists.

## Buffering limits

Output is buffered whole, so a child that never stops writing grows the host's memory; for long output use `spawn` (see [Spawning a child](spawning)) and read in chunks. The command is resolved through `PATH` and the argument array never goes through a shell. A missing program aborts the process, and in a locked project a command outside the `sys:exec` grant stops with `[S401]: Unapproved Child Process`.

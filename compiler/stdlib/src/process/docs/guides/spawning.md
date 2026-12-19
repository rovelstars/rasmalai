---
title: Spawning a child
description: Keep a child alive with Process.spawn, read its pipes, poll it, and stop it.
section: Spawning
order: 40
---

# Spawning a child

`Process.spawn` returns a `ChildProcess` immediately, for when the parent must write input, read output while the child runs, poll for completion, or stop it early. The handle is a slot in one host-wide table, not the OS process id; use the `pid` field when something outside the program needs the id.

## `spawn` and `wait`

With no options all three streams are piped. `readStdoutText` drains the pipe to end of input, and `wait` blocks until the child exits and reaps it:

```rnx
import { Process } from "@std/process";

let child = Process.spawn("echo", ["streamed"]);
println!(child.readStdoutText());
println!(child.wait());
```

This prints `streamed` (plus a blank line from its trailing newline), then `0`. Drain the pipes before `wait()`: a child that fills a pipe blocks while the parent waits, which deadlocks. (That interleaving is what `Process.run` does for you.)

## Writing to a child's stdin

A child that filters its input needs a write, then an end-of-input marker. `closeStdin` sends EOF, so call it before `wait()` or a program such as `cat` waits forever:

```rnx
import { Process } from "@std/process";

let child = Process.spawn("cat", []);
child.writeStdinText("ping\n");
child.closeStdin();
println!(child.readStdoutText());
println!(child.wait());
```

This prints `ping` (plus a blank line), then `0`. `writeStdinText` returns the byte count and `writeStdin` takes a `ByteBuffer`; a short write is normal on a pipe, so loop until the total matches, and both report -1 when stdin is not piped or already closed.

## `tryWait`

Polls without blocking: it returns the exit code once the child is reaped (and keeps returning it, so `wait()` after a successful poll gives the same code), or `null` while the child still runs:

```rnx
import { Process } from "@std/process";

let child = Process.spawn("sh", ["-c", "echo done"]);
println!(child.readStdoutText());
while child.tryWait() == null {
}
println!(child.wait());
```

This prints `done` (plus a blank line), then `0`. Read the output first, then poll.

## `kill`

Sends signal 15 (`SIGTERM`) by default, or the given signal; 9 (`SIGKILL`) allows no cleanup handlers, and on Windows the number is ignored in favor of a force kill. `kill` returns false when the child is already reaped or the handle is gone, and you still owe the child a `wait()` afterward:

```rnx
import { Process } from "@std/process";

let child = Process.spawn("sh", ["-c", "sleep 5"]);
println!(child.kill());
println!(child.wait());
```

This prints `true`, then `143`, the signal exit code on Unix.

## Detaching by dropping the handle

Letting a `ChildProcess` drop detaches it: the parent stops holding the pipes, the child sees EOF on stdin and may fail on a full pipe, and on Unix nobody reaps it afterwards, leaving a zombie until the host exits. Detach only children you deliberately do not wait on; otherwise always `wait()` what you spawn.

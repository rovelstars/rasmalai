---
title: Getting started with OS
description: Print the host platform, architecture, CPU count, and temporary directory.
section: Getting started
order: 10
---

# Getting started with OS

`OS` reads host facts about the running program: platform, architecture, hostname, home and temporary directories, CPU count, and uptime. Every call is a read-only snapshot. Reach for it to branch on platform, pick a scratch directory, or size a worker pool.

## Platform and architecture

`platform()` returns `"linux"`, `"macos"`, `"windows"`, or another target-OS name. `arch()` returns `"x86_64"`, `"aarch64"`, or another target-arch name. The values below are from one Linux x86_64 machine; yours will differ on other systems.

```rnx
import { OS } from "@std/os";

println!(OS.platform(), OS.arch());
```

```text
linux x86_64
```

## Directories and CPU count

`tmpdir()` honors `TMPDIR`, then `TEMP`, then `TMP`, and creates nothing. `cpuCount()` reports the threads this process may use, so a container quota shrinks it. Both values are machine-dependent.

```rnx
import { OS } from "@std/os";

println!(OS.cpuCount() >= 1);
println!(OS.tmpdir().len() > 0);
```

## Fallbacks are values

No call throws. `hostname()` returns `"unknown"`, `homedir()` returns `""`, `cpuCount()` returns 1, and `uptime()` returns 0.0 when the host cannot answer, so test the value when it matters:

```rnx
import { OS } from "@std/os";

let home = OS.homedir();
if (home == "") {
    println!("no home directory in this environment");
} else {
    println!("home:", home);
}
```

[Platform and identity](guides/platform) covers `hostname()` and `eol()`. [Host resources](guides/resources) covers uptime and pool sizing.

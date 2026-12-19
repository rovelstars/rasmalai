---
title: Host process
description: Read arguments, manage environment variables, change directory, and exit with a status.
section: Host process
order: 20
---

# Host process

`Process` exposes the state of the program already running: its arguments, environment, working directory, pid, and exit. None of these calls starts a child.

## Arguments and environment

`Process.args()` returns the full argument list with the program path at index 0. `Process.env(key)` reads one variable and returns `null` when unset (unlike `Env.get` in `@std/env`, which answers with an empty string):

```rnx
import { Process } from "@std/process";

Process.setEnv("DEMO", "on");
println!(Process.env("DEMO"));
println!(Process.pid() > 0);
println!(Process.cwd().length() > 0);
```

This prints `on`, `true`, and `true`. `setEnv` changes this process immediately, but a child started later does not inherit the value, because children start from a cleared environment.

`Process.allEnv()` returns a fresh `Map<String, String>` snapshot; editing the map does not touch the real environment, so use `setEnv` for that. Entries whose names contain `=` are skipped, since they cannot be split unambiguously:

```rnx
import { Process } from "@std/process";

Process.setEnv("COUNTED", "1");
println!(Process.allEnv().get("COUNTED"));
```

This prints `1`. `removeEnv` unsets a name, and removing a name that was never set does nothing.

## Working directory

`Process.cwd()` returns the absolute working directory. `Process.chdir` changes it and returns a boolean instead of failing the run:

```rnx
import { Process } from "@std/process";

let before = Process.cwd();
println!(Process.chdir("/tmp"));
println!(Process.chdir(before));
```

Both calls print `true` on a machine where `/tmp` exists and is readable. A missing or unreadable directory returns false and leaves the process where it was; relative paths resolve against the current directory.

## `pid` and `exit`

`Process.pid()` returns the running program's own id, always positive, never a child's. `Process.exit(code)` terminates immediately with the given status (default 0): deferred blocks do not run and nothing after the call executes:

```rnx
import { Process } from "@std/process";

println!("closing down");
Process.exit(0);
println!("never printed");
```

This prints `closing down` and leaves with status 0.

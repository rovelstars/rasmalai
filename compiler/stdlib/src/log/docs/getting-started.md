---
title: Getting started with @std/log
description: Write leveled log lines to stderr and filter them with RNX_LOG.
section: Getting started
order: 10
---

# Getting started with @std/log

`@std/log` writes one leveled line per call to stderr, filtered by the `RNX_LOG` threshold. Use it for diagnostics so stdout stays clean for program output.

Each macro writes at its level (`debug!` lowest, then `info!`/`log!`, `warn!`, `error!`), and formatting follows `@std/io`. At the default `info` threshold the `debug!` line is hidden and never formatted.

```rnx
info!("starting");
debug!("cache size: {}", 12);
warn!("retrying: {}", 2);
error!("failed: {}", "timeout");
println!("still on stdout");
```

Run with `rnx run src/main.rnx`. Stdout gets `still on stdout`. Stderr gets:

```text
INFO starting
WARN retrying: 2
ERROR failed: timeout
```

## The `RNX_LOG` threshold

`RNX_LOG` (`off`, `error`, `warn`, `info`, `debug`; unset or unrecognized means `info`) decides which levels are visible for that run.

```sh
RNX_LOG=debug rnx run src/main.rnx
RNX_LOG=warn rnx run src/main.rnx
RNX_LOG=off rnx run src/main.rnx
```

The first adds the `DEBUG` line, the second hides `INFO` and `DEBUG`, and the third prints no log lines. The macros also import by name, for example `import { debug } from "@std/log";`.

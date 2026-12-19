---
title: Leveled logging
description: Severity-filtered log lines on stderr, with a threshold selected by RNX_LOG.
section: Overview
order: 0
---

# Leveled logging

`@std/log` writes diagnostic lines to stderr, one per call, in the form `<LEVEL> <message>`. Program output stays on stdout, so callers can pipe it without the log text.

## Levels and `RNX_LOG`

The macros are `debug!`, `info!`/`log!`, `warn!`, and `error!`. `RNX_LOG` selects the threshold; unset or unrecognized values mean `info`, and the values are lowercase.

| `RNX_LOG` | Visible macros |
| --- | --- |
| `off` | none |
| `error` | `error!` |
| `warn` | `warn!`, `error!` |
| `info` | `info!`, `log!`, `warn!`, `error!` (default) |
| `debug` | `debug!`, `info!`, `log!`, `warn!`, `error!` |

```rnx
info!("starting");
warn!("low disk: {}", 3);
error!("failed: {}", "timeout");
println!("program output");
```

At the default threshold stderr gets `INFO starting`, `WARN low disk: 3`, and `ERROR failed: timeout`, while stdout gets `program output`. A level above the threshold returns before its arguments are formatted, so hidden calls cost no formatting work.

## Formatting

Messages follow `@std/io`: `{}` placeholders, `{{`/`}}` for literal braces, and space-joined arguments when the first string has no placeholder. There is no timestamp or color prefix. See [Levels and output](guides/levels-and-output) for the details. The macros are re-exported by the prelude; import from `@std/log` when the dependency should be explicit.

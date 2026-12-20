---
title: Clocks
description: Measure real elapsed time with Clock.mono, drive deterministic time with Clock.virtual, and read calendar time with Date.
section: Clocks
order: 30
---

# Clocks

`@std/time` has three clocks and no default: `Clock.mono()` for real elapsed time, `Clock.virtual()` for test time you advance yourself, and the wall clock behind `Date.now()` for calendar timestamps.

## Monotonic time

`Clock.mono()` reads the hardware monotonic clock. The first call in a process returns a small value near zero, and later calls return nanoseconds since that first call. System date changes, NTP steps, and daylight-saving changes do not move it.

```rnx
import { Clock } from "@std/time";

let start = Clock.mono();
let total = 0;
let i = 0;
while i < 1000 {
    total = total + i;
    i = i + 1;
}
let elapsed = Clock.mono().nanos - start.nanos;
println!(elapsed >= 0, total);
```

That prints `true 499500`, and `elapsed` is the nanoseconds spent in the loop. Use differences, never the absolute reading. Each call costs one clock read, so sample around a region of work instead of inside a loop.

The count is signed 64-bit nanoseconds, which covers about 292 years of process uptime without wrapping.

## Virtual time

`Clock.virtual(startNanos)` returns a `VirtualClock`. It stores one `Int` and moves only when you call `tick` or `reset`. Nothing blocks and nothing reads the OS, so a test can reach a 30-second deadline instantly.

```rnx
import { Clock } from "@std/time";

let clock = Clock.virtual(0);
let deadline = 30_000_000_000;
while clock.now().nanos < deadline {
    clock.tick(1_000_000_000);
}
println!(clock.now().toSeconds());
```

That prints `30.0`. The loop records 30 seconds of virtual time without spending them.

`tick` adds a signed delta, so a negative value moves the clock backward. `reset` replaces the current count with any value. A virtual clock is monotonic only if you pass non-negative deltas and never reset backwards; the type does not enforce that.

## Calendar time

`Date.now()` reads the system wall clock as milliseconds since 1970-01-01T00:00:00Z. Unlike the monotonic clock, that reading can move backward when the system clock is corrected, so use it for timestamps that belong on a calendar, not for measuring how long work took. `Date.fromEpochMillis(ms)` builds a timestamp from a count you already have, and `Date.parse(iso)` reads `YYYY-MM-DD` with an optional `THH:mm[:ss[.fff]]` time and `Z` or `±HH:MM` zone. Malformed input throws.

```rnx
import { Date } from "@std/time";

let d = Date.parse("2024-02-29T09:30:00Z");
println!(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate());
println!(d.toISOString());
```

That prints `2024 1 29` and `2024-02-29T09:30:00.000Z`. Every getter is UTC. There is no local-time source in this package, so there are no local getters; `getFullYear` included, use `getUTCFullYear`. On freestanding targets the wall clock reads 0 and this package is rejected for the missing `clock` capability. On `wasm32-unknown` the wall clock also reads 0, so `Date.now()` is the epoch there.

---
title: Getting started with @std/time
description: Import Clock, advance a virtual clock, and read a duration in milliseconds and seconds.
section: Getting started
order: 10
---

# Getting started with @std/time

`@std/time` measures elapsed time with two clocks and no calendar. `Clock.mono()` reads hardware monotonic time for timeouts and profiling. `Clock.virtual(start)` is a clock you advance yourself, for tests that must reach a deadline without waiting. Both return a `Duration` of signed nanoseconds.

## VirtualClock

A virtual clock never reads the OS. `tick(n)` adds nanoseconds; `reset(n)` replaces the count. The same calls give the same timestamps on every run.

```rnx
import { Clock } from "@std/time";

let clock = Clock.virtual(0);
clock.tick(2500000);
println!(clock.now().toMillis());
println!(clock.now().toSeconds());
```

```text
2
0.0025
```

`toMillis()` truncates toward zero. `toSeconds()` keeps the fraction.

## Clock.mono

Only differences between two readings are meaningful. The absolute value is not a wall-clock time and cannot be converted to one.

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

```text
true 499500
```

`elapsed` is nanoseconds spent in the loop; its value varies by machine, which is why the check prints a comparison. [Clocks](guides/clocks) and [Durations](guides/durations) cover monotonicity, negative ticks, and precision past 2^53 nanoseconds.

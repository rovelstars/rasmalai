---
title: Getting started with @std/hardware
description: Register a timer handler on x86_64-unknown-none and wait for interrupts.
section: Getting started
order: 10
---

# Getting started with @std/hardware

Import the main module for `Interrupts`, and the architecture module for
the names that only that architecture has. On `x86_64-unknown-none` the
descriptor provides the `hardware` capability, so the import builds. On a
host target or on `aarch64-unknown-none` the capability gate fails with
`E108` naming `hardware`.

## Copy this

Save it as `src/main.rnx` in a project that lists `x86_64-unknown-none`
as a target, then build with that target:

```rnx
import { Interrupts } from "@std/hardware";
import { Asm } from "@std/hardware/asm";
import { Irq } from "@std/hardware/asm/x86_64";

let ticks = 0;

fn onTimer(): Void {
    ticks = ticks + 1;
}

fn Main(): Int {
    if Interrupts.register(Irq.Timer0, onTimer) == false {
        return 1;
    }
    Interrupts.enable();
    while ticks < 10 {
        Asm.waitForInterrupt();
    }
    Interrupts.disable();
    return ticks;
}
```

The handler does one thing: it counts. The main loop waits for the next
interrupt instead of spinning, and checks the count when one arrives.
That split is the shape every handler takes. Work that allocates,
locks, or blocks waits until ordinary code picks it up.

## Ports and registers

Device code talks to ports on x86_64 and to system registers on AArch64.
Both stay inside `unsafe` blocks:

```rnx
import { Ports } from "@std/hardware/asm/x86_64";

fn status(): Int {
    unsafe {
        return Ports.in(0x64);
    }
}
```

```rnx
import { SysRegs, SysReg } from "@std/hardware/asm/aarch64";

fn savedStatus(): Int {
    unsafe {
        return SysRegs.read(SysReg.Daif);
    }
}
```

The AArch64 snippet needs the `hardware` capability on an AArch64
target. Until the AArch64 descriptor provides it, building it there
fails at the capability gate rather than at the register access.

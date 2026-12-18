---
title: "@std/hardware"
description: Interrupt handlers and low-level instruction helpers for freestanding targets.
section: Overview
order: 0
---

# @std/hardware

`@std/hardware` is the interrupt and instruction surface for freestanding
targets. It declares the `hardware` capability, so importing it on a target
whose descriptor does not provide that facility fails with `E108` naming
`hardware`. The `x86_64-unknown-none` descriptor provides it. The
`aarch64-unknown-none` descriptor does not yet, so the same import fails
there until the AArch64 floor lands.

The package has three parts:

- `Interrupts` in the main module registers a handler for an interrupt
  line, enables and disables interrupt delivery, reports whether delivery
  is enabled, and acknowledges a line so it can fire again.
- `Asm` in `@std/hardware/asm` holds the instructions every target
  shares: wait for the next interrupt, yield inside a spin loop, and
  order memory accesses.
- Architecture modules hold what only one architecture has. x86_64 gets
  the IRQ line enum and port input and output. AArch64 gets the system
  register enum and system register access.

```rnx
import { Interrupts } from "@std/hardware";
import { Irq } from "@std/hardware/asm/x86_64";

fn onTimer(): Void {}

fn Main(): Int {
    if Interrupts.register(Irq.Timer0, onTimer) {
        Interrupts.enable();
    }
    return 0;
}
```

## Handler discipline

A handler runs in interrupt context, with the machine in whatever state
the interrupt found it. Keep handlers short. Record that something
happened, set a flag, drop a value in a buffer, and return.

Do not allocate, take a lock, block, or throw inside a handler, and do
not call code that can do any of those things. Allocation can wait on the
allocator the interrupted code was holding. A lock the interrupted code
holds will never be released while the handler waits for it. A throw has
nowhere to unwind to. The work a handler starts belongs somewhere else,
picked up by ordinary code after the handler returns.

## x86_64 lines and vectors

On x86_64 the programmable interrupt controllers deliver sixteen IRQ
lines. The CPU vector for a line is `32 + IRQ`, so the timer (IRQ 0)
arrives as vector 32. `Interrupts.register` takes either form: an `Irq`
variant from `@std/hardware/asm/x86_64`, or a raw `Int` vector. The
variant index is the IRQ number, and `Cascade` (IRQ 2) is the line from
the second PIC. It is never routed to a device directly.

`register` returns `false` when the vector or IRQ is out of range, when
no handler can be installed, or when the line already has one. `end`
acknowledges the line so it can fire again.

Port input and output live in the same x86_64 module. `Ports.in(port)`
reads one byte from a port and `Ports.out(port, value)` writes one byte.
Both are `unsafe` and need an `unsafe` block.

## AArch64 interrupt IDs

AArch64 has no PIC lines and no fixed vector offset. Interrupts arrive
with an ID (an INTID) assigned by the platform, and the handler for a
line is registered by that ID as a raw `Int`. The `SysReg` enum in
`@std/hardware/asm/aarch64` names the system registers the floor can
read and write, in a fixed order. Reading `IccIar1El1` claims the
pending interrupt, so that read consumes the interrupt it acknowledges.

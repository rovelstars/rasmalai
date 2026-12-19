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
`hardware`. The `x86_64-unknown-none` and `aarch64-unknown-none`
descriptors both provide it.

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

<!-- rnx-example: host-example freestanding target only; needs a none target with the hardware capability -->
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

## Instruction building blocks

`Asm` also carries the shared instructions `rdtsc` (the timestamp
counter: `rdtsc` on x86_64, a `CNTVCT_EL0` read on AArch64),
`dsb` and `dmb` (the data barriers, both `mfence` on x86_64), and
`isb` (the instruction barrier, `lfence` on x86_64).

The x86_64 module adds three catalogs. `Msrs` reads and writes model
specific registers by raw index. `Cpuid` returns the four registers
for a leaf and subleaf. `Paging` reads and writes CR3 and invalidates
one translation with `invlpg`.

The AArch64 module adds `Cache`, which cleans the data cache and
invalidates the instruction cache at a virtual address. The `SysReg`
enum also names the physical timer registers, the counter registers,
`TTBR0_EL1`, `TTBR1_EL1`, and `SCTLR_EL1`, in a fixed order.

These are mechanisms, not policy. How to set up paging, arm a timer,
or initialize a device is a sequence the caller writes; the catalogs
only emit the single instructions the sequence is built from.

## Instruction calls

The architecture modules also declare an instruction-call catalog:
`X86Asm` in the x86_64 module and `A64Asm` in the AArch64 module.
Both are catalog stubs. The instruction names are compiler-claimed
calls, resolved through an `#[InferFrom(...)]` context in the
enclosing scope, and each call takes typed operands instead of a
template string: a `Reg` value, an `Int` immediate, or the `Int`
result of `mem(...)` used as a memory operand. The `Reg` enum in
each module lists the registers in a fixed order, and the variant
index is the register number the compiler uses.

Two special forms sit alongside the instruction names. `read(reg)`
returns the value of a register after the instructions in the same
asm scope, so register state does not carry across scopes. `mem(base,
index, scale, disp)` computes an effective address: pass `Reg.None`
as the index when there is no index register, and `scale` must be
1, 2, 4, or 8.

Calls also come in a qualified shape: `X86Asm.mov(Reg.Rax, 41)` on
x86_64 and `A64Asm.mov(Reg.X0, 41)` on AArch64 take the catalog class
and `Reg` values directly, with no `#[InferFrom(...)]` scope.
`sym(name)` passes the address of a named function declared in the
program as an immediate operand, as in `X86Asm.call(sym(handler))`
inside an `unsafe` block; on AArch64 `sym` goes with branch forms.
Inside a `#[RootASM]` function, `label(name);` defines a landing
position and a bare identifier branches to it, as in
`X86Asm.jmp(done)`. Labels exist only in `#[RootASM]` bodies, and
root-level assembly needs the LLVM backend like the other
instruction calls.

Instruction calls execute only on the LLVM backend. On the
Cranelift backend and in the interpreter they fail with an `E108`
diagnostic, so freestanding code that uses them needs LLVM.

---
title: Getting started with @std/hardware
description: Register a timer handler on x86_64-unknown-none and wait for interrupts.
section: Getting started
order: 10
---

# Getting started with @std/hardware

`@std/hardware` is the interrupt and instruction surface for freestanding targets. It declares the `hardware` capability, so importing it on a target whose descriptor does not provide that facility fails with `E108` naming `hardware`; `x86_64-unknown-none` provides it. The catalogs emit single instructions only. How to bring up a device or set up paging is a sequence the caller writes.

## Interrupts

`Interrupts.register(line, handler)` installs a handler and returns `false` when the line is out of range or already has one. `enable()` and `disable()` gate delivery, and `end(line)` acknowledges a line so it can fire again. On x86_64 a line is an `Irq` variant from `@std/hardware/asm/x86_64` (vector `32 + IRQ`) or a raw vector `Int`; on AArch64 a line is a raw interrupt ID.

<!-- rnx-example: host-example freestanding target only; needs a none target with the hardware capability -->
```rnx
import { Interrupts } from "@std/hardware";
import { Asm } from "@std/hardware/asm";
import { Irq } from "@std/hardware/asm/x86_64";

fn onTimer(): Void {}

fn Main(): Int {
    if Interrupts.register(Irq.Timer0, onTimer) == false {
        return 1;
    }
    Interrupts.enable();
    Asm.waitForInterrupt();
    Interrupts.disable();
    return 0;
}
```

A handler runs in interrupt context: record that something happened, set a flag, drop a value in a buffer, and return. Do not allocate, lock, block, or throw inside one. `Asm` carries the shared instructions every target has: `waitForInterrupt()`, `pause()`, `memoryBarrier()`, `rdtsc()`, `dsb()`, `dmb()`, and `isb()`.

## Ports and registers

x86_64 device code talks to I/O ports; AArch64 code talks to named system registers. Port access stays inside an `unsafe` block. `SysRegs.read` and `SysRegs.write` are not unsafe-gated:

<!-- rnx-example: fragment freestanding code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { Ports } from "@std/hardware/asm/x86_64";

fn status(): Int {
    unsafe {
        return Ports.in(0x64);
    }
}
```

<!-- rnx-example: fragment freestanding code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { SysRegs, SysReg } from "@std/hardware/asm/aarch64";

fn savedStatus(): Int {
    return SysRegs.read(SysReg.Daif);
}
```

`Ports.in(port)` reads one byte and `Ports.out(port, value)` writes one byte (low byte only). `SysRegs.read(reg)` and `SysRegs.write(reg, value)` take a `SysReg` variant, never a raw encoding. Reading `SysReg.IccIar1El1` claims the pending interrupt, so that read consumes it.

## Msrs, Cpuid, Paging

The x86_64 module adds three catalogs. `Msrs` reads and writes model-specific registers by raw index, so keep the index in a named constant. `Cpuid` returns the four registers for a leaf and subleaf. `Paging` reads and writes CR3 and invalidates one translation with `invlpg`:

<!-- rnx-example: fragment freestanding code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { Msrs } from "@std/hardware/asm/x86_64";

const IA32_EFER: Int = 0xC0000080;

fn efer(): Int {
    return Msrs.read(IA32_EFER);
}
```

`Msrs.write(index, value)` sets the register inside `unsafe`, with the same raw index. `Msrs.read` needs no `unsafe` block.

## Instruction calls

`X86Asm` (x86_64) and `A64Asm` (AArch64) name instructions from the compiler's table. Calls take typed operands: `Reg` values, `Int` immediates, or the `Int` result of `mem(base, index, scale, disp)` as a memory operand. Pass `Reg.None` as the index when there is none; `scale` must be 1, 2, 4, or 8. `read(reg)` returns a register after the instructions in the same scope. There are no template strings:

<!-- rnx-example: fragment freestanding code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { X86Asm, Reg } from "@std/hardware/asm/x86_64";

fn fortyOne(): Int {
    unsafe {
        X86Asm.mov(Reg.Rax, 41);
        return X86Asm.read(Reg.Rax);
    }
}
```

The qualified shape above needs no scope attribute. The leading-dot shape (`.mov(.Rax, 41)`, `.read(.Rax)`) resolves through an `#[InferFrom(.X86_64)]` context on the enclosing scope. `sym(name)` passes the address of a named function as an immediate operand; inside a `#[RootASM]` function, `label(name);` defines a landing position a bare identifier branches to. Instruction calls and `#[RootASM]` bodies run on the LLVM backend only; Cranelift and the interpreter reject them with E108. The [overview](overview) lists every catalog.

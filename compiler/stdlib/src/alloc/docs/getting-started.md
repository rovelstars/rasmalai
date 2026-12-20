---
title: Getting started with @std/alloc
description: Allocate scratch blocks from an arena and release them in bulk.
section: Getting started
order: 10
---

# Getting started with @std/alloc

`FrameArena` hands out raw blocks from preallocated chunks; there is no per-block free. `reset()` makes every block reusable at once, and `destroy()` (or scope exit) releases the chunks. Reach for it when a phase of work allocates many short-lived blocks that die together, such as parse trees or per-request scratch.

## FrameArena

`alloc(bytes, align)` returns a block address as an `Int`, or 0 when the request is refused. Turn the address into a typed pointer with `Pointer.fromAddress` inside `unsafe`, and stay inside the byte count you asked for. Blocks are uninitialized: write before you read.

```rnx
import { FrameArena } from "@std/alloc";

fn Main(): Int {
    let scratch = new FrameArena(4096);
    let p = scratch.alloc(16, 8);
    unsafe {
        let b = Pointer.fromAddress<Byte>(p);
        b.write(65);
        (b + 1).write(66);
        println!(b.read(), (b + 1).read());
    }
    scratch.reset();
    println!(scratch.alloc(16, 8) == p);
    scratch.destroy();
    println!(scratch.alloc(8, 8) == 0);
    return 0;
}
```

```text
65 66
true
true
```

After `reset()`, the same size and alignment return the same address, because the first chunk starts over. After `destroy()`, `alloc` returns 0. Both calls invalidate every block handed out so far, so copy out anything still needed first. An instance arena is for one thread at a time.

## The global arena

`install_global_arena()` swaps the allocator behind every normal allocation for one shared arena. It is set-once and must run before the first allocation of any kind, so it goes first in `Main`. A late or repeated install stops the program. `global_reset()` rewinds that arena in bulk, only once nothing allocated through it is still reachable.

On freestanding targets, instance `FrameArena`s work as above over the bump allocator, but `global_reset()` is a no-op: the installed global allocator is the bump allocator, which never reuses blocks, so global-arena memory is kept for the life of the program.

```rnx
import { install_global_arena } from "@std/alloc";

fn Main(): Int {
    install_global_arena();
    let s = "allocated from the global arena";
    println!(s.length());
    return 0;
}
```

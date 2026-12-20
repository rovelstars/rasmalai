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

### Arena blocks

An `arena <expr> { ... }` block ties class allocation to a `FrameArena`. The expression is an existing `FrameArena` variable or a fresh `new FrameArena(bytes)`. Inside the block, every `new Class(...)` allocates from that arena; strings, arrays, closures, and enum values still allocate normally. At block exit the runtime runs destructors in reverse allocation order, invalidates generation stamps (a `GenRef` taken inside the block reads `null` afterwards), and resets the arena. Frame objects must not escape the block: returning one, storing it, capturing it in a closure, or passing it to a thread or pool submission is E108. Manual 24 ("Allocation Arenas") covers the full rules.

```rnx
import { FrameArena } from "@std/alloc";

class Point {
    let x: Int;
    let y: Int;
    init(x: Int, y: Int) {
        this.x = x;
        this.y = y;
    }
    deinit {
        println!("drop {this.x} {this.y}");
    }
}

fn Main(): Int {
    arena new FrameArena(4096) {
        let p = new Point(1, 2);
        let q = new Point(3, 4);
        println!(p.x + q.y);
    }
    println!("done");
    return 0;
}
```

```text
5
drop 3 4
drop 1 2
done
```

## The global arena

`installGlobalArena()` swaps the allocator behind every normal allocation for one shared arena. It is set-once and must run before the first allocation of any kind, so it goes first in `Main`. A late or repeated install stops the program. `globalReset()` rewinds that arena in bulk, only once nothing allocated through it is still reachable.

On freestanding targets, instance `FrameArena`s work as above over the bump allocator, but `globalReset()` is a no-op: the installed global allocator is the bump allocator, which never reuses blocks, so global-arena memory is kept for the life of the program.

```rnx
import { installGlobalArena } from "@std/alloc";

fn Main(): Int {
    installGlobalArena();
    let s = "allocated from the global arena";
    println!(s.length());
    return 0;
}
```

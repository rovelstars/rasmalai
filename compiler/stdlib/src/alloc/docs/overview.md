---
title: Allocation arenas
description: Bump allocation with bulk release, plus a set-once global arena install.
section: Overview
order: 0
---

# Allocation arenas

`FrameArena` is a bump arena: it hands out raw blocks from preallocated chunks and releases them all at once, with no per-block free. Use it when many short-lived blocks (parse trees, frame buffers, per-request scratch) die together.

Create an arena with `new FrameArena(chunkBytes)`. Pass 0 for the default 64 KiB chunk. `alloc(bytes, align)` returns the block address as an `Int`, or 0 when the request is refused (alignment is not a power of two, the arena was destroyed, or the size cannot be served). Blocks are uninitialized, so write before you read.

```rnx
import { FrameArena } from "@std/alloc";

let a = new FrameArena(4096);
let p = a.alloc(16, 8);
unsafe {
    let b = Pointer.fromAddress<Byte>(p);
    b.write(65);
    println!(b.read());
}
```

`reset()` rewinds the arena so the next allocation reuses the first chunk, and `destroy()` releases every chunk. Both invalidate every block handed out so far. An arena that goes out of scope is destroyed automatically. Instance arenas are single-threaded: use one arena from one thread at a time.

For a whole program, `install_global_arena()` swaps the allocator behind every normal allocation for one shared arena. It is set-once and must be the first statement in `Main`, before any string, array, or object exists; a late or repeated install stops the program. `global_reset()` rewinds that shared arena in bulk and is only safe once nothing allocated through it is still reachable.

On freestanding targets an instance `FrameArena` behaves the same, backed by the runtime bump allocator. The global arena differs there: installing it swaps in the bump allocator, and `global_reset()` does nothing, because bump blocks are never reused. Global-arena blocks on freestanding stay allocated for the life of the program.

```rnx
import { install_global_arena, global_reset } from "@std/alloc";

fn Main(): Int {
    install_global_arena();
    let s = "first allocation after install";
    println!(s.length());
    global_reset();
    println!("second".length());
    return 0;
}
```

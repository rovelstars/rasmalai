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

## Arena blocks

An `arena <expr> { ... }` block allocates class objects from a `FrameArena` for the length of the block. The expression is an existing `FrameArena` variable or a fresh `new FrameArena(bytes)`. While the block runs, every `new Class(...)` inside it allocates from that arena instead of the heap. Strings, arrays, closures, and enum values still allocate normally; only class construction changes.

At block exit the runtime runs each object's destructor in reverse allocation order, invalidates its generation stamp (so a `GenRef` taken inside the block reads `null` afterwards), and resets the arena. Frame objects must not escape the block. Returning one, storing it in a field, an array element, or a static, capturing it in a closure, or passing it to a thread or pool submission is E108. Manual 24 ("Allocation Arenas") covers the full rules.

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
    let a = new FrameArena(4096);
    arena a {
        let p = new Point(1, 2);
        let q = new Point(3, 4);
        println!(p.x + q.y);
    }
    println!(a.alloc(24, 8) != 0);
    return 0;
}
```

For a whole program, `installGlobalArena()` swaps the allocator behind every normal allocation for one shared arena. It is set-once and must be the first statement in `Main`, before any string, array, or object exists; a late or repeated install stops the program. `globalReset()` rewinds that shared arena in bulk and is only safe once nothing allocated through it is still reachable.

On freestanding targets an instance `FrameArena` behaves the same, backed by the runtime bump allocator. The global arena differs there: installing it swaps in the bump allocator, and `globalReset()` does nothing, because bump blocks are never reused. Global-arena blocks on freestanding stay allocated for the life of the program.

```rnx
import { installGlobalArena, globalReset } from "@std/alloc";

fn Main(): Int {
    installGlobalArena();
    let s = "first allocation after install";
    println!(s.length());
    globalReset();
    println!("second".length());
    return 0;
}
```

---
title: "Allocation Arenas"
description: "Bump allocation with bulk release from @std/alloc: FrameArena, reset, and the set-once global arena."
section: "Memory, Systems, and Concurrency"
icon: "HardDrive"
---

# Allocation Arenas

`@std/alloc` gives you `FrameArena`, a bump arena that hands out raw blocks from preallocated chunks and releases them all at once. Allocating is a bounds check and a pointer bump. There is no per-block free, and none is needed, because `reset` makes every block reusable at once.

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

That prints `65 66`, then `true`, then `true`. After `reset()` the same size and alignment give the same address back, because the first chunk starts over. After `destroy()` the arena refuses new blocks and `alloc` returns 0.

## When an arena fits

Use an arena for scratch work where most blocks die together: a frame of rendering, a task, a request, or one phase of parsing. The blocks are raw memory. You decide what layout they hold, and the arena only decides where the bytes come from.

Do not use an arena for a block that must live past the reset point. Copy out anything you still need before you call `reset`. Do not use one when blocks must be freed one by one in unrelated orders, since the arena has no per-block free. Strings, arrays, and objects under normal ARC handled that case already, so reach for an arena only where bulk release matches the work.

## FrameArena reference

| Item | Signature | Meaning |
|---|---|---|
| `new FrameArena(chunkBytes)` | `init(chunkBytes: Int)` | chunks hold at least `chunkBytes` bytes; 0 picks the default of 64 KiB |
| `alloc(bytes, align)` | `alloc(bytes: Int, align: Int): Int` | block address as an `Int`, or 0 when the request is refused |
| `reset()` | `reset(): Void` | rewinds the arena so the next `alloc` reuses the first chunk |
| `destroy()` | `destroy(): Void` | releases every chunk and invalidates every block |

`chunkBytes` is a packing hint, not a limit. A request larger than the chunk size gets a chunk of its own, sized to fit the request.

`alloc` refuses a request by returning 0. That covers a negative `bytes`, an `align` of 0 or any non-power-of-two value, allocation from a destroyed arena, and a size the arena cannot serve. Check for 0 before you turn the address into a pointer.

Blocks are uninitialized. A block holds whatever bytes the chunk already had, so write before you read. Turn the address into a typed pointer with `Pointer.fromAddress` inside an `unsafe` block, as `@std/bytes` does with a buffer address, and stay inside the byte count you asked for:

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

`reset()` releases the chunks after the first and keeps the first chunk for reuse. Nothing is reachable through an old block afterwards. If the next `alloc` asks for the same size and alignment and it fits in the first chunk, it returns the same address.

`destroy()` releases every chunk. The arena object stays usable after the call in a narrow sense: `alloc` returns 0, `reset` does nothing, and dropping the arena does not destroy it a second time. Leaving the arena to go out of scope has the same effect, since scope exit destroys it automatically. Call `destroy()` when the chunks should go at a chosen point rather than at scope exit.

## Invalidation rules

- `reset()` and `destroy()` invalidate every block handed out so far, including blocks still in use. A pointer kept from before the call points at memory that may be handed out again or returned to the operating system. Reading or writing through it is undefined.
- An instance arena is not thread-safe. Use one arena from one thread at a time. Arenas on different threads are fine as long as each arena stays on its own thread.
- The address from `alloc` stays valid only until `reset()` or `destroy()` runs on that arena.

## The global arena

`install_global_arena()` swaps the allocator behind every normal allocation in the program for a single shared arena. After that call, strings, arrays, and objects come from one runtime arena behind a lock, and freeing a block does nothing. Blocks are reclaimed only by `global_reset()` in bulk, or never.

The install is set-once and must run before the first allocation of any kind. Call it as the very first statement in `Main`, before you create any string, array, or object:

```rnx
import { install_global_arena } from "@std/alloc";

fn Main(): Int {
    install_global_arena();
    let s = "first allocation after install";
    println!(s.length());
    return 0;
}
```

A late call, or a second call, stops the program with an allocator error. That stop is the point: a block freed through the wrong allocator would corrupt the heap, so the runtime refuses the install instead of mixing allocators.

`global_reset()` rewinds the shared arena. Every block allocated through the global allocator becomes invalid at that call, including strings, arrays, and objects still in use. Call it only at a point where no such block is reachable any more, for example when a frame of work is done and its results have been consumed. Calling `global_reset()` before `install_global_arena()` has run rewinds an arena nothing allocates from, and does no harm.

The runtime locks the shared arena while it resets, so the call is safe to make from any thread. The lock makes the reset atomic. It does not keep other threads from holding pointers into blocks the reset just invalidated, so a reset while another thread still holds such a pointer leaves that thread with undefined memory to read or write.

```rnx
import { install_global_arena, global_reset } from "@std/alloc";

fn Main(): Int {
    install_global_arena();
    let s = "one frame of work";
    println!(s.length());
    global_reset();
    println!("second".length());
    return 0;
}
```

## Summary

- A `FrameArena` hands out raw blocks by bumping a pointer in a preallocated chunk. There is no per-block free.
- `alloc(bytes, align)` returns an `Int` address or 0 on refusal. Blocks are uninitialized, so write before you read.
- `reset()` rewinds the arena and `destroy()` releases the chunks. Both invalidate every outstanding block.
- An instance arena belongs to one thread at a time.
- `install_global_arena()` must be the first statement in `Main`. A late or repeated install stops the program.
- `global_reset()` is locked and safe to call from any thread, but it invalidates blocks other threads may still point at.

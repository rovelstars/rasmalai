---
title: "Allocation Arenas"
description: "Bump allocation with bulk release from @std/alloc: FrameArena, reset, the set-once global arena, and the #[GlobalAllocator] attribute."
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

`installGlobalArena()` swaps the allocator behind every normal allocation in the program for a single shared arena. After that call, strings, arrays, and objects come from one runtime arena behind a lock, and freeing a block does nothing. Blocks are reclaimed only by `globalReset()` in bulk, or never.

The install is set-once and must run before the first allocation of any kind. Call it as the very first statement in `Main`, before you create any string, array, or object:

```rnx
import { installGlobalArena } from "@std/alloc";

fn Main(): Int {
    installGlobalArena();
    let s = "first allocation after install";
    println!(s.length());
    return 0;
}
```

A late call, or a second call, stops the program with an allocator error. That stop is the point: a block freed through the wrong allocator would corrupt the heap, so the runtime refuses the install instead of mixing allocators.

`globalReset()` rewinds the shared arena. Every block allocated through the global allocator becomes invalid at that call, including strings, arrays, and objects still in use. Call it only at a point where no such block is reachable any more, for example when a frame of work is done and its results have been consumed. Calling `globalReset()` before `installGlobalArena()` has run rewinds an arena nothing allocates from, and does no harm.

The runtime locks the shared arena while it resets, so the call is safe to make from any thread. The lock makes the reset atomic. It does not keep other threads from holding pointers into blocks the reset just invalidated, so a reset while another thread still holds such a pointer leaves that thread with undefined memory to read or write.

```rnx
import { installGlobalArena, globalReset } from "@std/alloc";

fn Main(): Int {
    installGlobalArena();
    let s = "one frame of work";
    println!(s.length());
    globalReset();
    println!("second".length());
    return 0;
}
```

## The global allocator

`#[GlobalAllocator]` replaces the allocator behind every normal allocation in the program. Mark one class with the attribute and give it two static methods:

<!-- rnx-example: fragment signature sketch; the method bodies are the counting allocator below -->
```rnx
#[GlobalAllocator]
class Counting {
    static fn alloc(size: Int, align: Int): Int { ... }
    static fn free(ptr: Int, size: Int, align: Int): Void { ... }
}
```

`alloc` returns the block address as an `Int`, aligned to `align`, or 0 when the request cannot be served. `free` gets back the same address `alloc` returned, plus the total block size (the runtime header is included) and the alignment. The header is the runtime's business. Your two methods only serve raw blocks.

Only one class in a program may carry the attribute, and the attribute is only allowed on classes. The compiler rejects a second registration, an attribute on anything else, a generic class, and a class whose `alloc` or `free` is missing, not static, or has a different signature. All of these are E108 errors with spans pointing at the attribute or the method.

Registration happens at program entry, before `Main` runs and before the first allocation. There is no install call to forget and no ordering to get wrong in your own code. Allocations the host made before entry (such as argument setup inside the runtime) never pass through your allocator, because the install runs before the first allocation dispatches and the runtime refuses a second install. The dev hot-reload path installs the allocator the same way. The interpreter does not install it yet, so interpreted programs keep the default allocator.

A counting allocator over `malloc` looks like this in full:

<!-- rnx-example: host-example needs native malloc and entry-time allocator registration, which the wasm checker does not provide -->
```rnx
import {
    fn malloc(n: Int): Int,
    fn free(p: Int): Void
} from native "c";

#[GlobalAllocator]
class Counting {
    static fn bump(which: Int): Int {
        static let allocs: Int = 0;
        static let frees: Int = 0;
        if which == 1 {
            allocs += 1;
            return allocs;
        }
        if which == 2 {
            frees += 1;
            return frees;
        }
        if which == 3 {
            return allocs;
        }
        return frees;
    }

    static fn alloc(size: Int, align: Int): Int {
        let want = align;
        if want < 8 {
            want = 8;
        }
        let p: Int = 0;
        unsafe {
            p = malloc(size + want + 16);
        }
        if p == 0 {
            return 0;
        }
        let aligned = (p + want + 15) / want * want;
        unsafe {
            let slot = Pointer.fromAddress<Int>(aligned - 8);
            slot.write(p);
        }
        Counting.bump(1);
        return aligned;
    }

    static fn free(ptr: Int, size: Int, align: Int): Void {
        Counting.bump(2);
        let orig: Int = 0;
        unsafe {
            let slot = Pointer.fromAddress<Int>(ptr - 8);
            orig = slot.read();
        }
        unsafe {
            free(orig);
        }
    }
}

fn Main(): Int {
    let s = "first string";
    let t = s + s;
    println!(t.length(), Counting.bump(3) > 0);
    return 0;
}
```

That prints `24 true`: the concatenation allocated through `Counting.alloc`, and the counter saw it.

Two rules keep an allocator like this safe:

- `alloc` and `free` must not allocate rnx objects, strings, or arrays. Those allocations go through the allocator itself, so the call would recurse before the first block exists. Back the allocator with `malloc`, a preallocated arena, or another substrate that does not dispatch through `rnx_alloc`. Counter state that lives in plain static variables (as above) is fine for one thread. For concurrent use, guard it with the atomic substrate from `@std/sync`, and note that building an `AtomicInt` handle allocates an object, so create handles before the allocator goes live or behind a plain flag that routes early calls around the counter.
- `alloc` and `free` run on every thread that allocates, with no lock held for you. The pair must be safe to call concurrently from any thread, and `free` must accept blocks allocated on other threads.

Returning 0 from `alloc` signals failure. For a request with a valid size and alignment, the runtime reports `rnx panic: rnx_alloc out of memory` and aborts. It does not hand the null block to the string, array, and object creation paths, which would dereference it. If the program registers a `#[PanicHandler]`, the handler runs first with that message. The usual `rnx panic:` line on stderr and the abort follow when the handler returns, exactly as for any other runtime panic. There is still no catchable allocation-failure error: write `alloc` to return 0 only when the underlying substrate truly has no memory, and expect the program to stop there. Requests that cannot form a valid layout keep returning null internally instead of panicking. The default allocator takes the same path when its underlying allocation fails.

`installGlobalArena()` and `#[GlobalAllocator]` use the same set-once runtime hook. A program gets one or the other, never both: installing a second allocator after the first one is live stops the program.

## Arena blocks

An arena block ties object allocation to a `FrameArena` for the length of a block:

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
    // Both points are gone here. The drop lines printed at block exit.
    println!(a.alloc(24, 8) != 0);
    return 0;
}
```

The arena expression is a `FrameArena` value: a variable or a fresh `new FrameArena(...)`. While the block runs, every `new` of a class inside the block allocates from that arena instead of the heap. Nested arena blocks work, and the innermost block wins for objects created inside it. Strings, arrays, closures, and enum values still allocate normally; only class construction changes.

At block exit the runtime walks the objects the block allocated, in reverse allocation order. For each object it calls the class destructor, which runs `deinit` and releases owned fields, then invalidates the object's generation stamp. After the walk it resets the arena, so the next allocation of the same size and alignment reuses the same address if it fits in the first chunk. Exit also runs when the block leaves by `return`, `break`, `continue`, or a `throw` that crosses the block, not only on fallthrough. A throw caught inside the block does not exit arenas that enclose the `try`.

### Escape rules

A frame object may not outlive its block. The compiler rejects these uses with E108 and the hint `frame object escapes its arena block`:

- returning the object from the enclosing function
- storing it into a field, an array element, or a static
- capturing it in a closure created inside the block, including a closure handed to `Thread.spawn` or a pool
- passing it to a thread or pool submission

Local uses are fine, including reading and writing fields, comparing identity, and passing the object as a call argument. Treat call arguments as borrowed: the callee must not retain the object past the call. Plain copies through variables are followed by the check, but a reference that passes out through a call and comes back in another variable is not tracked; the generation stamp is the backstop for `GenRef` below, not for raw references.

### GenRef and the generation stamp

Every arena object carries the arena generation it was allocated in. `reset` bumps the generation, and block exit stamps each object with the invalid generation before resetting. A `GenRef<T>` taken inside the block therefore resolves to `null` after the block ends, even if the same address is handed out again:

```rnx
import { FrameArena } from "@std/alloc";

class Point {
    let x: Int;
    let y: Int;
    init(x: Int, y: Int) {
        this.x = x;
        this.y = y;
    }
}

class Holder {
    let g: GenRef<Point>;
    init(g: GenRef<Point>) { this.g = g; }
    fn getX(): Int {
        let v = this.g.get();
        if v == null { return -1; }
        return v.x;
    }
}

fn Main(): Int {
    let a = new FrameArena(4096);
    let heap = new Point(9, 9);
    let holder = new Holder(GenRef.of(heap));
    arena a {
        let p = new Point(1, 2);
        holder.g = GenRef.of(p);
        println!(holder.getX());
    }
    println!(holder.getX());
    return 0;
}
```

That prints `1`, then `-1`.

### Limitations

- Only class construction (`new SomeClass(...)`) allocates from the arena. Strings, arrays, closures, and enums keep their normal allocation.
- The destructor walk pops the arena's tracked list, so nesting two blocks on the same arena value resets the arena at the inner exit and invalidates outer objects allocated before the inner block. Use a separate `FrameArena` per nesting level.
- Escape checking follows plain variable copies, but not references that leave through a call and return in another variable. Do not retain frame objects in aliases that outlive the block.
- Passing a frame object to a callee is allowed on the borrow contract above. Nothing stops a callee from keeping the reference; after block exit the object is dead even though the pointer value still exists.
- Arena objects are immortal under ARC: retain and release counts on them do nothing. Lifetime is the block, not the count.
- Entering a block retains the arena object once and does not release that retain, so the arena object's destructor runs only when its last other reference goes away. Code that creates a fresh `FrameArena` per block in a long loop keeps those arenas (and their chunks) allocated until the references are otherwise released; call `destroy()` yourself when a block's arena is done.
- On freestanding targets an instance `FrameArena` is backed by the bump allocator, which never reuses blocks. Block exit still runs destructors and stamps generations, but the memory is not recycled.

## Summary

- A `FrameArena` hands out raw blocks by bumping a pointer in a preallocated chunk. There is no per-block free.
- `alloc(bytes, align)` returns an `Int` address or 0 on refusal. Blocks are uninitialized, so write before you read.
- `reset()` rewinds the arena and `destroy()` releases the chunks. Both invalidate every outstanding block.
- An instance arena belongs to one thread at a time.
- `installGlobalArena()` must be the first statement in `Main`. A late or repeated install stops the program.
- `#[GlobalAllocator]` on one class replaces the program allocator at entry. `alloc`/`free` must not allocate rnx values, must be thread-safe, and a 0 return from `alloc` crashes the program today.
- An `arena` block allocates class objects from a `FrameArena` until block exit, then runs destructors in reverse order, invalidates generations, and resets the arena. Frame objects may not escape the block.
- `globalReset()` is locked and safe to call from any thread, but it invalidates blocks other threads may still point at.

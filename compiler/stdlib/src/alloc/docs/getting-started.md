---
title: Getting started with @std/alloc
description: Allocate scratch blocks from an arena and release them in bulk.
section: Getting started
order: 10
---

# Getting started with @std/alloc

The module ships inside the compiler, so there is nothing to install. Import the class you need:

```rnx
import { FrameArena } from "@std/alloc";
```

## Copy this

Save it as `src/main.rnx` in a project, or paste it into the playground:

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

That prints `65 66`, then `true`, then `true`. The first two numbers are the bytes stored through the arena block. After `reset()` the same size and alignment give the same address back, because the first chunk starts over. After `destroy()` the arena refuses new blocks and `alloc` returns 0.

## What to know first

`alloc` returns a raw address as an `Int`. Turn it into a typed pointer with `Pointer.fromAddress` inside `unsafe`, and stay inside the byte count you asked for. `reset()` invalidates every block handed out so far, so copy out anything you still need before you call it. An instance arena is for one thread at a time.

For a whole program, `install_global_arena()` must be the first statement in `Main`, before anything allocates:

```rnx
import { install_global_arena } from "@std/alloc";

fn Main(): Int {
    install_global_arena();
    let s = "allocated from the global arena";
    println!(s.length());
    return 0;
}
```

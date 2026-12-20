# @std/alloc

Allocate scratch blocks from a bump arena and release them in bulk.

```rnx
import { FrameArena } from "@std/alloc";

fn Main(): Int {
    let scratch = new FrameArena(4096);
    let p = scratch.alloc(16, 8);
    unsafe {
        let b = Pointer.fromAddress<Byte>(p);
        b.write(65);
        println!(b.read());
    }
    scratch.reset();
    println!(scratch.alloc(16, 8) == p);
    return 0;
}
```

The `arena <expr> { ... }` block form allocates class objects from a `FrameArena` for the length of the block; see the overview.

Read the [overview](/docs/@std/alloc/overview) or open the [API reference](/docs/@std/alloc/api).

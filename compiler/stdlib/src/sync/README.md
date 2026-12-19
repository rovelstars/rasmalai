# @std/sync

Threads share through registry ids: a handle carries a number, and two handles built from the same id reach the same cell, queue, or lock. Reach for `@std/sync` when two threads must share that state.

```rnx
import { AtomicInt } from "@std/sync";

let counter = AtomicInt.byId(7);
counter.set(40);
counter.fetchAdd(2);
println!(counter.get());
```

Read the [overview](/docs/@std/sync/overview) or open the [API reference](/docs/@std/sync/api).

# @std/foundation

The core value types, results, iteration, and array and string helpers shared by every Rasmalai target.

```rnx
import { ArrayIter } from "@std/foundation";

let it = new ArrayIter<Int>([2, 4]);
println!(it.next() ?? 0);
println!([1, 2, 3].find((n: Int): Bool => n == 2) ?? -1);
```

Read the [overview](/docs/@std/foundation/overview) or open the [API reference](/docs/@std/foundation/api).

# @std/async

`Promise<T>` is the value an `async fn` returns and `await` settles: fulfillment carries a payload, rejection a string reason. Reach for it when work finishes later than the call that started it.

```rnx
import { Promise } from "@std/async";

async fn answer(): Promise<Int> {
    return 42;
}

fn Main(): Int {
    println!(answer().wait().unwrapOr(0));
    return 0;
}
```

Read the [overview](/docs/@std/async/overview) or open the [API reference](/docs/@std/async/api).

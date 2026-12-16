# @std/regex

Regular expressions over the native linear-time engine.

```rnx
import { Pattern } from "@std/regex";

let p = Pattern.compile("(?<id>\\d+)");
println!(p.isMatch("order 42"));
println!("order 42 shipped".search(p)?.groupNamed("id"));
```

Read the [overview](/docs/@std/regex/overview) or open the [API reference](/docs/@std/regex/api).

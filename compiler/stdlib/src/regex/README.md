# @std/regex

`Pattern.compile` builds an immutable pattern matched in linear time. Reach for it when the shape itself varies (character classes, quantifiers, groups); plain substring calls need no pattern and stay faster without one.

```rnx
import { Pattern } from "@std/regex";

let p = Pattern.compile("(?<id>\\d+)");
println!(p.isMatch("order 42"));
println!("order 42 shipped".search(p)?.groupNamed("id"));
```

Read the [overview](/docs/@std/regex/overview) or open the [API reference](/docs/@std/regex/api).

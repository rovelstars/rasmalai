# @std/freestanding

The ambient names for `x86_64-unknown-none` and `aarch64-unknown-none` targets, with no clock, console, or log packages.

```rnx
fn Main(): Int {
    let xs = [1, 2, 3];
    assert(xs.length() == 3, "len");
    return 0;
}
```

Read the [overview](/docs/@std/freestanding/overview) or open the [API reference](/docs/@std/freestanding/api).

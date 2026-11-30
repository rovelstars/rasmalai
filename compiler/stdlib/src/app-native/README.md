# @std/app-native

A small app that imports `taffy` 0.15 and `parley` 0.12 through `rust:` dependencies and calls them through generated wrappers. No C ABI wrapper crate is involved.

Build and run it with:

```text
rnx lock
rnx build
```

`src/main.rnx` uses two pieces of the GUI stack:

- Parley `layout::ClusterPath`: the generated constructor `new ClusterPath(line, run, cluster)` and the methods `lineIndex` and `runIndex`.
- Taffy `tree::CollapsibleMarginSet`: the generated static method `fromMargin` and the methods `collapseWithMargin` and `resolve`.

The generated bridge source calls these Rust functions directly:

```text
crate::parley::layout::ClusterPath::new(...)
crate::parley::layout::ClusterPath::line_index(...)
crate::taffy::tree::CollapsibleMarginSet::from_margin(...)
crate::taffy::tree::CollapsibleMarginSet::collapse_with_margin(...)
crate::taffy::tree::CollapsibleMarginSet::resolve(...)
```

The program checks the returned values and exits with code 0 only when the Rust calls returned the expected results.

The wrappers are generated into `.rnx-cache/rust-bridge/wrappers/`. Every generated file declares all module types and imports all generated native aliases, so a file is self-contained and cross-file imports do not create package cycles. Import from the module path, for example `parley/layout/ClusterPath`, not from the crate root. Generated names that collide with rnx builtins get a `Rust` suffix, so a Rust type named `Float` cannot shadow the scalar type.

See `docs/overview.md` for the full status and the remaining unsupported items.

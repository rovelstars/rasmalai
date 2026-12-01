# Rust interop vertical slice

This package is the first GUI code to call real Rust crates through the `rust:` dependency pipeline without a hand-written C ABI shim. It keeps the existing `@std/app` package untouched.

## What the test proves

The CLI test `compiler/cli/tests/app_native_rust_interop.rs` copies this package into a scratch directory, runs `rnx lock` and `rnx build` on the LLVM release path, and runs the resulting executable. It checks:

- `Project.config` declares `taffy` at 0.15 and `parley` at 0.12 as `rust:` dependencies and contains no `native:` dependency.
- `Project.deplock` contains no `cabi` package.
- Generated wrapper files for `layout/ClusterPath` and `tree/CollapsibleMarginSet` exist and contain the native imports for the called functions.
- The generated bridge source calls the five Rust functions listed in the package README.
- The executable exits with code 0 and prints `app-native interop ok`.

Constructing an opaque value, calling methods on it, reading scalar results, and checking those results in rnx all happen on the release path.

## Generator fixes made for this port

The first attempt with real crates exposed name and path bugs in the rustdoc to rnx lowering. These are fixed:

- rnx keywords coming from Rust names are escaped with a trailing underscore, so `new` becomes `new_` and parameters named `is` or `default` can be emitted.
- Float payload slots use `value.toBits()` instead of the nonexistent `Float.toBits(value)`.
- Native import aliases are made unique first inside a crate and then across crates with the dependency name as a suffix.
- Nested wrapper files declare only the types and native imports from their own Rust module. Root wrapper files keep the old behavior for compatibility.
- Free bridge exports use `this` instead of the Rust `self` parameter name, and paths from rustdoc no longer repeat `crate::`.
- Methods with a receiver that has no generated class, generic opaque types, and types referenced from `core`, `std`, or `alloc` are recorded as unsupported instead of emitting bridge code that cannot compile.
- By-value receivers are lifted with `std::ptr::read` instead of a direct move out of a raw pointer.

## What still blocks a full replacement of @std/app

`rnx lock` writes unsupported lists for both crates. The current counts are 218 items for parley and 311 for taffy. The reasons are:

- 384 methods have a receiver with no generated class. These are trait methods and methods on generic types. The generator needs trait and generic impl information from rustdoc JSON to emit them.
- 112 signatures need an explicit marshalling rule. These include builders such as `TreeBuilder`, `RangedBuilder`, and `StyleSet`, and the layout entry points used by a full app.
- 33 structs have fields that do not lower to scalar types.

Other limits shown by this port:

- Root wrapper files still redeclare every type in a crate. Importing `parley` and `taffy` roots together causes conflicts with builtin names such as `Range` and `Float` and duplicate C exports such as `clear`. Imports must use nested module paths.
- Text shaping entry points such as `parley::build` and `break_next` are not wrapped, so this package cannot replace `App.measureText` or paragraph layout yet.
- Taffy tree construction and `compute_layout` are not wrapped, so this package cannot replace `Tree` layout yet.

None of these blockers needed a new C ABI shim. The remaining work is in rustdoc JSON extraction and lowering, not in parsing Rust source text.

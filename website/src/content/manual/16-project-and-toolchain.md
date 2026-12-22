---
title: "Project and Toolchain"
description: "Project.config spec, modules, SemVer deps, testing, docs, and the rnx CLI."
section: "Toolchain and Diagnostics"
icon: "Terminal"
---

# Project and Toolchain

## Installation

One static binary, `rnx`, covers editing, running, testing, formatting, documenting, and shipping. Installation places `rnx` on `PATH`; `rnx --version` confirms the install and prints the build record after the `rnx <version>` first line: commit hash, build timestamp, install kind, executable path, standard library source, target triple, and backend versions. The `binary:` line names the running executable, and `stdlib:` names where `@std/*` packages come from: `registry cache`, an `RNX_VENDOR_DIR` override, or a source checkout that is auto-vendored.

Distributors building `rnx` for a managed install set two build-time variables. `RNX_INSTALLATION_MANAGED` carries the reason shown after `install: managed:`, for example how the package was installed and how to upgrade it; unset, the install reads `install: standalone`. `RNX_INSTALLATION_NO_TIMESTAMP` (any non-empty value) leaves the timestamp out, so the record reads `built: unknown`; it wins over `SOURCE_DATE_EPOCH` when both are set. Ordinary development builds leave the commit and timestamp at `unknown` and do not watch `.git`; set `RNX_EMBED_BUILD_INFO=1`, `RNX_RELEASE_BUILD=1`, or `SOURCE_DATE_EPOCH` when building a stamped artifact.

A binary built from a source checkout auto-selects `<checkout>/compiler/stdlib/src` for `rnx dev` when `RNX_VENDOR_DIR` is unset, so edits under development compile against the checkout instead of the registry cache. `stdlib:` in `rnx --version` shows that path. Builds made in CI, or with `RNX_RELEASE_BUILD` set, bake this fallback off; set `RNX_CHECKOUT_STDLIB=1` to force it on. Release artifacts therefore use the registry cache unless the machine running them also has the build checkout.

Scaffolding creates the manifest and entry file:

```sh
rnx init hello
cd hello
```

## Project.config

The manifest is an `.rnx` module exporting a default object. It declares package identity, entry points, and dependencies. `project` requires `name` and `version`; `engine` states the minimum toolchain requirement. An optional top-level `entries` object names the files: `main` defaults to `src/main.rnx`, `lib` names the library file, `cabi` names the C surface file, `docs` the guides folder, and `bins` maps tool names to files. The old `entry` and `edition` keys are rejected outright; there is no compatibility alias.

<!-- rnx-example: config-fragment complete manifest as written in a checkout; it lists two targets and aliases @std/prelude to a local ../uefi-prelude package, neither provided by the standalone checker project -->
```rnx
export default {
    project: {
        name: "colony",
        version: "0.4.0",
        engine: ">=0.4.0",
        targets: ["x86_64-unknown-linux-gnu", "aarch64-apple-darwin"]
    },
    entries: {
        main: "src/main.rnx"
    },
    registry: {
        url: "https://rasmalai.rovelstars.com",
        token_env: "RNX_TOKEN"
    },
    dependencies: {
        sqlite3: "^3.45.0",
        "@rovelstars/ui": "~1.2.0",
        physics_2d: { path: "../physics_2d" },
        physics: { git: "https://github.com/org/physics", tag: "v1.2.0" },
        zstd: { version: "1.5.5", url: "https://example.com/zstd.tar.gz", checksum: "sha256:..." },
        zlib: { native: "z", system: true },
        "@std/prelude": { alias: "@uefi/prelude" },
        "@uefi/prelude": { path: "../uefi-prelude" }
    },
    i18n: {
        base: "en-US",
        dir: "locales",
        format: "arb",
        missing: "fallback",
        embed: "auto"
    }
}
```

The optional `i18n` key declares the base locale, catalog directory, source
format, missing policy, and embedding mode. Locales are discovered from the
directory and filenames; there is no supported-locales array and no
import/export configuration. Tasks fetch and place catalogs, and the build
parses ARB, PO, XLIFF, ICU JSON, or CSV directly. There is no `rnx i18n`
subcommand. See `requirements/26_I18N.md` for the contract.

`entries.cabi` names the file whose `export fn` declarations form the C surface for `rnx build --lib`. Plain `fn` declarations and non-function declarations are package-visible and need no C signature; `export fn` is the C-ABI surface and is validated as such. `rnx check` reads the cabi file as a second root even when nothing imports it. Without a cabi entry, `rnx build --lib` uses `entries.lib`, then `entries.main`, and validates every export reachable from that entry, which is the behavior projects had before the cabi entry existed. See [Hardware and FFI](/manual/13-hardware-and-ffi) for the signature rules.

Manifests evaluate in a sandbox: top-level `const`, object and array spreads (`...deps`), ternaries, `switch` over the ambient `target` object (`target.os`, `target.arch`, `target.env`), and member access. Functions, loops, imports, and I/O are rejected with `E108`, including inside `profiles`. The exact allowed-versus-forbidden list lives in [Packages and Registries](/manual/18-packages-and-registries). Programs that need to read or write the same sandboxed format at runtime use [`@std/config`](/docs/@std/config/overview); it parses and renders the subset without a filesystem dependency. A conditional native dependency looks like this:

<!-- rnx-example: config -->
```rnx
const libs = {
    zlib: switch (target.os) {
        case "windows": { native: "zlibstatic", system: true }
        default: { native: "z", system: true }
    }
}

export default {
    project: { name: "colony", version: "0.4.0" },
    dependencies: {
        ...libs,
        gui: target.arch == "aarch64" ? { native: "gui_arm" } : { native: "gui_x86" }
    }
}
```

`target.*` reads the target selected for the operation. `rnx build --target <triple>` and `rnx lock --target <triple>` evaluate the manifest for that triple, so `target.os == "windows"` follows the triple being built or locked, not the machine running `rnx`. When no target is selected, the manifest evaluates for the host target: the single entry in `project.targets` when there is one, otherwise the host triple. `rnx check` and the language server validate the manifest for every built-in target, and a problem that only appears for one target is reported with that target's triple in the message.

Commands that edit a manifest keep the source text. `rnx add` inserts or replaces the one dependency entry it changes and leaves computed expressions, comments, and formatting in place. When the entry it must change is computed (for example `dependencies` is a `const` reference rather than an object literal), the command fails with `E108` and leaves the file untouched instead of rewriting it to plain values. The generated form is still used for a brand-new manifest from `rnx init`, and publishing removes the generated `tasks` and `bindgen` fields from the source text, keeping everything else as written.

### Profiles

The top-level `profiles` key holds build settings for one invocation. It is not called `env`, because `env` already means the target ABI environment (`target.env`) and the process environment. A manifest without `profiles` behaves as `default: {}`, so existing projects keep their current settings.

The accepted names are `default`, `dev`, `debug`, `release`, `bench`, `test`, `run`, `check`, and `repl`. `dev` is the `rnx dev` watcher. `debug` is `rnx build --debug`, which writes to `build/debug`. A mode profile overrides `default` field by field; there is no inheritance between named profiles.

These keys are accepted:

| Key | Values |
| --- | --- |
| `lto` | `off`, `thin`, `fat` |
| `opt_level` | `0` or `1` |
| `debug` | `true` or `false` |
| `jobs` | positive integer |
| `memory_cap` | non-negative integer byte count |
| `native_prefer` | `none`, `system`, `bundled`; `auto` is an alias for `none` |
| `diagnostics` | object with `backtrace` (`off`, `auto`, `on`, `full`), `max_frames`, and `max_frames_full` |

`diagnostics.backtrace` accepts `off`, `auto`, `on`, and `full`, with `max_frames` (default 8) and `max_frames_full` (default 64). It controls what an error trace prints; [Diagnostics Directory](/manual/17-diagnostics-directory) lists each mode.

Precedence, highest wins:

```
explicit CLI flag > process environment > profiles.<mode> > profiles.default > built-in
```

The environment variables in that order are `RNX_RUST_LTO`, `RNX_RUST_LTO_MODE`, `RNX_JOBS`, `RNX_MEMORY_CAP`, `RNX_PREFER_NATIVE`, and `RNX_BACKTRACE`. `RUST_BACKTRACE` stays Rust's own mechanism and does not control rnx traces. `RNX_DEV` is set by `rnx dev` and is not an override.

For backtraces the order is `--backtrace` > `RNX_BACKTRACE` > `profiles.<mode>` > `profiles.default` > built-in `auto`.

For example, this manifest builds the Rust bridge with thin LTO everywhere except in the watcher. Before, the settings came from environment variables at invocation time:

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "colony", version: "0.4.0" },
    entries: { main: "src/main.rnx" },
    dependencies: { serde: { rust: "1" } }
}
```

```sh
RNX_RUST_LTO_MODE=thin rnx build
RNX_RUST_LTO=0 rnx dev
```

After, the same behavior lives in the manifest:

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "colony", version: "0.4.0" },
    entries: { main: "src/main.rnx" },
    dependencies: { serde: { rust: "1" } },
    profiles: {
        default: { lto: "thin" },
        dev: { lto: "off" }
    }
}
```

`lto` selects the Rust bridge LTO mode only. It never enables LLVM ThinLTO for rnx codegen. The release, target, and toolchain gates still apply, so a config value cannot force bridge LTO where it was refused before. An unknown profile name, an unknown key, or a wrong value type fails with `E108` and the message lists the accepted values. The check is strict because a typo would otherwise change the binary and its cache key silently.

Resolved values feed the build stamp, toolchain parts, the link plan's toolchain string, and the bridge cache key, so a config change cannot serve a stale bridge. Only the root project manifest contributes profiles; dependency manifests are ignored, and profiles never change dependency resolution or `Project.deplock`. `rnx dev` does not watch `Project.config`, so restart it after editing the manifest.

### Target constraints

`project.targets` lists the built-in triples a package is meant to build for. The array is optional and each entry is validated when the manifest loads; an unknown triple fails as `E108` with the accepted list.

<!-- rnx-example: config -->
```rnx
export default {
    project: {
        name: "boot",
        version: "0.1.0",
        targets: ["x86_64-unknown-uefi"]
    }
}
```

Selection follows four rules:

- With `--target`, the triple must appear in `project.targets` when the list is not empty. A triple outside the list fails as `E108` and names both the request and the allowed list.
- Without `--target`, a single listed triple becomes the default.
- Without `--target`, more than one listed triple fails as `E108`. `rnx check` has no `--target` flag, so narrow `project.targets` to one entry (or leave it empty to use the host) before checking. `rnx build --target <triple>` selects one for a build, and `rnx lock --target <triple>` records an installed pack for that triple.
- An absent or empty list selects the host target.

The list is a compatibility guard, not the code generator. The built-in descriptor table still decides the object format, libc, loader, CPU baseline, and facilities. Run `rnx target list` to see the triples, tiers, object formats, facilities, and pack status; add `--json` for machine-readable output or `--tier 1` to filter. The descriptors are `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `x86_64-pc-windows-gnu`, `aarch64-apple-darwin`, `x86_64-apple-darwin`, `x86_64-unknown-uefi`, `wasm32-unknown-wasi`, `aarch64-unknown-none`, and `x86_64-unknown-none`. There is no JavaScript target.

### Required capabilities

A package can state which target facilities it needs with a top-level `capabilities` array. The accepted names are `alloc`, `console`, `clock`, `random`, `fs`, `net`, `threads`, `process`, `log`, and `firmware`; an unknown name fails as `E108`.

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "@acme/telemetry", version: "0.1.0" },
    capabilities: ["fs", "net"]
}
```

The descriptor for the active target supplies the other half of the check. Importing a package that requires a capability the target does not provide fails as `E108` naming the package, the missing capability, and the triple. For example, a package declaring `capabilities: ["fs"]` cannot be imported when `project.targets` selects `x86_64-unknown-uefi`, because UEFI provides `alloc`, `console`, `clock`, and `firmware` but not `fs`. The check runs for path, git, registry, alias, and `@std` imports. `permissions` is a separate security ceiling and does not satisfy this check.

### Patching sources and wrappers

`patch` overrides package sources and native wrapper libraries for a project. It is the
manifest equivalent of `RNX_VENDOR_DIR`, `PKG_CONFIG_PATH`, and `LD_LIBRARY_PATH`, so a
checkout or an example can point at local or remote builds without exports.

<!-- rnx-example: config-fragment complete manifest, but its patch paths point at a checkout layout (../../compiler/stdlib/src and ../../.rnx-cache/wrappers) that the standalone checker project does not contain -->
```rnx
export default {
    project: { name: "demo", version: "0.1.0" },
    entries: { main: "src/main.rnx" },
    patch: {
        vendor: { path: "../../compiler/stdlib/src" },
        wrappers: { path: "../../.rnx-cache/wrappers" }
    }
}
```

`patch.vendor` is a package tree. It accepts `path`, `git`, or `oci`:

- `path` resolves relative to the project root and accepts either
  `<root>/@std/<name>` or `<root>/<name>`.
- `git` needs exactly one of `rev`, `tag`, or `branch`. The checkout is cached
  under `.rnx-cache/patches/git/`.
- `oci` pulls an OCI artifact whose layer is a tar archive of the package tree.
  It is cached under `.rnx-cache/patches/oci/`.

`patch.wrappers` is a directory of native wrapper artifacts: `lib<name>.so` (or
`.a`) plus `<name>.pc`. It accepts `path`, `git`, or `oci`. The git form expects a
repository that already contains the built artifacts, because a wrapper is a
platform-specific binary. The OCI form is the natural remote form for prebuilt
wrappers and is selected by host OS and architecture. The generated `.pc` files
use `${pcfiledir}`, so a copied or extracted wrapper directory remains
relocatable.

`patch.vendor` wins over `RNX_VENDOR_DIR`, the project cache, the global cache,
and the registry. `patch.wrappers` adds the directory to `pkg-config` discovery
and to the AOT binary's runpath; `rnx run` also adds it to the runtime native
library search path. `RNX_VENDOR_DIR`, `PKG_CONFIG_PATH`, and
`LD_LIBRARY_PATH` remain explicit overrides.

Prefer relative paths in a committed manifest. A machine-specific absolute path
belongs in a local copy of `Project.config`, not in the published package.

## SemVer comparators

Version requirements follow SemVer 2.0: `^1.2.0` permits compatible minor and patch changes; `~1.2.0` permits patch-level changes only; a bare version pins exactly; ranges combine comparators. A git dependency pins exactly one of `rev`, `tag`, or `branch` (`rev` holding a branch name is rejected). A `path` entry is a local checkout; git checkouts cache under `.rnx-cache/cache/git/`; a `.vendor/<pkg>/` directory wins over the network, for git and registry dependencies alike (see [Packages and Registries](/manual/18-packages-and-registries)). `RNX_VENDOR_DIR` adds one extra override lookup directory. The token never lives in the manifest: `token_env` names the environment variable, and `ca_cert` pins a corporate root CA.

`rnx add <name>` resolves the latest stable version from the configured registry and records it as `^<version>`; `rnx add <name>@<range>` records the given range verbatim (`*`, `latest`, `X.Y.Z`, `^`, `~`, `>=`). The lockfile pins the resolved version digest, never the range or a tag name. `rnx add <name> --path <dir>` keeps the local flow: the directory is recorded as a `path` entry.

An alias points one package name at another package: `{ alias: "@uefi/prelude" }`. The target may be declared in the same `dependencies` table, which wins, or pinned inline with `version: "0.2.2"`, which fetches it from the registry. Without either, the locked version is used and a missing pin fails as `E115`. `alias` cannot combine with another source key. Chains are allowed up to 16 links, and a cycle fails as `E108` with the full chain. See [Packages and Registries](/manual/18-packages-and-registries) for the worked example and the lock representation.

## Rust dependencies

A `rust:` entry names a Rust crate. Cargo resolves versions, features, git sources, build scripts, and the minimum supported Rust version when rnx builds a bridge locally. rnx generates a bridge project under `.rnx-cache/rust-bridge/<key>/` and asks Cargo for its graph. The resolved graph is committed in `Project.deplock`; no wrapper source is committed. A digest-pinned prebuilt bridge can replace the local Cargo build, as described below.

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: {
        wgpu: { rust: "0.20", features: ["trace"] },
        parley: { rust: { git: "https://github.com/linebender/parley", rev: "abc123" } },
        serde: { rust: "1", package: "serde_crate", default_features: false }
    }
}
```

A string `rust` value is a crates.io version. The table form accepts `version`, `git` with optional `rev`, `registry`, and `path`. `registry` names a Cargo registry already configured in `~/.cargo/config.toml`. A `path` points at a directory inside the package that declares the dependency; it must be relative and must not contain `..`, and it cannot combine with `version`, `git`, or `registry`. Imported packages resolve their own paths against their own root, not against the consumer. `package` gives the Cargo crate name when it differs from the rnx name. `features` adds Cargo features, and `default_features: false` turns off crate defaults. A git or path entry has no `version`, and `link: "dynamic"` is rejected because Rust source entries link statically. Concrete Rust type tuples are inferred from rustdoc JSON: default type parameters and trait bounds whose implementor is named in the crate. A method whose trait bound names one concrete target, such as `P: Into<Position>`, instantiates from that target instead of from a global tuple. A project cannot declare them by hand; an old `monomorphs` field is rejected with an error. `scale` with `["f64"]` becomes `scaleF64` on the rnx side and `rnx_<package>_scaleF64` in the bridge. Trait bounds are resolved by Rust.

`rnx lock` writes the resolved Cargo graph into the `rust` section of `Project.deplock`: package names, versions, sources, checksums, features, the `Cargo.lock` digest, the rustc version, and the LLVM version. A path dependency records its relative path as the source, for example `source: "path:wrappers/cpu"`. A declaration change without a new lock fails verification with `E108`. The generated bridge manifest contains the resolved absolute directory, but no absolute machine path is written to a tracked file.

Cross-language inlining requires the same LLVM version on both sides. rnx compares `rustc -vV` with its own LLVM when locking. A mismatch prints a warning and selects a native-archive bridge, where calls stay out of line. `RNX_STRICT_RUST_LLVM=1` turns that warning into an error. rnx's runtime remains written in Rust for now, and two Rust runtimes in the final image are accepted; the runtime rewrite is future work.

`rnx build` compiles the bridge with Cargo into a staticlib and cdylib and generates C ABI exports from rustdoc JSON for public functions. On release x86_64-Linux-glibc builds where rustc's LLVM matches rnx's LLVM, rnx emits its own code as bitcode, builds the bridge with `-Clinker-plugin-lto`, and links both with rust-lld using LLVM LTO. Otherwise rnx links a native archive through its in-house linker; Rust symbols other than the generated exports are internalized so the bridge's std does not collide with rnx's runtime. `RNX_RUST_LTO=0` forces the native path. `RNX_RUST_LTO_MODE=fat` selects fat LTO instead of the default thin LTO. Both variables sit below explicit flags in the precedence under [Profiles](#profiles), where the same choice is available as `profiles.<mode>.lto`. The bridge uses Rust's own allocator, so the two Rust runtimes do not share allocator ownership and ThinLTO is safe. The bridge forwards panics to `rnx_panic`.

### Prebuilt Rust bridges

A bridge can be delivered as a digest-pinned OCI artifact. Declare the bare repository ref in `Project.config`:

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "app", version: "0.1.0" },
    rustBridgeArtifacts: "ghcr.io/org/rust-bridge",
    dependencies: { itoa: { rust: "1" } }
}
```

After publishing, run `rnx lock --pin-bridge <digest>` to write the index digest into `rust.artifactDigest` in `Project.deplock`. On the next build rnx checks the local cache first, then fetches the index by that digest, selects the layer set by full target triple, and verifies every manifest and blob hash. A matching artifact supplies the static archive, the dev shared library, and the generated wrappers. No local `cargo` or `rustc` is needed. If the recorded rustc version, LLVM version, request set, lock digest, or surface digests differ, rnx prints a notice and builds the bridge locally instead. The CLI and JIT paths do not need a system LLVM install; released binaries bundle it.

Bridge indexes carry one manifest per target and four layers per target: `librnx_rust_bridge.a`, `librnx_rust_bridge.so`, `wrappers.tar.gz`, and `bridge.json`. The annotations are `kind=binary`, `role=rust-bridge`, the full target triple, a generator string, an upstream request/lock digest, and a target-independent graph digest used to reject mixed builds.

Publishers stage and publish with these commands:

```sh
rnx publish bridge --stage-only --target x86_64-unknown-linux-gnu
rnx publish bridge --repo ghcr.io/org/rust-bridge
rnx lock --pin-bridge <digest printed by publish bridge>
rnx publish bridge --verify-only ./bridge-index
```

`rnx publish bridge --stage-only` builds the canonical release bridge for one target and stages the four layers. `rnx publish bridge` stages any target that is not already staged, assembles and verifies the index, then pushes it. It requires one complete layer set for each of the five v1 targets; `--allow-partial` publishes only the staged targets and is for local testing only, and `--target` stages and publishes only that one target. It accepts `--push-url`, `--token`, and `--username`, or the matching `RNX_OCI_PUSH_*` environment variables. `--dry-run` writes the assembled index under `.rnx-cache/publish-bridge/index/` instead of pushing, and `--pin` records the resulting index digest in this project's `Project.deplock`. `rnx publish bridge --verify-only <dir>` needs `index.json` and `digest.txt` in that directory and checks the index offline; `--target` checks one target. The CI farm builds and verifies every target, publishes the index to `ghcr.io/rovelstars/rnx-bridge`, and makes that image public. The publish step reports the index digest, which consumers record with `rnx lock --pin-bridge`.

rustdoc JSON supplies the public surface and inline doc comments. Function and method names convert to camelCase, types to PascalCase, and monomorphizations get deterministic suffixes on bridge symbols and free functions. The monomorph set is inferred from rustdoc JSON before wrappers are generated, so no manual declaration is needed. `rnx build` then emits C exports only for the native symbols the compiled program calls, which keeps the generated bridge shim small. All bridge builds share one global Cargo target directory, so upstream crates compile once per machine and only the shim changes when a program uses a different set of Rust calls. Generic opaque classes are different: when more than one monomorph is available, rnx generates one generic class and the call site picks the monomorph from the argument types. Generated wrapper files are content-addressed in the global cache: generic surfaces under `~/.cache/rnx/bridge-surfaces/<digest>/` and per-build namespaces under `~/.cache/rnx/bridge-builds/<digest>/`. The project cache holds a `wrapper-layout` marker at `.rnx-cache/rust-bridge/<key>/wrapper-layout` that records which build digest that key uses; `Project.deplock` records the surface digests. An import of a `rust:` dependency name resolves to its thin shim in `bridge-builds/<digest>/`, which re-exports from the merged `bridge.rnx` for that digest. The raw per-module fragments in `bridge-wrappers/<digest>/` are not valid modules on their own, because they call names declared in sibling modules. `rnx lock` marks every declared `rust:` dependency as used, so adding a dependency after lock still gives `rnx build` a shim to resolve. So `import { addNumbers } from "probe"` calls the Rust function directly.

When several Rust dependencies are declared, wrappers resolve types against a workspace registry built before lowering. A type from a sibling crate uses that crate's canonical wrapper name, and a struct from another crate whose fields cannot lower becomes an opaque handle instead of dropping the call. A function argument written `impl Trait` in Rust binds to the generated foreign-trait adapter when the trait is known. Declared crates lower in dependency order, so the owner of a type is processed before crates that borrow it. Value structs and enums are borrowed by canonical name too: `vello` uses `WgpuTextureAspect` and `WgpuTexelCopyTextureInfoTexture` from `wgpu` instead of local lookalikes, and those borrowed values keep their struct and enum layouts. Generic struct instantiations are collected across all declared crates, so a `Holder<SiblingOpaque>` used in one wrapper registers its shape in the crate that owns `Holder`. A `Box<T>` argument crosses as `T`, an `Option<&T>` return crosses as a nullable copy of `T`, and foreign-trait callback methods can return tagged payloads through the shared out-slot buffer. An opaque with `Deref<Target = [T]>` exposes `asSlice()` returning a typed byte view plus `close()` for eager release; a `Default` impl generates `default()`. Borrowed handles passed to foreign-trait callbacks arrive as typed wrappers whose handles are cleared when the callback returns. A value struct whose Rust type implements `Default` gets a `default<Name>()` constructor that calls the upstream `Default::default()` and decodes the result, so descriptors can be created in one call. A class used in a wrapper body is declared in that wrapper's group, including bitflags iterators whose owning group is the shared `bitflags::iter::Iter` path. When a struct and an enum share a Rust name, the enum keeps a qualified wrapper name so its variants and type annotations resolve to one declaration; `dpi::Size` becomes `SizeDpi` rather than colliding with `kurbo::Size`. Opaque handles in consumed collections are cleared after the native call so a Rust function that takes ownership does not get dropped twice. Callback payload writes into raw slot buffers are grouped inside one `unsafe` block in the generated Rust trampoline. Relocations into skipped Rust sections resolve to zero so the bridge links. Imported aliases are renamed by whole identifier in one pass, so `rustBufferSlice` does not cascade into `rustBufferSliceBuffer` and a short alias does not rewrite the middle of a native symbol name. These rules keep the same Rust value from getting two different rnx identities in different wrappers. A value struct borrowed from another crate keeps the owner's canonical name only when all of its field types resolve in the borrowing wrapper. A re-exported struct whose field enums are not borrowed as values stays an opaque handle, so a foreign-trait callback still takes a handle for it. A borrowed value enum does the same for its payload types: opaque payloads borrow transitively, so the borrowing wrapper encodes the owner's enum with the owner's payload handles instead of minting local lookalike classes. Switch defaults for tuple payloads construct the named `Tuple_` struct rather than a tuple literal. The wrapper uses native FFI and raw memory, so the project must approve `c-ffi:<library>` for the native libraries it calls and `raw-pointers`; `rnx lock` records both capabilities for a package with Rust dependencies.

Public Rust records and fieldless enums become rnx types in the generated wrapper. A struct with all public fields becomes an rnx `struct` with the same fields and types, and a call passes those fields as separate values. This snippet assumes a `shapes` crate declared as a `rust:` dependency in `Project.config`, with its wrapper generated by `rnx lock`:

A parameter or receiver typed as a reference to a generated value struct copies the fields into ABI slots and passes a reference to the rebuilt Rust value. Methods on bitflags-style structs, such as `ModifiersState::control_key`, are callable without an ABI change. A bitflags tuple struct with one integer field and public flag constants lowers to `Int`. Each flag becomes a static function that calls the Rust constant's `bits()`, and values are rebuilt with `from_bits_truncate`. The integer width comes from the wrapped field, so the bridge does not store flag values.

Generic instances use a structured key made from the crate, the definition path, and each type argument. An argument such as `Option<T>` or `&[T]` contributes its full shape, so `Point<Option<f32>>` and a class named `Point` cannot collide. The suffix on generated names follows the same rule.

bitflags iterator results generate specialized classes such as `IterModifiersState`, with a qualified generic argument and a distinct destroy export. A `String` field in a public Rust record crosses as one buffer slot, matching the string rule for parameters and results. An `Option<T>` field crosses as two plain integer slots, a tag and payload bits, when `T` fits in one slot. A fieldless enum payload converts from its tag, so an optional key state or similar value needs no byte buffer.

Named types from `std`, `core`, and `alloc`, and crate-root re-exports from other crates, become opaque handles with a generated destroy export. The generator finds them in fields and enum payloads as well as function signatures. Rustdoc records the definition path of an item, which may pass through a private module. The parser walks the public re-exports in the rustdoc index and uses the shortest public path for generated Rust paths, including casts and free function calls. A type re-exported at the crate root is named as `crate::<crate>::<Name>`, and a function re-exported from a private module keeps its public module path, for example `crate::wgpu::util::is_browser_webgpu_supported`. Dotted wrapper paths for types with no public re-export stay as they were. `Option<T>` with an opaque, enum, or value-struct `T` crosses as a nullable class with a tag and a handle, and uses the existing tagged encoding in payloads. A public type with private fields becomes an opaque class, so monitor and video-mode handles are callable from rnx. Enum variants whose payload has no rnx shape are dropped from the generated type and handled by a catch-all arm, which keeps methods returning platform-specific errors usable. Rustdoc default type arguments are applied to bare generics in fields, so `Key<Str = SmolStr>` lowers with `smol_str::SmolStr`.

A `rust:` dependency with `main_class: "Type"` generates a concrete-owner class when that type's constructor sits on an impl with concrete type arguments. For example `winit: { rust: "0.30", main_class: "EventLoopBuilder" }` produces `EventLoopBuilderUnit`, which calls `EventLoopBuilder::<()>::new()`. Import it under a local alias:

<!-- rnx-example: host-example EventLoopBuilderUnit is generated by rnx lock for the winit rust: dependency; the generated wrapper is not built here -->
```rnx
import { EventLoopBuilderUnit as winit } from "winit"

let builder = new winit()
```

The generated class also carries the type's methods, including `build()`, called with the configured owner arguments. Changing `main_class` changes the request descriptor and rebuilds the bridge. Without it, a `Self` result whose owner has concrete generic arguments is still reported as unsupported.

When a dependency re-exports an external type under its own public path, declare it with `opaquePaths`. The key is the Rust type name used in signatures and the value is a path the generated bridge can compile:

<!-- rnx-example: config-fragment single vello_cpu dependencies entry, not a complete Project.config -->
```rnx
vello_cpu: { rust: "0.4", opaquePaths: { Rect: "crate::vello_cpu::kurbo::Rect" } }
```

Each entry becomes an opaque rnx class with one `Int` handle and a destroy export, with no new runtime dispatch. Changing the map rebuilds the bridge. Do not use a private module path, because the generated crate cannot name it.

When rustdoc does not include the definition of an external type, the class only has `wrap(handle)`. Add `opaqueConstructors` to expose a named Rust constructor on that class:

<!-- rnx-example: config-fragment single vello_cpu dependencies entry, not a complete Project.config -->
```rnx
vello_cpu: {
    rust: "0.4",
    opaquePaths: { Rect: "crate::vello_cpu::Rect" },
    opaqueConstructors: { Rect: { new: "fn(x0: f64, y0: f64, x1: f64, y1: f64) -> Self" } }
}
```

`Self` means the opaque type, so `Rect.create(0.0, 0.0, 100.0, 100.0)` calls `vello_cpu::Rect::new` through a generated `extern "C"` export and wraps the boxed value. Parameters can be `f64` (`Float`), `i64`, `u8`, `u16`, or `usize` (`Int`), and `bool` (`Bool`). A parameter can also name a concrete handle type followed by `as Box<dyn Trait>`, as in `fn(display: OwnedDisplayHandle as Box<dyn HasDisplayHandle>) -> Self`: the caller passes that concrete handle and the export boxes it as the trait object the Rust constructor expects. Auto traits and a lifetime bound can be included after the trait, as in `Box<dyn HasDisplayHandle + Send + 'static>`. Two non-auto traits in one `dyn` are rejected when the manifest is read. A `&mut [u8]` parameter crosses as `UInt8View`. The export lifts it with `from_raw_parts_mut` using the view's data handle and byte length, so the Rust constructor writes into the caller's buffer. An immutable `&[u8]` parameter is rejected. Other types are rejected when the project manifest is read. The type must also appear in `opaquePaths`. A manifest key named `new` generates a `create` method because `new` is reserved in rnx. Adding or changing a constructor rebuilds the bridge.

A constructor may return `Option<Self>` instead of `Self`. The export returns `0` for `None`, a boxed handle for `Some(value)`, and the generated static method returns a nullable class:

<!-- rnx-example: config-fragment single tiny_skia dependencies entry, not a complete Project.config -->
```rnx
tiny_skia: {
    rust: "0.4",
    opaquePaths: { PixmapMut: "crate::tiny_skia::PixmapMut" },
    opaqueConstructors: { PixmapMut: { new: "fn(width: u16, height: u16, buf: &mut [u8]) -> Option<Self>" } }
}
```

<!-- rnx-example: host-example PixmapMut is generated by rnx lock for the tiny_skia rust: dependency; the generated wrapper is not built here -->
```rnx
import { ByteBuffer, UInt8View } from "@std/bytes"
import { PixmapMut } from "tiny_skia"

let buffer = ByteBuffer.allocate(640 * 480 * 4)
let pixmap = PixmapMut.create(640, 480, UInt8View.wrap(buffer))
if pixmap != null { println!("pixmap ready") }
```

Rust lifetimes disappear at the integer handle boundary, so the generated class keeps each constructor buffer alive on its own. It stores the view in an instance field named `__buf0` for the first buffer, `__buf1` for the next, and `init` assigns that field when the object is built. The view retains the underlying allocation, and rnx releases object fields only after `deinit` drops the Rust value. That order keeps the buffer valid for every call on the handle. Nothing is copied at construction: the export borrows the buffer and the Rust constructor writes into it. `wrap(handle)` still takes a plain handle and builds an instance with no retained buffer, for values returned from other Rust calls.

Use `opaqueMethods` to call inherent or conversion functions on those external types. The key has the same two-level shape as `opaqueConstructors`. A signature starts with `&self` or `&mut self`, or has no receiver for a conversion function:

<!-- rnx-example: config-fragment single vello_cpu dependencies entry, not a complete Project.config -->
```rnx
vello_cpu: {
    rust: "0.4",
    opaquePaths: {
        BezPath: "crate::vello_cpu::kurbo::BezPath",
        RoundedRect: "crate::vello_cpu::kurbo::RoundedRect",
        Color: "crate::vello_cpu::peniko::Color",
        PaintType: "crate::vello_cpu::peniko::PaintType"
    },
    opaqueMethods: {
        BezPath: {
            moveTo: "fn(&mut self, x: f64, y: f64)",
            lineTo: "fn(&mut self, x: f64, y: f64)",
            closePath: "fn(&mut self)"
        },
        RoundedRect: { toPath: "fn(&self, tolerance: f64) -> BezPath" },
        PaintType: { fromColor: "fn(color: Color) -> Self" }
    }
}
```

Parameters are the constructor scalars plus `u32`, or names of types also declared in `opaquePaths`. Results are `Void` when omitted, `Self`, or another declared opaque type. Other forms are rejected when the manifest is read. The type that owns the method and any parameter or result type must appear in `opaquePaths`.

Rust borrows the receiver from the handle with `&mut *(handle as *mut T)` or `&*(handle as *const T)`. It never frees a caller's handle. An opaque parameter is borrowed the same way and copied into a Rust value, so it must be `Copy`. An instance method with two scalar parameters passes them as one `(x, y)` tuple, which is how kurbo point arguments are declared. A `fromX` conversion calls `<owner>::from(value)`, and `toPath` calls the fully qualified `Shape::to_path` for the result type. An opaque result is boxed with `Box::into_raw` and returned as a handle.

The methods are generated on the opaque class. A `&mut self` void method returns `this`; other void methods return `Void`. Opaque results return `wrap(handle)`. Changing `opaqueMethods` changes the request descriptor and rebuilds the bridge.

A method signature may end with `= <call>` to name the Rust function to call instead of a method with the declared name, as the existing `fromX` conversions do. If the call text contains `{self}` or `{0}`, `{1}`, and so on, it is a template instead of a path: `{self}` stands for the receiver value and each numbered placeholder stands for that parameter's lifted Rust expression. A template can therefore assign a field, for example `"fn(&mut self, backends: u32) -> Void = \{self}.backends = wgpu_types::Backends::from_bits_truncate(\{0})"` (braces are escaped in the config file because rnx strings interpolate them). Templates are expressions, so a field assignment ends with the usual `;` handling of a void method call.

Foreign-trait callbacks pass borrowed opaque values as typed wrapper parameters. A named callback parameter that resolves to an opaque also becomes a typed wrapper when Rust passes it by value, so a winit handler can take `WindowId` and `WindowEvent` instead of raw `Int` addresses. Declare those types through `opaquePaths` when rustdoc has no handle class for them. The adapter wraps each raw handle, calls the rnx callback, then zeroes the wrapper handle so a borrow cannot outlive the callback.

An optional struct field whose payload needs several slots also uses the `T?` null check: the wrapper writes a tag and a slot buffer only when the field is non-null, and the bridge lifts it with `if tag == 0 { None } else { Some(...) }`. No synthetic `Option` enum switch is emitted for such fields.
A constructor whose Rust result is `Result<Self, E>` or `Option<Self>` is emitted as `static fn create(...)` when it cannot become an `init(...)`. Such a constructor is no longer skipped just because it is fallible. Foreign-trait callbacks omit `()` parameters from their rnx signature; the FFI trampoline still receives the dummy slot and drops it before invoking the callback.
Optional values stay in the rnx `T?` shape through generated wrappers. A nullable field or payload uses `if value != null` and accesses the value inside that branch; no `Option<T>` enum tag is read from a `null`. Callback adapter classes set `this.handle` after the full `create` call, and `wrap(handle)` rebuilds the adapter with no-op callbacks before adopting the handle.
To share window handles across crates, declare the owning crate itself, for example `raw_window_handle: { rust: "0.6", package: "raw-window-handle" }`. Borrowing crates such as `winit` and `wgpu` then use the same handle classes through `opaquePaths`, and `asRaw()` is emitted once by the owner.
External types referenced only by trait-impl methods are imported as well. A foreign trait impl is emitted when its owner already has an opaque class and a method returns a `Result` over a named external handle type, which makes `windowHandle()` and `displayHandle()` available. Declare the owner and handle types with `opaquePaths` when rustdoc gives them no class of their own. Inherent methods of promoted external opaque classes are not merged yet, so `WindowHandle::asRaw()` is still outside the wrapper.

An associated function with several `impl Trait` callback parameters is emitted when each trait has an adapter. If one trait method has a payload that does not lower, that method is skipped and reported in `<module>.unsupported.md`; the adapter and its other methods are still generated. A function whose adapter cannot be generated is reported instead of being dropped silently.

A parameter written `impl A + B` binds to one adapter class that implements both traits, and a generic parameter with several bounds (such as `H: Handler + Logger`) binds the same way. When a trait has supertraits, the adapter also implements each supertrait, so `impl Sub` works when `Sub: Super`. A call-site concrete type is used instead when rnx code passes one unique type and the generator can see that it implements every bound. A trait object with two non-auto traits (`dyn A + B`) is reported as unsupported, because Rust does not allow that shape. An `impl Trait` return type is also reported, since Rust hides the concrete type and there is no rnx value to wrap it in.

A generic enum keeps a variant field that mentions its type parameter when the field's rnx type is built only from type parameters and declared types. `Option<T>` becomes `T?`, so `PollType<T>` declares both `Poll` and `Wait(T?, ...)`. When a type alias in the crate names an external enum, the generator imports the enum under the alias name, so `Device.poll` takes a value enum. A generated method named `poll` is exposed as `pollNative` in rnx because plain `poll` is a runtime intrinsic.

The generator reports four kinds of API as unsupported instead of guessing a wrapper: a generic impl with no concrete binding from rustdoc defaults or an rnx call site, such as `EventLoop::run`; a trait object or trait method whose payload has no rnx shape, such as `ApplicationHandler::new_events`; an external type whose definition path is not publicly re-exported by the dependency, such as `kurbo::rect::Rect` reached through `vello_cpu`; and a crate-specific trait bound with no identified implementor. An opaque type that cannot be named in the generated crate is also reported in `<module>.unsupported.md`. Unbound generic parameters, unbound lifetimes, and type aliases that need a concrete target get a reason naming the type and the missing binding, and no `extern "C"` destroy function is emitted for them. Bind the missing type at a call site, expose the type through a public Rust re-export or adapter, or implement the trait in Rust and expose scalar methods. `@std/app` uses the last option for winit events.

<!-- rnx-example: host-example area and Size come from the shapes rust: dependency wrapper generated by rnx lock; it is not built here -->
```rnx
import { area, Size } from "shapes"

let size = Size(2.0, 3.0)
println!(area(size))
```

A fieldless enum becomes an rnx `enum`, so `Axis.X` and `Axis.Y` are passed to and returned from Rust directly. Generated declarations live in the wrapper file for their Rust module. Functions that take or return these types are plain rnx functions with an `export` list, since the generated types are not C-ABI scalars.

A struct whose fields are not all public has no value shape on the rnx side. Instead the generator emits a class that holds one `Int` handle to a Rust value on the heap. A function that returns such a type becomes a factory returning an instance of that class. Inherent methods become methods on the class, and the first argument of each generated C call is the handle from `this.handle`. The class has a `deinit` that calls a generated destroy export, which drops the heap value through `Box::from_raw`. Treat the handle as owned by the rnx object: do not copy it into another wrapper, and do not keep it after the object is released. A Rust `Drop` implementation runs when the wrapper is released.

Inherent impls whose generic parameters are lifetimes and type parameters also produce classes. Lifetimes disappear from the rnx name and become `'static` in the generated Rust type path. When the monomorph set has one matching tuple, the generator emits one concrete class with no suffix. When it has more than one, it emits one generic class named after the Rust type. When inference supplies both `i32` and `f64`, a type `Threshold<'a, T>` becomes `Threshold<T>`. It also emits one specialized concrete class for each monomorph whose type positions map to distinct declared rnx type names. Those classes append the declared name to the facade, for example `ThresholdInt32` and `ThresholdFloat`, and carry an internal `RustSpecialization` tag. The compiler selects only tagged classes, so a hand-written class cannot be mistaken for a generated specialization. Methods that need a type parameter with no matching monomorph go to `<module>.unsupported.md` with the name of the type parameter instead of producing a wrapper that cannot compile. Trait methods are read from rustdoc JSON when the trait is defined in the same crate, the impl names a concrete self type with no type parameters, and that type has a generated class. The `Default` trait is the one external trait read here: its `default` method becomes `default_()` on the class when the impl has no lifetimes. The bridge calls trait methods through the concrete impl path, for example `<crate::probe::Counter as probe::Describe>::describe`. Blanket impls, external traits, and trait methods whose self type has no generated class stay out of the wrapper rather than adding broken calls.

The compiler binds the type parameter from the declared rnx type name, not from the lowered scalar slot. It reads explicit type arguments first, then the type on an annotated local, then constructor argument types. `new Threshold<Int32>(5)` selects the i32 class, `new Threshold<Int64>(7)` and `new Threshold(7)` select the i64 class, and a plain integer literal means `Int`, which is `Int64`. All integer names share the `I64` or `U64` slot, so the concrete class still uses the shared signature and casts at the bridge call. The specialized constructor calls one bridge symbol, and its methods have concrete signatures, so results can be used directly. This snippet assumes `probe` is a `rust:` dependency whose wrapper `rnx lock` has generated:

<!-- rnx-example: host-example Threshold is generated by rnx lock for the probe rust: dependency; the generated wrapper is not built here -->
```rnx
import { Threshold } from "probe/Threshold"

let value = new Threshold(5)
if value.get() != 5 { return 1 }
```

Code without a known binding uses the generic class. Its constructor uses `is` checks on the arguments to set a tag, and each method dispatches on that tag to the right bridge symbol. A method result returned through a type parameter is erased to `Any` there, so bind it to an explicit type before arithmetic or comparison. This snippet continues from the previous one with `Threshold` in scope:

<!-- rnx-example: fragment continues the previous Threshold snippet with Threshold already in scope -->
```rnx
let value = new Threshold(5)
let base: Int = value.get()
if base != 5 { return 1 }
```

An annotated local keeps the binding. `let t: Threshold<Int> = new Threshold(5)` uses the specialized class for the construction and for later method calls. A generated function whose Rust return type has a known monomorph also returns the specialized class, so `let t = makeThreshold(5)` has concrete method signatures without an annotation. The erased facade stays for values whose binding is not known at compile time. It still keeps `wrap(handle, tag)`, and its `is` checks cannot tell `i32` from `i64` because both are `Int` slots. Give an explicit type argument or call a generated monomorphized function when that distinction matters.

Several limits remain. Monomorphs with the same declared rnx type name, such as `i64` and `isize`, are written to `<module>.unsupported.md`, reported with `W110`, and keep only the erased facade. `W109` covers allowed cycles that are never cleared. Type parameters that do not map to a supported rnx scalar are recorded there as well. The erased facade decides which arguments are type parameters from the rustdoc type data, so a plain `Int` parameter is no longer mistaken for an `Int` type parameter just because both lower to the same slot. Selection applies to generated interop classes and to bridge functions with a known Rust monomorph. Generic classes and generic method bodies written in rnx source keep their erased bodies; full monomorphization of rnx source is out of scope for this generator.

An enum whose variants carry fields becomes an rnx enum with the same payload types. The C ABI uses a tag plus one slot per payload position. Results do the same with the two variants `Ok` and `Err`, and map to rnx `Result<T, E>`. Payloads that are scalars, numeric buffer views, opaque handles, or strings keep their shape through the call. A nested `Result` payload is flattened into consecutive slots: the inner tag comes first, followed by the inner payload slots. The bridge writes both levels into the same `ByteBuffer` that carries the outer result, and the wrapper reads the inner tag before it builds the inner value. A tagged parameter can only carry payloads that fit one slot, so a nested `Result` on the way into Rust is written to `<module>.unsupported.md` with the same dedicated bridge warning. A struct whose public fields are scalars, numeric views, opaque handles, fieldless and payload enums, or nested value structs becomes an rnx `struct` with those fields. An enum field uses its tag and payload slots, a nested value struct uses its own fields and slots, and generic struct fields are substituted with the type arguments seen at the call site. Other field types, such as `Option<T>`, are reported as unsupported with the field name and its type. Generated wrapper files declare the types and native aliases they use, so a wrapper that refers to an opaque class from another Rust module stays self-contained and does not need an import that would create a package cycle.

`String` arguments cross as UTF-8 bytes. The wrapper builds a `ByteBuffer` from the rnx string and passes its data address and byte length to the bridge, which builds a Rust `&str` from those bytes. A `String` return is copied into a fresh byte buffer; the wrapper wraps that handle in a `ByteBuffer` and reads it back as a string. Both sides copy, since neither owns the other's string layout. No new runtime builtin is needed for this path.

An `async fn` is imported as an rnx function returning `Promise<T>`, so callers use `await importedFn(...)`. The generated bridge boxes the Rust future and registers a poll task with the rnx scheduler. The runtime wakes that task through a `Waker`, so a pending future parks instead of spinning and needs no thread per call. A rejection or panic becomes a rejected promise, and `Promise.cancel(reason)` drops the future. Setting `"async": "block"` on the dependency keeps the older blocking shim for programs that still need it. See [Concurrency](/manual/14-concurrency-and-threads) for rnx's own async model.

A Rust panic in an async call is captured into an 80-byte error record with the message, location, and backtrace, plus an integer handle. The handle travels through the scheduler into `Promise.rejectForeign`. The rejection reason stays a `String`, `Promise.wait()` still returns `Result<T, String>`, and first settlement still wins. A caught rejection keeps the original string and shows no native frames. An unhandled rejected await reaches the uncaught trace, where native frames are tagged `[native]`. AOT prints the uncaught message plus native frames from the runtime table.

Sync calls keep the current abort path. The internal `native_trace` bridge flag defaults to off and is not a `Project.config` key in v1. With it on, generated exports catch unwind, ingest the same record, and the wrapper calls `__rnx_error_take_last()` after the native call to attach native frames. The C header and `rnx_last_error()` are unchanged. With it off, abort behavior and cache keys stay as they are today.

Rust slices and vectors cross as packed views from `@std/bytes` instead of pointer and length slots. A `&[T]` argument borrows the view's buffer. A `Vec<T>` argument is copied into an owned Rust vector, and a `Vec<T>` result is copied into a new rnx byte buffer; both copies are required because the two sides own memory with different element layouts. See [Packed Buffers](/manual/23-packed-buffers) for the view API and its bounds rule. A slice or vector of a fieldless enum uses one tag per element: a byte up to 256 variants, two bytes up to 65536, and eight bytes otherwise. Tags follow the Rust enum declaration order. The same view codec is used for other element shapes, so a new dependency that takes a slice of a supported type needs no new marshalling rule.

Several standard Rust types have declared value shapes. `std::time::Instant`, `std::time::Duration`, `std::time::SystemTime`, and `std::ptr::NonNull<c_void>` cross as opaque handles, so rnx never assumes their platform layout. Every `NonZero` integer width crosses as `Int` through a scalar conversion; a zero slot maps to the type's minimum rather than causing a panic. `Wrapping<T>` crosses as `Int` too. Tuples cross as consecutive `Int` slots, which covers a `Vec<(A, B)>` field when each element fits one slot. `&str` crosses as a string and `Option<&str>` crosses as `String?` with a tag slot. A nullable tuple still has no rnx syntax and stays unsupported.

`PathBuf`, `Path`, `OsString`, and `OsStr` cross as `String`. The Rust side builds the value with `PathBuf::from`, `Path::new`, `OsString::from`, or `OsStr::new`, and reads results with `to_string_lossy`. UTF-8 paths round trip exactly; a non-UTF-8 OS string is replaced with U+FFFD on the way out, so that round trip is lossy. `Cow<str>` crosses as `String` through `Cow::Owned` and `into_owned()`. Other `Cow` payloads stay unsupported.

`std::ops::Range<T>` crosses as a generated value struct with `start` and `end` fields, and `std::ops::RangeInclusive<T>` crosses as a value struct built with `RangeInclusive::new(start, end)`. These shapes work inside `Option` and `Result` payloads, so `Option<Duration>` crosses as `Duration?`. A struct or enum with any field that does not lower is still reported in `<module>.unsupported.md` with the field or variant named in the reason. Nothing is silently replaced with a different value.

This was a type-shape pass only. At that point `@std/app` still drove its own loop and `host_cabi` was unchanged. The final winit boundary is described below. `Cow<[T]>`, `Option<Vec<PathBuf>>`, and platform handle structs such as `WindowHandle` remain unsupported.

The bridge ABI version is recorded in the lock file. Changing it invalidates cached bridges on the next `rnx lock`, which matters when the generated C layout changes.

Rust functions that take callbacks are generated too. A Rust parameter of type `impl Fn(i32) -> i32`, `impl FnMut(i32)`, a generic `F: FnMut(i32) -> i32`, or `extern "C" fn(i32) -> i32` becomes an rnx function parameter such as `cb: fn(Int): Int`. With `probe` declared as a `rust:` dependency and its wrapper generated, pass an rnx closure directly:

<!-- rnx-example: host-example apply and forEach come from the probe rust: dependency wrapper generated by rnx lock; it is not built here -->
```rnx
import { apply, forEach } from "probe"

let result = apply(21, (x: Int): Int => x * 2)
```

The closure box address crosses as one integer slot. The bridge keeps a reference to the closure for the length of the Rust call and releases it once when the call returns. For a C function pointer parameter it emits a small trampoline that reads the address from a thread local slot, and it restores the previous slot value after the call.

Callback arguments and results use the same payload rules as ordinary parameters. Numeric scalars, booleans, characters, float bits, strings, typed buffer views, opaque handles, value structs, and enums or `Result` values with lowerable payloads all cross. A string keeps the rnx string object path. A typed view crosses as a byte buffer handle, an opaque handle as the address of the Rust value, and a struct or tagged value as a buffer with one `Int` slot per field or payload position. A tagged value has a leading tag slot.

When a callback returns a struct, view, or tagged value, the bridge allocates the slot buffer and passes its handle as a final `Int` argument. Write into it with a non-owning view: `new UInt64View(outSlots, byteLength, null)`. The bridge reads the slots and frees the buffer when the call returns. Buffers the bridge builds for aggregate arguments are also freed after the call, so do not wrap those handles in an owning `ByteBuffer`. The bridge builds temporary rnx strings for string arguments and releases strings returned by a closure after copying them into Rust.

A trait can also be implemented by rnx through a generated vtable. The bridge emits a `repr(C)` table of function pointers, one registration function, and a Rust struct that implements the trait by calling rnx closures through tagged handles. Methods take input-only parameters; a Rust reference crosses as an opaque handle value. Trampolines are cached by signature, so two methods with the same signature share one generated definition. The rnx class has an explicit deinit that releases the closures and drops the handle.

A closure that has to live across several foreign calls uses a different owner. The generator can emit a Rust struct that implements a foreign trait and stores one persistent callback per method. The rnx class constructor takes those callbacks and its `deinit` drops the struct. The owner retains each closure box once and releases it once. This comes from the trait definition in rustdoc JSON, not from a special case for a particular crate. A trait type parameter takes its concrete binding from the trait default or from the type arguments on the call-site bound. `Handler<T = ()>` used through `drive<H: Handler<i32>>` produces `HandlerImplI32` with an `impl Handler<i32>`; used with no bound arguments it produces `HandlerImpl` with an `impl Handler<()>`. Supertraits, a method whose signature does not lower, and type parameters with no binding go to `<module>.unsupported.md` with the reason.

Concrete enums passed to foreign-trait callbacks cross as value enums. The vtable trampoline writes a tag and slot buffer and the rnx wrapper decodes it into an enum value, so a typed `WindowEvent` callback receives values such as `Resized`, `KeyboardInput`, `Ime`, and `RedrawRequested`. Optional tuple payloads use a named `Tuple_` struct for the nullable type, and tuple-element slices such as `Vec<(NodeId, Node)>` lower to `Array<Tuple_NodeId_Node>`. A foreign-trait method that returns a value needing out slots reverses that direction: the rnx callback returns the typed value and the wrapper writes the tag and payload into the Rust-owned buffer, then clears its buffer handle so rnx does not free memory Rust still owns. `ActivationHandler::request_initial_tree` therefore appears as `fn(): AccesskitTreeUpdate?`. Function callbacks still take raw `Int` buffers. These rules are what let generated wrappers expose `WindowEvent` and AccessKit `TreeUpdate` without a host-specific shim. A borrowed enum keeps its owner's canonical name, and a name collision with an opaque class is qualified before any wrapper text is emitted. Synthetic `Tuple_` structs keep structural names such as `Tuple_NodeId_Node` in every module. Callback payload buffers stay owned by Rust: the generated wrapper decodes them and clears its `ByteBuffer` handle before returning, so a long-running event loop does not double-free them.

A tagged enum with a type parameter crosses after the generator substitutes the type argument into its variant fields. An opaque payload writes a raw handle into one slot, and a value struct payload writes one slot per lowerable field. The generated rnx declaration keeps the type parameter. One variant with a payload that does not lower still makes the whole item unsupported.

`FnOnce` bounds cross with a one-shot owner. The bridge retains one reference on entry, passes a Rust closure that Rust may call at most once, and releases the reference when the foreign call returns. The rnx box has one owner on each side, so the closure is consumed exactly once per call. A callback that Rust stores past the call needs the persistent owner instead.
A callback with a `'static` bound uses the persistent owner even when it is not boxed. `Buffer::map_async` takes `impl FnOnce(Result<(), Error>) + 'static` and fires the callback during a later `poll`. The generator reads the outlives bound from rustdoc JSON and moves the retention guard into the Rust closure, so the rnx box stays alive while Rust holds it. `Box<dyn Fn...>` also boxes the closure; a plain `'static` bound does not. A callback without a `'static` bound keeps the one-shot guard.

Callbacks are limited to seven arguments, plus the out slot when the result needs one. A tuple payload crosses as one `Int` slot per element, and `Option<&str>` crosses as `String?`. Enum variants whose payload does not lower and callable bounds combined with anything other than `Send` or `Sync` are reported with a precise reason. `Send` and `Sync` bounds are ignored for codegen; other combined bounds stay unsupported. Unsafe, async, variadic, or Rust ABI function pointers are reported too. Generic callable bounds need no monomorph declaration. Reuse one closure across calls instead of creating a new one in a loop: rnx releases only the last closure when a loop local holding a callback is reassigned.

Real GUI crates work through this path today. The `app-native` test fixture imports taffy 0.15 and parley 0.12 with `rust:` dependencies and calls generated constructors and methods on `ClusterPath` and `CollapsibleMarginSet`. No hand-written C ABI wrapper is involved. Its end-to-end test runs on the LLVM release path. The fixture lives under `compiler/cli/tests/fixtures/` and is not a published standard library package. Import these wrappers from the nested module path, for example `parley/layout/ClusterPath`, because root wrapper files still declare every type in a crate and can collide with builtin names.

A probe with taffy 0.15, parley 0.12, pollster 0.4, wgpu 30, and vello 0.11 records 192 unsupported taffy items, 144 parley items, 179 wgpu items, and 57 vello items; pollster has no unsupported entries. Taffy's Rust defaults supply the `["String"]` tuple and parley's supply `["i32"]`, which is enough to reach those counts. The taffy count rose because items that use an enum with an unlowerable variant are now reported instead of emitted with a lossy fallback. The current generator emits one generic class per Rust type, so a call writes `new LayoutContext(...)` and never names a suffixed class. When the binding is known, the compiler selects a specialized concrete class and the result has concrete method signatures. The bridge symbols still carry the suffix.

Text shaping is now reachable from generated wrappers. `FontContext.new`, `LayoutContext.rangedBuilder`, `RangedBuilder.build`, `Layout.breakAllLines`, `Layout.breakLines`, `BreakLines.breakNext`, `BreakLines.breakNextWithLength`, `Layout.width`, `Layout.height`, and `Layout.len` are generated from rustdoc JSON. `breakNextWithLength` returns `Int?`, so a missing break is `null` on the rnx side. `BreakLines.breakNext` returns a `YieldData?` with `LineBreak`, `MaxHeightExceeded`, and `InlineBoxBreak` variants; the `LineBreakData.metrics` field lowered after nested value struct fields gained a rule, so no variant is dropped. A program creates a font context and a layout context, asks the context for a ranged builder, builds a layout from a string, breaks the lines, then reads the width and line count. The generator reads `impl AsRef<str>` as a string parameter, resolves the `TaffyResult<T>` style type aliases, and finds opaque classes such as `Layout<i32>` even when a single monomorph drops the suffix from the class name. A `String` that an opaque result keeps is copied into an owned Rust string, and a method that consumes `self` by value clears the rnx handle after the call so the object's `deinit` does not drop the value twice. Keep the layout context and font context locals alive until after the builder call, because rnx releases a local at its last syntactic use and does not track Rust borrows. The parley program needs fontconfig as a system dependency: `fontique` uses it to find fonts, and without it the shaped width is zero. The release LTO link now accepts declared native libraries, so `fontconfig: { native: "fontconfig", system: true }` reaches the linker.

Tree layout is reachable too. `TaffyTree.new`, `newLeaf`, `addChild`, `computeLayout`, `layout`, and `totalNodeCount` are generated, together with `Style.default_`, `NodeId`, `Layout`, `TaffyError`, and a `SizeAvailableSpace` value struct with `AvailableSpace` fields. A program creates two leaves with default styles, attaches one to the other, passes a definite available space to `computeLayout`, then reads `contentBoxWidth` from the computed layout. The `Default` trait is read for opaque classes so `Style.default_()` exists. A `()` result payload crosses as one zero-valued slot, an enum used as a payload carries its own tag, and a borrowed `&Layout` result is copied into a fresh owned handle. The copy rule is explicit: rustdoc must show a `Copy` or `Clone` impl for the borrowed type, and the bridge copies the value into a new `Box` so the tree that owns the original keeps its own value. A borrowed aggregate with neither impl is reported in `<module>.unsupported.md` instead of being copied by guessing. Impl bounds are checked against rustdoc's trait impls before a static method is emitted, so invalid calls such as `Point::<String>::zero()` become entries in `<module>.unsupported.md`. Named-field enum variants use named Rust patterns in the bridge.
A generic value struct with a `PhantomData` field stays an opaque class. Rebuilding such a struct from Rust field literals would need a type argument that the generator does not carry, and a value struct with the base name would hide the facade class and break handle-based calls such as `Style.default_()` and `newLeaf(layout: Style)`. A named type with generic arguments also falls back to a handle when strict path lookup misses and the opaque facade has the matching type argument count.

A generated wrapper that takes or returns an opaque class from another generated module now declares that class in its own file and imports every native alias it needs. No cross-module import is required, so no package cycle appears. The end-to-end test in `compiler/cli/tests/rust_dep_cross_module.rs` covers a function in one module returning a class from another and calls a method on it. The synthetic generic crate in `compiler/cli/tests/rust_dep_generic_impl.rs` covers construction, explicit `<Int32>` and `<Int64>` arguments, an annotated local, bridge-returned specialized values, method calls, and numeric results. Import the facade and the generated functions from the same wrapper file; importing two generated files from one package declares the same native aliases twice.

An `Option<T>` result uses the same tag and payload buffer as an enum. The bridge writes one tag and the payload slots, and the wrapper returns `null` for `None` or the decoded value for `Some`. Payloads that lower include scalars, strings, numeric views, opaque handles, value structs whose fields lower, enums, and nested results. A tuple result from a free function uses the payload buffer, with one slot per element, and returns an rnx tuple such as `(Token, String)`. A tuple result on a generated method declares a named `pub struct` in the module wrapper, with fields named `field0`, `field1`, and so on, and returns that struct value instead of an rnx tuple, because rnx rejects tuple signatures on methods. The bridge still writes each element into the `out_slots` buffer. `TreeBuilder::build` is now generated and returns `BuildResult { field0: Layout, field1: String }`. Tagged parameters carry string, value struct, and nested `Result` payloads through the same `out_slots` buffer, so a function can take `Result<String, Int>`. Method-level type parameters are instantiated from the inferred monomorph set together with impl type parameters: a method with an impl parameter and a method parameter gets both types inferred, and the bridge places them in the impl turbofish and the method turbofish. Recursive payload shapes stop after eight levels and are reported as unsupported rather than recursing forever.

The text backend replacement is done, but some generated items stay unsupported. `TaffyTree::compute_layout_with_measure` keeps `NodeContext` on the impl and `MeasureFunction` on the method, so both types are inferred from rustdoc JSON and the bridge places them in the impl and method turbofish. That inference is a Rust-side bridge detail, separate from the rnx-source `#[Monomorph(...)]` attribute, which declares concrete types for a generic function written in rnx. An enum variant whose payload cannot lower makes the whole function or method unsupported: the item goes to `<module>.unsupported.md` with the variant named in the reason, and no wrapper is generated for it. There is no silent fallback to the first variant. A borrowed opaque type with stripped fields and no `Copy` or `Clone` now crosses as a borrowed handle: Rust passes the address for the call and rnx sees an `Int`, with no copy of the layout. A borrowed value struct with neither impl still stays unsupported, because copying a value whose type does not promise `Copy` or `Clone` could duplicate an owner. Keep the layout context and font context locals alive until after the builder is consumed: rnx releases a local at its last syntactic use, does not track Rust borrows, and so cannot prove that a context outlives a builder that holds a reference to it. A compiler-side keep-alive is out of scope here because it would need borrow information the LIR does not carry. Generic method bodies written in rnx source keep their erased bodies; this generator does not monomorphize rnx code. Those items do not appear in the `@std/app` API.

The `@std/app` text backend now uses generated wrappers for parley 0.12 instead of `parley_cabi`. All seven native text calls have a generated path, and the public declarations are unchanged. The exact rustdoc names and the remaining blockers outside the text backend are listed in `requirements/unsupported.md`. One call has an exact equivalent: `LayoutContext.rangedBuilder` takes a scale, and `scale = size / 16` gives the same width as `StyleProperty::FontSize(size)` at scale 1 because 16 is the default font size in parley 0.12. Call `Layout.breakAllLines(null)` before reading `Layout.width()`, or the width reads zero.

Rustdoc JSON gives `push_default` an `impl Into<StyleProperty<'a, B>>` parameter. The concrete type inside `Into` is `StyleProperty<'a, B>`, so the generator substitutes `B` from the inferred parley monomorph and emits `pushDefault(property: StyleProperty): Void`. `StyleSet.insert` is generated the same way. For `impl RangeBounds<usize>` the generator uses the concrete binding in rustdoc JSON to `std::ops::Range<usize>`, so `RangedBuilder.push` and `StyleRunBuilder.push_style_run` become `push(property: StyleProperty, range: RangeUsize)` and `pushStyleRun(styleIndex: Int, range: RangeUsize)`. The `RangeUsize` value has `start` and `end` fields. A `RangeBounds` bound without a `usize` argument still gets the precise `no concrete type binding` diagnostic.

Font family and style values come from rustdoc JSON plus declared conversions. The generated `StyleProperty` carries `FontSize`, `FontStyle`, `LineHeight`, `WordSpacing`, `LetterSpacing`, `FontWeight(Int)`, `FontFamily(String)`, `Underline(Int)`, and `Strikethrough(Int)`. The bridge turns a weight into `FontWeight::new(value)` and a family string into `FontFamily::Source(Cow::Owned(value))`. Underline and strikethrough use integer 1 and 0 because rnx cannot pass an inline `if` expression as a generated argument. The release end-to-end test `compiler/cli/tests/rust_dep_style_ranges.rs` pushes a weight and a family onto a subrange and checks that the measured width changes. `compiler/cli/tests/rust_dep_parley_style.rs` covers the default style variants.

Per-line records are now generated. `Line.metrics()` reads `&LineMetrics`: rustdoc shows `Copy` and `Clone` on `LineMetrics`, so the bridge copies the twelve `f32` fields into an owned buffer and the wrapper rebuilds a `LineMetrics` value. `Line.textRange()` returns `Range<usize>`, lowered from a generated value shape with `start` and `end` fields. Iterator returns are generated from the `Item = T` association on the `Iterator`, `ExactSizeIterator`, or `DoubleEndedIterator` bound in rustdoc JSON. The bridge collects each item's bits into an owned byte buffer and the wrapper builds an rnx array from it. `Layout.lines()` returns `Array<Line>` and `Line.runs()` returns `Array<Run>`, both arrays of owned handles. `Line.items()` returns `Array<Int>` of raw handles, because `PositionedLayoutItem` carries an enum payload whose `PositionedInlineBox` field has an `Option<f32>` field that does not lower. Each item handle is owned by the rnx object that wraps it, and a `Line` handle borrows its layout, so keep the layout alive while using its lines. `Line.len` still counts items, not characters.

The grapheme helpers are bridge functions, not parley calls. Parley 0.12 has no grapheme API, so the generated bridge adds `graphemeNext(text, at)` and `graphemePrev(text, at)` using `unicode_segmentation::UnicodeSegmentation::grapheme_indices(true)`, the same call the hand-written `parley_cabi` wrapper uses. The dependency is added to the generated bridge manifest only for a `rust:` entry named `parley`. It is justified by behavior parity with that wrapper and by the crate's small size and active maintenance; no other bridge gains it. The end-to-end test checks a combining mark, an emoji, and plain text against the wrapper's published results.

The remaining blockers stay specific. `StyleProperty::FontFamily` crosses as a CSS family string. `familyName(id)` maps ids 1 through 11 to the same generic family names the hand-written `parley_cabi` wrapper maps to `GenericFamily`, and every other id to `sans-serif`. The generated path passes each name through `StyleProperty.FontFamily` and parley resolves it to that generic family, so both paths select the same family and neither reads a named face registered through `FontRegistry`. `FontFamily::List` needs a string-list value shape. `TextStyle` still does not lower because `FontWidth` has a stripped tuple field. PlainEditor driver methods report `impl bounds not satisfied by monomorph i32`. `StyleSet::inner` and `StyleSet::remove` need a `Discriminant` value shape. These items affect the editor API and advanced style introspection, not the `@std/app` text calls.

`fontconfig` stays as a `native:` system dependency because parley's font context enumerates system fonts. `host_cabi` is no longer linked by `@std/app`; see the winit boundary below. The generated parley bridge covers the text backend, so `parley_cabi` is gone from `@std/app` and the old `wrappers/parley` crate has been removed from the tree.

The CPU renderer is now rnx code. `@std/app` declares `vello_cpu` 0.4 directly; the few geometry and paint types rustdoc does not index are harvested from `src/shims.rnx`, and `Project.config` carries dependency metadata only. `renderCpuNative` reads the serialized display list from `@std/ui`, draws kinds 1, 5, and 9 with `RenderContext`, and writes straight RGBA into the caller's `ByteBuffer`. No CPU wrapper crate is declared or linked. Image decodes are no longer asynchronous, so `pendingImages` and `waitImages` return zero. The golden frame at `compiler/stdlib/src/app/tests/goldens/frame-160x120.rgba` is still checked byte for byte by the app test. The remaining native system dependencies after the media port are listed in the media section below.

The media surface now calls native Rust crates directly. `@std/app` declares
`rfd` 0.18, `rodio` 0.23, `nokhwa` 0.10, and `ffmpeg` 9 (`ffmpeg-next`) as
`rust:` dependencies; the types rustdoc does not lower are harvested from
`src/shims.rnx`. There is no media wrapper
crate and no `media_cabi` native dependency. `AudioPlayer`, `CameraStream`,
`VideoPlayer`, and `FilePicker` keep their public methods. Video decoding
creates an ffmpeg input, walks its streams for the video track, builds a
decoder, feeds packets, and converts each frame to RGBA with a software
scaler. Headless runs use the same `RNX_*` environment overrides as before,
including synthetic camera frames. Decoded frames keep the 24-byte `RNXR`
header, so `imageSize` and the image view read them without a copy through the
C ABI.

The bridge needs native libraries that those crates link to. `@std/app`
declares `asound` for cpal and `avcodec`, `avformat`, `avutil`, `swscale`, and
`swresample` for ffmpeg-next as `system: true` native dependencies, so the
release LTO link finds them. rfd is built with `xdg-portal` only, which keeps
Wayland client symbols out of the link. `fontconfig` is the other native system dependency. Headless runs still use `RNX_PICK_FILE`,
`RNX_HEADLESS`, `RNX_AUDIO`, `RNX_CAMERA`, and `RNX_TEST_VIDEO`. The release
end-to-end test `compiler/cli/tests/app_media_rust_backend.rs` checks picker
filtering, audio state transitions, camera frames, and video open and seek.

winit 0.30 owns the OS event loop. rustdoc JSON was inspected for winit 0.30.13, accesskit 0.25.2, accesskit_winit 0.34.2, raw-window-handle 0.6.2, wgpu 30, and vello 0.11. Earlier releases kept winit's `ApplicationHandler` trait behind a package-relative Rust crate because several `WindowEvent` variants carried payloads with no lowerable shape. The generator now lowers those payloads, so the event loop and accessibility state now live in generated wrappers and the hand-written host crate has been removed from the tree.

`@std/app` declares winit 0.30, wgpu 30, accesskit 0.25, accesskit_winit 0.34, raw-window-handle 0.6 (package `raw_window_handle`), and vello 0.11 as `rust:` dependencies. The host code in `src/host/` imports from `"winit"`, `"wgpu"`, `"accesskit"`, and `"accesskit_winit"` through generated wrappers that `rnx lock` and `rnx build` generate and cache under `.rnx-cache/rust-bridge`. There is no hand-written host crate and no host import to declare. `HostHandlerImpl` is an rnx class in `src/host/loop.rnx` that holds the `onFrame`, `onEvent`, and `onClose` callbacks. The internal `hostRun` helper builds a generated winit `ApplicationHandlerImpl` from those callbacks and passes it to `eventLoop.runApp(appHandler)`. Events are translated in rnx into the existing event integers that `App.runHost` already understood, so the public API and the headless driver are unchanged. winit drives redraw requests, and rnx decides when to call the internal `hostRequestFrame` and `hostPresent` helpers in `src/host/`.

Each new dependency has a distinct job. winit supplies the loop, windows, input, IME, and redraw requests. accesskit builds the tree that `Driver` reads. accesskit_winit attaches that tree to the winit window and translates input events. raw-window-handle carries the raw display and window handles into wgpu surface creation. wgpu renders to the surface, and vello 0.11 renders the display list through generated wrappers declared directly in `@std/app`.

Clipboard is kept in-process because winit 0.30 exposes no clipboard API and no clipboard crate resolves offline in this workspace. `App.copy` and `App.paste` keep their signatures and work within one app; cross-application clipboard transfer is a documented residual risk. Pointer capture and `ImeDelete` also have no winit equivalent, so they return a negative status or emit no event, respectively. Those calls are documented in `requirements/unsupported.md`.

The headless `RNX_UI_SCRIPT` path does not enter the winit loop. GUI windows, present, and real input dispatch need a display server and are tested only when `WAYLAND_DISPLAY` or `DISPLAY` is set. The exact rustdoc forms and the earlier blockers are in `requirements/30_RUST_INTEROP.md` and `requirements/unsupported.md`.

`@std/app` at `compiler/stdlib/src/app` uses generated wrappers for every text call. `measureText`, styled measurement and rows, rich spans, and grapheme helpers run through the bridge. Its package entry is `lib.rnx`, so `import { ... } from "@std/app"` resolves to the public API; `src/main.rnx` is the release demo entry. The release end-to-end test `compiler/cli/tests/app_text_backend.rs` checks the generated calls, exercises a non-default weight, and asserts a headless frame and a `Driver` lookup.

`Layout.breakAllLines` now declares `Float?` and the bridge converts the slot to `f32`, so callers pass a `Float` directly. A consumer importing `@std/app` from `RNX_VENDOR_DIR` resolves its `rust:` dependency: the build discovers rust dependencies, native libraries, and capability grants from the imported local package, and `rnx lock` records them in the consumer's lock file. The internal `runtime "dev"` import is restored, because the compiler resolves the package as the virtual `@std/app` module. A copy of the package outside the standard library cannot import that symbol, so keep dev builds pointed at the toolchain package.

| Requirement | Matches | Skips |
|---|---|---|
| `^1.2.0` | `>=1.2.0`, same major | `2.0.0`, prereleases |
| `^0.2.3` | `>=0.2.3`, same minor | `0.3.0` |
| `^0.0.3` | exactly `0.0.3` | anything else |
| `~1.2.0` | `>=1.2.0`, same major and minor | `1.3.0` |
| `1.2.3` (bare) | exactly `1.2.3` | anything else |
| `*` / `latest` | any stable version | prereleases |

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "colony", version: "0.4.0" },
    dependencies: {
        sqlite3: "^3.45.0"
    }
}
```

## Capability tiers

| Tier | Meaning | Examples |
|---|---|---|
| `pure` | no external reach | arithmetic, data layout |
| `delegated` | acts only on caller-provided values | `fs:delegated`, `net:delegated` |
| `ambient` | reaches named external resources | `fs:read:/data`, `net:http:https://example.com/*` |
| `hazard` | spawns processes, touches raw memory, or calls foreign code | `process:spawn:*`, `c-ffi:*`, `raw-pointers`, `native-host` |

Adding a dependency whose surface reaches the ambient or hazard tiers requires explicit approval through `rnx add --accept-caps <list>` or `--accept-all-caps`.

Unknown packages fail as `E108`; circular package dependencies fail as `E107`, which is reserved exclusively for external package graphs and is never emitted for intra-project file imports. Unrecognized manifest sections or fields warn as `W201` and are ignored.

## Entry and exit codes

Programs start at the entry file's top-level statements, with no wrapper required. An explicit `main`/`Main` still works when you want a named entry point, but define exactly one: `main` and `Main` together in the entry file is an `E108` error. `rnx run` prefers lowercase `main` when resolving a default entry, and `rnx build` compiles it by renaming the symbol clear of the C-level `main`. A top-level `return <Int>` (or the entry function's return value) becomes the process exit code; `0` means success.

```rnx
println!("hello,", "world");
```

`Process.exit(code)` terminates immediately with a code, flushing output already written to stdout first; `Process.args()` reads CLI arguments as `Array<String>`. Every element is a `String`, index 0 is the program path, and user arguments follow a `--` separator from index 1. `"5" + 1` concatenates to `"51"`: convert explicitly before doing arithmetic, since `Int()` on a `String` is an `E108` error. A parameterless `Main` ignores extra arguments; the JIT passes declared `Main` parameters as integers only. `rnx build` compiles through LLVM `-O3` and links a stripped native executable. `rnx build --debug` keeps the object unoptimized and emits DWARF line tables.

## Modules and imports

Each file is its own namespace. Plain `fn` and non-function declarations are package-visible across files and packages; there is no `public` keyword in the final surface. `export` marks the C-ABI surface, not ordinary visibility. Only `private` items are file-locked. Importing one is an `E203` error.

```text
import { add } from "./math";
import { make_origin as origin } from "./shapes";
import * from "./shapes";
import math from "@std/math";
import engine, { Config } from "./engine";
import "./setup";
```

A default import binds the module namespace; `import * as ns` is the explicit spelling of the same binding; `import "./setup"` loads a file for declarations alone. Relative imports probe `<path>.rnx`, `<path>/mod.rnx`, `<path>/index.rnx` in order, and the error lists every path tried. Specifiers with a `:` are rejected as `E108` (`std:time` becomes `@std/time`). There is no `::` in the language; paths, variants, and generics use `.` and `<>`.

`@std/` imports resolve from the standard library that ships with the toolchain, with no separate install step. In this checkout the sources live in `compiler/stdlib/src`; a released `rnx` resolves them from its seeded cache or the registry. Thirty-two modules ship with the compiler: `prelude`, `foundation`, `async`, `simd`, `math`, `collections`, `crypto`, `config`, `fs`, `bytes`, `time`, `random`, `sync`, `env`, `process`, `os`, `testing`, `web`, `webserver`, `json`, `regex`, `net`, `io`, `log`, `uefi`, `wasi`, `ui`, `app`, `alloc`, `realm`, `freestanding`, and `hardware`. `@std/realm` owns loaded-instance lifecycles: a `Realm` scopes registrations and capability grants to one live plugin or driver instance and unwinds them together on unload, `Emitter<T>` delivers typed events to scoped subscriptions, and the container and seam helpers (`ContainerWriter`, `SeamRegistry`, `verifySha256`) cover the bytes side of loading. `@std/net` provides the TCP, TLS, and DNS primitives the `net:*` capability domain refers to. `@std/io` owns the terminal streams and the `term:*` capability domain: `write`/`writeError` pretty-printing, `writeRaw` for exact bytes, `read`/`readLine` line input, `isTTY`/`width`/`height`/`colorProfile` queries, `setRawMode`, and TTY-guarded `clear`. Every file also sees `@std/prelude` without importing it; local declarations and imports always win, and anything found in neither scope is `E303`. Each `@std/*` module ships reference docs at `/docs/@std/<module>/overview` (overview, getting started, API reference, and any topic guides the package ships), any published `@scope/<name>` package gets the same pages at `/docs/@scope/<name>/overview`, and unscoped packages get them at `/docs/<name>/overview`.

```rnx
import { Vec2 } from "@std/math";
import { Map } from "@std/collections";

let m = new Map<String, Int>();
m.set("ore", 7);
let v = new Vec2(3.0, 4.0);
println!(m.get("ore"), v.length());
```

Bare and scoped specifiers name registry or path dependencies from the nearest `Project.config`: `"pkg"` loads that package's entry, `"pkg/sub"` loads `src/sub.rnx` inside it, and `"@scope/pkg"` checks the matching scoped registry first. Transitive dependencies resolve against each package's own manifest; diamond imports parse once, deduplicated by canonical path.

### Data imports

A default import can also bind a parsed JSON or TOML file, read once at build time:

<!-- rnx-example: host-example reads ./settings.json and ./cfg.toml at build time; those data files are not in the standalone checker project -->
```rnx
import settings from json "./settings.json";
import cfg from toml "./cfg.toml";

println!(settings.get("port") ?? 0, cfg.get("title") ?? "?");
```

The file is parsed during compilation and the binding holds the parsed value. No file is opened when the program runs, and editing the data file rebuilds the importing module. JSON objects become `Map` values with byte-sorted keys, arrays become arrays, and a repeated key keeps its last value, matching `JSON.parse` from `@std/json`. A JSON number with no fraction and no exponent is an `Int` up to the signed 64-bit range; every other number is a `Float`. TOML tables become `Map` values, and TOML datetimes become `String` values in their written form. Non-finite TOML floats (`inf`, `nan`) are rejected.

Only the default form works: `import { x } from json ...`, `import * ...`, and re-exports of a data file are `E108` errors, and a data import in `Project.config` stays an error, since configuration files take no imports at all. The binding is local to the importing file, so another file that needs the same data imports it again. Paths are relative to the importing file. Absolute paths, paths that escape the package root, missing files, files over 1 MiB, documents nested deeper than 64 levels, and parse errors all fail the build with `E108` at the import. There is no `.json` or `.toml` module probing: the path names the data file itself.

### Shim files and Rust imports

A project can declare one shim file in `Project.config`:

```text
shims: "src/shims.rnx"
```

The shim file is an ordinary Rasmalai module. Its extra feature is one more import source, `rust`, which names a Rust crate path instead of a file:

```rnx
import { Rect, Affine } from rust "vello_cpu::kurbo"
import { fn fromRgba8(r: U8, g: U8, b: U8, a: U8): Color as Color.fromRgba8 } from rust "vello_cpu::peniko"
export * from rust "vello_cpu::kurbo"
```

`rust` is a contextual word in import sources only; it reserves nothing, so `let rust = 1` still works anywhere else. A type import (first form) asks the bridge harvest to include that Rust type under the imported name (`Rect as Square` renames it). When the owning crate only re-exports the type, name the defining crate after the owner (`from rust "owner::defining"`). A function import (second form) is a signature only unless it carries a receiver and a Rust template body. When the alias contains a dot, the function becomes a member of the named type. Without a receiver it is a constructor and must return that type (or `Option` or `Result` of it); a signature-only constructor is validated against the matching Rust function. A receiver fn-spec (`fn name(&self, ...)`, `fn name(&mut self, ...)`, or `fn name(self, ...)`) becomes a method, and `&param` or `&mut param` marks a by-reference parameter. A template body after `=` is Rust code with `{self}` and `{N}` placeholders for the receiver and parameters; it covers upstream items the generator cannot lower, such as generic trait methods, field access, and struct literals. Without a dotted alias the import names a free function. `export * from rust "..."` asks for the public items reachable through that re-export path.

`rnx lock` loads the shim file (the path stays inside the project tree) and validates every import before generating the bridge. An unknown crate root, a signature-only function whose parameter or return types differ from rustdoc, a template body that uses a placeholder outside the declared parameters, or a method whose owner type is not imported by the shim file is an `E108` at the shim import. A type import for a generic or re-exported type the generator drops from its parsed items is accepted at lock and checked by the Rust compiler when the bridge builds, which reports the missing type at the generated path. Valid imports feed the same harvest as the `opaquePaths` and constructor entries in `Project.config`, so a shim import and a config entry for the same type name the same generated class. The shim file also compiles as part of the project, and user code can import it like any other module in the package. `@std/app` keeps its `Project.config` to dependency metadata only and puts every harvest of this kind in `src/shims.rnx`.

Three commands work on the shim file:

```text
rnx bridge shim check       validate the imports against rustdoc, one line per import
rnx bridge shim suggest     print candidate imports for unsupported bridge items
rnx bridge shim draft       append those candidates to the shim file
```

`check` prints `OK` per import and exits non-zero on the first error. `suggest` and `draft` read the unsupported records from the last `rnx lock` (`.rnx-cache/rust-bridge`); with no records they tell you to run `rnx lock` first. `draft` takes optional crate paths to limit which items it appends, and it never appends an import that is already declared.

## Lockfiles and workspaces

`rnx lock` traverses the transitive graph, checksums every package directory (SHA-256 over sorted paths and bytes), and writes a sorted, deterministic `Project.deplock`. From then on, `rnx run --locked` and `rnx build --locked` re-verify every checksum before executing. A `Project.config` with a `workspace` object (a `members` list supporting `/*` expansion over sibling manifests) marks a monorepo root whose members resolve to each other by name; `rnx lock` writes one consolidated root lockfile.

## Permissions and capability audits

Every package carries a statically deduced capability surface: what files, sockets, processes, environment variables, and `unsafe` operations its code can reach. The surface is transitive: each module is charged its own sinks plus the summaries of everything it imports, through `@std/*` wrappers and wrapper libraries alike, resolved through imports (bare, renamed, and chained calls attribute identically), so a `permissions` ceiling must cover the whole transitive closure and a `Project.deplock` entry records the per-package summary. Most capabilities are strings in `domain:action:scope` form. The exceptions are `c-ffi:<library>`, which takes exactly one colon, and the bare names (`fs:delegated`, `net:delegated`, `net:resolve`, `term:write`, `term:read`, `term:raw`, `clock`, `random`, `raw-pointers`, `native-host`), which take no scope. The retired spellings `unsafe:ffi`, `unsafe:raw_memory`, `sys:exec`, and `env:dump` are rejected with a hint naming the replacement:

- `fs:read:<path>`, `fs:write:<path>`, `fs:delegated` (operates only on caller-provided paths)
- `net:http:<url-prefix>`, `net:ws:<url-prefix>`, `net:connect:<host>[:<port>]`, `net:listen:<host>:<port>`, `net:resolve`, `net:delegated`
- `process:spawn:<binary>`
- `env:read:<name>` (the pattern may be `*` for every variable)
- `c-ffi:<library>`, `raw-pointers`, `native-host`
- `term:write`, `term:read`, `term:raw`
- `clock`, `random`

Each capability sits in one of four tiers: `pure` (no external reach), `delegated` (acts only on caller-provided values), `ambient` (reaches named external resources), `hazard` (spawns processes, touches raw memory, or calls foreign code). Static attribution covers file, process, environment, `fetch`/`WebSocket`, and `unsafe` sinks, plus TCP, TLS, and DNS dial sites: `TcpStream.connect` and `TcpListener.bind` as `net:connect`/`net:listen`, and `Dns.lookup` as `net:resolve`, with `net:delegated` when the arguments are caller-provided. `rnx audit` prints the tier badge, the capability list, and the call trace behind each entry, plus lockfile drift when the scan disagrees with `Project.deplock`:

With a dependency checked out at `../dep` holding its own `Project.config`, these commands audit that directory and emit the report in different shapes:

```sh
rnx audit --path ../dep        # audit another directory (defaults to current)
rnx audit --json               # full report as JSON for CI
rnx audit --export-manifest    # minimal publishing manifest as JSON
rnx audit --registry https://rnx.acme.internal  # check advisories against another registry (or RNX_REGISTRY)
rnx audit --sbom cyclonedx             # CycloneDX 1.5 SBOM for the locked dependencies
rnx audit --sbom spdx --sbom-out sbom.spdx.json  # SPDX 2.3 SBOM written to a file
```

When the directory holds a `Project.deplock`, the audit also fetches the registry-signed advisory feed (`GET /api/v0/advisories`), verifies the operator signature, and matches the locked entries (versions and `artifactDigest` pins) against it. A `critical` finding fails the audit with a security hold; a `warning` warns exactly like a yanked version; an `info` finding is a plain note. A feed whose signature does not verify fails the audit closed; a feed that cannot be reached only warns and the audit passes on the capability report alone. `RNX_ADVISORY_KEY` pins the expected feed key id or public key for registries whose key is known out of band. The audit never rewrites the lockfile: re-pinning an affected dependency stays an explicit update step.

There is no `--unsafe` flag: the default audit already prints every capability, including hazard-tier grants (`c-ffi:*`, `raw-pointers`). `unsafe` is a language block, not a CLI switch, and capability checks stay enforced at compile time.

With `--sbom cyclonedx` or `--sbom spdx`, the audit prints a software bill of materials for the packages in `Project.deplock` and skips the rest of the report. Each component carries the locked name and version, the recorded license (a CycloneDX license id or an SPDX `licenseConcluded` value, `NOASSERTION` when the lock records none), the link kind, and the capability tier from the lock entry. `--sbom-out <path>` writes the document to a file and keeps stdout clean. Without a lockfile the command fails and points at `rnx lock`.

Two files bound the surface. `Project.config` takes an optional ceiling. Each entry is either a bare capability string or a `{ perm, reason }` table; the reason is shown on the package page next to the grant, and entries without one render as "no reason given":

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "colony", version: "0.4.0" },
    permissions: [
        "net:http:https://example.com/*",
        { perm: "fs:read:/data", reason: "seed fixtures for the import job" }
    ]
}
```

Any deduced capability outside `permissions`, counting the package's own code plus every dependency, fails the build as `S102`, on `rnx check` and `rnx build` alike, with or without a `Project.deplock`. Bare `rnx run` executes without enforcing the ceiling; `rnx run --locked` enforces it. `Project.deplock` records the approved ledger (schema version 4): each entry stores its `tier`, `requires`, and `effectiveRequires`, plus `dynamicRequires` when the package has caller-dependent requirements, and the file carries top-level `grants` and `grantsHash`; it is written by `rnx lock` and re-verified by `--locked` builds. Hand-editing the ledger does not grant anything; the next `rnx lock` overwrites it from the scan, and the next `--locked` build fails on the difference (`S101`). Adding a dependency whose surface reaches the ambient or hazard tiers requires explicit approval through `rnx add --accept-caps <list>` or `--accept-all-caps`.

## Watch, timings, and outdated dependencies

`rnx watch` runs a shell command chain at startup and again after watched files change. It takes repeatable `-x <cmd>` flags, which run in order through the system shell (`sh -c` on Unix, `cmd /C` on Windows) and stop at the first failing command. Repeatable `-w <path>` flags pick the watched trees; with none, the project root (or the current directory outside a project) is watched. The watcher ignores `.rnx-cache`, `target`, and `.git`. With no `-x`, the command is this binary running `rnx build`. `--debounce-ms <n>` sets the quiet period after the last event before a rerun; the default is the underlying watcher's 15 ms debounce. `--clear` clears the terminal before each run. Commands run in the directory `rnx watch` was started from, with `RNX_WATCH=1` set and `RNX_WATCH_CHANGED` naming the first changed path on reruns. `--once` runs the chain a single time and exits with its status, which suits CI and scripts.

`rnx timings` builds the current project with pass timings and a Chrome trace, then reports both. The human output is the pass summary from `rnx build --time-passes`, one line per dependency saying whether its dep product was already cached (`hit`) or had to be built (`miss`), the wall time, and the trace path. The trace goes to `.rnx-cache/timings.trace.json` (or `--trace-out <path>`) and opens in the Chrome trace viewer or Perfetto. `--json` prints schema 1: `total_ms` is the wall time of the build, `phases` lists the top-level passes with their exclusive milliseconds (nested subpasses stay in the text summary only), and `deps` lists `{name, hit, ms}` where `ms` is `0.0` for a hit and `null` for a miss, because per-dependency compile time is not recorded.

`rnx outdated` reports locked registry versions that have a newer compatible release. It resolves the manifest ranges in memory, the same way `rnx update` does, and never writes `Project.deplock`. A version that crosses a major boundary is reported separately, since plain `rnx update` holds those back. `--json` prints schema 1: an `outdated` array of `{name, locked, available, major}`. The command needs registry access and fails with a clear error under `--offline` or `RNX_OFFLINE`.

`rnx doctor` also checks linker availability through the normal linker selection, writability of the global cache store, registry reachability, and whether the `rnx` on `PATH` is the binary that is running. Each check prints a `pass`, `warn`, or `FAIL` line with a fix hint where one applies. A registry that cannot be reached is a warning, and an offline run skips that check. The doctor exits 1 when the stdlib cache is incomplete or a check fails.

## Testing and benchmarking

For repeated local runs, build `rnx` with `cargo build --release -p cli` and use
`target/release/rnx`. A debug compiler spends most of its time in the
single-threaded front end: a stdlib test suite that takes about six seconds with
the release binary can take over two minutes in debug. The staging and CI
scripts pick the release binary automatically when it exists.

`entries.lib` is the legacy alias: it keeps the graph-wide surface and warns
`W205` for every emitted symbol. With neither `cabi` nor `lib`, `rnx build
--lib` emits the main entry's exports and warns `W206` once.

`entries.cabi` names the C surface file. `rnx check` loads it as a second
root, so its declarations are type-checked even when no C artifact is produced.
The surface is exactly the `export fn` declarations physically in that file: a
surface with no `export fn`, a re-export, or a non-C-representable signature is
`E108`. A manifest that names a missing file is also `E108`.

A `test fn` takes no parameters and returns nothing. The runner discovers every one in `src/**/*.rnx` and `tests/**/*.rnx`, times each, and reports one line apiece. `assert` takes a `Bool` condition and a `String` message; on false it prints the message and marks that test failed without aborting it. `test fn` blocks are stripped from normal `run`/`build` pipelines. Tests run in the Cranelift JIT, in worker processes dispatched per test (a consecutive `#[Serial]` group shares one worker), so a crash or hang in one test fails only that test and leaves the rest of the run intact. Results print at the end of the run. Filter by substring, pass `--exact` for full names. Output captures per test and shows with the failure that owns it; `--nocapture` also shows output from passing tests.

```rnx
test fn addsUp() {
    assert(1 + 1 == 2, "math");
}

test fn startsEmpty() {
    let items: Array<Int> = [];
    assert(items.length == 0, "fresh array");
}
```

Discovery does not descend into a directory that has its own `Project.config`: that directory is a separate package with its own suite, which is how the nested `@std/app/tests` package stays out of the `@std/app` run. `rnx test --list` prints the tests that would run, one per line as `file > name`. `--list --json` prints schema 1 JSON: an array of `{package, file, name, ignored, serial, concurrent}` objects. `--skip <pattern>` excludes tests whose qualified name contains the pattern and can be repeated. When a filter or the `--skip` set matches no tests, the run exits 1 after the usual summary. `--list` with a filter that matches nothing prints an empty list (or `[]` with `--json`) and exits 0. From a workspace root, select projects positionally (`rnx test @std/fs`), with `-p`/`--package`, or with the repeatable `--project`. Patterns accept `*` wildcards and `!` negation, so `--project @std/* --project !@std/app` runs every member except `@std/app`. Both `-p @std/fs` and `-p fs` resolve. `--workspace` runs every member.

Four attributes mark plain no-argument functions as hooks: `#[BeforeAll]` and `#[AfterAll]` run once per worker process that executes tests from the file, `#[BeforeEach]` and `#[AfterEach]` run around every test. At most one function may carry each attribute in a file. A `setup()` function in `tests/setup.rnx` runs once per file, before `#[BeforeAll]`. A failing `#[BeforeAll]` (or `setup()`) fails every test in the file without running test bodies, and `#[AfterAll]` still runs. A failing `#[BeforeEach]` skips that test's body, and `#[AfterEach]` still runs.

`#[Ignore("reason")]` skips a test and reports the reason. `#[ShouldThrow]` passes a test only when its body throws; `#[ShouldThrow("text")]` also requires the thrown message to contain the text. Tests run in parallel by default: each test runs in its own worker process, dispatched across worker processes up to the job count (`--jobs`, `RNX_JOBS`, or available parallelism when neither is set), so an `assert` failure, crash, or timeout in one test fails only that test. `#[Concurrent]` is accepted and redundant, since parallel execution is the default. `#[Serial]` groups tests instead: a run of consecutive `#[Serial]` tests in a file is dispatched as one unit to a single worker process, and its tests run sequentially inside that worker, sharing worker, module, and filesystem state across the group. That is the form for a create, update, delete sequence on the same folder. Non-consecutive `#[Serial]` tests are separate groups, and a serial group runs concurrently with unrelated parallel tests and other groups; it does not wait for them. `#[BeforeEach]` and `#[AfterEach]` wrap every test in whichever worker runs it. `#[BeforeAll]` and `#[AfterAll]` run once in each worker process that executes tests from the file, so the members of a serial group share the `#[BeforeAll]` effects set up in their worker. A `setup()` function in `tests/setup.rnx` runs once, in the first dispatched unit of the file. Tests that share filesystem state through fixed paths will collide under parallel execution. Give each parallel test its own scratch directory with `tempDir()` from `@std/testing/snapshot`, which returns a fresh, uniquely named directory on every call, or put tests that must share a folder in one `#[Serial]` group.

Each dispatched unit (one parallel test, or one `#[Serial]` group) also gets an isolated test sandbox: the runner creates a fresh directory under the system temp directory, sets `RNX_TEST_SANDBOX` for that worker, and removes the directory when the unit finishes, whether it passed, failed, timed out, or crashed. Inside `@std/fs`, relative paths then resolve under the sandbox root instead of the package working directory, with `.` and `..` segments normalized and clamped so they cannot escape the root; absolute paths pass through untouched. Parallel tests can therefore use the same relative file names without colliding, while the members of a serial group share one sandbox and can pass files to each other by relative path. The sandbox is removed after the suite, so nothing written by relative path survives the run. Tests that need files outside the sandbox, or that a harness reads back from the package tree, should use absolute paths.

Snapshot assertions live in `@std/testing/snapshot`. `assertSnapshot(name, value)` compares the serialized value against `tests/__snapshots__/<name>.snap`, and `assertFileSnapshot(path, bytes)` does the same for files. `assertInlineSnapshot(value)` keeps the expected text in a string literal at the call site. A plain run never writes snapshots. Pass `-u` (or `--update-snapshots`) to write missing goldens and rewrite inline literals in place; the run then reports how many snapshots it updated on stderr.

`--reporter <spec|dot|json|tap|junit|html>` selects the output format, can be repeated, and pairs with `--output-file` by position. The default `spec` reporter prints one line per test and flags tests slower than 300 ms. Under `GITHUB_ACTIONS=true` a `github-actions` reporter is added automatically. `--timeout <ms>` bounds each test file. `--retries <n>` reruns failing files, and `--rerun-failed` selects the failures stored in `.rnx-cache/test-results.json` from the previous run; a test that passes on retry is reported as flaky. `--bail <n>` (also `--max-failures <n>`) stops launching files after that many failures. `--shuffle` with `--seed <n>` randomizes file and test order and prints the seed. `--bench` runs the tests first and then the benchmarks; a bench failure fails the run. `@std/testing` also provides `expectEq(actual, expected, label)` with diffs on failure, `expectThrow`, `Spy`, and `tempDir()`.

`--related <files...>` runs only the tests related to the named files: a test file is related when its own path or any file reached through its imports (transitively) is named. `rnx` imports are compile-time, so the graph gives exact answers, diamonds included. Editing `Project.config` or `tests/setup.rnx` counts as related to every test in the package, because those files affect the whole run. `--changed-since <ref>` collects the file list for you by running `git diff --name-only <ref>` and applying the same rule. Untracked files never appear in a git diff, so a brand-new file needs an explicit `--related`. When git is missing, the ref is invalid, or the directory is not a repository, the run stops with an error that points at `--related`. When no test is related to the changed files, the run exits 1 with `no tests related to the changed files`. Combine either flag with `--list` to preview the selection.

`--watch` reruns the related tests whenever a source file changes. On an interactive terminal a plain `rnx test` watches by default. Pipes and CI never watch: a bare run there is a single pass, and an explicit `--watch` prints a note and runs once. Set `RNX_TEST_WATCH=1` to force the loop for scripted drives, and `RNX_TEST_WATCH=0` to turn the terminal default off. While watching, keys read from standard input steer the next run: `h` prints help, `f` reruns only the failed tests (the filter sticks across file changes until `a` or `r`), `p` prompts for a file-name substring, `t` for a test-name substring, `w` for a project substring, `u` reruns once updating snapshots, `a` (or an empty line) clears every filter and runs all tests, `r` reruns the current pattern, and `q` quits. Keys take effect on the following line, so on a terminal you press the key and then Enter. A changed `tests/setup.rnx` or `Project.config` reruns the whole package; any other changed file reruns only its related tests.

`--coverage` measures line and function coverage in the interpreter and prints a per-file table with uncovered line ranges. It also writes `.rnx-cache/coverage/lcov.info` and `coverage.json` under each target package. `--coverage-threshold <pct>` fails the run when total line coverage is below the percent, and `--coverage-threshold-per-file <pct>` applies the same check to every file. Coverage forces the interpreter backend for the run and prints that fact: neither JIT backend has counters, so `--backend` is ignored while `--coverage` is set, and numbers are never silently backend-dependent. Only lines inside statement-bodied functions are counted (expression-bodied functions have no statements to count), branches and statements are not instrumented, and files with no readable source on disk are left out of the table. A statement inside a loop reports one hit, not one per iteration.

`bench` blocks report timings instead of pass/fail; `blackBox` from `@std/testing` wraps values the optimizer must not fold away. `rnx bench` builds the package as an optimized artifact with the bench harness as the entry, then runs it, so the numbers describe the shipped code path rather than the JIT. Pass `--filter` to run a subset.

`--write-result <file>` also writes the results as a schema 1 JSON baseline after the run: `{"schema":1,"benches":[{"name":...,"mean_ns":...,"sd_ns":...,"iters":...}]}`. `mean_ns` and `sd_ns` are numbers in nanoseconds per iteration and `iters` is the integer batch size. Parent directories are created, and the write is atomic (temporary file plus rename), so an interrupted run never leaves a half-written baseline. `--compare <baseline.json>` loads a baseline written this way, runs the benches, and prints one line per bench on stderr: `bench <name> baseline <mean> current <mean> (<delta>%)`. The run exits 1 when a bench is slower than the baseline by more than the tolerance, when a bench in the baseline did not run, or when a bench that ran is not in the baseline. A faster bench never fails the run. `--compare-tolerance-pct <pct>` sets the tolerance in percent and defaults to 10. A missing or malformed baseline is an error before any bench runs. Both flags together work: the old baseline is loaded first, the comparison runs, and the new baseline is written over it afterwards, so `rnx bench --compare bench.json --write-result bench.json` checks against the old numbers and then records the new ones.

```rnx
import { Vec4f } from "@std/simd";
import { blackBox } from "@std/testing";

bench "vec add" {
    let v = new Vec4f(1.0, 2.0, 3.0, 4.0) + new Vec4f(1.0, 1.0, 1.0, 1.0);
    blackBox(Int(v.x()));
}
```

## Terminal output

`rnx` keeps machine output on stdout and status on stderr. Piping stdout never changes the shape of a result line, and it never turns on cursor movement: a live block appears only when stderr is a terminal. This is what keeps `rnx build | grep artifact` and CI logs stable.

Color follows the usual rules. `--color=auto` is the default, `--color=always` keeps escapes in a pipe, and `--color=never` or `--no-color` strips them. `NO_COLOR`, `TERM=dumb`, and `CLICOLOR=0` turn color off; `CLICOLOR_FORCE` and `FORCE_COLOR` turn it on for a pipe. The 256-color and truecolor paths are chosen from `COLORTERM`.

`rnx bench`, `rnx build`, `rnx check`, `rnx download`, and `rnx fetch` draw one small block while work is in flight: a spinner, the current item, a count, and elapsed time. The block is cleared before any permanent line, so failures and summaries are never overwritten. Completed items roll through the block and only the summary remains on screen; failures always print in full. `rnx test` prints its report at the end of the run instead. `RNX_NO_PROGRESS=1` disables the block, and `--quiet` keeps only results and errors.

Wording follows one rule: labels and command names stay lowercase (`artifact:`, `tests:`, `bench`, `build`), while a sentence starts with a capital and ends with a period. `rnx test` ends with a `tests:` summary; `rnx bench` ends with `Ran N benchmark blocks in X.` and reports each result as `bench <name> ... <mean> ns/iter (+/- <sd>) [<iters> iters]`.

## Documentation

A `/** */` block documents the item that follows it: first paragraph of description, then one tag per line: `@param <name>`, `@returns`, `@throws`, `@example`, `@see`. `//!` lines document the module itself. Plain `//` remarks never attach to items. `pub` items without `/** */` docs warn as `L004` under `rnx lint`.

```rnx
/**
* Scale a quote by demand pressure.
*
* @param base price per unit.
* @returns scaled quote.
*/
fn quote(base: Float): Float {
    return base;
}

println!(quote(2.0));
```

`rnx doc` collects documented items into a static site under `target/doc` (`pub` only; `--all` adds internals; `--open` opens a browser; `--json` writes `api.json`). With `--serve`, it generates the site once, then serves the generated tree at `http://127.0.0.1:<port>/` (an ephemeral port on the loopback interface) until you stop it with Ctrl-C. The URL is printed when the server starts. `--serve` cannot be combined with `--json`. Every `@example` in the standard library executes as a documentation test and fails the build when broken.

## CLI command reference

| Command | Purpose | Key flags |
|---|---|---|
| `rnx check` | rapid lexer/parser/module/typecheck, no codegen | `[paths...]`, `-p`, `--json` |
| `rnx dev` | watch sources, hot-swap function bodies at frame boundaries; structural edits restart the session | `[path]`, `--entry F`, `--no-rerun`, `--mcp`, `--screenshot <path>` |
| `rnx repl` | interactive JIT shell | none |
| `rnx run` | compile in memory and run once (Cranelift JIT) | `--entry F`, `-p`, `--context <dir>`, `--locked`, `-- <args>` |
| `rnx build` | write an optimized native binary to `.rnx-cache/build/release/<name>` | `--debug`, `--lib`, `--emit-obj`, `--target`, `--cpu-versions <fat\|baseline>`, `--entry F`, `-p`, `--context <dir>`, `--locked`, `--deny-perf-lints[=codes]`, `--show-perf-notes`, `--fix[--force]`, `--fix-keep-backup` |
| `rnx test` | run `test fn` blocks in the JIT | `[filter/@project...]`, `-p/--package`, `--project`, `--workspace`, `--list`, `--json`, `--skip`, `--exact`, `--nocapture`, `--reporter`, `--output-file`, `--timeout`, `--retries`, `--rerun-failed`, `--bail`, `--shuffle`, `--seed`, `--bench`, `--watch`, `--related`, `--changed-since`, `--coverage`, `--coverage-threshold`, `--coverage-threshold-per-file`, `-u` |
| `rnx bench` | build an optimized artifact and time `bench` blocks | `-p`, `--filter`, `--write-result <file>`, `--compare <file>`, `--compare-tolerance-pct <pct>` |
| `rnx doc` | docs to `target/doc` (HTML or `--json`), or serve the generated site with `--serve` | `-p`, `--open`, `--no-deps`, `--all`/`--private`, `--json`, `--serve`, `--stdlib`, `--out-dir` |
| `rnx lint` | static checks over sources | `[paths...]`, `-p`, `--sarif`, `--json`, `--deny-warnings`, `--fix` |
| `rnx fmt` | format `.rnx` sources | `[paths...]`, `--check`, `--diff` |
| `rnx add` | add a registry (`<name>[@range]`) or local path dependency with capability approval | `<package>[@range]`, `--path <dir>`, `--accept-caps <list>`, `--accept-all-caps` |
| `rnx publish` | publish the current project to the registry (pushes the OCI image when `RNX_OCI_PUSH_URL` is set) | `--registry <url>`, `--token <token>`, `--artifact <digest>` |
| `rnx unpublish` | remove a version published in the last 72 hours | `<name@version>`, `--registry <url>`, `--token <token>` |
| `rnx lsp` | Language Server Protocol over stdio | none |
| `rnx mcp` | Model Context Protocol server over stdio | none |
| `rnx explain` | diagnostic text plus fix | `<code>` |
| `rnx audit` | report capability and tier surface per package, plus advisory check against the lockfile | `--path <dir>`, `--json`, `--export-manifest`, `--licenses`, `--deny-license <spdx>`, `--registry <url>`, `--sbom <cyclonedx\|spdx>`, `--sbom-out <path>` |
| `rnx watch` | run shell commands at startup and on file changes | `-x <cmd>` (repeatable), `-w <path>` (repeatable), `--debounce-ms <n>`, `--clear`, `--once` |
| `rnx timings` | build and report per-pass timings, dep cache hits, and a Chrome trace | `[path]`, `--json`, `-p`, `--trace-out <path>` |
| `rnx outdated` | report locked versions with a newer compatible release (never rewrites the lock) | `-p`, `--json` |
| `rnx bindgen` | generate `bindgen.rnx` plus OCI annotations from C headers | `--header <file>`, `--native-lib <lib>`, `--pkg-name <name>`, `--out <dir>`, `--target`, `--prefix`, `--skip`, `--include`, `--case keep\|camel\|pascal`, `--rename old=new`, `--check` |
| `rnx task` | run a local task or an exported task from a direct dependency (`bindgen` replays the driver table) | `[<ref>]` (lists local tasks when omitted), `--all`, `--explain <ref>`, `--allow <pkg#task>`, `--force`, `--watch`, `-p <package>` |
| `rnx completions` | shell completion scripts | `bash`, `zsh`, `fish`, `powershell`, `elvish` |
| `rnx pack` | deterministic ustar plus SHA-256 | `-p`, `--out-dir`, `--gzip/-z` |
| `rnx unpack` | verify and extract archive | `--out-dir <dir>` |
| `rnx target list` | show built-in target triples, tiers, object formats, facilities, and pack status | `--json`, `--tier <1\|2\|3>` |
| `rnx cpu-features` | print the CPU feature mask (hex) this machine reports | none |
| `rnx sysroot build` | seal a target pack from a source sysroot and a runtime archive | `<triple>`, `--from <dir>`, `--runtime <archive>`, `--out <dir>`, `--builtins <archive>`, `--force` |
| `rnx sysroot publish` | push a sealed pack to an OCI registry | `[<dir>]`, `--repo <bare>`, `--tag <tag>`, `--version <version>`, `--push-url <url>` |
| `rnx sysroot add` | install a target pack from OCI or from a local directory | `<triple>[@<version>]`, `--local <dir>`, `--digest <sha256>` |
| `rnx sysroot list/path/verify` | list installed packs, print the current directory, or rehash a pack | `[--json]`, `<triple>` |
| `rnx sysroot remove/prune` | remove one triple's packs or every non-current digest | `<triple>`, `--keep <n>` |
| `rnx init` | scaffold a new project | `[name]` |
| `rnx setup` | configure editor LSP and highlighting | `<vscode\|zed\|helix\|neovim>` |
| `rnx lock` | resolve dependencies and write `Project.deplock` | `--target <triple>`, `-p <package>` |
| `rnx fetch` | fetch dependencies into the cache and precompile dep products | `-p <package>` |
| `rnx vendor` | copy local package sources into `.vendor/` (downloads from the registry when missing) | `[packages...]`, `--dir <path>` |
| `rnx install` | resolve, download, and precompile every dependency (lock then fetch) | `-p <package>` |
| `rnx update` | re-resolve registry ranges and rewrite `Project.deplock` with new digests | `[packages...]`, `--major`, `-p <package>` |
| `rnx x` | download and run a CLI tool from a package | `<package>[@version]`, `[bin]`, `--yes`, `-- <args>` |
| `rnx download` | seed the registry cache with libraries (`@std/*` when no names are given) | `[packages]`, `--local`, `--registry <url>` |
| `rnx doctor` | check the stdlib cache pin and contents, dep products, linker, store writability, registry reachability, and `rnx` on `PATH` | `--repair-std`, `--registry <url>` |
| `rnx cache status` | report global and project cache usage from the cached snapshot, or rescan with `--reconcile` | `--json`, `--reconcile` |
| `rnx cache prune` | prune reclaimable cache pools to the policy targets | `--max-bytes <bytes>`, `--dry-run`, `--projects`, `--cargo`, `--cargo-target-dir <DIR>` |
| `rnx clean` | empty the project cache recursively | `-p <package>` |

A project with `rust:` dependencies must run `rnx lock` before `rnx build`. `build` does not resolve those dependencies on its own and fails with `E108` until the generated wrappers exist. `rnx install` runs `lock` and then `fetch`.

Global flags: `--no-color` strips ANSI escapes, `-v` enables pipeline logging, `-q` suppresses banners, `--offline` disables automatic target pack fetch, and `--sysroot <dir>` selects a custom root. `--prefer-system` resolves every native dependency from the host library and `--prefer-bundled` from bundled OCI blobs; the two conflict, and per-dependency `native` pins override either.

`rnx dev` runs the compiler on a worker thread and applies updates on the program's own thread. A function-body edit swaps the compiled body in the dispatch table and keeps live state: the next frame renders the new code, with app state, open windows, and native handles intact. A signature, type-shape, added-declaration, or constant change cannot be patched in place; the running program unwinds, the session recompiles, and `Main` runs again. Broken builds keep the last good program and print diagnostics.

For windowed apps the frame loop is the safe point. `rnx dev` sets `RNX_DEV` so the loop uses a bounded wait and checks for updates several times per second instead of blocking on the next input event. Pass `--screenshot <path>` to write a PNG of the first frame and of each hot update; this is the quickest way to inspect HMR from an agent or a terminal. `--no-rerun` keeps the entry from being called again after a swap, which suits servers and other background services.

`rnx download` with no package names resolves every `@std/<module>` at `*` through the registry in a single round-trip and pins the exact versions (plus the seeding date) to a pin file next to the global cache (`RNX_CACHE_HOME` is honored). With names, it downloads `name` or `name@range` libraries (the same SemVer grammar as dependency requirements, with the engine-range check after resolve) into the global cache. With `--local`, it targets the project-local cache (`.rnx-cache/registry/`) instead, with the pin recorded at `.rnx-cache/std-pin.json`. Global downloads land in the content-addressed store (`store/` under the cache root: chunk blobs plus one verified tree per manifest digest; see [Packages and Registries](/manual/18-packages-and-registries)); `--local` keeps the older per-version project layout instead. The installer runs `rnx download` automatically and keeps going with a warning when offline. `rnx doctor` reports a missing pin file or missing packages; `rnx doctor --repair-std` re-runs the seeding and reports how many packages it repaired. `download` and `doctor` accept `--registry <url>` (or `RNX_REGISTRY`) to point at a registry other than the default, which is how a self-hosted registry seeds its own standard library. With an empty cache and no network, `@std/*` imports fail as `E108` naming the registry instead of falling back silently. There is no embedded fallback: the binary carries no stdlib bytes. To seed or hack on the standard library without a registry instead, run `rnx vendor @std/... --dir <DIR>` from a checkout (see below), then point `RNX_VENDOR_DIR` at the staged directory: `@std/*` imports resolve straight from that tree with zero network, the same local-source override that covers every registry package (see [Packages and Registries](/manual/18-packages-and-registries)). Distributors bundle a pre-seeded cache directory and set `RNX_CACHE_HOME` at it. The stdlib sources in this repository are a workspace of packages, one manifest per module, so `RNX_VENDOR_DIR=<repo>/compiler/stdlib/src` resolves every `@std/*` import from the checkout. Repository development needs no export: the root `.cargo/config.toml` sets `RNX_VENDOR_DIR` to `compiler/stdlib/src` as a relative path, so `cargo run`, `cargo test`, and `cargo nextest` resolve `@std/*` from the checkout. The value is not forced, so an explicit `RNX_VENDOR_DIR` in the environment wins. A `rnx` binary installed from the registry carries no checkout path and resolves `@std/*` from the registry cache; the checkout override applies only to repository development and its tests. With a vendor directory, `@std/<name>` accepts either `<dir>/@std/<name>` or `<dir>/<name>`. No second mechanism exists.

Build products key on what the selected stdlib tree contains. With no pin file, the digest hashes each resolved `@std` module's files, so editing a vendored source invalidates the products built from it instead of reusing a stale one. Build output inside a vendored module (`.rnx-cache/`, `target/`) stays out of that hash, so a warm tree does not re-key on its own artifacts.

`rnx install` runs `lock` and then `fetch`, so a fresh checkout gets a lockfile and a warm dependency cache in one step. `rnx run` and `rnx check` already download missing registry packages on demand, but they never write the lock.

`rnx x <package> [bin] [-- args]` resolves and downloads a package, picks a bin from `entries.bins` (or `entries.main` when no bin is declared), prints the package's declared capabilities, asks once, and runs the entry in your current directory. `--yes` approves in CI. It does not add the package to your project or write a lock.

`rnx fetch` downloads every dependency of the current scope and then precompiles the scope: it loads each member's entry module so the dependency resolver records its products. Each product is mirrored from the project cache into the global store at `products/<registry-host>/<package>/<version>/<toolchain>/` (git dependencies under `products/git/<name>/<rev>/<toolchain>/`), next to a `manifest` file holding the content hash, dep set, and toolchain. A product is reused only when the exact pinned version, the toolchain hash, and the content digest all match; floating ranges never populate, and a missing or corrupt entry falls back to the normal path. `rnx build` also keeps whole-program codegen units in a content-keyed global `objects/` pool, so rebuilding the same program with an empty project cache skips LLVM emission. `rnx doctor` lists each pinned dependency as `cached` or `absent` (floating ranges are reported as unpinned). Cache sizes, budgets, and pruning are covered next.

### Cache budgets, status, and pruning

The global cache root (`RNX_CACHE_HOME`, else `$XDG_CACHE_HOME/rnx` or `~/.cache/rnx`) holds pools with different recovery costs. `store/`, `sysroots/`, and `artifacts/` hold downloaded packages, target packs, and pinned artifact blobs. `rnx cache prune` and automatic cleanup leave those pools alone. The reclaimable pools are `products/`, `objects/`, `rust-bridge-target/`, `bridge-wrappers/`, `bridge-surfaces/`, and `bridge-builds/`, plus each project's own `.rnx-cache/`. Use `rnx sysroot prune` to drop old target pack digests. Removing an entry from `store/` is not part of cache pruning.

One policy sets the budgets and watermarks for every pool:

| Setting | Default | Notes |
| --- | --- | --- |
| Global budget | 16 GiB | `RNX_CACHE_MAX_BYTES`, or `--max-bytes <bytes>` on one `rnx cache prune` run. |
| Low watermark | 70% of the global budget | Prune targets are shares of this value, capped by the effective budget below. |
| High watermark | 85% of the global budget | Automatic cleanup runs when usage passes this value, or free space falls under the floor. |
| Free-space floor | 10 GiB, or 10% of the filesystem, whichever is larger (capped at half the filesystem) | `RNX_CACHE_FREE_FLOOR_BYTES`. The effective global budget is the global budget after room for this floor is set aside. |
| Store budget | 8 GiB | `RNX_CACHE_STORE_MAX_BYTES`. Reported in `cache status --json`; cache prune does not delete from `store/`. |
| Project budget | 1 GiB | `RNX_CACHE_PROJECT_MAX_BYTES`. Target for one project's `.rnx-cache/`. |
| Project orphan grace | 30 days (2592000 seconds) | `RNX_CACHE_ORPHAN_GRACE_SECS`. See the project registry below. |

Byte values in these variables are plain byte counts, or a number with a `KiB`, `MiB`, `GiB`, `KB`, `MB`, or `GB` suffix. Suffixes use binary multiples (1024 based), so `16GiB` and `17179869184` mean the same thing. A value that does not parse is ignored and the default applies. The `--max-bytes` flag takes a plain byte count only. Pool targets are shares of the low watermark: `rust-bridge-target` 30%, `bridge-wrappers` 20%, `bridge-surfaces` 10%, and `bridge-builds`, `products`, and `objects` 8% each. The project and store budgets above stand on their own. When free space can be read, a pool target never drops below 64 MiB, even when the effective budget is 0.

```sh
rnx cache status
rnx cache status --json
rnx cache status --reconcile
rnx cache prune --dry-run
rnx cache prune --max-bytes 10737418240
rnx cache prune --projects
rnx cache prune --cargo --dry-run
rnx cache prune --cargo
rnx cache prune --cargo --cargo-target-dir <DIR>
```

`rnx cache status` reads a snapshot (`index/status.json` under the cache root) instead of walking the whole tree, when the snapshot is no more than one hour old. The last row of the text output names the source (`snapshot` or `scan`) and the snapshot age. A missing or expired snapshot triggers a scan, which rewrites the snapshot. `--reconcile` always rescans, rewrites the snapshot, and drops activity entries whose paths no longer exist. Deleting the snapshot by hand is safe: the next status run rescans. The text rows are `global`, `store`, `products`, `objects`, `bridge`, `wrappers`, `surfaces`, `builds`, `project`, `budget`, `free`, `projects`, and `source`. The budget row shows the high watermark with the low watermark and effective budget beside it. The free row shows free space and the floor.

With `--json`, status prints one object. The policy fields are `global_budget_bytes`, `low_watermark_bytes`, `high_watermark_bytes`, `effective_global_budget_bytes`, `store_budget_bytes`, `project_budget_bytes`, `free_floor_bytes`, `free_bytes` (null when free space cannot be read), `auto_gc_enabled`, `needs_gc`, and `under_free_floor`. It also carries `snapshot` (source, generation time, and age in seconds), `buckets` (per-pool byte counts), `pools` (bytes and target bytes for `store`, `products`, `objects`, `bridge`, `wrappers`, `surfaces`, `builds`, and the current `project`, with paths where the pool has a fixed root), `projects`, and `stale_project_caches`. Scripts that need current numbers after manual deletions should pass `--reconcile`.

`rnx build`, `rnx run`, `rnx test`, and `rnx check` record the project root in a registry (`index/projects.tsv` under the global cache root) when they start. `rnx cache status`, `rnx cache prune`, and `rnx clean` also record the current project there. Each record holds the root, the last-seen time, and a known byte count. Product and object hits also record last use in an activity index (`index/activity.tsv` under the owning cache root), updated at most once every 15 minutes for the same entry. Where an activity entry matches a file, pruning uses the later of the activity time and the file mtime, so a recently used product can survive on activity alone. Status counts the registered projects and lists stale candidates. A project is a stale candidate only when both its last-seen time and its `.rnx-cache/` directory mtime are older than the orphan grace (30 days by default), the cache directory exists and is a real directory rather than a symlink, and it is not the current project. Status never deletes a stale cache.

`rnx cache prune` works through the reclaimable pools in order. Products (`.bin` files), global objects (`.o` files), and the current project's `.bin` files go oldest first until each pool reaches its target. The old `registry/` tree left by previous versions is deleted wholesale (everything in it re-derives via `rnx download`); `store/` is retained. The shared Rust bridge target is taken under its target lock on a non-blocking basis: when the lock is held, the bridge part frees nothing and the other pools still prune. Dead bridge output groups are removed whole. Inside the bridge target, Cargo unit directories are removed whole as well: the newest two `build/<pkg>/<hash>/` directories per package survive, and older ones whose newest file is more than 24 hours old go. `incremental/<crate>-<hash>/` directories follow the same keep-two and grace rule. A dead `rnx_bridge_<key>` package group (a key no protected entry uses) loses its keep allowance entirely. One-shot bridge builds run Cargo with `CARGO_INCREMENTAL=0`, so they add no new incremental session directories to the shared bridge target; the sweep above still clears older ones left by other runs. The generated wrapper stores (`bridge-wrappers/`, `bridge-surfaces/`, `bridge-builds/`) are swept oldest digest directory first, whole directories only, after a single-pass size scan that also clears any `.trash` leftovers. Entries used within the last hour are skipped. Each wrapper pool frees at most 32 directories and about 256 MiB per prune call and aims for 75% of its pool target, so a pool far over target can need a second `rnx cache prune` run.

`--cargo` adds Cargo target garbage collection to a prune run. It is off by default, and `--cargo-target-dir <DIR>` is only accepted together with `--cargo`. Without `--cargo`, a prune run never touches a workspace Cargo target directory. The rnx bridge target is different: a normal prune already sweeps it under its target lock, as described above.

With `--cargo`, the workspace target directory is chosen in this order: the `--cargo-target-dir` value, then `CARGO_TARGET_DIR` from the environment (a relative value is read against the current directory), then the `target/` directory of the nearest enclosing Cargo workspace (a directory whose `Cargo.toml` declares `[workspace]`), then `target/` under the current project root. A missing directory is reported and skipped.

The selected directory is refused when it is the rnx bridge target, the global cache root, or a directory inside the global cache root. It is then taken under a non-blocking lock on `<DIR>/.cargo-lock`. When that lock is held, or the directory is refused, the Cargo part frees nothing and the other pools still prune. Under the lock, each Cargo profile directory found under the target (for example `debug/`, `release/`, or `<triple>/debug/`) follows the same rules as the bridge target: whole `build/<pkg>/<hash>/` and `incremental/<crate>-<hash>/` directories go, the newest two per package survive, and older directories go only when their newest file is more than 24 hours old. Lease entries also protect matching names. A real run reports how much it freed and how many unit directories it removed, or that the target already fits those rules.

A workspace target directory grows fastest when several worktrees share one through `CARGO_TARGET_DIR`. Sharing saves cold builds because the worktrees reuse each other's compiled dependencies. Each distinct source state, profile, or feature set still leaves its own unit directories behind, and Cargo keeps them all until a prune removes them. Run the dry run after switching branches in a shared setup, and prune for real when it reports stale units past the grace window. A worktree that diverges for a long time is usually cheaper with its own target directory, since units left by its branch are ones the other worktrees will never reuse.

`--dry-run` deletes nothing. It prints the usage source, then one row per pool (`products`, `objects`, `rust-bridge-target`, `bridge-wrappers`, `bridge-surfaces`, `bridge-builds`, and `project`) with the current size, the target, and how much would be pruned at least. With `--projects`, it also lists each stale project cache and its size. With `--cargo`, it also prints Cargo lines: a `cargo bridge:` line naming how many bridge unit directory entries would go (or that the bridge target lock is held), then a `cargo workspace target <DIR>:` line naming how many workspace unit directory entries would go, or that the directory is not present, or that it was skipped because the Cargo target lock is held or the target was refused. None of those lines deletes anything. Because some steps are bounded per call, a real prune can free less than the dry-run difference; run `rnx cache status --reconcile` afterwards to measure what remains.

Without `--projects`, a prune run leaves other projects' caches alone. With `--projects`, it deletes the stale project caches described above, unregisters each root, and reports the count and bytes freed. The current project is never a candidate.

Cleanup also runs automatically when `rnx build`, `rnx run`, `rnx test`, or `rnx check` finishes, after the main work and before the command returns its exit code. It stays quiet and best effort: a cleanup failure never changes the command outcome. It runs only when a fresh snapshot shows usage over the high watermark, or free space is under the floor. With no fresh snapshot, only the free-space check (one filesystem query, no tree walk) can trigger it. It takes a non-blocking lock and skips the run when another cleanup holds it. Each bounded sweep (`products`, `objects`, and the current project's `.bin` files) removes at most 32 files and about 256 MiB, skipping entries used within the last hour. The wrapper stores follow the same bounds per pool, and at most 4 stale project caches are removed per run. Set `RNX_CACHE_AUTO_GC=0` (or `false`) to turn completion cleanup off. A snapshot older than one hour is never trusted for the watermark check, so run `rnx cache status` (or `--reconcile`) when you want the next build to consider cleanup.

Prune and automatic cleanup also read lease files from `leases/` under the cache root when present, and protect the names they list while unexpired or held. A lease whose writer still holds it stays protected even past its expiry time. A bridge build now writes one lease while it runs, when the lease file can be taken. It starts with the bridge key, adds the surface digests once they are generated, and adds the build digest once the build layout is ready. The expiry is refreshed as those names are added, and the file is removed when the build finishes, so the lease covers the bridge build itself, not the program compile that follows it.

Leases are still not written on every path. The wrapper digest step, `rnx lock`, and the program compile after a bridge build write no lease. Work on those paths is protected by the grace rules above instead: the newest Cargo unit directories survive, unit directories newer than 24 hours survive, and wrapper entries used within the last hour are skipped. Do not rely on a lease file alone to keep a manual prune away from a running build.

`rnx clean` empties the selected project's `.rnx-cache/` (add `-p <package>` in a workspace). It removes every entry directly under that directory: files, nested directories such as `objects/`, `deps/`, `build/`, and `rust-bridge/` recursively, and symlinks as links, without following them to their targets. A missing cache directory is not an error. The project stays registered with a known size of 0. The global cache is not touched.

`rnx fmt` rewrites sources with the canonical style (4-space indents, Egyptian braces, single spaces around binary operators, at most one blank line, no trailing whitespace); comments and string contents are never altered and formatting is idempotent. `rnx lint` checks `L001` (unused variable), `L002` (unused parameter), `L003` (unreachable code), `L004` (missing doc comment), and `L005` (empty block).

## Resolution order

Committed files decide, caches derive. `Project.config` and `Project.deplock` travel with the repository and decide which versions a build uses. Pin files and cache directories are copies on one machine: anything in them can be recreated by `rnx download`, `rnx lock`, or the next build.

### Standard library versions

A local source override (`patch.vendor`, `RNX_VENDOR_DIR`, or `.vendor/<pkg>/`) is consulted before the pins below. Among registry copies of an `@std/<pkg>` package, the version is picked in this order:

| Rank | Source | Version it names |
| --- | --- | --- |
| 1 | `Project.deplock` entry for the package, with a `registry:<pkg>@<version>` source | The locked version. This is the committed layer, so a fresh clone resolves the same `@std/*` versions. |
| 2 | Per-project pin, `.rnx-cache/std-pin.json` | The version recorded for this project only. |
| 3 | Global pin, `std-pin.json` under the global cache root | The version recorded for this machine by seeding. |
| 4 | No lock entry and no pin names the package | The toolchain version: the version `rnx --version` prints for the running binary. |

`rnx download` with no names preseeds 22 tops at `*` and writes the global pin: `alloc`, `async`, `bytes`, `collections`, `config`, `crypto`, `env`, `foundation`, `fs`, `io`, `json`, `log`, `math`, `net`, `os`, `prelude`, `process`, `random`, `regex`, `sync`, `testing`, and `time`. Other tops, including `app`, `ui`, `web`, `webserver`, `realm`, and `simd`, are not preseeded and resolve on the first import that needs them. `rnx download --local @std/<pkg>@<range>` merges that one package into the project pin. `rnx download --local` with no names seeds the same 22 tops into the project cache instead of the global one.

If no lock entry and no pin names a package, the reader also accepts the highest version already present in the project registry (`.rnx-cache/registry/`) or in the global store.

### Prelude selection

Every file sees a prelude without importing it. The compiler always imports `@std/prelude`; the specifier is resolved in this order:

| Rank | Source | Selected prelude |
| --- | --- | --- |
| 1 | `dependencies["@std/prelude"]` in the root `Project.config`, including an `alias:` chain | The aliased package |
| 2 | The active target descriptor's `prelude` field | The target's prelude |
| 3 | Neither of the above | The stock `@std/prelude` package |

Target preludes follow the target. The built-in descriptors name `@std/wasi` for `wasm32-unknown-wasi`, `@std/uefi` for `x86_64-unknown-uefi`, and `@std/freestanding` for the `*-unknown-none` targets; every other built-in target names the stock `@std/prelude`. A project can still override any of these with an alias in its manifest:

<!-- rnx-example: config-fragment complete manifest, but it aliases @std/prelude to a local deps/prelude package that the standalone checker project does not contain -->
```rnx
export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: {
        "@std/prelude": { alias: "@local/prelude" },
        "@local/prelude": { path: "deps/prelude" }
    }
}
```

### Cache locations

| Location | Holds | Deleting it |
| --- | --- | --- |
| Global cache, `~/.cache/rnx` (or `RNX_CACHE_HOME`) | The global `std-pin.json`, the content-addressed registry `store/`, bridge surfaces and wrappers, dependency products, object pools, and installed target packs in `sysroots/` | Loses downloaded packages and compiled products only. `rnx download` reseeds the pin and the preseeded packages, and builds re-download what they need when a registry is reachable. |
| Project cache, `<project>/.rnx-cache/` | The project `std-pin.json`, local registry packages under `registry/`, dependency products, the Rust bridge, patches, and build artifacts under `build/<profile>/` | Loses local copies and compiled products. `rnx clean` empties it, and the next build recreates it. Dependency product keys include the rnx version and the cache-key format, so a toolchain change does not serve stale products. |
| `target/` in the project | Generated documentation output, under `target/doc/` | Loses the last generated doc site. `rnx doc` regenerates it. Native build artifacts do not go here; they go to `.rnx-cache/build/<profile>/`. |

### Environment variables

The variables below are the ones read by the CLI and the frontend (plus `RNX_LINKER` and `RNX_CPU_FEATURES`, which the linker and runtime read) that change resolution, documentation, or builds. A flag wins where a flag sets the same option. Display toggles, internal child-process plumbing, and compile-time build-stamp variables are not listed here.

| Variable | What it overrides |
| --- | --- |
| `RNX_VENDOR_DIR` | Extra local source tree for `@std/*` and registry packages, consulted before the caches and the registry. `patch.vendor` in the manifest wins over it. |
| `RNX_REGISTRY` | Default registry endpoint for resolve, download, audit, and publish when a command flag and the manifest do not name one. |
| `RNX_CACHE_HOME` | Global cache root. Unset, the CLI uses `$XDG_CACHE_HOME/rnx` or `~/.cache/rnx`. |
| `RNX_CACHE_MAX_BYTES` | Global cache budget, default 16 GiB. `rnx cache prune --max-bytes` wins for that run. |
| `RNX_CACHE_STORE_MAX_BYTES` | Budget reported for the `store/` pool, default 8 GiB. Cache prune does not delete from `store/`. |
| `RNX_CACHE_PROJECT_MAX_BYTES` | Prune target for one project's `.rnx-cache/`, default 1 GiB. |
| `RNX_CACHE_FREE_FLOOR_BYTES` | Free space kept aside when the effective global budget is computed. |
| `RNX_CACHE_ORPHAN_GRACE_SECS` | Age, in seconds, past which a registered project cache counts as stale. Default 30 days. |
| `RNX_CACHE_AUTO_GC` | Set to `0` or `false` to turn off automatic cache cleanup at the end of `build`, `run`, `test`, and `check`. |
| `RNX_OFFLINE` | Any non-empty, non-zero value turns off registry downloads and automatic target pack fetch. `--offline` sets it. |
| `RNX_SYSROOT` | Custom sysroot root for the linker. `--sysroot` wins. The root is validated but not pinned in the lockfile. |
| `RNX_SYSROOT_OCI` | OCI repository that `rnx sysroot add` and `rnx sysroot publish` use. Default `ghcr.io/rovelstars/rnx-sysroot`. |
| `RNX_OCI_PUSH_URL` | OCI push base URL for `rnx publish`, `rnx sysroot publish`, and bridge publishing. |
| `RNX_OCI_PUSH_TOKEN` | Token for OCI push, and for pulling a private sysroot pack or bridge artifact. |
| `RNX_OCI_PUSH_USERNAME` | Username for the OCI bearer-token exchange. |
| `RNX_RUST_BRIDGE_OCI` | Bare repository for `rnx publish bridge` when `--repo` is absent. |
| `RNX_TOKEN` | Token for `rnx publish` and `rnx unpublish` when `--token` is absent. A manifest `registry.token_env` entry can name this variable, or another one, for registry requests. |
| `RNX_TARGET_ENV` | Target environment (`gnu`, `msvc`, and so on) used when computing the host triple. |
| `RNX_PREFER_NATIVE` | Default source for native dependencies: `system` or `bundled`. Manifest pins and the `--prefer-*` flags win. |
| `RNX_NATIVE_LINK` | `1` forces the in-house linker, `0` forces the C compiler driver. |
| `RNX_LINKER` | Linker selection for native links. An explicit programmatic override wins over it, and it wins over a `build.linker` value in `Project.config`. |
| `RNX_CPU_FEATURES` | Hex CPU feature mask pinned in the runtime, replacing the detected mask used for runtime dispatch. |
| `RNX_JOBS` | Parallel worker count. `--jobs` and the `jobs` profile key set the same option. |
| `RNX_MEMORY_CAP` | Build memory cap, in bytes or with a `KB`/`MB`/`GB` suffix. `--memory-cap` and the `memory_cap` profile key set the same option. |
| `RNX_CPU_VERSIONS` | CPU feature-set mode for native builds: `fat` or `baseline`. `--cpu-versions` wins. |
| `RNX_RUST_LTO` | `0` forces the native-archive Rust bridge instead of an LTO link. |
| `RNX_RUST_LTO_MODE` | Rust bridge LTO mode for the release link: `thin` or `fat`. |
| `RNX_STRICT_RUST_LLVM` | `1` turns the rustc/LLVM version-mismatch warning at `rnx lock` into an error. |
| `RNX_RUSTC_LLVM` | LLVM version string reported for `rustc`, used by the bridge toolchain checks at `rnx lock`. |
| `RNX_RUST_TARGET_ROOT` | Shared Cargo target root for Rust bridge builds, replacing the one under the global cache. |
| `RNX_MESH` | `1`, `true`, `yes`, or `on` turns on mesh product builds without `--mesh`. |
| `RNX_MESH_TOKEN` | Shared token a mesh node requires from coordinators. The node's `--token` flag reads the same variable. |
| `RNX_MESH_INSECURE` | `1`, `true`, `yes`, or `on` selects plaintext mesh transport instead of TLS. |
| `RNX_MANUAL_DIR` | Directory holding the manual markdown files, read first by the MCP server's spec resources. It counts only if it contains `01-lexicon-and-structure.md`. |
| `RNX_STDLIB_API` | Explicit path to a stdlib `api.json` catalog for the MCP server, replacing the cached catalog. |
| `RNX_MCP_RUN_TIMEOUT_SECS` | Timeout, in seconds, for one MCP `run` call. Default 30. |
| `RNX_MCP_JOB_TIMEOUT_SECS` | Timeout, in seconds, for a background MCP job. Default 180. |

### Documentation targets

`rnx doc` picks its packages by where it is run:

- At a workspace root: every member, or the one member named with `-p`/`--package`. Unless `--no-deps` is given, the direct path dependencies of the selected members are added as well, including alias entries that resolve to a path dependency. Each package is deduplicated by name.
- In a single project: that project, plus its direct path dependencies under the same rule, unless `--no-deps` is given.

Under the same rule, `@std` packages the selected packages actually import are added from the seeded standard library (registry and git dependencies are not). `--stdlib --json` documents the whole seeded standard library instead of the project. Output goes to `target/doc/` (`index.html` for the site, `api.json` with `--json`, one subdirectory per package when more than one package is rendered).

```sh
rnx doc
rnx doc --no-deps
rnx doc --serve
rnx doc --stdlib --json
```

`--serve` generates the site once, then serves the generated tree at `http://127.0.0.1:<port>/` on the loopback interface with an ephemeral port, until you stop it with Ctrl-C. It cannot be combined with `--json`.

## Native matrix and author tasks

Native dependencies choose their source per entry: a host system library or a bundled OCI blob. The declaration carries the choice:

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "colony", version: "0.4.0" },
    artifacts: "ghcr.io/org/colony",
    dependencies: {
        zlib: { native: "z", system: true, version: ">=1.2.0" },
        codec: { native: "codec", from: "libcodec.so" }
    }
}
```

`version` constrains the source: the installed host library for `system: true`, the declaring package's own version for bundled sources. Ranges use the same grammar as SemVer requirements (`*`, `^`, `~`, `>=`, exact). `from` selects a blob by its OCI title from the package's own `artifacts` image and implies `system: false`; a `from` entry without a declared `artifacts` image is an `E108` error. `system: true` consumes the host library only after verifying the version: the check runs `pkg-config --modversion <lib>`, falling back to `ldconfig -p` for presence. A mismatch or a missing library fails the lock closed and names the mismatch, with no silent fallback. `path` vendors a local checkout instead and cannot combine with `system: true`, `version`, or `from`.

Every dependency accepts a `link` key with `static`, `dynamic`, or `auto` (default `auto`). Only native entries provide shared objects, so `dynamic` on a path, git, tarball, or registry entry is an `E108` error. For native entries `auto` resolves to `dynamic` when a shared object exists (a host library or a `from` title) and to `static` otherwise; an explicit `static` or `dynamic` is recorded as-is. The lockfile stores the effective choice per entry in a `link` field (`static` or `dynamic`), and changing it requires `rnx lock`. A verify against a lock with a different `link` fails naming the mismatch.

Each package also declares its grant with a top-level `license` field holding one SPDX id (`MIT`, `Apache-2.0`, `LGPL-3.0-only`, and the rest of the known set). The id must be known or the manifest fails with `E108`. The lockfile carries each locked package's license alongside its `link`, so `rnx audit --licenses` can report the graph without network access.

The library author declares the default, but the final consumer re-pins any transitive native dependency from the root `Project.config`:

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "app", version: "1.0.0" },
    dependencies: {
        sqlite3: "^3.45.0"
    },
    native: {
        sqlite3: { system: true, version: ">=3.40.0" }
    }
}
```

The `native` table is root-only; member and dependency tables are ignored. The `--prefer-system` and `--prefer-bundled` global flags set the default for every entry without an explicit pin (or `RNX_PREFER_NATIVE=system|bundled` when the flags are absent; the flags win). Explicit pins override both. A flag that flips a declared source keeps the declared `version` constraint and checks it against the new source. A host-oriented range that the flipped source cannot satisfy fails the lock with the mismatch named, and an explicit pin without `version` clears it. The lockfile records the effective choice per entry (`native:<lib>+system` with the installed version, `native:<lib>#<title>` with the owning image digest, plain `native:<lib>` for the automatic role-plus-platform match), so locked builds resolve offline and identically. Re-lock after changing a pin or a flag; a locked verify with different preferences fails as a source mismatch, which is the point.

Author-local automation lives in two more tables. `bindgen` drives the generator without flags:

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "demo", version: "0.1.0" },
    bindgen: {
        headers: ["include/foo.h"],
        include: ["include"],
        prefix: ["foo_"],
        skip: ["foo_debug"],
        case: "camel",
        rename: ["foo_open=openDb"],
        native_lib: "foo",
        outputs: {
            "src/gen": { title: "foo.rnx" }
        }
    }
}
```

`rnx task bindgen` replays the driver for every output directory, writing `<dir>/<title>` plus `<dir>/bindgen.oci.json`. (`bindgen` the task name is reserved: a `tasks.bindgen` entry is rejected.) The `tasks` table holds the rest:

<!-- rnx-example: config -->
```rnx
export default {
    project: { name: "demo", version: "0.1.0" },
    tasks: {
        icons: {
            file: "tools/icons.rnx",
            export: true,
            description: "Render the app icon set",
            runs_in: "project",
            inputs: ["assets/icons"],
            outputs: ["build/icons/**"]
        },
        build: {
            steps: [{ shell: target.os == "windows" ? "rnx build --target x86_64-pc-windows-msvc" : "rnx build" }],
            matrix: ["x86_64-unknown-linux-gnu", "aarch64-apple-darwin"]
        },
        release: {
            tasks: ["icons", "build"],
            strategy: "parallel",
            on_failure: "continue"
        },
        dist: ["icons", "build"]
    }
}
```

Each task holds exactly one body. `{ file: "tools/icons.rnx" }` names a package-relative rnx file with `fn Main(): Int`, which the runner starts as a program. `{ steps: [{ shell: "..." }] }` runs external commands, and a step may call another task with `{ task: "<ref>" }` in place of `shell`. `{ tasks: ["icons", "build"] }` is a group, and a bare array is the short form of one. Declaring two bodies fails with `E108`. A string in a group or a `{ task: ... }` step is always a task reference, never a command, so shell is written out as an object every time.

Every body accepts `export`, `runs_in`, `description`, `inputs`, and `outputs`. `runs_in` is `"package"` (the default, the defining package's directory) or `"project"` (the invoking project's directory). `export: true` requires a `description`. `matrix` belongs to a `steps` task and runs every step once per target triple, each leg seeing its own `target`. `strategy: "serial" | "parallel"` and `on_failure: "stop" | "continue"` belong to a group. `on-failure` still parses as the older spelling; write `on_failure`. The manifest sandbox (`const`, spreads, ternaries, `switch` on `target`, member access, no interpolation) is the whole expression language, so work that needs more belongs in a file body.

A reference with no `#` is local. `<package>#<task>` names an exported task in a direct dependency or a workspace member:

```sh
rnx task build                # local task
rnx task @std/app#bundle      # exported task in a direct dependency
rnx task core#build           # workspace member
```

`#icons` and `self#icons` are errors, since the bare name already means the current package. Task names are lowercase letters, digits, and hyphens, so a hyphenated key needs quotes. Task cycles and unknown names fail closed with `E108`.

`rnx task` lists the local tasks, and `rnx task --all` adds the imported exported tasks with the package each one came from. `rnx task <ref>` runs one, `rnx task --explain <ref>` prints the resolved graph without running it, and `rnx task -p <package> <ref>` works in a workspace member's context.

A task from a workspace member is part of the same project and runs without approval. A task from an external dependency is resolved down to its leaves, a file or a shell script, before anything runs. The graph is printed, and the approval is stored in `.rnx/tasks.consent` keyed by content hash, so a changed file or script prompts again. `rnx task --allow <pkg#task>` approves a graph in CI. Local tasks need no approval.

A task that declares `inputs` or `outputs` is skipped when the recorded input hash still matches and every output exists. `rnx task --force` runs it anyway. A task with neither field always runs. `rnx task --watch` reruns when the selected package's files change, after the first run finishes.

`rnx run` and `rnx build` accept `--context <dir>`, which reads the manifest, lock, and capability ceiling from that project while running the given file. `rnx task` passes it for file bodies, so a task from a dependency runs with the invoking project's grants instead of the library's.

No command other than `rnx task` runs a task, and there are no lifecycle hooks. Exported tasks are the ones that travel: publishing keeps them in the stored `Project.config` with their `description`, `runs_in`, `inputs`, and `outputs`, and drops private tasks along with `bindgen`. An exported task's text is public, so name an environment variable and never paste the token.

Publishing a version that declares `artifacts` can push the image itself. Stage per-target blobs under `.rnx-cache/publish/<target>/<role>/<title>` (roles `runtime`, `wasm`, `bindgen`, `media`; the author's matrix tasks produce these), point at an endpoint, and publish:

```sh
export RNX_OCI_PUSH_URL=https://ghcr.io
rnx publish
```

The pipeline replays `rnx task bindgen`, assembles one manifest per target plus the bindings manifests into a single index, cross-checks every staged file against the index before asserting, pushes blobs, manifests, and the index, then captures the index digest into the frame's `artifactDigest` automatically, with no hand-copied hashes. A `--artifact` flag that disagrees with the pushed digest fails closed. Without the push URL, publish keeps the old behavior: `--artifact sha256:<hex>` asserts a prebuilt image, fetched by that digest, verified against it, and cross-checked against the local project cache (`.rnx-cache/artifacts/`, seeded from the global `~/.cache/rnx/artifacts/` store; cache hits print a notice and skip the download). The push URL always comes from the environment, never from `Project.config`, since the registry endpoint is environment, not package identity.

Every new failure here reports `E108` with the cause in the message; no new diagnostic codes were added.

## Sessions, artifacts, and linking

Commands fall into two groups. Sessions (`rnx dev`, `rnx run`, `rnx test`, `rnx repl`) compile in memory with the Cranelift JIT and never write a binary. Artifacts (`rnx build`, `rnx bench`) compile through LLVM and write a file on disk. Both optimize by default. No command lists an engine or optimization switch in its help: pick the command for the job.

`rnx build` emits an LLVM object for the host target, runs the standard LLVM `default<O3>` pipeline over per-function `.text.<name>` (and `.rodata.<name>`) sections, links it against the embedded native runtime archive with mold first, then LLD, then the system linker, and marks the output executable. `--debug` instead emits an unoptimized object with DWARF line tables and links the shared runtime. The program's `Main` return value becomes the process exit code. `--lib` and `--emit-obj` keep their usual meanings. Rebuilding identical sources with identical flags yields byte-identical binaries. Mach-O targets use `__TEXT,__text` and `__TEXT,__const` section names and the in-house linker described under macOS below.

Compiler-internal flags stay available for debugging the toolchain but are hidden from `--help`: `--opt-level <0|1>`, `--backend <interpreter|cranelift|llvm>`, `--time-passes`, `--trace <path>`, `--perf-map`, and `--expand-macros`.

Exit code is `0` on success, `1` on compile errors, thrown errors, or fatals. An uncaught throw prints as `Uncaught exception: <value>` on stderr, followed by a bounded error trace controlled by `--backtrace`, `RNX_BACKTRACE`, or `diagnostics.backtrace`; `println!()` output goes to stdout on both the JIT and AOT paths through the shared `rnx_print_*` runtime symbols. See [Diagnostics Directory](/manual/17-diagnostics-directory) for the trace modes and frame format. `rnx run` prints only program output; the `Main` return value is not echoed. The `P201` performance warning prints to stderr after a successful build. The performance scan behind the `P202` and `P203` warnings is off by default, so a plain build does not emit them. `--show-perf-notes` (or `RNX_SHOW_PERF_NOTES=1` when the flag is absent) turns the scan on and also shows the `P101`/`P102` performance notes. Denying `P202` or `P203` with `--deny-perf-lints` turns the scan on too. `--deny-perf-lints` exits `1` when a denied warning is present without changing the built binary, and unknown codes exit `2`. `rnx build --fix` attempts the proven automatic rewrite for fixable `P201` ZeroInit cases (preview diff, `.bak` backup, re-parse plus rebuild plus output comparison, byte-for-byte rollback on any failure); anything else is refused with `no autofix available`.

## Editors and language servers

`rnx lsp` launches a Language Server Protocol server on stdio using zero-dependency in-tree JSON-RPC framing (`Content-Length` headers). It serves one open document set: `textDocument/didOpen` and `textDocument/didChange` re-run the typechecker and linter and push `textDocument/publishDiagnostics` (compiler errors at severity 1, lint warnings at severity 2, 0-based ranges, `E`/`L` codes under source `"rasmalai"`); `didClose` clears with an empty array. `initialize` advertises full-sync text documents (`textDocumentSync: 1`); `shutdown` plus `exit` ends the loop (exit 0 when shutdown was requested, 1 otherwise). Internal log lines go to stderr so stdout stays clean JSON-RPC.

The recommended way to wire an editor to this server is `rnx setup <vscode|zed|helix|neovim>`: it installs the VS Code extension when a local `.vsix` is present, prints dev-extension steps for Zed, and merges the shipped presets for Helix and Neovim idempotently. The full per-editor walkthrough lives in [Editor Setup](/guide/09-editor-setup).

Neovim: copy `editors/neovim/rasmalai.lua` into your config (it sets the `rasmalai` filetype for `*.rnx` and starts `rnx lsp` with `Project.config` root detection):

```lua
vim.filetype.add({ extension = { rnx = "rasmalai" } })
vim.api.nvim_create_autocmd("FileType", {
  pattern = "rasmalai",
  callback = function()
    vim.lsp.start({
      name = "rasmalai",
      cmd = { "rnx", "lsp" },
      root_dir = vim.fs.root(0, { "Project.config", ".git" }),
    })
  end,
})
```

Helix: merge `editors/helix/languages.toml` into yours (or point `HELIX_RUNTIME` at it):

```toml
[[language]]
name = "rasmalai"
scope = "source.rnx"
file-types = ["rnx"]
roots = ["Project.config", ".git"]
language-servers = ["rnx-lsp"]

[language-server.rnx-lsp]
command = "rnx"
args = ["lsp"]
```

`editors/vscode/` is the packaged extension (manifest, TextMate grammar covering `source.rnx` plus `*.rnx`, language configuration, stdio LSP client in `src/extension.ts`). It activates on `*.rnx`, starts `rnx lsp` (configurable via `rasmalai.serverPath`), and reads `rasmalai.trace.server` for protocol tracing. Helix users take the `languages.toml` stanza above; Zed users take `editors/zed/languages/rasmalai/config.toml` plus the `rnx-lsp` settings snippet commented at its bottom:

```json
{
  "lsp": { "rnx-lsp": { "binary": { "path": "rnx", "args": ["lsp"] } } },
  "languages": { "Rasmalai": { "language_servers": ["rnx-lsp"] } }
}
```

`editors/tree-sitter-rasmalai/` holds the Tree-sitter grammar (`grammar.js`, scope `source.rnx`, `*.rnx`) with `queries/highlights.scm`, `queries/locals.scm`, `queries/folds.scm`, `queries/outline.scm`, and `queries/indents.scm`. The generated `src/parser.c`, `src/grammar.json`, and `src/node-types.json` are not committed: CI rebuilds them from `grammar.js` with `tree-sitter generate`, checks them with `tree-sitter test`, and publishes them as build artifacts (see `.github/workflows/tree-sitter.yml`). Check query captures locally with `tree-sitter query`.

## Sysroots and target packs

A sysroot carries the link inputs and the target runtime for one triple. The host toolchain uses the host directly. A cross target needs a target pack: a content-addressed directory with a version 2 `sysroot.json` and the per-target library tree.

```sh
$SYSROOT/
  sysroot.json
  lib/rustlib/<triple>/lib/    # crt1.o, crti.o, crtn.o, crtbegin/end, libc.a, libm.a, ...
```

Packs carry no C headers and no `@std` source. Link map entries in `sysroot.json` are normalized relative names resolved against the declared search directories. Absolute paths, `..`, symlinks, device files, and FIFOs are rejected. `integrity.digest` is SHA-256 over the canonical manifest and every file except the manifest itself, in sorted path order, so the identity never depends on mtimes or other file metadata. A corrupt byte, a missing file, or a manifest that disagrees with the target descriptor fails `E124` and names the pack directory and the failing path.

Installed packs live in one store:

```sh
$RNX_CACHE_HOME/sysroots/     # ~/.cache/rnx/sysroots by default
  <triple>/
    current                   # text file holding one digest
    sha256:<hex>/
      sysroot.json
      lib/rustlib/<triple>/lib/...
  tmp/                        # download and validation staging
```

Install and inspect with `rnx sysroot`:

```sh
rnx sysroot add aarch64-unknown-linux-musl
rnx sysroot add aarch64-unknown-linux-musl@0.2.2
rnx sysroot add --local ./my-pack
rnx sysroot list
rnx sysroot list --json
rnx sysroot path aarch64-unknown-linux-musl
rnx sysroot verify aarch64-unknown-linux-musl
rnx sysroot remove aarch64-unknown-linux-musl
rnx sysroot prune --keep 2
```

`add` fetches `ghcr.io/rovelstars/rnx-sysroot:rnx-<toolchain-version>-<triple>` and verifies the index digest, the manifest digest, the blob digest, the `sysroot` kind and role annotations, the target annotation, and the pack `integrity.digest` before installing. The published package is public, so a plain `rnx sysroot add <triple>` fetches an anonymous registry token and needs no credentials. A private mirror needs `RNX_OCI_PUSH_USERNAME` and `RNX_OCI_PUSH_TOKEN`. A version suffix uses that version in the tag. `--local <dir>` installs a hand-built pack after the same validation, and `--digest sha256:<hex>` asserts the expected digest. `RNX_SYSROOT_OCI` overrides the repository for a mirror. `list` shows the triple, digest, tier, and current marker; `prune` never removes the digest named by `current`.

### Building a target pack

`rnx sysroot build` turns a source sysroot and a runtime archive into a sealed pack. It discovers the CRT objects, C library archives, compiler-rt builtins, and runtime archive from any number of `--from` roots, writes the version 2 manifest from the target descriptor, copies only the selected files into `lib/rustlib/<triple>/lib`, computes `integrity.digest` with the same code that verifies an installed pack, and reloads the result before it reports success.

```sh
rnx sysroot build x86_64-unknown-linux-musl \
  --from /usr/lib/x86_64-linux-musl \
  --from /usr/lib/gcc/x86_64-linux-gnu/13 \
  --runtime compiler/runtime/bundle/target/x86_64-unknown-linux-musl/release/libruntime_native.a \
  --builtins /usr/lib/llvm-23/lib/clang/23/lib/linux/libclang_rt.builtins-x86_64.a \
  --out /tmp/musl-pack
rnx sysroot add --local /tmp/musl-pack
rnx sysroot verify x86_64-unknown-linux-musl
```

The source root can be a distro sysroot (`/usr`), a cross toolchain root, a GCC directory that carries `crtbeginT.o` and `crtend.o`, or an already staged `lib/rustlib/<triple>/lib` tree. The builder looks in the conventional `lib`, `lib64`, `usr/lib`, `usr/lib/<triple>`, `usr/lib/<arch>-linux-<env>`, MinGW, and Clang directories under each root. A runtime-only target such as UEFI or WASI needs only `--runtime`. `--builtins`, `--loader`, `--kernel-min`, `--glibc-baseline`, `--prelude`, and `--abi` override the descriptor when a toolchain needs it. The output directory is replaced only with `--force`, and two different inputs that want the same pack filename fail instead of overwriting each other.

A pack is published with the same digest it was sealed with:

```sh
RNX_OCI_PUSH_USERNAME="$GITHUB_ACTOR" \
RNX_OCI_PUSH_TOKEN="$GITHUB_TOKEN" \
rnx sysroot publish /tmp/musl-pack
```

The default repository is `ghcr.io/rovelstars/rnx-sysroot` and the default tag is `rnx-<toolchain-version>-<triple>`. `--repo`, `--tag`, `--version`, and `--push-url` override them. The pushed index and manifest carry `org.opencontainers.image.source=https://github.com/rovelstars/rasmalai`, so GHCR links the package to this repository. `rnx sysroot add` uses the same bearer-token exchange, which means a private package works when `RNX_OCI_PUSH_USERNAME` and `RNX_OCI_PUSH_TOKEN` are set.

`rnx lock` pins the installed pack for every triple in `project.targets` and for an explicit `--target`. The lockfile is version 4 and carries a sorted `sysroots` map:

<!-- rnx-example: fragment abbreviated Project.deplock shape; ... stands for the locked package entries and the digest is shortened -->
```rnx
export default {
    version: 4,
    grants: [...],
    grantsHash: "sha256:...",
    packages: [...],
    sysroots: {
        "aarch64-unknown-linux-musl": "sha256:..."
    }
}
```

Version 4 adds a top-level `grants` list with its `grantsHash`, and each package records `requires`, `effectiveRequires`, and (when present) `dynamicRequires` instead of a single `capabilities` list. The standard library lockfile shipped in the source tree (`compiler/stdlib/src/Project.deplock`) is version 4. Older locks still parse through a compatibility path: a version 3 `capabilities` list is read as both `requires` and `effectiveRequires`, and grants stay empty. Lock verification rejects any lock below version 4 with `E108` and the `rnx lock` fix, so an old lock parses and can be upgraded by relocking, but it does not pass a locked build. `rnx build --locked` and `rnx lock` verification rehash the installed pack for each pinned triple and fail `E124` on a missing pack or a digest mismatch. A cross build for a triple with no pin is allowed and uses the current pack; the next `rnx lock` records it.

`--offline` and a non-empty, non-zero `CI` disable automatic pack fetch. A missing pack then fails `E124` with a hint to run `rnx sysroot add <triple>`. `--sysroot <dir>` and `RNX_SYSROOT` still override the store for local development; the custom root is validated but is not pinned. `rnx target list` reports a `PACK` column, either `installed sha256:<prefix>` or `missing`, next to each built-in descriptor.

The host target needs no pack. Linux targets select the C library by triple, never by host probing:

| Triple | C library | Link mode |
|---|---|---|
| `x86_64-unknown-linux-gnu` | glibc | dynamic dev, static release (as before) |
| `x86_64-unknown-linux-musl` | musl | always fully static |
| `aarch64-unknown-linux-gnu` | glibc | `--emit-obj` only (linking runs on the host) |

Cross builds select and validate the pack for the requested triple. The pack's link map supplies the link inputs: `crt` and `crt_end` for each mode (`static`, `dynpie`, `staticpie`), `libs` for `c`, `m`, `pthread`, `dl`, `rt`, and `gcc_s` (a null value omits the library), and `builtins` for the compiler-rt archive when the pack ships one. Bare names resolve against `link.search`, then the pack's `lib/rustlib/<triple>/lib`, then the host search path. A declared file that is missing fails `E124` naming the pack and the file, and a non-empty link map that omits the requested CRT mode fails the same way.

The runtime archive also comes from the pack. `rnx` reads `runtime.file`, verifies the recorded `runtime.sha256`, and requires `runtime.abi` to equal the compiler's runtime ABI (1). A mismatch is `E124` naming the target and both ABI values. The embedded archive is the host fast path. A host build ignores an installed host pack unless the lock pins that triple in `sysroots` or `--sysroot`/`RNX_SYSROOT` names a v2 pack. The pack digest, the runtime archive sha256, and the runtime ABI all feed the build key, so replacing a selected pack rebuilds the artifact.

The musl target needs musl libraries packed at `lib/rustlib/x86_64-unknown-linux-musl/lib` (or reachable via `RNX_LIB_DIRS`); without them the link fails closed naming the expected directory instead of silently falling back to glibc. The baked loader path follows the triple: `/lib64/ld-linux-x86-64.so.2` for glibc, `/lib/ld-musl-x86_64.so.1` for musl. The `cc`-driver fallback path refuses musl targets outright. Musl links fully static through the native backend. `rnx target list` is the authoritative list of accepted triples.

AArch64 Linux is Tier 2. The in-house linker handles AArch64 ELF objects, static and static-pie executables, and dynamic glibc executables: absolute and pc-relative data, `adrp`/`add`/`ldr` page addressing, branches, GOT loads, PLT calls, local-exec and initial-exec TLS, and `R_AARCH64_RELATIVE` static-pie relocations. `rnx build --target aarch64-unknown-linux-gnu` links through the native backend, and `--emit-obj` emits an AArch64 object without one. A full linked executable additionally needs the target pack's AArch64 `libruntime_native.a`, which the pack build job supplies; without a real archive the link fails at the archive input, and the runtime ABI check still applies. The linker tests assemble AArch64 fixtures with `aarch64-linux-gnu-as`, link them with the in-house backend, and run the result with `qemu-aarch64-static`:

```sh
aarch64-linux-gnu-as -o main.o main.s
qemu-aarch64-static -L /usr/aarch64-linux-gnu ./main
```

The backend rejects general-dynamic TLS instead of emitting a wrong sequence, and reports misaligned or out-of-range relocations as linker errors. Two links of the same inputs are byte-identical.

`x86_64-pc-windows-gnu` is Tier 2. The in-house PE backend reads x86_64 COFF objects and archives, including COMDAT and weak externals, resolves imports from MinGW-style import libraries, and writes PE32+ images: console subsystem by default, `.text`/`.rdata`/`.data`/`.bss`/`.pdata`/`.xdata` sections, an import directory with ILT/IAT, and a `.reloc` directory for absolute pointers. `rnx build --target x86_64-pc-windows-gnu` uses the pack's `crt2.o`, import libraries, builtins, and runtime archive; `--emit-obj` still emits a COFF object without linking. A missing pack is `E124`.

Windows execution is not validated on Linux: this environment has no MinGW toolchain and no Wine. The CI job must provide the Wine gate before Tier 1. Structural tests assemble fixtures with `llvm-mc`, build import libraries with `llvm-dlltool`, inspect output with `llvm-readobj`, and compare machine, subsystem, entry, section permissions, imports, and relocation kinds against `lld-link`.

`aarch64-apple-darwin` and `x86_64-apple-darwin` are Tier 2 and console-only. `rnx build --target aarch64-apple-darwin` or `x86_64-apple-darwin` links through the in-house Mach-O backend: 64-bit Mach-O objects, BSD archives, and `.tbd` stubs from the pack become an `MH_EXECUTE` image with `__PAGEZERO`, `__TEXT`, `__DATA_CONST` when present, `__DATA`, and `__LINKEDIT`, followed by `LC_MAIN`, `/usr/lib/dyld`, `LC_LOAD_DYLIB`, `LC_BUILD_VERSION`, `LC_DYLD_INFO_ONLY`, and an ad-hoc `LC_CODE_SIGNATURE`. The linker covers the arm64 and x86_64 relocations the compiler and `libSystem` stubs use, including GOT loads, subtractor pairs, addends, and thread-local descriptors. `--emit-obj` still emits a Mach-O object.

The pack supplies the startup objects, `libSystem.tbd`, optional builtins, and `libruntime_native.a`. A missing pack is `E124`, and a declared pack file that cannot be read is also `E124`. Frameworks, Objective-C, universal or fat binaries, and chained fixups are out of scope.

macOS execution is not tested on this Linux host: there is no macOS runner and no Apple SDK. Structural tests assemble fixtures with `llvm-mc`, inspect the image with `llvm-objdump`, check the ad-hoc signature blob and thread-local descriptor offsets, verify two links are byte-identical, and compare structure against `ld64.lld`. The CI job must run the linked executables on macOS before the target leaves Tier 2.

`x86_64-unknown-uefi` is Tier 3 and experimental. `rnx build --target x86_64-unknown-uefi` links through the same PE writer with subsystem 10 (`IMAGE_SUBSYSTEM_EFI_APPLICATION`) and entry `efi_main`, so the output is a firmware application, not a console program. The image imports nothing, carries no `.idata` section, and needs no C runtime. The pack ships only `libruntime_native.a` and `sysroot.json`; `--emit-obj` still emits a COFF object and needs no pack. A missing pack is `E124` with a hint to run `rnx sysroot add x86_64-unknown-uefi`.

The target runtime lives in `compiler/runtime/uefi`, a detached `no_std` crate built for the triple:

```sh
cargo build --manifest-path compiler/runtime/uefi/Cargo.toml \
  --target x86_64-unknown-uefi --release
```

It supplies `efi_main`, a Boot Services allocator, strings, arrays, `Any` boxing, integer and float rendering, a ConOut writer, a COM1 writer for captures, and a panic handler. `@std/uefi` is the prelude and console package for the triple: `println!` renders its arguments and writes one line to ConOut and COM1, and the package re-exports the foundation catalog and `Date`.

The boot gate runs the image under qemu with OVMF:

```sh
qemu-system-x86_64 -machine q35 -m 256 -bios /usr/share/edk2/x64/OVMF.4m.fd \
  -drive format=raw,file=fat:rw:esp -display none -serial stdio -no-reboot
```

Place the PE at `EFI/BOOT/BOOTX64.EFI` inside the `esp` directory. Stage a pack from a locally built archive with `rnx sysroot build x86_64-unknown-uefi --runtime <archive> --out <dir>`, then install it with `rnx sysroot add --local <dir>`. `compiler/cli/tests/uefi_boot.rs` builds the runtime archive, stages and installs a pack, checks the PE headers with `llvm-readobj`, and asserts the serial capture contains the expected line. The test skips when `qemu-system-x86_64`, OVMF, or the Rust target is absent.

Limits: maps, sets, JSON, files, sockets, threads, and the event loop are not implemented by the UEFI runtime, and a program that uses them fails at link with the missing symbol. `println!` renders `Int`, `Bool`, `Float`, `String`, and `null`; arrays and objects render as placeholders. The entry must be named `Main`.

`wasm32-unknown-wasi` is Tier 3 and experimental. `rnx build --target wasm32-unknown-wasi` links a WASI command module with the in-house wasm linker, and `--emit-obj` emits the relocatable wasm object without a pack, like the COFF and Mach-O paths.

The link model is wasm-specific. The linker reads LLVM relocatable objects: type, import, function, table, memory, global, export, element, code, data, and data-count sections, plus the `linking` custom section with its symbol table and `reloc.CODE` / `reloc.DATA` relocation sections. Archive members are pulled on demand, so the runtime archive contributes only the members the program references. Symbols resolve across objects, function, global, and table indices are renumbered, data segments are laid out, and the relocations the compiler and `rustc` emit are applied: `FUNCTION_INDEX_LEB`, `TABLE_INDEX_SLEB`, `TABLE_INDEX_I32`, `MEMORY_ADDR_LEB`, `MEMORY_ADDR_SLEB`, `MEMORY_ADDR_I32`, `MEMORY_ADDR_REL_SLEB`, `TYPE_INDEX_LEB`, `GLOBAL_INDEX_LEB`, `GLOBAL_INDEX_I32`, `FUNCTION_OFFSET_I32`, `SECTION_OFFSET_I32`, `FUNCTION_INDEX_I32`, and `TABLE_NUMBER_LEB`. An unknown relocation type fails as `E108` instead of producing a module that traps later.

The layout is fixed and deterministic: static data starts at 1024, one mebibyte of stack follows it, `__stack_pointer` starts at the stack top, `__heap_base` points at the first byte the runtime allocator owns, and the initial memory covers both plus one page. Function table slot 0 stays empty so a null function reference stays distinguishable; every function whose address is taken gets the next slot. Two links of the same inputs are byte-identical. Sections appear in one fixed order: type, import, function, table, memory, global, export, element, data count, code, data. The module exports `_start` and `memory` and imports only `wasi_snapshot_preview1` `fd_write` and `proc_exit`.

The pack ships only `libruntime_native.a` and `sysroot.json`: no headers, no `@std` source, and no wasi-libc. The runtime archive is a detached `no_std` crate built for `wasm32-unknown-unknown`:

```sh
cargo build --manifest-path compiler/runtime/wasi/Cargo.toml \
  --target wasm32-unknown-unknown --release
```

The target is `wasm32-unknown-unknown` with explicit preview 1 imports, not `wasm32-wasip2`, because the wasip2 standard library emits preview 2 component imports that a preview 1 host cannot satisfy. The crate supplies `_start`, a linear-memory allocator with a first-fit free list, strings, arrays, `Any` boxing, integer and float rendering, `fd_write` console output on descriptors 1 and 2, `proc_exit`, and a panic handler. `@std/wasi` is the prelude for the triple: it re-exports the foundation catalog and `Date` and provides `println!`, `wasi_println!`, `eprintln!`, `printLine`, `printText`, `printErrorLine`, and `printErrorText`. `@std/io`, `@std/log`, `@std/fs`, `@std/process`, `@std/net`, and `@std/sync` are not in that prelude.

Stage a pack from a locally built archive, install it, and build:

```sh
rnx sysroot build wasm32-unknown-wasi \
  --runtime compiler/runtime/wasi/target/wasm32-unknown-unknown/release/libruntime_native.a \
  --out /tmp/wasi-pack
rnx sysroot add --local /tmp/wasi-pack wasm32-unknown-wasi
rnx build --target wasm32-unknown-wasi
```

Node 26 no longer runs a `.wasm` file as a WASI program, so both hosts go through the same ten-line preview 1 runner:

```js
import { WASI } from "node:wasi";
import { readFile } from "node:fs/promises";
const wasi = new WASI({ version: "preview1", args: [], env: {} });
const bytes = await readFile(process.argv[2]);
const module = await WebAssembly.compile(bytes);
const instance = await WebAssembly.instantiate(module, wasi.getImportObject());
process.exit(wasi.start(instance));
```

```sh
node runner.mjs build/release/<name>.wasm
deno run --allow-read runner.mjs build/release/<name>.wasm
```

The program below prints one line and exits 0. A `return 3` in `Main` becomes `proc_exit(3)`.

```rnx
fn Main(): Int {
    println!("hello wasi");
    return 0;
}
```

`compiler/cli/tests/wasi_run.rs` builds the runtime archive, stages and installs a pack, links the fixture, and asserts the exact line on stdout and the exit status under Node and, when present, Deno. It also checks that `--emit-obj` works with no pack installed and that the object carries the `linking` and `reloc.CODE` sections. A differential test links the same object and archive with `wasm-ld`, compares import and export names and the observed output, and requires the in-house module to cover at least the reference memory size. The tests skip with a printed reason when the Rust target or the hosts are absent.

Limits: the linker does not yet drop unreachable code, so a module carries every function and data segment of the archive members it pulls and its initial memory is larger than a `wasm-ld` link of the same program. It drops custom sections from the inputs, so a `-g` build carries no DWARF, no name section, and no producers record. `--lib` is refused for this target. `println!` renders `Int`, `Bool`, `Float`, `String`, and `null`; arrays, maps, and class instances render as placeholders. `@std/fs`, `@std/process`, `@std/net`, and `@std/sync` are not ported, though the descriptor declares the `fs`, `log`, and `random` capabilities for a future runtime. The browser playground keeps its own engine path and does not use this linker.

A custom sysroot supplies link inputs only. It does not replace `@std` sources; those resolve through the package graph, the project and global caches, and the registry in that order. A barebones platform ships its own prelude as an ordinary package and selects it through one of the prelude rules below.

The compiler always imports `@std/prelude`. The specifier resolves in three levels, first match wins:

1. `Project.config.dependencies["@std/prelude"]`, including an `alias:` chain.
2. The active target descriptor's `prelude` field.
3. The stock package `@std/prelude`.

A project that wants a local prelude aliases the specifier and declares the package:

<!-- rnx-example: config-fragment complete manifest, but it aliases @std/prelude to a local ../myorg-prelude package that the standalone checker project does not contain -->
```rnx
export default {
    project: { name: "app", version: "0.1.0" },
    dependencies: {
        "@std/prelude": { alias: "@myorg/prelude" },
        "@myorg/prelude": { path: "../myorg-prelude" },
    },
}
```

The selected prelude must declare the foundation names the compiler expects: `Int`, `Float`, `FastFloat`, `Bool`, `String`, `Char`, `Array`, `Map`, `Set`, `Date`, `Error`, `Any`, `Void`, `Null`, `GenRef`, `Result`, and `Iterator`. `Null` is a language builtin and needs no declaration. A missing name fails `E108` with the package and the missing name. Start from the stock prelude and extend it, then keep the package in the lock file like any other dependency.

The stock prelude is a facade. It re-exports `Date` from `@std/time`, `Promise`, `PromiseWithResolvers`, and `PromiseResult` from `@std/async`, and `RnxHost` from `@std/env`. It also declares `IO`, `Thread`, and `ThreadPool` as catalog stubs whose methods the compiler lowers. Those three names and `Promise` are prelude-driven: a prelude that omits `Thread` makes `Thread` unavailable, and a prelude that omits `Promise` makes `async`/`await` fail with `E108` naming the prelude and `Promise`. `assert`, `typeOf`, and the layout intrinsics (`sizeof`/`alignof`/`offsetof`) stay compiler intrinsics; the print family is macros re-exported from `@std/io`, and the log family is macros re-exported from `@std/log`.

The foundation declarations live in `@std/foundation`, not in the stock prelude. The package declares `Int`, `Float`, `FastFloat`, `Bool`, `String`, `Char`, `Array`, `Map`, `Set`, `Error`, `Any`, `Void`, `GenRef`, `Result`, `Iterator`, `Iterable`, and `ArrayIter`, plus the Array and String extension methods. It imports only the native `runtime "bytes"` and `runtime "core"` shims, never `@std/io` or `@std/log`. The stock prelude re-exports those names and adds `Date`, the promise types, `RnxHost`, the print and log macros, and the `IO`, `Thread`, and `ThreadPool` stubs.

A target prelude can therefore provide the catalog without the host console and logging surface. The repository ships `@uefi/prelude` as the worked example: it re-exports the foundation names, `Date`, and the `@std/uefi` console surface. Select it with an alias:

<!-- rnx-example: config-fragment complete manifest, but it aliases @std/prelude to ../../compiler/stdlib/uefi_prelude, a checkout path the standalone checker project does not contain -->
```rnx
export default {
    project: {
        name: "uefi-probe",
        version: "0.1.0",
        targets: ["x86_64-unknown-uefi"]
    },
    dependencies: {
        "@std/prelude": { alias: "@uefi/prelude" },
        "@uefi/prelude": { path: "../../compiler/stdlib/uefi_prelude" },
    },
}
```

A program under that prelude can use `Int`, `Result`, `Array`, `String`, `Date`, and `println!`. `println!` writes through the UEFI console, not a host stdout descriptor. `IO`, `Thread`, `ThreadPool`, the log macros, and every `@std` package that needs an operating system are not in scope. Because `@std/uefi` declares the `console` and `firmware` capabilities, the same project fails as `E108` if it is built for a host target.

```rnx
fn Main(): Int {
    println!("hello from uefi");
    return 0;
}
```

Built with `rnx build --target x86_64-unknown-uefi`, that program becomes a PE32+ image that boots under OVMF. See [Sysroots and target packs](#sysroots-and-target-packs) above for the pack, the runtime archive, and the qemu command.

All sysroot lookups sort directory entries and hash bytes, never mtimes.

All preset files are validated by `crates/cli/tests/editor_configs_test.rs`, `grammar_test.rs` (TextMate JSON syntax, root keys, keyword coverage over real `.rnx` sources), and `tree_sitter_test.rs` (file presence, S-expression balance, keyword consistency against the compiler lexer).

## Environment variables

Flags win when a variable and a flag set the same option. The tables list the
variables the toolchain and the app host read. Internal and test-only names are
listed at the end and are not part of the public contract.

### Toolchain, registry, and linking

| Variable | Default | Effect |
| --- | --- | --- |
| `RNX_CACHE_HOME` | `$XDG_CACHE_HOME/rnx` or `~/.cache/rnx` (`%LOCALAPPDATA%\rnx` on Windows) | Global cache root for packages and downloads. |
| `RNX_CACHE_MAX_BYTES` | 16 GiB | Global cache budget across the reclaimable pools. Plain bytes, or a `KiB`/`MiB`/`GiB`/`KB`/`MB`/`GB` suffix. `rnx cache prune --max-bytes` wins for that run. |
| `RNX_CACHE_STORE_MAX_BYTES` | 8 GiB | Separate budget reported for the content-addressed `store/` (and sysroot caps). Cache prune and automatic cleanup do not delete from `store/`. |
| `RNX_CACHE_PROJECT_MAX_BYTES` | 1 GiB | Per-project `.rnx-cache/` prune target. |
| `RNX_CACHE_FREE_FLOOR_BYTES` | 10 GiB, or 10% of the filesystem if larger (capped at half the filesystem) | Free space kept aside when the effective global budget is computed. |
| `RNX_CACHE_ORPHAN_GRACE_SECS` | 2592000 (30 days) | Age past which a registered project cache can count as stale. Plain seconds. |
| `RNX_CACHE_AUTO_GC` | on | `0` or `false` turns off automatic cleanup at `build`/`run`/`test`/`check` completion. |
| `CARGO_TARGET_DIR` | unset | Cargo target directory used by `rnx cache prune --cargo` when `--cargo-target-dir` is not given. A relative value is read against the current directory. |
| `RNX_REGISTRY` | built-in registry | Registry endpoint for resolve, download, audit, and publish. `--registry` wins. |
| `RNX_VENDOR_DIR` | unset | Extra local source tree consulted before caches and the registry. |
| `RNX_ADVISORY_KEY` | unset | Expected advisory-feed key id or public key. |
| `RNX_SYSROOT` | host probe | Custom sysroot for the linker. `--sysroot` wins. The root is validated but not pinned. |
| `RNX_SYSROOT_OCI` | `ghcr.io/rovelstars/rnx-sysroot` | OCI repository used by `rnx sysroot add` and `rnx sysroot publish`. |
| `RNX_OCI_PUSH_TOKEN` | unset | Registry token for `rnx sysroot publish`, and for pulling a private pack. |
| `RNX_OCI_PUSH_USERNAME` | unset | Registry username for the bearer-token exchange. GitHub Actions uses `${{ github.actor }}`. |
| `RNX_OCI_PUSH_URL` | repository scheme and host | Push base URL. `https://ghcr.io` for GHCR. |
| `RNX_OFFLINE` | unset | Any non-empty, non-zero value disables automatic target pack fetch. `--offline` sets it. |
| `CI` | unset | A non-empty, non-zero value also disables automatic target pack fetch. |
| `RNX_LIB_DIRS` | unset | Colon-separated extra link library directories. |
| `RNX_NATIVE_LINK` | automatic on x86_64 Linux | `1` forces the in-house linker, `0` forces the C driver. |
| `RNX_PREFER_NATIVE` | manifest pins | `system` or `bundled` default for native dependencies. The `--prefer-*` flags win. |
| `RNX_CC` | `CC`, then `cc` | C compiler driver for linking and sysroot probes. |
| `RNX_TARGET_ENV` | host ABI | Target environment (`gnu`, `msvc`, and so on) used when computing the host triple. |
| `RNX_JOBS` | available parallelism | Parallel worker count. |
| `RNX_MEMORY_CAP` | min(50% RAM, 8 GB) | Build memory cap. Accepts bytes or `KB`/`MB`/`GB` suffixes. |
| `RNX_RUST_LTO` | unset | `0` forces the native bridge archive. |
| `RNX_RUST_LTO_MODE` | fat | `thin` selects ThinLTO for the Rust bridge. |
| `RNX_BACKTRACE` | auto | Backtrace mode for rnx traces: `off`, `auto`, `on`, or `full`. `RUST_BACKTRACE` is Rust's own variable and does not affect this. |
| `RNX_SHOW_PERF_NOTES` | off | `1` turns on the performance scan. It shows P101/P102 performance notes and enables P202/P203 warnings. |
| `RNX_NO_PROGRESS` | unset | Any non-empty value disables live progress blocks; results stay line based. |
| `RNX_DENY_PERF_LINTS` | unset | Comma list of P-codes to promote to errors. `--deny-perf-lints` wins. |
| `RNX_LINK_TIME` | off | Any non-empty value prints linker phase timings to stderr. |
| `RNX_INSTALLATION_MANAGED` | unset | Build-time reason shown after `install: managed:`. Distributors only. |
| `RNX_INSTALLATION_NO_TIMESTAMP` | unset | Build-time: leave the timestamp at `built: unknown`. |
| `RNX_EMBED_BUILD_INFO` | unset | Build-time: embed the git commit and timestamp and watch git refs. `RNX_RELEASE_BUILD` and `SOURCE_DATE_EPOCH` also enable stamping. |
| `RNX_OCI_PUSH_URL` | unset | OCI registry endpoint used by `rnx publish`. |
| `RNX_OCI_PUSH_TOKEN` | unset | Token for the OCI endpoint. |

`token_env` in `Project.config` names the variable that carries a registry
token. `RNX_TOKEN` is the convention, not a reserved name.

### App and UI host

| Variable | Default | Effect |
| --- | --- | --- |
| `RNX_TRACE` | off | Host trace lines for present damage and timing, input, scroll, accessibility, clipboard, and gamepads. |
| `RNX_INSPECT` | off | `1` enables the inspector overlay. |
| `RNX_UI_SCRIPT` | unset | Semicolon-separated headless UI script. Steps include `press`, `focus`, `set`, `scroll`, `drag`, `wait`, `shot`, and `assert`. |
| `RNX_HEADLESS` | unset | Keep the media picker from opening the XDG portal. |
| `RNX_PICK_FILE` | unset | Picker result used in headless runs. |
| `RNX_CAMERA` | real device | `stub` generates moving frames without V4L2. |
| `RNX_AUDIO` | real sink | `fast` drains the audio queue without pacing; `null` discards it. |
| `RNX_TEST_VIDEO` | unset | Video file used by media tests. |

### MCP server

| Variable | Default | Effect |
| --- | --- | --- |
| `RNX_MCP_RUN_TIMEOUT_SECS` | 30 | Timeout for one `run` call. |
| `RNX_MCP_JOB_TIMEOUT_SECS` | 180 | Timeout for a background MCP job. |

### Installer

| Variable | Default | Effect |
| --- | --- | --- |
| `RNX_PREFIX` | `$HOME/.local` (XDG and Windows equivalents apply) | Install prefix. `--prefix` wins. |
| `RNX_VERSION` | `latest` | Release version to install. A positional version wins. |

### Internal and test-only

These names are not public. They exist for the repository's own scripts and
tests and can change or disappear.

- `RNX_STAGE_DIR`, `RNX_BACKEND`: CI wrapper scripts.
- `RNX_DEP_CACHE`, `RNX_STDLIB_API`: repository and MCP internals.
- `RNX_TASK`, `RNX_TARGET`, `RNX_TASK_DIR`, `RNX_TASK_ORIGIN`,
  `RNX_TASK_PACKAGE_DIR`, `RNX_ALLOW_TASKS`: set by `rnx task` for its child
  steps.
- `RNX_CPU_FEATURES`, `RNX_CPU_VERSIONS`, `RNX_TASK_STALL_MS`, `RNX_TEST_TLS_CA_DER`, `RNX_BENCH_SCALE`,
  `RNX_TOUR`, `RNX_DEBUG_LIR`: test, benchmark, or regression sentinels.
- `RNX_DEV`, `RNX_DEV_SHOT`, `RNX_DEV_TRACE`: set by `rnx dev` for the frame-loop
  safepoint, `--screenshot`, and watcher tracing.

## MCP server

`rnx mcp` serves the toolchain over the Model Context Protocol on stdio. Stdout carries protocol frames only; log lines go to stderr. Nineteen tools: `check` (project-aware typecheck, structured JSON by default, `pretty` opt-in), `run` (interpreter, 30s cap, structured output; a timed-out worker is abandoned and blocks further runs until it exits), `fmt` (plus read-only `check`/`diff` modes), `explain`, `rasmalai_lookup_symbol` (`@std/*` signature search, cheaper than reading the catalog), `version`, `inspect_package_capabilities` (package tier classification, capability flags, source-to-sink provenance chains, plus lockfile drift, licenses, and fail-soft advisory verdicts), `eval_code` (persistent JIT session with `:type` and `reset`), `get_diagnostics` (structured JSON diagnostics), `hot_reload` (reports an error without an attached `rnx dev --mcp` watcher), `build` (LLVM object kept in memory, release opt-in), `test` (project test runner, capped output), `lint` (read-only), `doc` (`--json` API docs), `doctor` (read-only cache health), `cache_status` (read-only pool sizes), and `package_resolve` (offline cache verdicts), `rasmalai_read_package_docs` (list or read a resolved package's markdown docs), and `ui_drive` (run a semicolon UI script against an app, assert controls, drag/fling/scroll through real controls, return a `shot:` PNG as an inline image block, and compare it against a `golden` baseline with a tolerance and diff ratio). Four spec resources expose the language (`rasmalai://spec/grammar`, `rasmalai://spec/architecture`, `rasmalai://spec/manifest`, `rasmalai://spec/packages`), package docs at `rasmalai://pkg/<name>/docs/<path>`, plus per-module `rasmalai://stdlib/<module>.json` catalogs and the full `rasmalai://stdlib/api.json` for opt-in reads; two prompts bootstrap agents (`rasmalai-expert`, `convert-to-rasmalai`). Harness setup and protocol notes are specified in [AI Assistants](/guide/10-ai-assistants). The server is local-trust software: it executes received code with user privileges.

## Mesh build nodes

`rnx node` runs a build worker daemon on a machine you trust. Other machines (coordinators) can send it source chunks and build actions over the LAN, and the node builds them with the local toolchain and returns the output chunks. A node with a different toolchain version does not answer for an action: the coordinator checks the target toolchain digest before sending work.

```sh
rnx node
rnx node --probe
rnx node --probe --json
```

With no flag, the daemon binds an ephemeral TCP port (the OS picks it, and the startup line on stderr prints it) and announces itself by UDP broadcast on port 49711 every 700 ms. The beacon carries the node's name, host triple, buildable targets, free slots, free RAM, and cache size. `rnx node --probe` sends a discovery query, collects beacons for `--timeout-ms` (default 1500), and prints a table to stdout with a summary line on stderr. `--json` prints a schema-1 document instead. The TOOLCHAIN column compares host toolchain digests, so a node on a different architecture shows `mismatch` in the probe table even when it can still build for your target; the coordinator decides eligibility per target.

Connections are TLS by default. The daemon generates a self-signed certificate for `localhost` and `127.0.0.1` at startup, and the coordinator pins the certificate fingerprint from the beacon. `--insecure` turns TLS off and serves plaintext TCP instead; use it only on a network where that exposure is acceptable. `--token <secret>` (or `RNX_MESH_TOKEN`) makes the daemon refuse clients whose `Hello` frame names a different token, and beacons then carry a token-derived check value. Shared token and TLS together are still LAN trust, not internet trust: a node executes the build actions it accepts with your user privileges, so run nodes only on machines and networks you would give a shell to.

Useful daemon options: `--listen <addr>` (default `0.0.0.0:0`), `--name`, `--slots` (concurrent actions, default half the CPUs, min 1, max 8), and `--discovery-addr <host:port>` to use one directed UDP endpoint instead of broadcast, which is how you run a node and a probe on the same host or inside container networks. Results land on stderr as they happen (`action 12 done in 1.2s (3 in, 1 out)`), and Ctrl-C prints a shutdown summary with actions served and bytes moved.

Chunks the node receives and produces live in a content-addressed store. `--storage ram` (the default) keeps them in memory under a budget of 25% of free RAM at startup (min 64 MiB, max 4 GiB, override with `--ram-limit-mb`) and discards them when the daemon stops. `--storage disk` puts them under `--storage-dir` (default `~/.cache/rnx/mesh-cas`) and keeps them across restarts, which is the operator's choice for a long-lived node. `--idle-ttl <secs>` (default 600) sweeps disk chunks untouched for that long; in ram mode the byte budget does the evicting instead. Cancellation is best effort: the daemon records a `Cancel` frame and drops the late result when it can, but an action already running to completion inside the worker is not interrupted mid-build.

### Building with mesh nodes

`rnx build --mesh` looks for nodes before the normal build starts. The first version covers standard library products only. The coordinator compares the `@std/*` packages in the seeded pin against the products already in the cache, and sends each missing package, with its `@std/*` dependency closure, to a node that can build for the build target. Returned products are installed into the same product cache path a local precompile would use, so the build that follows finds them ready. `--mesh-peer <ip:port>` adds a directed discovery target and can be repeated; `RNX_MESH=1` turns the phase on without the flag. A mesh failure never fails the build: no nodes, a refused token, a timeout, or a worker error all leave the missing products to the normal local build.

```sh
rnx build --mesh
rnx build --mesh --mesh-peer 192.168.1.40:49711
RNX_MESH=1 rnx build
```

The coordinator speaks TLS with the certificate fingerprint from the node's beacon, unless `RNX_MESH_INSECURE=1` selects plaintext. The shared token comes from `RNX_MESH_TOKEN` only. Scheduling estimates local and remote time from past runs stored in `.rnx-cache/mesh-stats.json`, measured bandwidth, and chunks the node already holds; small actions below 300 ms estimated local time stay local. After the artifact line, the build prints one summary line, for example `mesh: 1 remote, 0 local, 0 cache hits · 1.2 MiB transferred · 1 nodes used`. When no node answers discovery the line is `mesh: no nodes found, building locally` on stderr. Per-action lines appear with `--verbose`. A node that fails three times is dropped for the rest of the build, with a warning naming the node.

#### Current limits

Be clear about what mesh does not do, because the name sounds bigger than the feature:

- Only missing standard library products move. The coordinator compares the seeded `@std/*` pin against the local product cache and distributes what is missing. Your project packages, workspace members, Rust bridge builds, and test runs are never sent to a node. They build and run locally, in parallel, with `--jobs`.
- The standard library set is fixed for a given pin, so this is a one-time cost per machine. Once the products are in the local cache (built locally, fetched from a node, or installed from a release), every later build is a cache hit and mesh has no work left to do. Mesh saves repeated cold-start compiles across machines; it does not speed up a warm machine.
- One build at a time per coordinator. Missing products are dispatched one after another (each to the node whose estimate is best), with one exception: if that node runs well past its estimate, the same build is duplicated on a second node and the slower attempt is cancelled when the first finishes. Ten nodes on the LAN do not give one build ten-way parallelism. A node's `--slots` limit caps its concurrent actions, not how one coordinator fans out.
- Remote only when the estimate says so. If transfer plus remote build time is not clearly better than building locally, the product stays local. Any mesh failure (no nodes, bad token, timeout, worker error) also falls back to a local build. Mesh can never fail your build.
- Storage is per node and short-lived by default. RAM mode discards everything when the daemon stops. Disk mode persists under `~/.cache/rnx/mesh-cas` until the idle sweep removes it. There is no shared cache across nodes beyond what a coordinator transfers during a build.
- LAN trust only. A node runs accepted build actions with your user privileges on that machine. Token and TLS limit who can ask; they do not sandbox what an accepted action does.

#### Future goals

Mesh today is a cold-start aid for standard library products. The larger goal, not yet implemented or scheduled, is a general distributed build:

- Every build action becomes distributable, not only `@std` products: workspace packages and Rust bridge builds included, since those are the costs that grow without bound as a project grows.
- Slot-aware scheduling across nodes, so one build fans its independent actions out over all reachable nodes instead of sending them one at a time.
- A shared content-addressed cache, so an artifact built anywhere is fetched (not rebuilt) everywhere, and nodes warm each other instead of each cold-starting alone.

Nothing here is committed to a release. The current limits are the honest description of what ships: mesh removes duplicate first-build compiles of a fixed product set across trusted machines, and nothing more.

## Summary

- `Project.config` (`project`, `registry`, `dependencies`) with SemVer 2.0 requirements; `Project.deplock` plus `--locked` for repeatable builds; `workspace` for monorepos.
- `main` returns the exit code; `run`/`check`/`build`/`test` form the daily loop.
- One namespace per file; `@std/` served from the seeded cache (offline-first, `rnx download` to seed); `E203` guards `private`.
- `test fn` plus `assert`; `bench` plus `blackBox`; `/** */` plus `rnx doc`.
- `-O/--opt-level` plus `--time-passes`/`--trace`/`--perf-map`; mold then LLD then system linker; `--release` is byte-identical.
- `rnx lsp` plus Neovim/Helix/VS Code/Zed presets plus the Tree-sitter grammar; tests validate every preset file.
- Every diagnostic has a code, a span, and a fix hint; the registry is specified in [Diagnostics Directory](/manual/17-diagnostics-directory).
- `rnx node` plus `rnx build --mesh` distribute missing `@std` products only; see [Mesh build nodes](#mesh-build-nodes) for the current limits.

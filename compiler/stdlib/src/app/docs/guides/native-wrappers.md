---
title: Runtime boundary
description: How @std/app reaches Rust through generated bindings instead of C ABI wrapper libraries.
section: Runtime boundary
order: 80
---

# Runtime boundary

App code never sees a raw pointer, a surface handle, or a present call. It
imports the curated surface:

```rnx
import { App } from "@std/app"
```

`@std/app` calls Rust through generated bindings. There are no hand-written C
ABI wrapper libraries. winit owns the operating system event loop and rnx owns
app semantics, view building, and rendering.

The package declares Rust dependencies and a handful of system libraries:

```rnx
dependencies: {
    vello_cpu: { rust: "0.4" },
    host_rust: { rust: { path: "wrappers/host_rust" }, package: "host-rust" },
    rfd: { rust: "0.18", features: ["xdg-portal"], default_features: false },
    rodio: { rust: "0.23" },
    nokhwa: { rust: "0.10.11" },
    ffmpeg: { rust: "9.1.0", package: "ffmpeg-next" },
    asound: { native: "asound", system: true },
    avcodec: { native: "avcodec", system: true },
    avformat: { native: "avformat", system: true },
    avutil: { native: "avutil", system: true },
    swscale: { native: "swscale", system: true },
    swresample: { native: "swresample", system: true },
    parley: { rust: "0.12" },
    fontconfig: { native: "fontconfig", system: true },
}
```

The CPU renderer is rnx code that calls `vello_cpu` directly.
`wrappers/host_rust` holds the winit host and is a path source resolved against
the package root, so the path stays relative in the manifest and in the lock
file. Media calls `rfd`, `rodio`, `nokhwa`, and `ffmpeg-next` directly through
generated wrappers; there is no media wrapper crate. `fontconfig`, `asound`,
and the FFmpeg libraries are still system libraries linked by the bridge;
replacing them needs pure Rust alternatives for font lookup and media decoding.

`rnx lock` records the Cargo graph in the consumer's lock file. No wrapper
package is published and no opaque binary is downloaded.

## Build and check

A normal build compiles the generated bridge:

```sh
rnx build
rnx run --backend cranelift
```

Generated manifests and bindings live under `.rnx-cache/rust-bridge`. Cargo
artifacts go to a shared target root under `.rnx-cache/rust-bridge-target`, so
separate projects and tests reuse the same compiled dependencies instead of
rebuilding them into temporary directories. Set `RNX_RUST_TARGET_ROOT` to move
that root. Keep generated output out of git; CI regenerates anything it needs.

`tools/ci-app-smoke.sh` runs the app tests on Cranelift and LLVM. It needs
lavapipe for Vulkan, at least one font, and the media system libraries. Run it
from the repository root:

```sh
compiler/stdlib/src/app/tools/ci-app-smoke.sh
```

The window host, accessibility bridge, audio output, camera capture, and file
picker are Linux backends. The language, compiler, and headless image and scene
paths stay available on other platforms, but there is no window host or
accessibility bridge yet.

## Runtime notes

The interpreter's foreign-call path accepts `Int`, `Bool`, and `Pointer`
arguments but not `Float`. Use a compiled backend for an app that calls the
runtime. `rnx run` uses Cranelift by default; pass `--backend llvm` for the LLVM
path.

## Keep going

Read [Packaging](packaging) to declare an app and write its manifest.

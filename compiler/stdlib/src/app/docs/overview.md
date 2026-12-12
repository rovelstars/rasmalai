---
title: @std/app
description: Native windows and frames with a generated parley text backend.
section: Overview
order: 0
---

# @std/app

`lib.rnx` keeps the public API of `@std/app`. All seven native text functions
now use generated parley 0.12 wrappers, and `parley_cabi` is no longer a
dependency. The package entry is `lib.rnx`; `src/main.rnx` is the release demo
entry.

```rnx
import { App, measureText } from "@std/app"
import { Page, Text } from "@std/ui"

fn Main(): Int {
    println!("width:", measureText("Hello", 16.0))
    let app = App.launchView("Hello", 320, 240, () => Page(title: "Hello") {
        Text("Hello from @std/app")
    })
    return app.show()
}
```

## What uses generated wrappers

`measureText` and `ParleyText.measure` build a ranged layout with
`pushDefault(StyleProperty.FontSize(size))`, break lines, and read
`Layout.width()`. The wrapper's `scale = size / 16` route and this `FontSize`
route produce the same widths.

`ParleyText.rows` reads line records from the generated API:
`Layout.lines()`, `Line.metrics()`, and `Line.textRange()`. Byte offsets are
mapped to character offsets before building a `TextRow`. Ellipsis fitting
measures candidate strings through the same generated layout path.

`measureStyled` and `rowsStyled` pass the weight to
`pushDefault(StyleProperty.FontWeight(weight))` for every value. Italic, line
height, and letter spacing use the same generated style properties.

`richRows` builds a ranged layout and pushes style properties for each
`TextSpan`: weight, italic, tracking, font family, underline, and
strikethrough. `RangedBuilder.push` takes a `RangeUsize` with byte offsets, so
character offsets are converted before each push. The layout is broken with
`breakAllLines(maxWidth)`, then `Layout.lines()`, `Line.metrics()`, and
`Line.runs()` produce rows and runs. The layout and both contexts stay alive
until the rows are built.

`nextGrapheme` and `prevGrapheme` call the bridge helpers `graphemeNext` and
`graphemePrev`. They use `unicode_segmentation::grapheme_indices(true)`, the
same call the old C ABI wrapper used.

Font families in rich spans match the old C ABI behavior. `familyName(id)`
maps ids 1 through 11 to the generic family names `serif`, `monospace`,
`cursive`, `fantasy`, `system-ui`, `ui-serif`, `ui-sans-serif`, `ui-monospace`,
`ui-rounded`, `emoji`, and `math`, and every other id to `sans-serif`. The
removed `parley_cabi` wrapper mapped the same ids to the corresponding
`GenericFamily` values and defaulted to `SansSerif`. The generated path passes
each name through `StyleProperty.FontFamily`; parley resolves those names to
the same generic families. Neither path reads a named face registered through
`FontRegistry`, so neither selects a registered font face for a span.

`Layout.breakAllLines` takes `Float?` in the generated wrapper and the bridge
converts the slot to `f32`. Callers pass the width directly.

## Value conversions

The generator declares concrete bindings for values whose rustdoc shape is
stripped or wrapped:

- `impl RangeBounds<usize>` becomes `std::ops::Range<usize>`, exposed as
  `RangeUsize` with `start` and `end` fields.
- `FontWeight` uses `FontWeight::new(value)` on the Rust side and an `Int`
  payload on the rnx side.
- `FontFamily` uses `FontFamily::Source(Cow::Owned(value))` and a `String`
  payload.
- Underline and strikethrough use `Int` payloads with 1 and 0, because rnx
  cannot pass an inline `if` expression as a generated argument.

## Native boundary

`fontconfig` remains a native system dependency because
`FontContext::new` enumerates system fonts. The window and event loop now come
from generated wrappers for upstream crates. `@std/app` declares winit 0.30,
wgpu 30, accesskit 0.25, accesskit_winit 0.34, and raw-window-handle 0.6
(package `raw_window_handle`) as `rust:` dependencies, and the host code in
`src/host/` calls them directly. There is no hand-written host crate.
`host_cabi` is no longer a dependency of the app. The CPU renderer is rnx code
that calls `vello_cpu` 0.4 directly through generated wrappers; there is no
CPU wrapper crate or `cpu_cabi` dependency. `wrappers/scene` remains the one
hand-written Rust crate. It decodes the display list for the GPU renderer,
handles blur and compositing, and depends on vello 0.11 in its own
`Cargo.toml`.
The media surface calls rfd, rodio, nokhwa, and ffmpeg-next directly through
generated wrappers. There is no media wrapper crate and `media_cabi` is no
longer a native dependency of the app. The bridge links `asound` and the FFmpeg
system libraries for those crates. Frame data keeps the 24-byte `RNXR` header,
so decoded video and camera frames go straight to the image view.

## Importing the package

A separate project can import `@std/app` from `RNX_VENDOR_DIR` without
declaring a `rust:` dependency itself. The build finds the rust dependencies,
native libraries, and capability grants of the imported package, and `rnx lock`
records them in the consumer's lock file. The release test
`compiler/cli/tests/app_text_backend.rs` covers that path.

`@std/app` imports `devTick` from runtime `dev` as it did before the port. The
internal `__rnx_dev_tick` symbol resolves for the virtual `@std/app` module. A
copy of the package outside the standard library cannot use that import, so
keep dev builds pointed at the toolchain package.

## Remaining limits

`FontFamily::List`, `TextStyle`, `StyleSet::inner`, `StyleSet::remove`, and the
PlainEditor driver methods still need value shapes or trait bounds the
generator does not infer. Those items affect editor APIs and style
introspection, not the seven text calls in this package. A released `rnx`
resolves `@std/app` from its seeded cache or the registry; a published package
must declare the parley `rust:` dependency for those builds to find the bridge.

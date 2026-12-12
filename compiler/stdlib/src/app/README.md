# @std/app

Build windows, frames, input, routing, and tests with @std/app. Text shaping
runs through generated wrappers for parley 0.12, so `parley_cabi` is no longer
a dependency.

```rnx
import { App } from "@std/app"
import { Page, Text } from "@std/ui"

fn Main(): Int {
    let app = App.launchView("Hello", 320, 240, () => Page(title: "Hello") {
        Text("Hello from @std/app")
    })
    return app.show()
}
```

The platform boundary uses generated wrappers for upstream crates. `@std/app`
declares winit 0.30, wgpu 30, accesskit 0.25, accesskit_winit 0.34, and
raw-window-handle 0.6 as `rust:` dependencies, and rnx code under `src/host/`
calls them directly. That lets winit own the OS event loop while rnx owns app
semantics, view building, and rendering. There is no hand-written host crate.
`wrappers/scene` is the remaining hand-written Rust crate. It decodes the
display list for the GPU renderer and handles blur and compositing. The CPU
renderer uses `vello_cpu` through generated wrappers, and the media surface
calls rfd, rodio, nokhwa, and ffmpeg-next through generated wrappers.
`fontconfig`, `asound`, and the FFmpeg libraries are system libraries linked by
the bridge. The generated bridge adds `unicode-segmentation` for grapheme
boundaries; parley 0.12 has no grapheme API.

Read the [overview](/docs/@std/app/overview) or open the [API reference](/docs/@std/app/api).

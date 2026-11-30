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

The platform boundary now uses a Rust path source at `wrappers/host_rust`, which
lets winit own the OS event loop while rnx owns app semantics, view building,
and rendering. The CPU renderer uses `vello_cpu` through a local Rust path
source, and the media surface uses a local Rust path source backed by rfd,
rodio, nokhwa, and ffmpeg-next.
`fontconfig`, `asound`, and the FFmpeg libraries are system libraries linked by
the bridge. The generated bridge adds `unicode-segmentation` for grapheme
boundaries; parley 0.12 has no grapheme API.

Read the [overview](/docs/@std/app/overview) or open the [API reference](/docs/@std/app/api).

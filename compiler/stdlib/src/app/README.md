# @std/app

Build windows, frames, input, routing, and tests with @std/app. Text shaping
runs internally; a consumer project imports `@std/app` and `@std/ui` and
declares no text dependency of its own.

<!-- rnx-example: host-example: needs the locked native app bridge (parley) -->
```rnx
import { App, Driver } from "@std/app"
import { Page, Text } from "@std/ui"

fn Main(): Int {
    let app = App.launchView("Hello", 320, 240, () => Page(title: "Hello") {
        Text("Hello from @std/app")
    })
    let driver = Driver.on(app)
    driver.frame()
    println!(driver.exists("text", "Hello from @std/app"))
    return 0
}
```

Run it with `rnx run src/main.rnx` and the program prints `true`.
`launchView` opens no window. `show()` opens the host window and needs a
display and a compiled backend; `frame()` and `Driver` run the same view
headless. The platform boundary uses generated wrappers for upstream
crates: winit 0.30, wgpu 30, accesskit 0.25, accesskit_winit 0.34, and
raw-window-handle 0.6, declared as `rust:` dependencies in `@std/app`.
The renderer calls vello through generated wrappers, and `fontconfig`,
`asound`, and the FFmpeg libraries are system libraries linked by the
bridge.

Read the [overview](/docs/@std/app/overview) or open the [API reference](/docs/@std/app/api).

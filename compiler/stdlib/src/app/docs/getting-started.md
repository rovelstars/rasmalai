---
title: Getting started
description: Launch a view, build a frame, and drive it headless with @std/app.
section: Getting started
order: 10
---

# Getting started with @std/app

`@std/app` runs one declarative `@std/ui` view as a windowed app: it owns
the window, the frame loop, and input routing from the host to the view.
Reach for it when a view needs to be shown, measured, drawn, or tested
with the same handlers a person would trigger.

## Launching a view and building a frame

`App.launchView(title, width, height, viewFn)` builds the app value
without opening anything. `frame()` runs the view once, lays the tree
out at the window size, and encodes the display list:

<!-- rnx-example: host-example: needs the native app wrapper (parley) -->
```rnx
import { App } from "@std/app"
import { Page, Text } from "@std/ui"

let app = App.launchView("Hello", 320, 240, () => Page(title: "Hello") {
    Text("Hello from @std/app")
})
let frame = app.frame()
println!(frame.records() > 0, frame.bytes() > 32)
```

Run it from the repository root with the standard library on the vendor
path (`export RNX_VENDOR_DIR="$PWD/compiler/stdlib/src"`, then
`rnx lock`, then `rnx run src/main.rnx`). It prints:

```text
true true
```

The vendor warning goes to stderr. The line above is all of stdout.

## Driving the same view headless

`Driver.on(app)` reads the accessibility projection of the same tree
and runs the same handlers pointer input runs, so a test needs no
compositor:

<!-- rnx-example: host-example: needs the locked native app bridge (parley) -->
```rnx
import { App, Driver } from "@std/app"
import { Page, Text } from "@std/ui"

let app = App.launchView("Hello", 320, 240, () => Page(title: "Hello") {
    Text("Hello from @std/app")
})
let driver = Driver.on(app)
driver.frame()
println!(driver.exists("text", "Hello from @std/app"))
```

This prints `true`.

## Opening the window

`show()` opens the host window and runs the frame loop until it closes.
It needs a display and a compiled backend, so it is a host-only entry
point:

<!-- rnx-example: host-example: needs the native app wrapper (parley) -->
```rnx
import { App } from "@std/app"
import { Page, Text } from "@std/ui"

let app = App.launchView("Hello", 320, 240, () => Page(title: "Hello") {
    Text("Hello from @std/app")
})
app.show()
```

Text shaping runs through generated parley wrappers inside the
package, so a consumer project does not declare `parley` itself.

Read the [overview](overview) next, then [Testing](guides/testing) to
drive buttons and text fields headless.

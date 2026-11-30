---
title: Getting started
description: Build the @std/app check and read its text backend results.
section: Getting started
order: 10
---

# Getting started with @std/app

This package is the standard library app framework. Import it next to the
`@std/ui` values your view uses:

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

From the repository root, set the vendor directory and the native library
paths:

```sh
export RNX_VENDOR_DIR="$PWD/compiler/stdlib/src"
export PKG_CONFIG_PATH="$PWD/.rnx-cache/wrappers:$PKG_CONFIG_PATH"
export LD_LIBRARY_PATH="$PWD/.rnx-cache/wrappers:$LD_LIBRARY_PATH"
```

Then build the release check from the package directory:

```text
rnx lock
rnx build src/main.rnx
```

The release executable is named `_std_app`. `src/main.rnx` imports the package
through `@std/app`, so the compiler resolves it as a standard library module.
That matters for the `runtime "dev"` import in `lib.rnx`: a copy of the package
outside the standard library cannot import the internal tick.

`src/main.rnx` measures two strings, measures italic and bold variants, builds
one headless frame, and checks the node through `Driver`. All text calls come
from generated parley wrappers; see the overview for the remaining limits.

To use the package from another project, put the standard library sources on
`RNX_VENDOR_DIR` and import `@std/app`. The consumer does not declare `parley`
itself.

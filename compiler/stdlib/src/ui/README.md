# @std/ui

`@std/ui` builds a screen as a `View` value and mounts it into a retained
`Tree` of `Node`s. Reach for it to compose layout, controls, and state
without a window; reach for `@std/app` when the same screen needs a real
window and GPU paint.

```rnx
import { Page, Text, TextEngine, Tree, View } from "@std/ui"

fn Main(): Int {
    let tree = new Tree(TextEngine.fixed())
    tree.beginFrame()
    let root = View.mount(tree, Page(title: "Today", padding: 20, gap: 12) {
        Text("3 open")
        Text("Write the docs")
    })
    tree.endFrame()
    tree.layout(root, 320)
    println!(tree.snapshot())
    return 0
}
```

Run it with `rnx run`. The snapshot prints one line per node; the first line
ends with a space, because the column has no name. Read the
[overview](/docs/@std/ui/overview) or open the
[API reference](/docs/@std/ui/api).

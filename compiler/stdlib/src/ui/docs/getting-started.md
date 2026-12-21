---
title: Getting started
description: Import @std/ui, build a first screen, and mount it headless or in a window.
section: Getting started
order: 10
---

# Getting started

`@std/ui` builds a screen as a `View` value and mounts it into a retained
`Tree` of `Node`s. Reach for it to compose layout, controls, and state without
a window; reach for `@std/app` when the same screen needs a real window and
GPU paint.

## View values and the node tree

A `View` describes one node: its kind, text, children, and style attributes.
Write a screen as markup elements naming the component functions (`Page`,
`Text`, `Button`, and the rest): attributes fill the named parameters,
literal text fills `text`, and element children fill `children`, so the
nesting in the source matches the nesting on screen. A `Tree` holds the mounted `Node`s with
their roles, names, bounds, and handlers. On each rebuild, `View.mount`
matches the new view against the old nodes by position and by key, so a keyed
row keeps its focus, scroll, and hover when the list reorders.

## Mount a screen and print its snapshot

This program builds a screen, mounts it headless, lays it out, and prints the
semantic snapshot. It needs no window and no GPU:

```rnx
import { Page, Text, TextEngine, Tree, View } from "@std/ui"

fn Main(): Int {
    let tree = new Tree(TextEngine.fixed())
    tree.beginFrame()
    let root = View.mount(tree, <Page title="Today" padding={20} gap={12}>
        <Text>3 open</Text>
        <Text>Write the docs</Text>
    </Page>)
    tree.endFrame()
    tree.layout(root, 320)
    println!(tree.snapshot())
    return 0
}
```

Run it with `rnx run`. `beginFrame` and `endFrame` bracket the rebuild,
`layout` sizes the tree for a width, and `snapshot()` prints one line per
node with the role first and the accessible name after it. The first line
ends with a space, because the column has no name:

```text
column 
  heading Today
  text 3 open
  text Write the docs
```

`TextEngine.fixed()` measures every character at the same width. It is a test
double, not the shaper the app ships, so use it for structure and not for
visual text layout.

## A row of controls

`Header` is a row, `Spacer` takes the free space, and `Button` takes its
text as content and a tap handler as the `onTap` attribute. Attributes such
as `tone` change the visual role without changing the callback:

```rnx
import { Button, ButtonTone, Header, Page, Spacer, Text, TextEngine, Tree, View } from "@std/ui"

fn Main(): Int {
    let tree = new Tree(TextEngine.fixed())
    tree.beginFrame()
    let root = View.mount(tree, <Page title="Today" padding={20} gap={12}>
        <Header>
            <Text>3 open</Text>
            <Spacer />
            <Button onTap={() => {}} tone={ButtonTone.accent}>Clear</Button>
        </Header>
    </Page>)
    tree.endFrame()
    tree.layout(root, 320)
    println!(tree.snapshot())
    return 0
}
```

## Put it in a window

`@std/app` owns the window, the GPU surface, and the accessibility bridge.
`App.launchView` takes a `fn(): View` and mounts it on every frame.
Host-only: the block below needs `@std/app` with the native wrapper libraries
and a window, so it does not run headless:

<!-- rnx-example: host-example: needs @std/app native hosting -->
```rnx
import { App } from "@std/app"
import { Button, Page, Text, View } from "@std/ui"

fn Screen(): View {
    return <Page title="Today" padding={20} gap={12}>
        <Text>3 open</Text>
        <Button onTap={() => {}}>Clear</Button>
    </Page>
}

fn Main(): Int {
    let app = App.launchView("Today", 480, 360, () => Screen())
    return app.show()
}
```

`App.show()` opens the window and runs until it closes. `App.showFor(3)`
presents three frames and exits, which is enough to smoke-test the path. The
ui package itself has no native dependency, so the headless programs above
run anywhere the compiler runs.

## Keep going

Read [Views](guides/views) next to learn how a `View` is composed, keyed, and
mounted. [Layout](guides/layout) explains how the containers size their
children.

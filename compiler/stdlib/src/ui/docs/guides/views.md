---
title: Views
description: Compose screens from View values in markup, fill children, and key rows that move.
section: Views
order: 20
---

# Views

A `View` is a description of one node. It holds a kind, optional text, children,
and style attributes. The component functions create it, and `View.mount` turns
it into retained nodes.

The smallest screen is a container with two children:

```rnx
import { Button, Page, Text, View } from "@std/ui"

fn Greeting(): View {
    return <Page title="Hello" padding={24} gap={12}>
        <Text>Welcome back.</Text>
        <Button onTap={() => {}}>Continue</Button>
    </Page>
}
```

Markup is the primary form for a screen. Attributes fill the named
parameters, literal text fills `text`, and element children fill `children`.
The element above is `Page(title: "Hello", padding: 24, gap: 12, children: [Text(text: "Welcome back."), Button(text: "Continue", onTap: ...)])`
with the handler written inline. The Markup section of the language manual
covers the full syntax, including expression children and fragments.

## Rows that move

Lists reorder, and a rebuilt view matches nodes by position unless you supply a
key. `View.keyed` gives a view a stable identity. When a keyed row moves, the
retained node moves with it, and focus, scroll, and hover stay on the row.

The next example takes an `Inbox` with a `messages` array. Each message has an
`id`, a `subject`, and a `time`:

```rnx
import { List, ListRow, Page, Spacer, Text, View } from "@std/ui"

fn Inbox(state: Inbox): View {
    let rows: Array<View> = []
    for message in state.messages {
        rows.push(<ListRow padding={12}>
            <Text text={message.subject} />
            <Spacer />
            <Text text={message.time} />
        </ListRow>.keyed(message.id.toString()))
    }
    let empty: Array<View> = []
    if state.messages.length() == 0 {
        empty.push(<Text>Nothing here</Text>)
    }
    return <Page title="Inbox" padding={16} gap={8}>
        <List>{rows}</List>
        {empty}
    </Page>
}
```

A `for` statement is not an expression child, so build the rows in a loop
first and pass the array with `{rows}`. An `Array<View>` expression child
spreads: each element becomes a child in order. The empty case uses an
array that stays empty when there are messages.

Use a key that survives the data, such as a row id. An index is stable only
while the list never inserts or removes from the middle.

## Arrays of children

When the children already exist, pass them as an array. This is useful when a
helper returns a list of rows:

```rnx
import { ListRow, Page, Text, View } from "@std/ui"

fn Inbox(state: Inbox): View {
    let rows: Array<View> = []
    for message in state.messages {
        rows.push(<ListRow padding={12}>
            <Text text={message.subject} />
        </ListRow>.keyed(message.id.toString()))
    }
    return <Page title="Inbox">{rows}</Page>
}
```

The markup form and the `children` parameter produce the same tree:
`Page(title: "Inbox", children: rows)` is the call underneath. Keep the
call form when you are passing the array programmatically, as this helper
does before the return.

## Attributes

Constructors cover the common case. The remaining attributes are fields on the
`View` and are read when the view mounts, so set them after construction and
before you return the view:

```rnx
import { Card, Node, Text, Tree, View } from "@std/ui"

fn Stats(): View {
    let card = <Card title="Stats" />
    card.padding = 20
    card.gap = 6
    card.maxWidth = 360
    card.center = true
    card.onMount((t: Tree, n: Node) => {
        n.tooltip("Updated hourly")
    })
    return card
}
```

The attributes used most often are `padding`, `gap`, `width`, `height`,
`grow`, `maxWidth`, `center`, `aspectRatio`, `opacity`, `blend`, `clipRadius`,
`shadowColor`, and `z`. [Layout](layout) covers sizing, and
[Colors and themes](colors-and-themes) covers paint attributes.

`View.named` sets the accessible name on a text or container view, which also
makes the node easy to find from a test. A control keeps the label from its
constructor. `View.keyed` sets the reconciliation key. Both return the same
view, so they can be chained.

## Mounting

Headless code mounts a view into a `Tree`:

```rnx
import { Button, Page, Text, TextEngine, Tree, View } from "@std/ui"

fn Greeting(): View {
    return <Page title="Hello" padding={24} gap={12}>
        <Text>Welcome back.</Text>
        <Button onTap={() => {}}>Continue</Button>
    </Page>
}

let tree = new Tree(TextEngine.fixed())
tree.beginFrame()
let root = View.mount(tree, Greeting())
tree.endFrame()
tree.layout(root, 480)
println!(tree.snapshot())
```

`beginFrame` and `endFrame` bracket a rebuild so the tree can reconcile. The
layout call needs a width; the app follows it with the window height so a root
container can fill the window. `tree.snapshot()` returns the semantic tree as
text, one node per line.

`View.onMount` runs after the node is created and styled. Use it for the few
node-level operations that have no value API equivalent, such as a tooltip or a
disabled flag. [Input and focus](input-and-focus) shows that pattern.

---
title: "DOM core"
description: Events, nodes, elements, and documents in pure rnx.
section: "HTTP"
order: 60
---

# DOM core

`@std/web` carries a native DOM core in pure rnx: events and event
targets, plus a small node tree with documents, elements, text, and
fragments. It needs no JavaScript engine and no separate package. A
server can build and query a tree, and a client can dispatch events
through one, with the same types on every backend.

## Events

An `Event` has a type, a bubbles flag, and a cancelable flag.
`CustomEvent` adds a `detail` value. `EventTarget` is the listener
end: register with `addEventListener()`, unregister with
`removeEventListener()`, and send with `dispatchEvent()`, which runs
capture listeners from the root down, then listeners at the target,
then bubble listeners back up when the event bubbles.

```rnx
import { Document, Event } from "@std/web";

let doc = new Document();
let div = doc.createElement("div");
let p = doc.createElement("p");
div.appendChild(p);
doc.appendChild(div);

let order: Array<String> = [];
doc.addEventListener("ping", (ev: Event): Void => order.push("capture"), true);
p.addEventListener("ping", (ev: Event): Void => order.push("target"));
div.addEventListener("ping", (ev: Event): Void => order.push("bubble"));

p.dispatchEvent(new Event("ping", true));
println!(order.join(","));
```

```text
capture,target,bubble
```

Listener options are trailing parameters: `capture`, `once`,
`passive`, and `signal`. Registering the same listener twice for the
same type and capture flag has no second effect. A passive listener
cannot call `preventDefault()`. A listener whose abort signal has
fired is not called; removal is checked at dispatch time rather than
live at abort time. Call `dispatchEvent()` on the concrete node
value, since dispatching through a variable typed as the plain
`EventTarget` base sees only the target. A listener that faults does
not stop dispatch. `dispatchEvent()` returns false when a listener
marked a cancelable event with `preventDefault()`.

## The tree

`Document` creates nodes and owns them. `Element` adds a tag name,
attributes, and class handling. `Text` holds character data.
`DocumentFragment` holds children that move into place when the
fragment is appended. Appending a node that already has a parent
moves it. Parent links are generational back references, so a
detached node reads its parent as null once the old parent is gone,
and dropping a tree frees it without a cycle leak.

```rnx
import { Document } from "@std/web";

let doc = new Document();
let ul = doc.createElement("ul");
let li = doc.createElement("li");
li.addClass("item");
li.appendChild(doc.createTextNode("first"));
ul.appendChild(li);
doc.appendChild(ul);

println!(doc.querySelector("ul li.item") == li);
println!(ul.outerHTML());
```

Errors in tree edits follow the standard names as string faults:
`HierarchyRequestError` for cycles, documents as children, and text
node parents, `NotFoundError` for removing or inserting before a
node that is not a child, and `InvalidCharacterError` for a bad tag
name in `createElement()`. `DOMException` is the structured value
type for code that wants to build or inspect one directly.

## Querying

`querySelector()` and `querySelectorAll()` search descendants of the
node they are called on. The grammar is compound selectors (tag,
`.class`, `#id`) joined by descendant (space) and child (`>`)
combinators. `matches()` tests one element against a selector with
its ancestors available. `getElementById()`, `getElementsByTagName()`,
and `getElementsByClassName()` cover the direct lookups.
`textContent()` reads descendant text and `setTextContent()` replaces
children with one text node. `innerHTML()` and `outerHTML()`
serialize the tree with text and attribute values escaped.

Not in this slice: HTML parsing, shadow trees, stylesheets, and
layout. `cloneNode(deep)` copies a node and, when deep, its subtree;
listeners are not copied.

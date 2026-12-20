---
title: "DOM core"
description: Events, nodes, elements, and documents in pure rnx.
section: "HTTP"
order: 60
---

# DOM core

`@std/web` carries a DOM core in pure rnx: events on targets, and a node
tree of documents, elements, text, and fragments. Use it to build and query
a tree, or dispatch events through one, on a server or a client with no
JavaScript engine involved.

## Events

`Event` carries a type, a bubbles flag, and a cancelable flag, and
`CustomEvent` adds a `detail` value. `EventTarget` is the listener end:
register with `addEventListener()`, unregister with
`removeEventListener()`, and send with `dispatchEvent()`.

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

Dispatch runs capture listeners from the root down, then listeners at the
target, then bubble listeners back up when the event bubbles. Listener
options are trailing parameters: `capture`, `once`, `passive`, and
`signal`. Registering the same listener twice for the same type and capture
flag has no second effect, a passive listener cannot call
`preventDefault()`, and a listener whose abort signal has fired is skipped
at dispatch time. Call `dispatchEvent()` on the concrete node value:
dispatching through a variable typed as the plain `EventTarget` base sees
only the target. A fault inside a listener, such as a failed
`assert`, aborts the program and stops dispatch: the standard's
report-and-continue rule needs a catchable fault boundary across
callback calls that this runtime does not provide yet.
`dispatchEvent()` returns false when a listener marked a cancelable
event with `preventDefault()`.

## Nodes and documents

`Document` creates nodes and owns them. `Element` adds a tag name,
attributes, and class handling; `Text` holds character data;
`DocumentFragment` holds children that move into place when it is appended.
Appending a node that already has a parent moves it. Parent links are
generational back references, so a detached node reads its parent as null
once the old parent is gone.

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

Tree edits throw string faults. The names are `HierarchyRequestError`,
`NotFoundError`, and `InvalidCharacterError`; exact messages are in each
method's documentation. `DOMException` is the structured value type for
code that wants to build or inspect one directly.

## Querying

`querySelector()` and `querySelectorAll()` search descendants of the node
they are called on. The grammar is compound selectors (tag, `.class`,
`#id`) joined by descendant (space) and child (`>`) combinators.
`matches()` tests one element with its ancestors available, and
`getElementById()`, `getElementsByTagName()`, and
`getElementsByClassName()` cover the direct lookups. `textContent()` reads
descendant text, `setTextContent()` replaces children with one text node,
and `innerHTML()`/`outerHTML()` serialize with text and attribute values
escaped.

Not in this slice: HTML parsing, shadow trees, stylesheets, and layout.
`cloneNode(deep)` copies a node and, when deep, its subtree. Listeners are
not copied.

---
title: "Lexicon and Structure"
description: "Source encoding, comments, whitespace, statements, identifiers, and reserved keywords."
section: "Syntax and Primitives"
icon: "Type"
---

# Lexicon and Structure

## Source encoding

Source files are UTF-8. Non-ASCII bytes are permitted in string literals and comments. Identifiers are ASCII-only: a non-ASCII byte in identifier position is an `E108` error.

## Comments

Three comment forms exist. `//` starts a line comment. `//!` at the top of a file documents the module. `/* */` delimits a block comment; `/** */` documents the item that follows it. An unterminated block comment is an `E108` error. Plain `//` remarks never attach to items for documentation purposes.

```rnx
//! Module documentation.
//! Leading `*` markers inside doc blocks are stripped.

/** Scale a quote by demand pressure. */
fn quote(base: Float): Float {
    // Gutter remarks document nothing.
    return base;
}

println!(quote(2.0));
```

### Documenting libraries with JSDoc

Library developers document with `/** */` blocks and `//!` module lines, the same shapes above, plus `@tags` the tooling understands. A doc block attaches to the item that follows it (functions, interfaces, and their members); each leading `*` is stripped. `/**/` attaches to nothing, and `///` is a plain comment despite the familiar look.

```rnx
//! Pricing helpers for the order book.

/**
 * Scale a quote by demand pressure.
 *
 * @param base The unadjusted quote.
 * @returns The scaled quote, always finite.
 * @throws When pressure is negative.
 *
 * @example
 * quote(2.0)
 */
fn quote(base: Float): Float {
    return base;
}
```

A line starting with `@` plus a letter opens a tag; `@param` takes the parameter name first, everything else after the tag name is prose (continuation lines join it). `@returns` (or `@return`), `@throws` (or `@error`), and `@example` render as labeled sections in `rnx doc`; any other `@tag` renders generically with its name. These docs feed the API reference: `rnx doc` embeds them per module, and published packages serve them from the registry for rendering and editor hovers.

## Whitespace and statements

Statements terminate at newlines and `}` boundaries; no semicolon separator is required. A lone `;` is a valid empty statement and is permitted anywhere a statement is permitted, including as a loop body or between items.

```rnx
;
let x = 1;;
println!(x);
```

Blocks use curly braces. Indentation carries no meaning.

## Top-level scripts

The entry file (the `Project.config` entry, or the file passed to `rnx run`) may hold loose statements at file scope with no `fn Main()` wrapper. They run in lexical order inside a synthesized `async fn Main(): Promise<Int>`, so top-level `await` works and a top-level `return <Int>` sets the process exit code (falling through returns `0`). An explicit `fn main()`/`fn Main()` keeps the old behavior; combining it with loose statements is an `E108` error. Files reached via `import` stay declarative-only: a loose statement there is `E112`. That includes library entry points: when another package imports yours, your entry file is an imported module, so keep execution logic inside functions.

```rnx
let data = await Promise.resolve(42);
println!(data + 1);
if data > 100 {
    return 1;
}
```

The ambient `rnx` object needs no import when the selected prelude re-exports `RnxHost`, which the stock prelude does from `@std/env`: `rnx.version` is the compiler version string, `rnx.args` holds CLI arguments after the script path, `rnx.cwd()` reads the working directory, and `rnx.exit(code)` terminates immediately. A local binding named `rnx` shadows it, and a prelude without `RnxHost` leaves `rnx` unresolved.

## Identifiers

An identifier starts with an ASCII letter or `_`, followed by ASCII letters, digits, or `_`. Identifiers are case-sensitive. Type names conventionally start with an uppercase letter; value names start with lowercase. The convention is unenforced except where stated (diagnostic `E303` applies to lowercase-led value names only).

Free functions and methods use `camelCase` (`calculateDamage`, `updatePosition`); types, attributes, and macros use `PascalCase` (`Vec3`, `#[Layout(C)]`, `StaticAssert!(...)`). Foreign symbols keep their C spelling exactly (`sqlite3_open`), including inside `from native` declarations. Generated bindings may wrap a foreign symbol in an idiomatic name (see [Hardware and FFI](/manual/13-hardware-and-ffi)), but the C symbol in the declaration never changes.

Short abbreviations of two to four letters are conventionally written all-caps when they stand as names (`CPU`, `OS`, `ASM`), because the short spelling reads better that way. This is a readability guideline, not a rule the compiler enforces, and established spellings stand: `Reg` stays `Reg`, not `REG`, and `macOS` keeps its mixed case.

Names beginning with `__` are compiler and runtime internals (`__rnx_arena_alloc` and similar). They are snake_case on purpose, so they read as inside machinery at a glance. They are not public API: do not call them from user code, and expect them to change without notice. Library packages wrap them in public functions, so import the wrapper instead.

## Reserved keywords

The following words are reserved and cannot serve as identifiers: `true`, `false`, `null`, `this`, `new`, `class`, `struct`, `record`, `trait`, `interface`, `extension`, `enum`, `fn`, `init`, `deinit`, `onReload`, `extends`, `with`, `let`, `const`, `static`, `if`, `else`, `for`, `while`, `in`, `return`, `break`, `continue`, `try`, `catch`, `finally`, `throw`, `throws`, `defer`, `guard`, `switch`, `case`, `default`, `do`, `fallthrough`, `is`, `import`, `from`, `as`, `public`, `pub`, `private`, `unsafe`, `comptime`, `native`, `runtime`, `async`, `await`, `pass`. Three of them, `try`, `catch`, and `finally`, can serve as member names: after a dot (`promise.catch(handler)`, `obj.finally`) and as a method name in a class, trait, interface, or extension body (`fn catch(...)`, `fn finally(...)`, `static fn try(...)`). Statement-level `try`, `catch`, and `finally` keep their usual meaning, and none of the three can name a variable or a type.

There is no `mut` keyword (`let` bindings are mutable). Classes construct with the `new` keyword (`new Meter(20)`); structs keep a direct call. There is no `::` path separator; a literal `::` is a compile error.

## Strings and text

`"..."` literals hold UTF-8 text as immortal static objects: string literals are never freed. `+` concatenates; `==` and `!=` compare by value. `<`, `<=`, `>`, and `>=` order lexicographically by unsigned byte value, with the shorter prefix sorting first (`"foo" < "foobar"`). Any `{expr}` or `${expr}` inside a string evaluates inline:

```rnx
let name = "rasmalai";
let count = 7;
println!("Hello {name}! Count is ${count}.");
println!("Hello " + name + "!");
```

Strings expose a fixed method set operating on character offsets: `length()` (also available as the `length` property), `slice(start, end)`, `indexOf(needle)`, `trim()`, `concat(other)`, and `charCodeAt(i)`. The prelude adds `contains`, `startsWith`, `endsWith`, `split`, `replace`, `replaceAll`, `repeat`, `toUpperCase`, and `toLowerCase` with no import.

```rnx
let text = "  hello world  ";
assert(text.trim() == "hello world", "trim");
assert(text.indexOf("world") == 8, "index");
assert("abc".charCodeAt(1) == 98, "char");
assert("hello".length() == 5, "len");
assert("foo bar".replace("bar", "baz") == "foo baz", "replace");
```

## String method reference

Signatures, with edge behavior stated exactly:

| Method | Signature | Returns | Edge cases |
|---|---|---|---|
| `length` | `length(): Int` (or `.length` property) | character count | empty string gives `0` |
| `slice` | `slice(start: Int, end: Int): String` | substring over character offsets | out-of-range bounds clamp; results are covered in [Bindings and Scope](/manual/03-bindings-and-scope) |
| `indexOf` | `indexOf(needle: String): Int` | first offset, or `-1` | `-1` when absent or when the receiver is empty |
| `trim` | `trim(): String` | whitespace stripped from both ends | empty or all-whitespace input gives `""` |
| `concat` | `concat(other: String): String` | joined copy | same as `+`; neither side is modified |
| `charCodeAt` | `charCodeAt(i: Int): Int` | scalar value at offset `i` | out-of-range access aborts |

```rnx
assert("hello".indexOf("z") == -1, "absent");
assert("  ".trim() == "", "blank");
assert("ab".concat("cd") == "abcd", "concat");
assert("hello".length == 5, "property");
```

Interpolation evaluates any `{expr}` or `${expr}` inline, including non-strings (numbers and booleans render as text). A literal brace is `\{`. An unterminated string literal is an `E108` error pointing at the opening quote.

```rnx
let n = 7;
println!("n={n} next=${n + 1} literal \{n}");
```

## Regular expression literals

A `/pattern/flags` literal is a primary expression anywhere a value is expected. It evaluates to a `Pattern` value from `@std/regex`, the same type `Pattern.compile` returns, so the file imports that type name as it would for any other use:

```rnx
import { Pattern } from "@std/regex";

let digits = /^\d+$/;
assert(digits.isMatch("123"), "digits");
assert(digits.isMatch("12x") == false, "not digits");
```

Member access and calls apply directly to the literal, and parentheses may wrap it:

```rnx
import { Pattern } from "@std/regex";

if (/^\d+$/.isMatch("42")) {
    println!("all digits");
}
let year = /(?<year>\d{4})-/.search("2026-01")?.groupNamed("year");
println!(year);
```

At the AST level the literal becomes a `Pattern.compile(source)` call, with a `new RegexOptions(...)` second argument when flags are present. A pattern that the engine rejects is an `E125` compile error at the literal, the same check that applies to a string-literal argument of `Pattern.compile`. Patterns built at run time from variables keep the existing `tryCompile` and aborting `compile` behavior.

Flags map to `RegexOptions` fields:

| Flag | Field | Effect |
|---|---|---|
| `i` | `caseInsensitive` | case-insensitive matching |
| `m` | `multiLine` | `^` and `$` also match at line boundaries |
| `s` | `dotAll` | `.` also matches a newline |
| `x` | `ignoreWhitespace` | whitespace in the pattern is ignored |

Two JavaScript flags are rejected with `E108` instead of being silently dropped. `g` needs stateful last-index iteration, and a `Pattern` carries no such state; use `findMatches` or `replaceAllMatches` for repeated matches. `y` (sticky) has no counterpart either; anchor with `^` in the pattern. Any other flag letter, and a repeated flag, is also `E108`.

Writing the pattern:

- A slash inside a character class needs no escape: `/[/]/` matches one slash.
- Outside a class, `\/` is a literal slash. Other backslash escapes pass through to the engine unchanged, so `\d`, `\\`, and `\]` keep their pattern meaning. Unlike a string literal, `{4}` needs no escaping.
- A newline inside the literal is an `E108` unterminated-literal error.
- `//` still starts a line comment, even where a value is expected, so there is no empty regex literal. Write `/(?:)/` for an empty pattern.
- A slash after a value is division, as before: `a / b / c` divides. The lexer only reads a regex literal where the parser expects an operand (after `=`, `return`, `(`, `[`, `,`, an operator, and similar positions).

```rnx
import { Pattern } from "@std/regex";

let path = /a[/]b\/c/;
assert(path.isMatch("a/b/c"), "path");
let folded = /hello/i;
assert(folded.isMatch("HELLO"), "folded");
```

## Markup

Markup is an expression form for building a value by calling a function. A markup element names a function in scope and passes arguments as attributes and content:

```rnx
import { Page, Text, TextEngine, Tree, View } from "@std/ui"

fn Main(): Int {
    let tree = new Tree(TextEngine.fixed())
    tree.beginFrame()
    let root = View.mount(tree, <Page title="Today" padding={20} gap={12}>
        <Text>3 open</Text>
        <Text text="Write the docs" />
    </Page>)
    tree.endFrame()
    tree.layout(root, 320)
    println!(tree.snapshot())
    return 0
}
```

A markup element is a call to the in-scope function it names: `<Page title="Today" padding={20}><Text>3 open</Text></Page>` is `Page(title: "Today", padding: 20, children: [Text(text: "3 open")])`. The example above has the same shape, with a second child and `gap` set. `rnx fmt` keeps the markup form as written.

An element has an opening tag, content, and a closing tag with the same name. An element with no content can close itself: `<Spacer />`. A fragment `<>...</>` names no function. It groups children: inside a parent element its children spread into the parent's `children`, and on its own a fragment evaluates to an array of its children.

Attributes name parameters of the function. There are three forms:

| Form | Meaning |
|---|---|
| `name="str"` | the string literal `str` |
| `name={expr}` | the value of `expr` |
| `name` (bare) | `true` |

```rnx
fn Box(title: String = "", highlighted: Bool = false, text: String = "", children: Array<String> = []): String {
    return title + text + ":" + children.length().toString()
}

fn Leaf(): String { return "leaf" }

fn Main(): Int {
    println!(<Box title="hi" highlighted>hello</Box>)
    println!(<Box title={"yo"} text="bye" />)
    println!(<Box><Leaf /><Leaf /></Box>)
    return 0
}
```

Content between the tags fills parameters by kind:

- Literal text becomes the `text` parameter. Whitespace around the text is trimmed. A function with no `text` parameter cannot take text content.
- Element children become the `children` parameter, in source order.
- An expression child `{expr}` also goes to `children`. A single value becomes one child. An `Array<T>` value spreads: each element becomes a child. This is how a loop-built array of views enters a container, since a `for` statement is not an expression child.

A leaf that takes dynamic text has no `children` parameter, so the text goes in the `text` attribute instead:

```rnx
import { Text } from "@std/ui"

fn Main(): Int {
    let name = "Ada"
    let dynamic = <Text text={name} />
    let literal = <Text>Ada</Text>
    println!(dynamic.text + "," + literal.text)
    return 0
}
```

Text content and element or expression children cannot mix in one element. If a container needs a line of text among its children, wrap that line in a text element, as the `Page` example at the top does.

A tag can carry type arguments for a generic function, written the same way as on a call:

```rnx
fn Wrap<T>(text: String = ""): String { return text }

fn Main(): Int {
    println!(<Wrap<String> text="hi" />)
    println!(<Wrap<String>>yo</Wrap>)
    return 0
}
```

Markup is an expression, so it can appear anywhere a value is expected: after `return` or `let`, as a call argument, as an array element, or in a branch of a ternary:

```rnx
import { Text, View } from "@std/ui"

fn Show(v: View): String { return v.text }

fn Main(): Int {
    let a = <Text>a</Text>
    let b = true ? <Text>b</Text> : a
    println!(Show(<Text>c</Text>))
    println!([<Text>d</Text>][0].text)
    println!(b.text)
    return 0
}
```

The tag names a function, not a class: naming a class is an `E108` error. `E108` also covers the other markup errors, and each one points at the markup span that caused it: an unknown tag, an unknown or duplicate attribute (the message lists the valid parameter names), a mismatched or missing closing tag, text content where the function has no `text` parameter, element children where it has no `children` parameter, and mixed text and element content. A comparison such as `a < b` is not markup: the lexer reads an element only where the parser expects an operand.

For screen building with `@std/ui`, see [UI and App Runtime](/manual/20-ui-and-apps) and [Declarative Views](/manual/22-declarative-views).

## Minor keywords

Five reserved words name behavior specified elsewhere rather than here:

| Keyword | Meaning | Specified in |
|---|---|---|
| `pass` | explicit no-op statement for otherwise empty cases | [Control Flow](/manual/04-control-flow), [Concurrency and Threads](/manual/14-concurrency-and-threads) |
| `comptime` | marks compile-time evaluation position | reserved; no general compile-time execution beyond manifest `switch` over `target` (see [Packages and Registries](/manual/18-packages-and-registries)) |
| `native` | declares a foreign C-ABI signature (`from native "lib"`) | [Hardware and FFI](/manual/13-hardware-and-ffi) |
| `runtime` | imports a compiler runtime shim (`from runtime "core"`) | [Project and Toolchain](/manual/16-project-and-toolchain) |
| `onReload` | reserved hot-reload hook; declared and lowered, not invoked by the current `rnx dev` | [Project and Toolchain](/manual/16-project-and-toolchain) |

## Truth values

`Bool` has exactly two values, `true` and `false`. Conditions in `if`, `while`, and `assert` require `Bool`; `if 1 { }` does not compile.

```rnx
let ready = true;
if ready {
    println!("go");
}
```

## Summary

- UTF-8 sources; ASCII-only identifiers; `//`, `//!`, `/* */`, `/** */` comments.
- Newline-terminated statements; lone `;` is an empty statement.
- Fixed keyword set; no `mut`, no `::` (`new` constructs classes).
- Immutable string literals with `{expr}` (or equivalently `${expr}`) interpolation and value equality. A literal brace is `\{`.
- Regex literals (`/pattern/flags`) evaluate to `@std/regex` `Pattern` values; flags `i`, `m`, `s`, `x` map to `RegexOptions`, and `g`/`y` are `E108`.
- Markup elements (`<Page title="Today">...</Page>`) call the in-scope function they name; attributes fill named parameters, literal text fills `text`, and element or `{expr}` children fill `children`.
- Conditions require `Bool`.

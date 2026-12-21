# bindgen

Parses C headers and emits rnx foreign declarations for them. This is a port of
`compiler/frontend/src/bindgen.rs` (3,743 lines). The pipeline, type mapping
table, naming transforms, output formatting, and error messages reproduce the
Rust source byte for byte.

`generate` preprocesses the headers (`#define`, `#undef`, `#if`/`#elif`/`#else`,
`#ifndef`, `#include`), parses declarations (structs, unions, enums with
bitfields and expressions, typedef chains, function pointers, arrays, qualifiers,
variadic parameters), classifies each function (proxyable, marshalable,
handletable, not proxyable), and emits an rnx module of `unsafe fn` wrappers over
`__ffi_*` native imports, plus the OCI annotations for a bindings artifact.

## Layout

| File | Contents |
|---|---|
| `lib.rnx` | Facade, re-exports the public API |
| `core.rnx` | Generate driver, output classes, OCI annotation checks, emit formatting |
| `preprocess.rnx` | Directive handling, macro expansion, constant expression evaluation |
| `decls.rnx` | Declarator parser: typedefs, structs, unions, enums, function declarations |
| `classify.rnx` | Function classification and rnx signature shapes |
| `docs.rnx` | CAPI3REF, Doxygen, and kerneldoc comment conversion and section routing |
| `text.rnx` | String helpers, case conversion, rename parsing |
| `tokens.rnx` | C tokenizer and comment-preserving line scanner |
| `tests/` | Ported behavior tests |
| `tools/dump.rnx` | Equivalence harness (see below) |

## Usage

```rnx
import { generate, BindgenOptions, CaseMode } from "../bindgen/lib";

let opts = new BindgenOptions(
    ["sqlite3.h"],
    [],
    "libsqlite3.so",
    "sqlite",
    "x86_64-unknown-linux-gnu",
    [],
    [],
    CaseMode.Camel,
    [],
    null,
    null
);
let result = generate(opts);
if result.isOk() {
    let out = result.unwrap();
    println!(out.rnx);
}
```

## Tests

Run from this directory with the stdlib vendor directory set:

```sh
RNX_VENDOR_DIR=<repo>/compiler/stdlib/src rnx test
```

35 tests pass. 31 are ported 1:1 from the Rust `#[cfg(test)]` block in
`bindgen.rs`. 3 are regression tests for the toolchain defects described below
(variadic parameter lists, nested macro arguments, `#define` integer constants).
1 is a smoke test.

## Equivalence

The port was validated byte-for-byte against a Rust oracle. The oracle binary
lives in `/tmp/opencode/bindgen-oracle` and path-includes the real
`bindgen.rs` plus its dependencies; it is built with `version = "0.5.1"` so the
embedded generator version matches the port. A 34-case table under
`/tmp/opencode/bindgen-cases` covers simple declarations, structs, unions,
enums, typedef chains, function pointers, arrays, qualifiers, `extern "C"`,
size types, `va_list`, variadic functions, doc comment styles, comment edge
cases, the preprocessor, target conditionals, case modes, renames, prefixes and
skips, nested includes, opaque handles, string literals, line continuations,
multi-header input, and the error paths.

The rnx side runs the same cases through `tools/dump.rnx`:

```sh
RNX_VENDOR_DIR=<repo>/compiler/stdlib/src rnx run tools/dump.rnx -- <cases-dir>
```

and prints the same canonical dump format as the oracle (case blocks with the
generated rnx text, emitted and skipped counts, tally, warnings, annotations,
and the OCI JSON). `diff` of the two dumps is empty: 34 cases, 0 mismatches.
The oracle and case table are ephemeral development artifacts under `/tmp`, not
package files.

## Deviations from the Rust source

- The generator version is hardcoded to `0.5.1`; the Rust source embeds
  `CARGO_PKG_VERSION` from the frontend crate, which is also 0.5.1.
- Text processing works on bytes where Rust counts characters. The corpus is
  ASCII; non-ASCII headers could diverge in indexing edge cases.
- IO error text can differ where the Rust source wraps OS errors.
- Path sorting compares whole strings instead of path components, and
  `fileNameOf` approximates Rust `file_name` for trailing slashes.
- Identifiers renamed to avoid rnx reserved words: `BindgenOptions.case` is
  `caseMode`, `swapCommand(from, to)` takes `(fromCmd, toCmd)`, the classify
  parameter `class` is `cls`, and `DeclSpecs` carries `hasBase` plus `base`
  instead of `Option<Cty>`. `ConstLit` variants are `IntLit` and `StrLit`.
- The Rust test-only helpers `catName` and `debugClass` are not ported.

## Toolchain defects worked around

Two rnx compiler or runtime defects were hit during the port and worked around
here. Neither is bindgen-specific.

1. Returning a non-null `Int` from a function declared `Int?` yields a garbage
   value (a minimal repro is `fn f(x: Int): Int? { return x; }`). The numeric
   parsers (`parseRadixDigits`, `parseNumValue`, `charLitValue`,
   `constExprValue`) return a `NumOpt` enum instead. `Map<String, Int>.get` is
   unaffected and still used for the const tables.
2. Tokens expanded from the define tables segfaulted in `rnx_retain` when the
   same token object was shared across expansion arrays (reproduced with
   `#define TY int` plus `WRAP(TY) f(int z);` after an earlier declaration that
   used `TY`). Macro expansion now clones every token it pushes (`cloneTok`),
   so each array owns fresh instances.

`rnx check` reports `S501` (capability analysis fuel exhausted) for this
package. The sibling packages `lint` and `desugar` fail `rnx check` the same
way, so this is the current repo-wide state rather than a port defect. `rnx
test`, `rnx run`, and `rnx fmt` all work.

## Deferred constructs

None. The port covers everything the Rust source handles. Inputs the Rust
source rejects (unknown C types, bad targets, unterminated conditionals) are
rejected with the same messages.
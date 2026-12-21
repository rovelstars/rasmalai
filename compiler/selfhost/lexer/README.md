# lexer (selfhost port)

rnx port of the Rust frontend lexer, token types, and AST data
types (`compiler/frontend/src/token.rs`, `lexer.rs`, `ast.rs`),
built and tested with the stage-0 Rust-built `rnx`. This tree is
compiler-internal code. It is not a published `@std` package and has
no stdlib workspace membership; it depends on the sibling
`diagnostics` selfhost package through a relative import and on
`@std/*` through `RNX_VENDOR_DIR`.

Run the tests from this directory:

```sh
RNX_VENDOR_DIR="$PWD/../../compiler/stdlib/src" rnx test
```

## Layout

- `token.rnx` — `TokenKind` (all 121 variants in Rust order),
  `Token`, `keyword()`, plus the canonical debug rendering used for
  goldens (`tokenKindDebug`, `tokenDebug`, `escapeTokenString`,
  `unsignedDecimal`).
- `lexer.rnx` — the scanner. `lex(src)` returns
  `Result<Array<Token>, Diagnostic>` with the same tokens, spans,
  and error diagnostics (code, message, span, hint) as the Rust
  lexer. Frames (`Str`, `Interp`, `Markup`, `MarkupHeader`,
  `MarkupExpr`) are parallel arrays on the lexer object rather than
  an enum stack.
- `ast.rnx` — the AST data types only: `Module`, `Decl`, `Stmt`,
  `Expr`, `Type`, and the supporting structs as classes and enums
  with the identical variant set. There is no parser in this phase;
  construction helpers beyond `Type.named`, `sp`, and the small
  equality helpers (`typeEquals`) are parser-phase work.
- `lib.rnx` — re-exports, mirroring the Rust module surface.
- `tests/lexer.rnx` — the lexer-level tests ported from the Rust
  frontend suites (`lexer.rs`, the lexer portions of
  `regex_literal.rs`, `markup.rs`, `comments.rs`, and
  `depth_and_utf8_regressions.rs`), plus span checks for the error
  sites the Rust suites do not pin down. Parser, desugar, semantic,
  and formatter assertions from those suites are not ported; they
  belong to later phases.
- `tests/token.rnx`, `tests/ast.rnx` — keyword table, debug
  rendering, unsigned rendering, and AST shape witnesses.
- `tools/dump.rnx` — corpus harness: `dump --out <file> <src>...`
  writes one canonical token-stream line per token (or the error
  diagnostic) so output can be compared byte-for-byte with the Rust
  oracle.

## Equivalence evidence

The corpus is every `.rnx` file under `compiler/stdlib/src`
excluding `.rnx-cache` trees: 71 files, 3,216,186 bytes. The Rust
frontend test fixtures directory holds no `.rnx` files (only
`fx_surface.h`), so the stdlib tree is the whole corpus. A
temporary Rust binary with a path dependency on
`compiler/frontend` (kept outside the repo) dumped the oracle
streams; the rnx port dumped the same files through
`tools/dump.rnx`. The two dumps are byte-identical
(392,776 lines; md5 `3a4da04cf3b5d57a46b162296b75c0af` on both
sides), for the JIT run and for the compiled binary alike. As a
bonus check, the 22 `.rnx` files under `compiler/selfhost` (the
other ports, including this package) also dump byte-identically.

Float tokens dump as their IEEE bit pattern in decimal, `UInt`
tokens as their unsigned decimal value, and payload strings as
byte-escaped text, so the comparison is exact rather than
formatting-dependent.

## Performance

End-to-end corpus dump wall time (same 71 files, includes file IO
and dump formatting on both sides), median of three runs:

- Rust oracle (release build): 0.07 s
- rnx compiled binary (`rnx build` on `tools/dump.rnx`): 0.81 s
- stage-0 `rnx run` (JIT path, recompiles the program each run):
  2.3 s

The port is roughly an order of magnitude behind the Rust lexer on
this workload, which is expected for an unoptimized port. String
accumulation uses byte buffers (`Array<Int>` flushed through
`ByteBuffer`) instead of repeated concatenation, so there are no
quadratic traps on long string literals or doc comments.

## Deviations and notes

- `UInt` payloads carry the raw 64-bit pattern in a signed `Int`;
  values above `i64::MAX` read negative. `unsignedDecimal` renders
  the true unsigned value.
- Float literals parse through the JSON number parser for correct
  IEEE rounding, after a decimal-exponent range check so overflow
  yields infinity and underflow zero, matching Rust `f64` parsing.
  The check compares against the exact `f64` maximum digit string;
  a literal landing within half an ulp above the maximum would
  round to infinity here where Rust rounds to the maximum finite
  value. No corpus literal is near that boundary.
- Rust struct-variant fields are positional in rnx enums, in the
  Rust field order. Rust `Option<T>` is `T?`; `Box<T>` recursion is
  plain class references.
- Two AST field renames where the Rust name is an rnx keyword:
  `FnDecl.throws` is `isThrows`, `SwitchCase.guard` and
  `SwitchExprCase.guard` are `guardExpr`, and `Param.default` is
  `defaultValue`.
- `Stmt.Try` catch payload and `DestructureRecord` field pairs use
  small classes (`CatchClause`, `DestructureField`) instead of
  tuple types.
- The Rust `Access` type alias is not declared; fields use
  `Visibility` directly.
- Rust size budgets (`Token` 40 bytes, `Expr` 104 bytes) and
  identifier interning are Rust representation details and are not
  replicated. Token equality here is by value.
- Statement `switch` cases in rnx: an explicit `break;` breaks the
  enclosing loop, not the switch, so this port avoids statement
  switches entirely and uses return-valued switches in helpers.
- `Array.pop()` return values and `??` on nullable `Int` are not
  used anywhere; stacks are read before they pop, and error state
  travels in a flag plus a preconstructed diagnostic.

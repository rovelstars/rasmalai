# parser (selfhost port)

rnx port of the Rust frontend parser
(`compiler/frontend/src/parser.rs`), built on the Phase 3 selfhost
lexer package (tokens, lexer, AST types). Built and tested with
the stage-0 Rust-built `rnx`. This tree is compiler-internal code.
It depends on the sibling `lexer` and `diagnostics` selfhost
packages through relative imports and on `@std/*` through
`RNX_VENDOR_DIR`.

Run the tests from this directory:

```sh
RNX_VENDOR_DIR="$PWD/../../compiler/stdlib/src" rnx test
```

## Layout

- `parser.rnx` — the parser. `parseModule(src)` and
  `parseModuleAll(src)` mirror Rust `Parser::parse_module` and
  `parse_module_all`: lex through the sibling lexer, parse a
  `Module`, split warnings (W204 `pub`) out of the recovered error
  list on success. Rust `Result` propagation becomes a failed flag
  plus a stored diagnostic on the parser object; recovery points
  (module, class members, blocks, statement switch cases, enum
  members) take the diagnostic, clear the flag, and synchronize
  exactly where the Rust code matches on `Err`. Spans, error
  codes, messages, and hints match the Rust parser, including the
  `close_angle` `Shr`/`Zshr` split, `angle_call_ahead`
  disambiguation, trailing-block calls, markup elements, and the
  depth limits.
- `astdump.rnx` — canonical AST rendering in Rust derived-Debug
  shape (`moduleDump`): struct braces with named fields, tuple
  payloads, `Some`/`None`, quoted byte-escaped strings. Two
  deliberate choices where rnx values differ from Rust:
  `Expr.Float` renders the IEEE bit pattern in decimal (the token
  dump choice from Phase 3), and `ImportSpecifier` omits the
  `alias` field (see Deviations).
- `lib.rnx` — re-exports (`parseModule`, `parseModuleAll`,
  `describeKind`, `moduleDump`).
- `tests/parser.rnx` — the Rust parser suite
  (`compiler/frontend/tests/suites/parser.rs`) ported to rnx test
  functions, plus the three inline static-reject tests from
  `parser.rs`. The one Rust test that needs desugar
  (`await_outside_async_is_e109`) is ported as a parse-only check;
  the E109 assertion itself belongs to the desugar phase.
- `tools/dump.rnx` — corpus harness: `dump --out <file> <src>...`
  writes one canonical AST dump line per file (or `ERRCOUNT` plus
  one diagnostic line per recovered error) so output can be
  compared byte-for-byte with the Rust oracle.

## Equivalence evidence

The corpus is every `.rnx` file under `compiler/stdlib/src`
(71 files) plus every `.rnx` file under `compiler/selfhost`
(27 files, including this package): 98 files, 3,788,588 bytes of
source. A temporary Rust binary with a path dependency on
`compiler/frontend` (kept outside the repo) dumped the oracle
ASTs with `Parser::parse_module_all`; the rnx port dumped the
same files through `tools/dump.rnx`. The two dumps are
byte-identical (28,998,077 bytes, 294 lines; md5
`ae0ccc7e0666334bdba209863a8fcda0` on both sides), all 98 files
parsing cleanly. In addition, 97 fixture snippets harvested from
the Rust parser tests (success cases plus error harvests:
unterminated constructs, recovery sites, E105/E110/E206 paths,
markup mismatches, import/export shape errors, deep types) dump
byte-identically as well (43 files parse clean, 54 files produce
73 diagnostics in total; md5 `bf122b6aca5485bf0f92e66fd712f8ba`
on both sides). Evidence files are kept under
`/tmp/opencode/parser-phase4/` (`oracle-all.txt`, `rnx-all.txt`,
`snippets2/oracle.txt`, `snippets2/rnx.txt`).

## Performance

End-to-end corpus dump wall time (same 98 files, includes file
IO, parsing, and dump rendering on both sides), median of three
runs:

- Rust oracle (release build): 0.13 s
- stage-0 `rnx run` (JIT path, recompiles the program each run):
  7.5 s

The JIT number includes per-run compilation of the whole program,
so it overstates the steady-state gap. A compiled-binary number
is not available yet; see Deviations.

## Deviations and notes

- `ImportSpecifier.alias` exists in the Phase 3 rnx AST type and
  the parser preserves it (plain `as` aliases; native specs keep
  `alias: null` with the alias in `NativeFnSig.alias`, matching
  Rust). The dump rendering still omits the field on both sides
  to stay byte-identical with Phase 4 goldens.
- The binary-expression ladder (or/and/bitor/bitxor/bitand/
  equality/compare/shift/range/add/mul in Rust) is one
  precedence-climbing loop here. Span assignment, the single
  non-looping `is` with its extended base span, and the
  non-chaining range match the Rust levels; the corpus and
  fixture dumps (which pin every span) are byte-identical.
- `describe()` for Float tokens uses rnx `Float.toString()`,
  which prints integral floats with a trailing `.0` where Rust
  `f64` Display does not (`1e20` describes as
  `100000000000000000000.0` here, `100000000000000000000` in
  Rust). Error messages that embed a float literal can differ in
  exactly that case. Non-ASCII payloads in `describe` also use
  the byte-escape form from the token dump instead of Rust
  Debug's printable-unicode form.
- `rnx build` on any entry that calls `parseModule` currently
  fails in the stage-0 compiler with `error[S501]: capability
  analysis fuel exhausted (limit 184000000)`. A trivial main
  that imports and calls the parser on a constant reproduces
  it; the lexer dump tool builds fine, and `rnx test` / `rnx
  run` (JIT) execute the parser without hitting the limit. This
  looks like a stage-0 analyzer blow-up over the parser's mutual
  recursion rather than a property of the port (collapsing the
  precedence ladder and stubbing `primary` in isolation did not
  avoid it). Corpus evidence above was produced through the JIT
  path until that is fixed.
- Statement `switch` cases in rnx must terminate with `return`
  (an explicit `break;` breaks the enclosing loop), so dispatch
  in the port uses return-valued switches in helpers, as in the
  lexer package. `Array.pop()` return values are never used
  (stacks are read before they pop) and nullable `Int?` fields
  are always initialized in constructors.
- The dump harness `READERR` line carries the host `fs` error
  string, which differs from the Rust `io::Error` wording. That
  only affects unreadable input files, never parsed sources.

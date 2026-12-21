# desugar (selfhost port)

rnx port of the Rust frontend transform passes:
`compiler/frontend/src/macros.rs` (syntax expansion, comptime
expansion, target stripping), `desugar.rs` (regex literals,
unions, entry synthesis, async checks wired into desugar,
static-method lift, try/finally, implicit-member and markup
resolution, switch fallthrough checks), `async_expand.rs`
(await checks, the v1 Promise transform, and the v2 frame
transform), and `monomorph.rs` (specialization). Built on the
sibling selfhost `lexer`, `parser`, and `diagnostics` packages
through relative imports, and on `@std/*` through
`RNX_VENDOR_DIR`. This tree is compiler-internal code.

Run the tests from this directory:

```sh
RNX_VENDOR_DIR="$PWD/../../compiler/stdlib/src" rnx test
```

## Layout

- `macros.rnx`: syntax phase (`vec!`, `EmbedBytes!`,
  `EmbedString!`, user `#[Macro]` call macros, macro attribute
  validation, the 10000-node expansion cap), the shared const
  evaluator, hygiene and retagging, builtin derives
  (`Clone`/`Debug`), the closed attribute namespace check, and
  comptime phase B (`StaticAssert!`, constant `CompTime!`
  splicing).
- `target.rnx`: `stripTarget`: `#[Target(...)]` predicate
  evaluation and item stripping, `Target.*` literal folding,
  `if Target.*` branch folding, target switch folding, and
  `#[InferFrom(...)]` qualification against the generated ASM
  name catalogs in `asmnames.rnx`.
- `desugar.rnx`: the desugar pipeline: regex literal rewrite,
  union type rewrite (shape enum synthesis), `Main` entry
  synthesis, static-method lift, the try/finally rewrite
  (cleanup copies before `return`, escaping `throw`, loop
  `break`/`continue`, and guarded `?` propagation), implicit
  member resolution, markup rewriting, switch fallthrough
  checks, and the async checks entry.
- `async_expand.rnx`: await/wait placement checks (E108/E109/
  E111), the v1 Promise transform (worker spawn, entry inline,
  entry driver), and the v2 frame transform (`FrameContext`,
  fork continuations for `if`/`switch`/loops/`try`, suspend
  fast and slow paths, settle and trim).
- `monomorph.rnx`: `#[Monomorph(...)]` specialization with the
  Rust type suffixes and duplicate/mismatch diagnostics.
- `clone.rnx`, `constructors.rnx`: deep AST copies and shared
  AST constructors used at ownership transfers.
- `pipeline.rnx`: `expandAll`/`runPipeline` in the Rust
  `expand_all` order: syntax expansion, comptime expansion,
  target stripping (stopping at the first stage with a
  non-warning diagnostic), then desugar.
- `lib.rnx`: re-exports for the pipeline entry points.
- `tests/macros.rnx`, `tests/desugar.rnx`: transform-only
  cases ported from the Rust suites (`macros.rs`, `target_cfg`
  strip cases, `regex_literal` desugar cases, `markup` desugar
  cases, `implicit_members`, `finally_desugar_regression`,
  `passes` fallthrough cases, `union_types`,
  `async_lowering_v2` shape checks, and the `monomorph` unit
  tests). Cases that need the Rust semantic checker or a
  comptime runner stay in Rust for Phase 5b.
- `tools/dump.rnx`: corpus harness: `dump --out <file>
  <src>...` parses each file, runs the full pipeline, and
  writes the canonical post-pass AST dump plus pipeline
  diagnostics, flushing after every file.

## Equivalence evidence

The corpus is every `.rnx` file under `compiler/stdlib/src`
plus every `.rnx` file under `compiler/selfhost` (excluding
`.rnx-cache` trees): 111 files, 4,471,929 bytes of source. A
temporary Rust binary with a path dependency on
`compiler/frontend` ran the real per-file pipeline
(`parse_module_all`, syntax expansion, comptime expansion with
the interpreter runner, target stripping, desugar) and dumped
each module with the parser dump rendering plus `DIAGCOUNT` /
`DIAG` lines; the rnx port dumped the same files through
`tools/dump.rnx`. The two dumps are byte-identical (38,205,729
bytes; md5 `57a0d43dc9b598f9394c9acdbcce2b5a` on both sides).

In addition, 29 targeted snippets harvested from the Rust
finally, union, async v2, markup, regex, implicit-member,
fallthrough, target, and monomorph tests (including the
diagnostic cases: await outside async, implicit fallthrough,
missing `Pattern` class, failed `StaticAssert!`, union in a
generic declaration, nullable union member, unknown
`#[Target]` predicate) dump byte-identically (md5
`7d21cb0e3ca57b7572f90a3c826e3c54` on both sides; evidence is
kept under `/tmp/opencode/desugar-phase5a/` as
`snippets2/oracle-final.txt` and `snippets2/rnx-final.txt`,
next to the corpus dumps `oracle-final.txt` / `rnx-final.txt`).

`rnx test` in this package passes 63 tests (29 macro tests,
34 desugar tests).

## Performance

End-to-end corpus dump wall time for the same 111 files
(includes file IO, parsing, the full transform pipeline, and
dump rendering on both sides):

- Rust oracle (release build): 0.30 s
- stage-0 `rnx run --backend cranelift` (JIT, recompiles the
  program each run): 14.3 s

The JIT number includes per-run compilation of the whole
program, so it overstates the steady-state gap.

## Deviations and notes

- There is no comptime runner in rnx. `CompTime!(call)` with a
  user `#[CompTime]` function, and user derives, are silently
  left unexpanded, matching the Rust `runner = None` paths.
  Constant `CompTime!`, `StaticAssert!`, and the builtin
  `Clone`/`Debug` derives are ported. The Rust tests that need
  a runner (`user_derive_runs_once_with_typeinfo`,
  `hygiene_renames_generated_locals`, comptime run counters)
  are not ported.
- `liftAsyncClosures` is a no-op in `async_expand.rnx`. No
  async closures occur in the corpus or the ported tests.
- `TargetFacts` for the host is hard-coded in `target.rnx`
  (`currentTargetFacts`) to the values the Rust oracle reports
  on this machine (`X86_64`, Linux, 64-bit, level 0, threads
  supported, not a test build). Cross-target facts are not
  computed here.
- `rnx build` on the dump tool still fails in the stage-0
  compiler with `error[S501]: capability analysis fuel
  exhausted`, the same limit the parser package hits. Corpus
  and snippet evidence above was produced through
  `rnx run --backend cranelift` (JIT); the interpreter backend
  also runs the tool but faults on one corpus file
  (`compiler/stdlib/src/net/http.rnx`) inside the clone
  helpers, so it is not used for evidence.
- Statement `switch` cases in this port terminate every case
  (`return`, `continue`, or `pass`) because the stage-0
  compiler applies the same fallthrough rule to the port
  itself. Dispatch on `Spanned<T>.node` goes through
  wrapper-plus-inner functions taking the enum as a typed
  parameter, matching the JIT subset limits; payload bindings
  are not reused across cases of one switch when their types
  differ.

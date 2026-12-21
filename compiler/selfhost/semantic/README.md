# semantic (selfhost port)

rnx port of the Rust frontend semantic passes:
`compiler/frontend/src/semantic/{mod,walker,lints}.rs` (scope
checking, type inference, return/assignment checks, enum-hint
threading, catalog stub checks, removed-type rules, RootASM and
target-feature attribute checks, markup checking, W104/W108/W109
lints, cyclic defaults, C-ABI surface checks),
`compiler/frontend/src/unsafe_taint.rs` (E201 foreign-call
coverage, W202 unneeded-unsafe lint, boundary map),
`compiler/frontend/src/capabilities.rs` (capability grammar,
grant covering, taint analysis with wrapper-chain attribution,
S201 mutated-delegation detection, memoised summaries, fuel),
the cohesive subset of `compiler/frontend/src/security.rs`
(runtime signature checks, runtime-import collection and frame
rejection, publish precheck scan, capability rollup, locked
entry scan, declared dependency analysis), and
`compiler/frontend/src/lint.rs` (L001-L005). Built on the
sibling selfhost `lexer`, `parser`, `desugar`, and
`diagnostics` packages through relative imports, and on
`@std/*` through `RNX_VENDOR_DIR`. This tree is
compiler-internal code.

Capability analysis lives in this package rather than a
separate one because the Rust `semantic::check` driver calls
unsafe-taint directly and the security verify paths consume
capability reports and traces; splitting it out would have
required a circular package dependency.

Run the tests from this directory:

```sh
RNX_VENDOR_DIR="$PWD/../../compiler/stdlib/src" rnx test
```

## Layout

- `entry.rnx`: check drivers (`check`, `checkWithFiles`,
  `checkWithFilesAndSurface`, cached variants), decl indexing
  into the scope tables, inheritance propagation, and the
  `export fn` C-ABI surface check.
- `walker.rnx`: the scope/type walker (`ScopeCheck`): name
  resolution, `infer`, builtin/catalog/hardware static
  checks, deprecated/must-use checks, markup checking, and
  statement/expression walking with enum-hint threading.
- `lints.rnx`: W104, W109, W108, cyclic defaults, and the
  `#[Deprecated]`/`#[MustUse]` readers.
- `unsafe_taint.rnx`: foreign-call taint and boundary map.
- `capabilities.rnx`: capability grammar, `GrantIndex`, and
  the taint analyzer (including the `@std/fs`
  `resolveSandboxPath` transparency funnel and the
  `RNX_TEST_SANDBOX` env-read exemption).
- `runtime.rnx`: generated runtime manifest table (388 rows
  copied from `compiler/frontend/src/runtime.rs`
  `RUNTIME_TABLE`), CPU feature list lives in `helpers.rnx`.
- `security.rnx`: runtime-signature checks, runtime-import
  frame rejection, publish precheck, rollup, entry scan,
  declared analysis (see Deviations for the deferred graph
  and package-directory functions).
- `lint.rnx`: the L001-L005 standalone linter. A sibling
  `lint` package now exists with its own port of the same
  Rust file; dedup by re-exporting it here is a later cleanup.
- `helpers.rnx`: prelude catalog snapshot, `shortName` and
  type-name rendering (Rust `prelude::short_name` semantics),
  import-local-name helpers (`modules.rs`), CPU features, ASM
  catalog arities (via the desugar package copy), and string
  utilities.
- `regexcheck.rnx`: the E125 regex validator (common
  `regex_syntax` error shapes).
- `tests/`: ported Rust unit-test cases
  (`semantic.rnx`, `capabilities.rnx`, `security.rnx`,
  `taint.rnx`, `lint.rnx`, `closure.rnx`).
- `tools/check.rnx`: corpus harness: `check --mode
  check|analyze|lint --out <file> <src>...` runs
  strip-target + desugar + semantic (check mode; the macro
  expand stages are skipped, see Deviations), capability
  analysis (analyze mode), or the linter (lint mode).

## Equivalence evidence

Evidence is under `/tmp/opencode/semantic5b/`:

- Clean corpus: every `.rnx` under `compiler/stdlib/src` plus
  `compiler/selfhost/**` (149 files, excluding `.rnx-cache`
  trees), per-file pipeline `strip_target -> desugar ->
  semantic::check` plus runtime-frame rejections (the expand
  stages are skipped on both sides; see Deviations). The
  diagnostic lists are byte-identical (md5
  `dc414990ed111558ecae741dbd7dd969` on both sides,
  `oracle-cleanF.txt` / `rnx-cleanF.txt`). Note this is the
  single-file pipeline: cross-module prelude extension
  methods are not merged in, so both sides report the same
  single-file diagnostics (for example `String` extension
  method errors); zero-error expectations apply to the
  merged package check, which is a later phase.
- Error corpus: 424 snippets harvested from the Rust
  frontend suites (`arity`, `builtin_methods`,
  `cabi_surface`, `capabilities`, `capability_closure`,
  `class_new`, `implicit_members`, `markup`, `regex_literal`,
  `runtime_imports`, `union_types`, `untaint`, `type_safety`,
  `arena_block`, `prelude`, `passes`, and others) and the
  `semantic`/`capabilities`/`security`/`unsafe_taint` unit
  tests. Check-mode, analyze-mode, and lint-mode diagnostic
  lists are each byte-identical to the Rust oracle
  (`oracle-errors.txt`, `oracle-analyze.txt`,
  `oracle-lint.txt` and the `rnx-*.txt` counterparts; see
  `errorF-diff.txt`, `analyzeF-diff.txt`).
- `rnx test` in this package passes 56 tests.

A temporary Rust binary (`/tmp/opencode/semantic5b/oracle`,
path dependency on `compiler/frontend`) produced the oracle
lists with the real Rust pipeline.

## Performance

Same 40-file subset (the first 40 corpus files), end to end
including file IO, parsing, strip+desugar+semantic, and
output rendering:

- Rust oracle (`checkns` mode): 0.11 s
- stage-0 `rnx run --backend interpreter`: 33.4 s
- stage-0 `rnx run --backend cranelift` (JIT): 5.2 s, but
  its output differs from the oracle on this program shape
  (see Deviations); the interpreter output matches.

`rnx build` on this package fails in stage-0 with
`error[S501]: capability analysis fuel exhausted`, the same
limit the parser/desugar packages hit, so evidence was
produced through `rnx run` and `rnx test`.

## Deviations and notes

- Macro expand stages are skipped in the corpus harness
  pipeline on both sides. The rnx `desugar` package's
  `macros.rnx` imports the `checksum` package, which does
  not build under stage-0 in this tree
  (`std.fs.canonicalize` resolves as undefined), so the
  harness imports `desugarModule` and `stripTarget`
  directly instead of the desugar lib pipeline. The Rust
  oracle `checkns` mode mirrors this. Full expand+desugar
  diagnostic equivalence for the expand stages themselves
  is covered by the Phase 5a desugar corpus.
- Stage-0 native codegen (cranelift JIT, and LLVM on large
  programs) corrupts some switch payload bindings and
  computed nullable returns in large programs (for example
  `BinOp` comparisons in `infer` when the full
  analyze+lint+check harness is compiled together; smaller
  programs and the interpreter are unaffected). The port
  therefore extracts enum payloads through single-case
  helper functions (`binOpOfExpr`, `unOpOfExpr`,
  `assignOpOfStmt`), uses `-1` sentinels instead of
  computed `Int?` returns (`parseUintStr`,
  `parseIntLoose`), and an empty-string sentinel instead of
  `String?` for ports. Corpus evidence was gathered with
  the interpreter backend (plus single-file LLVM runs for
  the handful of files the interpreter faults on in the
  desugar clone helpers, a known Phase 5a interpreter
  limitation).
- The Rust incremental caches (`ScopeCache`, `TaintCache`
  fingerprint reuse, capability memo summaries across
  runs) are accepted as parameters and ignored; results
  are identical because the Rust caches are pure
  optimizations (their tests assert cached == plain). The
  within-run capability memoization is ported faithfully.
- `preludeProvides` uses a snapshot of the stock prelude
  catalog (the `names_of` set of
  `compiler/stdlib/src/prelude/lib.rnx`) because the
  prelude loader is a later phase; regenerate the list in
  `helpers.rnx.preludeNames` if the stock prelude changes.
  Selected-prelude handling (`scope_builtin` for
  `IO`/`Thread`/`ThreadPool`) assumes no selected prelude.
- Host arch is hard-coded to `x86_64` for the hardware
  catalog and target-feature checks, matching
  `desugar/target.rnx.currentTargetFacts` on this machine.
- RegExp error text reproduces the common `regex_syntax`
  shapes (unclosed group/class, repetition without
  expression, trailing backslash, invalid bounds); exotic
  patterns may differ in message text.
- `lintPackage` directory discovery follows the Rust
  implementation over `@std/fs` directory listings.
- Deferred pending the `modules`/`project`/`deplock`
  phases: `verify_entry`, `verify_entry_with_graph`,
  graph-form `verify_runtime_imports`,
  `verify_std_package_bytes`, `scan_dep_runtime_imports`,
  `analyze_dep_dir`/`analyze_dep_effective`, and
  `analyze_dep_own`/`analyze_dep_own_caps` (with std-module
  closure loading). `entryScanDiags` takes the trace
  location as a fixed string instead of a per-capability
  closure. `runtime_import_allowed` implements the
  `@std/` path, vendor-tree, and bridge-directory cases;
  registry-verified `@std/*` package byte verification is
  deferred with the functions above.
- `resolveImportTarget` handles `@std/*` virtual paths and
  relative imports; package-specifier resolution through
  project dependencies is deferred with the modules phase
  (unresolved package imports read as external, matching
  the analyzer's `External` alias kind).

# modules (selfhost port)

rnx port of the Rust frontend project, config, and module
resolution code: `compiler/frontend/src/project/mod.rs` (manifest
schema, loading, project/workspace root discovery, workspace
member resolution), `compiler/frontend/src/config/` (the
sandboxed config evaluator and writer, plus profile resolution
from `config/resolve.rs`), and the graph core of
`compiler/frontend/src/modules.rs` (`ModuleGraph::build`
file walking and import discovery, `resolve_owned`
qualify-and-merge, sibling/workspace/path-dependency
resolution, and prelude pruning). Built on the sibling selfhost
`lexer`, `parser`, `desugar`, `diagnostics`, and `semantic`
packages through relative imports, and on `@std/*` through
`RNX_VENDOR_DIR`. This tree is compiler-internal code.

Run the tests from this directory:

```sh
RNX_VENDOR_DIR="$PWD/../../compiler/stdlib/src" rnx test
```

## Layout

- `cfgeval.rnx`: `CfgValue` tree, `ConfigTarget`, the config
  evaluator (`evalModule`/`evalExpr` over the parsed AST:
  consts, `export default`, `target.os/arch/env`, spreads,
  ternary and switch folding, the E108/E306 sandbox errors),
  and the canonical writer (`writeConfig`).
  `CfgValue` Num/Flag payloads are boxed in single-element
  arrays: the stage-0 backends corrupt primitive payloads of
  mixed-payload enums when copied, and boxing keeps every
  variant payload a heap object.
- `project.rnx`: the manifest model (`ProjectConfig`,
  `WorkspaceConfig`, `Manifest`, dependency specs in all
  kinds: semver, path, git, url, native, rust, alias), the
  full `Project.config` parse with the Rust error messages,
  `loadManifest`/`loadProjectConfig`, `findProjectRoot`,
  `findWorkspaceRootStrict`, the membership-aware
  `findWorkspaceRoot`, and `resolveWorkspaceMembers` with
  duplicate and empty-name rejection. Profile numeric fields
  use -1/absent sentinels and lto/prefer/backtrace are stored
  as validated strings, because nullable Int/Bool and enum?
  returns corrupt in the stage-0 backends.
- `configresolve.rnx`: `resolveDefaults` and `projectResolve`
  (built-ins, default and named profile overlays, CLI
  overrides, per-setting sources, fingerprint).
- `graph.rnx`: `buildGraph`/`buildGraphExtra` (post-order DFS
  over module sources with cycle and parse-error collection),
  specifier resolution (relative probes, package and scoped
  subpaths, workspace siblings, alias chains, path deps,
  `@std/*` through `RNX_VENDOR_DIR`), module keys, and
  prelude pruning (`computePreludePrune` over `RefScan`
  name collection, implemented by the scan mode of
  `walker.rnx`).
- `walker.rnx`: one traversal implementing both the Rust
  `RefScan` and the `Rewriter`. Mode 0 collects referenced
  names; mode 1 rewrites identifiers, types, macro calls,
  namespace members, and data-import holder references in
  place on cloned decls.
- `merge.rnx`: export tables (pass 1 declarations plus
  pass 2 re-exports and export lists), per-file scope
  (own/aliases/namespaces/macros, prelude injection), and
  `resolveGraph` (qualify-and-merge, `__default_export`
  synthesis, namespace class synthesis, docs/warnings
  rollup), plus `mergedDeclOrigins` and `fnLinesOf`.
- `util.rnx`: path and string helpers (lexical
  normalization, joining, parent/base, canonicalization with
  fallback). Paths are plain strings; `/` separators match
  the Rust `PathBuf` display on this platform.
- `tools/dump.rnx`: corpus harness. `dump --out <file>
  <entry>...` builds and resolves each entry graph and
  writes `FILE` lines in visit order, then `DECL` lines
  (kind, name, span) for the merged module, or `DIAG` lines
  for build/resolve errors.
- `tests/config.rnx`, `tests/project.rnx`,
  `tests/resolve.rnx`, `tests/modules.rnx`: cases ported
  from the Rust suites in `project/mod.rs` tests,
  `config/resolve.rs` tests, `tests/suites/project_config.rs`,
  and `tests/suites/modules.rs` (graph ordering, mangling,
  wildcard/alias imports, nested keys, local shadowing,
  private E203, relative probes, missing-module listings,
  path deps, workspace siblings, E107 cycles, E108 unknown
  packages, scheme hints, `@std/*` resolution).

## Equivalence evidence

The corpus is 60 entries: every stdlib workspace package
entry (25, per the stdlib `Project.config` member list),
every selfhost workspace package entry (17, including this
package), and 18 synthetic trees under
`/tmp/opencode/modcorpus/trees` (nested workspace member vs
non-member projects, glob members, workspace siblings, a
path-dependency project, a package cycle, relative
`mod.rnx`/`index.rnx` probes, a private-import case,
missing-module and unknown-package cases, a scheme-prefix
case, `@std/bogus`, and malformed manifests: missing name,
wrong-typed name, removed `entry`, duplicate workspace
members).

A temporary Rust binary with a path dependency on
`compiler/frontend` ran `ModuleGraph::build_collecting`
plus `resolve()` per entry and dumped files and merged
decls; the rnx port dumped the same entries through
`tools/dump.rnx`. The two dumps are byte-identical
(10,432 lines; md5 `49a5e046f233e47312262cead83e75eb` on
both sides, evidence under `/tmp/opencode/modcorpus/` as
`oracle-all.txt` / `rnx-all2.txt`). 11 entries fail the
build and 1 fails resolve (the private import), with
identical codes, messages, spans, files, and hints.

`rnx test` in this package passes 40 tests.

## Performance

Wall time for build + resolve + dump over the same entries
(Rust oracle is a release binary; the rnx side is
`rnx run tools/dump.rnx`, so the JIT number includes
per-run compilation of the whole dump program, importing
the parser, desugar, semantic, diagnostics, and lexer
packages):

- Rust oracle, 25 stdlib entries: 0.36 s
- stage-0 `rnx run` (JIT/cranelift), same 25 entries: 5.45 s
- stage-0 `rnx run --backend interpreter`, 5 stdlib
  entries: 9.55 s (interpreter startup dominates; outputs
  are identical)
- Rust oracle, all 60 entries: 1.41 s; rnx JIT, all 60:
  15.07 s (marginal cost is roughly 0.27 s per entry
  against roughly 0.02 s for the oracle)

## Deviations and deferred work (phase 6b)

Deferred, with reasons:

- `cache.rs`, `depcache.rs`, `deplock.rs`, `products/`,
  `stdlib_seed`, `fetch.rs`, `oci.rs`, `bindgen.rs`,
  gzip/tar assembly: the dependency cache, lockfile
  resolution, product builds, and registry/OCI transport
  are phase 6b. Semver and git dependencies therefore
  resolve only from an already-populated `.vendor/` tree
  or the `RNX_VENDOR_DIR` checkout; the floating-range
  E115 error and the url/native/rust error texts match
  the Rust ones. `lockedRegistryVersion` reads the lock
  file text directly instead of the typed deplock parser.
- Playground VFS seeding (`stdvfs` preloads, project
  mounts): not ported. `@std/*` resolves through
  `RNX_VENDOR_DIR` or a declared path dependency, which
  covers the corpus; the wasm playground path is out of
  scope for stage 0.
- Data imports (`import x from json "..."`): synthesis is
  deferred. The resolve-time E108 for named json/toml
  imports and the `__rnx_data_` holder rewrite are ported.
- `isolation_errors` (per-file import isolation): deferred.
  It needs the prelude variant catalog and scope-builtin
  surface from the semantic checker; the merged-module
  diagnostics are unaffected.
- Parallel graph discovery and depcache replay backends:
  the live serial walk is ported; visit order is identical
  by construction (sorted deps, post-order emission).
- `patch::apply`, target capability gating, target
  prelude overrides, sysroot validation: skipped. The
  host target is assumed; `configTargetHost` is hard-coded
  to this machine's values (Linux x86_64, gnu, overridable
  through `RNX_TARGET_ENV` for the env part), following
  the desugar package precedent.
- Manifest helpers with no graph role (`manifest_to_rnx`
  rendering, `validate_manifest_text` issue reporting,
  `format_manifest_text`, dependency source upserts,
  publish parsing): not ported. Target-triple and
  rust opaque-signature validation are shape-only.
- `rnx` as a bare identifier rewrites to
  `std.prelude.RnxHost` unconditionally (the host prelude
  catalog is assumed rather than loaded per build).

Stage-0 backend limits shaped a few representations, as
noted per file above: boxed `CfgValue` numeric payloads,
sentinel integers instead of nullable numbers in profile
settings, string-valued lto/prefer/backtrace settings, and
typed-parameter dispatch helpers in the walker in place of
enum copies out of arrays.

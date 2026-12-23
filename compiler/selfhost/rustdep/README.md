# rustdep (selfhost port)

rnx port of the rustdoc JSON conversion in
`compiler/frontend/src/rustdep/docs.rs`, plus the pure neighbours
`identity.rs` and `media_state.rs`. It turns a rustdoc JSON document
into the native item model (`RustItem`, `RnxTy`, `TypeShape`, and
friends) with the same decisions as the Rust oracle. Phase 7b adds
the toolchain detection, bridge generation, and graph request
modules ported from `toolchain.rs`, `bridge.rs`, and `graph.rs`.
Phase 7e adds the build layout and artifact planning modules
(`build_layout.rs`, `artifact.rs`) and the plain rustdoc cache
identity subset of `rustdoc.rs`.
This tree is compiler-internal code. It is not a published `@std`
package.

Run the tests from this directory:

```sh
RNX_VENDOR_DIR="$PWD/../../compiler/stdlib/src" rnx test
```

## Layout

- `types.rnx` - the native data types ported from `docs.rs` with
  identical fields and variants, plus `tyText` (the Rust `ty_text`
  rendering), structural type equality, `ItemId` ordering, the
  external-item marking helpers, and the rnx naming helpers
  (`docsToRnx`, `rnxFunctionName`, `rnxTypeName`,
  `specializationTypeName`, `dedupeNames`, and friends). Rust
  tuple-keyed maps and sets travel as `String` keys joined with a
  `\u{1f}` separator (`tupleKey2`, `tupleKey3`); Rust
  `Vec<(String, RnxTy)>` pairs are `NamedTy` records.
- `jsondoc.rnx` - the convert-once JSON access layer. One pass
  materializes the document `index` into a hash map, snapshots its
  ids sorted once, reads `paths` and `external_crates` once, and
  computes the public and canonical path maps (the breadth-first
  walks with `(id, path, via_glob, via_use)` seen-sets, depth
  capped at 24). The Rust tree rewrite of `resolved_path` nodes
  becomes the `qualified` map (id to fully qualified path text),
  applied while type nodes convert and wherever else the Rust code
  reads a rewritten `path` field.
- `ty.rnx` - `parseTy` and its helpers: primitive, generic, and
  resolved paths (with the well-known std remapping), references,
  pointers, slices, arrays, tuples, qualified paths, function
  pointers, callable bounds, `dyn` trait objects, boxed callables,
  and the `impl Trait` special cases (`Into`, `RangeBounds`,
  `ToString`, `AsRef`, iterators).
- `docs.rnx` - the conversion pass proper: generic parameter and
  bound harvesting, callback retention, type aliases and alias
  resolution, the bitflags index and `shapeOf`, inherent and trait
  method extraction, the impl maps (associated-type bindings,
  trait impls, deref targets), default-impl paths, and
  `parseRustdocJsonWithDropped` (with `parseRustdocJson` on top).
  `RnxTy` transforms are functional rebuilds; rnx enum values are
  immutable, so each pass returns the rewritten type instead of
  mutating in place.
- `externals.rnx` - trait definitions (`parseTraitDefs`, with and
  without type-parameter defaults), declared-bitflags promotion,
  the alias-map APIs (`aliasMapFromValue`,
  `resolveAliasesFromValue`, `resolveAliasesFromJson`),
  `externalItemIds`, and the referenced-external-crates/kinds
  harvesters.
- `identity.rnx` - `TypeInstance` and the generic `Registry<T>`
  from `identity.rs`, keyed by an encoded instance key with
  deterministic sorted iteration.
- `media.rnx` - `MediaStateModel` from `media_state.rs`, a pure
  classification over converted items. It is included because it
  consumes only the native types from `types.rnx`.
- `tests/docs.rnx` - the ported `docs.rs` test subset (see below).
- `tests/identity.rnx`, `tests/media.rnx` - the full `identity.rs`
  and `media_state.rs` test suites.
- `tools/dump.rnx` - corpus harness: `dump --out <file> <json>...`
  writes the canonical dump (count, global sets, dropped list, one
  tab-separated line per item) for byte comparison with the Rust
  oracle.
- `toolchain.rnx` - `toolchain.rs`: `findTool` (PATH walk with an
  `fs.isFile` pre-check, since spawning a missing program aborts
  the parent), `detectToolchain` over `rustc -vV` and
  `cargo --version`, LLVM normalization, MSRV checks, and the
  toolchain fingerprint. Spawn failures use the Rust error prefix.
- `graph.rnx` - `graph.rs` request and lock model:
  `RustGraphRequest` with its descriptor and opaque accessors, the
  length-prefixed opaque constructor/method encoding,
  project-config resolution over the selfhost `modules` config
  model, `canonicalLockDigest`, and the `RustGraph`/`RustPackage`
  parse/render/verify helpers. Consumes the 7a item types only
  indirectly: opaque constructor and method tables use the same
  `Map<String, Map<String, String>>` shape that 7a produces.
- `bridge_text.rnx` - the generated `bridge_source` literal
  blocks, byte-identical to the oracle output.
- `bridge.rnx` - `bridge.rs` plus the `cargo_args` helper and the
  cargo-metadata probe slice of `resolve_rust_graph_with_requests`
  from `graph.rs`: cache-key material and keys (SHA-256 from the
  selfhost `checksum` package), the generated `Cargo.toml`
  manifest, `bridge_source`, the hand-rolled `Cargo.lock` parser
  with lock-version resolution, dependency merging, path-root
  scanning, bridge file generation, and cache pruning.
- `tests/toolchain.rnx`, `tests/bridge.rnx`, `tests/graph.rnx` -
  the ported `toolchain.rs`, `bridge.rs`, and `graph.rs` test
  suites (see Deviations for the three shim tests).
- `abi.rnx` - the narrowed-profile ABI lowering core from
  `abi.rs`: `BridgeFn`, payload and slot layouts, `TypeIndexes`
  built once per pass, `collectStructs` / `collectEnums` /
  `collectOpaques`, `payloadLayout` with `payloadToBits` /
  `payloadFromBits`, simple callback types, `lowerItems` for the
  shapes below, and the Category 3 slice: trait adapter
  synthesis and binding (`lowerItemsWithTraits`), constructor
  synthesis, the config constructor tables
  (`lowerItemsWithConfig`), and the config method tables
  (`opaqueMethodFnsOf` with `parseMethodSignatureOf`, fed through
  the same `lowerItemsWithConfig` entry). The facade slice adds
  `classDeclarations` (the Rust `class_declarations` emission) with
  its facade helpers (`facadeCtorDefault`, `facadeSuffixOf`,
  `specializedClassnameOf`, the `BridgeFnIndex` owner buckets, and
  the concrete and generic class declaration emitters); the
  lowering pair now carries the `structs`, `enums`, and `opaques`
  maps so the declaration pass sees the final collect state. The
  resolution slice adds the full `resolveItemMonomorphOf` bound
  chain (`boundArgImplementorIx`, `implBoundImplementorOf`, owner
  defaults over the opaque facade and module-last buckets, owner
  position and owner-argument checks, qualified-type application),
  the blanket-impl owner substitution loop with its
  `blanket impl of ... needs a monomorph` report, the impl-bounds
  and fn-type-bounds filters with the `impl bounds not satisfied
  by monomorph` report, `RESOLUTION_HINTS` as an explicit
  `resolutionHints` map on `TypeIndexes` (per-item owner hints,
  per-instance owner-module leaf hints, and the payload
  struct-versus-opaque rank reader), static no-self method
  lowering, and the oracle call rendering (impl-trait qualified
  calls with trait-path normalization, impl/fn type-split
  turbofish, owner-segment dedup, and the full `call_path`
  branch chain: routed, external-crate, and canonical local def
  paths). The reader slice lands the
  remaining hint readers: the `enumFor` rust-leaf hint branch,
  the opaque path find hint branch (`findOpaquePathHitHintOf`),
  the identity chain (`rustTypeIdentityMatchesOf`,
  `structIdentityMatchesOf`, `structLeafIsAmbiguousOf`) with the
  ambiguous-leaf set computed from the collected maps at
  `TypeIndexes` init, the `taggedInfo` bearer gate with its
  enum-hint producer, the variant defining retry, and the
  variant conversions. The fn-loop gate family is
  ported: the `trait method dropped` report with its `owner_id`
  (opaque id table), def-path, and class-name rescues, the
  callback-mixing report, the `generic impl ... needs monomorphs`
  report, the `method generic parameters ... need a concrete
  binding` report, and the no-monomorph-instances report (the
  trailing sweep now runs for every lowering entry, matching the
  oracle's unconditional sweep in `lower_module`). The param-side
  opaque re-render adds the opaque-twin tagged skip and the
  `opaqueRustPathIx` lift rendering at the borrowed, pointer, and
  by-value param sites.
  `collectOpaques` returns an `OpaqueCollect` pair: the opaque
  map, the sorted-and-deduped collect unsupported list, and the
  owner-id-to-key table keyed as `(item_id, suffix)` tuple keys
  (the oracle's key shape). Bare-owner and shaped registration
  carries the oracle's conditional gates the narrowed profile
  can compute: the generic-parameter skip and the single-uppercase
  `unbound generic parameter` report, plus the aliased-reexport
  naming for shaped items that carry an item id. The shaped pass
  carries the loop-1 collection (ext-opaque-candidate all-public
  entries and local-constructor handle-only entries next to
  `Struct{all_public:false}`) and the shaped-site gate chain:
  both `platform_impl` skips, the std-wrapper skip, the routed
  twin skip, the name/primitive and struct/enum match skips with
  the twin exemption, the crate-root and std-predefined skips,
  and the local-canonical clean-parts rebuild. The generic
  opaque specialization is ported: the `generic_defs` and
  `external_args` harvests with the substitution fixpoint, the
  monomorph-driven variant table with `suffix_for_rust_type`
  naming, adjacent dedup and single-variant suffix collapse,
  per-variant suffixed registration (key, rnx name, destroy
  symbol, and `(item_id, suffix)` by-id keys) with the oracle's
  external `{name}{arg_suffix}` key branch for external entries,
  the `generic opaque type has no monomorph binding` report behind the
  owner/value-shape/by-value gate, and the owner-class resolution
  the landed fn-loop gates consume (instance-suffix by-id lookup,
  def-path hit, and the `owner + suffix` key fallback). The
  ref-name harvest is ported: names referenced from struct fields,
  enum variant payloads, and signature parameters and results enter
  registration after the shaped and owner passes, with the
  associated-type path filter, the generic-parameter skip, the
  single-uppercase `unbound generic parameter` report, the
  known-name skip chain (well-known names, trait bounds, primitive
  names, crate-root paths, std wrapper names, and collected struct
  and enum names), the external-type gate family with the full
  exempt union (well-known wrappers, externals keys, caller exempt
  names, impl-trait names, trait names, trait-bound names, seeded
  bitflags) and the loud-drop pushes for the external non-opaque,
  deep-path, shallow-path, and no-shape-definition reasons, plus the
  `platform_impl`, media-state, and seeded-bitflag rejects,
  generic-def delegation to the specialization pass, and the plain
  registration branch. The resolution slice lands the identity
  machinery of registration: the `defined_by_id`, `alias_reexports`,
  `distinct_ids` (with the owner-id inserts), and `ambiguous_names`
  construction over the reachable local-or-external-candidate items,
  the resolved-id propagation into harvested references through the
  alias map, the `defined_by_id` lookups at the shaped, owner, and
  ref registration sites feeding the path and shape-definition arms
  (`alias_paths` and `defined_paths` for the non-ambiguous rewrite,
  `item_shape_def_paths` for the by-id definition path), the
  `canonical_by_name` map with the `local_canonical` rewrite that
  replaces the no-shape gate's name-keyed approximation, the
  identity and ambiguous `matches_struct_or_enum` arms, the
  `std_predefined_name` skip, the item-id-keyed `external_type_ids`
  arm of the non-opaque reject, and the ambiguous registration arms
  (qualified `clean_parts`-joined key, module-qualified rnx name,
  facade, and destroy alias) with the `(item_id, suffix)` by-id key
  values. The payload layout opaque branch resolves its wrapper
  class name through the specialized-or-resolved class name chain,
  so an alias reexport entry whose key differs from its rnx name
  lowers under the twin class name as the oracle does. The opaque
  param lifts render through `opaqueRustPathIx` (registered base
  path plus re-rendered param type args) at the borrowed, pointer,
  and by-value sites, and the tagged param branch skips to the
  opaque handle when an opaque class twin shares the rust leaf.
  See Deviations for the narrowed edges.
  `facadeSpecializationUnsupported` (the validation over the
  opaque map) is ported; its rustdoc pipeline call site stays
  deferred. See Deviations for the boundary. The declaration slice
  adds `typeDeclarations` (the Rust `type_declarations` emission
  body: the Option header, the struct loop with the default-ctor
  decode branch, the Tuple_ struct harvest, the declared enum
  groups with generic-variant field types, and the harvested
  enum emission) with its harvest and known-set helpers, plus the
  bitflags struct branch: the collect-side population
  (`collectBitflagsEntries` with the accessor records and the
  bitflags `StructInfo` entries in `collectStructs`) and the decl
  emission behind the enum/opaque guard. The collision-disambiguation
  pre-pass and the opaque-field-upgrade pre-pass run inside
  `typeDeclarations` ahead of the main index build, with the twin names
  carried as an explicit parameter (see Deviations for the deferred
  collect-side upgrade call site).
- `wrapper.rnx` - the legacy C export lowering from
  `wrapper.rs`: signature-string classification, `CExport`
  records, `bridgeCExports`, and `wrapperRnxSource` text
  emission.
- `tests/abi.rnx`, `tests/wrapper.rnx` - the ported `abi.rs`
  and `wrapper.rs` test subsets for the narrowed profile,
  including the Category 3 adapter, constructor-synthesis,
  constructor-signature, and opaque-method-signature and
  method-lowering clusters, plus the resolution-chain cluster
  (bound arguments, impl bounds, owner mismatch, hint selection,
  payload-layout rank preference, assoc constraints), the
  fn-loop gate cluster (generic-impl monomorphs, trait-method
  drop with def-path and owner-id rescues, callback mixing,
  method generic parameters), the generic opaque
  specialization cluster (no-monomorph-binding report,
  duplicate-suffix collapse, and the unbound-generic destroy export
  report and skip), and the routed-twin cluster (defining-path
  twin skip, defining and routed externals entries, and
  applied-statics retention).
- `infer.rnx` - `infer.rs`: monomorph inference from rustdoc
  defaults and named implementors (`inferMonomorphs`), call-site
  inference over parsed `.rnx` sources (`inferFromRnxSources*`,
  with dependency-package source scanning through
  `RNX_VENDOR_DIR`), explicit-generic binding checks
  (`checkCallSiteBindings*`), and the async rejection passes
  (`rejectedRustItems*`, `rejectedAsyncFromLowering`).
- `tests/infer.rnx` - the ported `infer.rs` test suite.
- `tools/infer-dump.rnx` - equivalence harness mirroring the
  Rust oracle dump format case by case.
- `tests/abi_dump_evidence.rnx` - gated equivalence harness.
  With `RNX_ABI_DUMP_DIR` or `RNX_CAT3_DUMP_DIR` set it writes
  per-case BridgeFn dumps plus bridge and wrapper sources for
  comparison with the Rust oracle. The Cat3 harness mirrors 42
  oracle fixtures (adapter, constructor, owner-method, and facade
  class-declaration cases, including the JSON vtable case, which
  feeds the oracle `TRAIT_VTABLE_JSON` through `parseTraitDefs`
  and `parseRustdocJson` before lowering, the opaque method
  case, the two facade cases, the four resolution-chain cases
  for bound-argument, impl-bound, bounds-reject, and hint
  selection, the three blanket-impl cases, the three generic
  opaque specialization cases: single-monomorph generic owner,
  two-monomorph suffixed variants, and the no-monomorph-binding
  report, and the two ref-name harvest cases: the harvested
  qualified opaque registration and the unbound-generic reference
  report), all byte-identical.
  Without the variables the tests are no-ops. The harness lives
  in a test because the interpreter path (`rnx run`) and the S501
  fuel limit on `rnx build` both reject a program of this size
  today (see Performance).
- `tools/bridge-dump.rnx` - 7b equivalence harness with `cases`,
  `lock`, `toolchain`, `projects`, and `probe` modes mirroring the
  Rust oracle output format.
- `build_layout.rnx` - `build_layout.rs`: the build digest and
  wrapper surface salt, generation stamps, staging/publish
  helpers, wrapper manifest and import splitting, declaration
  chunking with twin probes, `dedupeNamedDeclarations`, the
  identifier rename and ctor/wrap repair passes, and
  `generateBuildLayout` (one namespace `bridge.rnx` plus thin
  shims). The usage import scan from `usage.rs` is included
  for `layoutUsedPaths`. Parallel chunk maps are serial;
  results match by construction. `ensureLayout` and
  `wrapperFingerprint` are deferred (see Deviations).
- `artifact.rnx` - `artifact.rs` planning half: the artifact
  record and fingerprint, file hashing, shared-output and
  lease-key computations, cargo env/args/rustflags planning,
  build-script output parsing, fastpath digest/index/store/
  restore, the prune walk (legacy, generated, shared) with
  grace and protected sets, dead-package scan, and the dry-run
  cargo GC plan. Spawn paths stay in Rust (see Deviations).
- `rustdoc.rnx` - the plain rustdoc cache identity subset of
  `rustdoc.rs` (Phase 7e), plus the Phase 7f narrowed workspace
  lowering core: cache dir layout, lock-package parsing and
  cacheability, cache material and fingerprints (including
  the hidden-items variant), plain/gzip/blob store and load,
  cache-hit installation, wrapper store roots, the media
  rustdoc target table, `lowerBridgeWorkspace` over the 7c abi
  profile (identity-prepare gate, see Deviations),
  `cExportsFromLowering` / `filterLoweringExports` in
  used-symbols mode and, via `validator.rnx`, in full-surface
  mode, `generateWrappers` emission for modules
  with empty lowered type maps, `dedupeTopLevelDefs`, the
  wrapper blob store and digest, the wrapper cache pruning
  family, `wrapperPath`, and the rustdoc planning helpers.
  Deferred entry points throw unsupported errors (see
  Deviations).
- `fingerprint.rnx` - the Rust `Debug` renderings and
  `wrapperFingerprint` from `build_layout.rs`: byte-exact
  `Debug` text for items, traits, and every nested type, with
  the tuple-keyed maps split back into Rust tuple form.
- `ensure_layout.rnx` - `ensureLayout` and its variants over
  the Phase 7f lowering: warm index hits, cold wrapper
  generation, dropped-item appends, build layout generation,
  marker and index writes. Lives outside `build_layout.rnx`
  to avoid an import cycle with `rustdoc.rnx`.
- `validator.rnx` - the full-surface validator from
  `rustdoc.rs` (Phase 7g): `ValType` and the token model,
  `tokenizeSurface`, the type and angle-token parsers,
  `AhoCorasick`, `FullSurfaceRules` with `fullSurfaceRules`
  and `surfaceRulesForLowering`, the `SurfaceChecker`,
  `fullSurfaceDropReason`, and the test-side
  `applyFullSurfaceFilter` and `textReferencesDropped`.
  String scans run over rnx string indices, which match the
  Rust byte offsets for every ASCII fixture.
- `registry.rnx` - the `registry.rs` workspace subset and the
  `rustdoc.rs` `prepare_workspace` pass: `WorkspaceRegistry`
  (build, resolution, borrows, module order, canonical
  indexes), the canonical-name and substitution helpers, and
  the prepare pass (canonical enum names, borrow fixpoint,
  borrowed value imports, second borrow pass). Inert until
  the collect-path wiring lands (see Deviations).
- `tests/registry.rnx` - the ported registry and prepare test
  suite: the workspace-subset `registry.rs` tests plus the
  `prepare_workspace` borrow-chain fixture.
- `tests/validator.rnx` - the ported full-surface validator
  test suite: the `fullSurface*` fixture family ported 1:1
  from the oracle `full_surface_*` tests, plus the used-symbols
  consistency and rule-count scale tests.
- `tests/validator_dump_evidence.rnx` - gated 7g equivalence
  harness. With `RNX_7G_DUMP_DIR` set it writes the oracle
  comparison dumps; without the variable the test is a no-op.
- `tests/lowering.rnx` - the ported Phase 7f test suite.
- `tests/lowering_dump_evidence.rnx` - gated 7f equivalence
  harness. With `RNX_7F_DUMP_DIR` set it writes the per-mode
  dumps the Rust oracle produces for comparison; without the
  variable the tests are no-ops.
- `tests/build_layout.rnx`, `tests/artifact.rnx`,
  `tests/rustdoc.rnx` - the ported test suites for the three
  modules above.
- `tests/layout_dump_evidence.rnx` - gated 7e equivalence
  harness. With `RNX_LAYOUT_DUMP_DIR` set it writes the
  per-mode dumps the Rust oracle produces for comparison;
  without the variable the tests are no-ops.

JSON handles from `@std/json` are consumed exactly once per access
path: a handle variable that has been wrapped with `asMap` is not
wrapped again. Helpers thread the wrapped `Map` through instead of
re-wrapping the same `Any` value, since a second wrap of a moved
handle reads as null. Fresh handles from `Map.get` or array access
are fine to wrap each time.

## Equivalence evidence

Corpora are the spike files in `/tmp/opencode/rustdep-spike/`
(rustdoc format 61): the real crates itoa (76 KB), ryu (81 KB),
semver (271 KB), and memchr (899 KB), and the synthetic generics
crates spike (742 KB, 969 index entries), spike_big (2.4 MB, 3484
entries), and spike_huge (7.9 MB, 11547 entries). A temporary Rust
binary in `/tmp/opencode/rustdep-oracle/` with a path dependency on
`compiler/frontend` dumps `parse_rustdoc_json_with_dropped` output
in the same format as `tools/dump.rnx`.

All seven dumps are byte-identical between the Rust oracle and
this port (312 items across the real crates, 2084 on spike_huge),
through both `rnx run` and the compiled binary. The dump covers
kind, name, path, owner, impl trait, docs, rendered and typed
signatures, the full type shape, generic parameters and lifetimes,
impl and trait bounds with arguments, callback parameters and
retention sets, associated bindings, deref targets, alias target,
owner arguments, definition and routed paths, item and owner ids,
reachability, the shared trait-impl/default-impl/trait-assoc sets,
and the dropped-item list.

Phase 7b equivalence uses a temporary Rust binary in
`/tmp/opencode/rustdep7b-oracle/` with a path dependency on
`compiler/frontend`. Public oracle functions run directly.
Functions that are `pub(crate)` in Rust (`parse_cargo_lock`,
`resolve_lock_version`, `merge_dependencies`, `scan_path_roots`,
`canonical_lock_digest`, `bridge_key_material`, and
`RustPackage::version_matches`) are extracted verbatim by line
slice from the Rust sources into the oracle, with only the
crate-path and package-version substitutions noted in the
generator. Compared byte-for-byte, all identical:

- Eight bridge cases (basic, renames with features, git/registry/
  path sources, async with native trace, parley with a main class,
  unusual names needing TOML quoting, encoded opaque tables, and
  no requests): key material with and without symbols, cache and
  package keys, generated manifest, and generated bridge source.
- `parseCargoLock` model dumps over the workspace `Cargo.lock`
  and a generated local-crate lockfile, including resolved lock
  versions, dependency merging, path-root scanning, and the
  canonical lock digest.
- Toolchain detection on this machine plus normalization, MSRV,
  bridge-key, and version-match tables.
- `requestsFromConfig` descriptors over three fixture projects
  (crates.io, registry, git, and path sources, renames, features,
  quoted `async` key, opaque paths) and `verifyRustGraph` with no
  lock present.
- The cargo-metadata probe over a local path-only project,
  including the generated bridge `Cargo.toml` and `src/lib.rs`
  files byte-for-byte.

The one rendering that can differ is the `Unsupported` reason for
an unreadable function pointer: the Rust code formats the serde
`Value` debug representation, this port renders canonical JSON
(`JSON.stringify`) for the same node. No corpus item reaches that
branch; it needs a function-pointer type missing its signature or
header.

Phase 7e equivalence uses a temporary Rust binary in
`/tmp/opencode/rustdep7e-oracle/` with a path dependency on
`compiler/frontend`. Public oracle entry points run directly
(`wrapper_surface_salt`, generation stamps, `prune_bridge_cache`,
`plan_bridge_cargo_gc`, `fingerprint`, and the media target
helpers). The pure cores that are private or crate-private in
Rust (`dedupe_named_declarations` and its helpers,
`generate_build_layout`, the artifact fastpath/keep/env/prune-key
helpers, and the rustdoc cache identity functions) are extracted
by line slice into the oracle, with only the substitutions the
7b oracle used: stub `Sha256`/`Diagnostic`/cache-root types,
literal graph constants, and serial bodies for the rayon maps
(results are order-identical by construction). The rnx side is
the gated `layoutDumpEvidence` harness over the same fixtures.
Evidence lives in `/tmp/opencode/rustdep7e-evidence/` (rnx) and
`/tmp/opencode/rustdep7e-oracle-out/` (Rust). Compared
byte-for-byte, all identical: build digests (empty, full opaque
tables, async off), surface salts and digest validation, eight
dedupe bodies, the wrap-arity repair, the rename cases, three
`generateBuildLayout` fixtures (bridge, shims, and reports),
generation stamps, lease keys, cargo envs, symbol keeping,
streaming hashes, fastpath digests, build-script link-lib
scans, the prune fixture (freed bytes and survivor listing,
including the prune-state file), and the dry-run GC plan. The
rustdoc cache dump is identical except the gzip lines below
and the scratch-root path prefixes; the media dump is identical
modulo the same prefixes.

Phase 7f equivalence uses a temporary Rust binary in
`/tmp/opencode/rustdep7f-oracle/` with a path dependency on
`compiler/frontend`. Public oracle entry points run directly
(`lower_bridge_workspace`, `c_exports_from_lowering` in
used-symbols mode, `filter_lowering_exports`,
`generate_wrappers_with_digest_promise_methods`,
`prune_wrappers_at_policy`, `wrapper_path`, and
`ensure_layout_with_lowering`). The private cores are extracted
by line slice into the oracle (`dedupe_top_level_defs` and
helpers, the wrapper blob/digest functions, the wrapper-path
layout cache, and `wrapper_fingerprint` with a serial
subhash map and an empty hints map; `parallel_map_weighted`
keeps index order on both sides so the hashes match). The rnx
side is the gated `loweringDumpEvidence` harness over the
same fixtures. Evidence lives in
`/tmp/opencode/rustdep7f-evidence-rnx/` (rnx) and
`/tmp/opencode/rustdep7f-oracle-out/` (Rust). Compared
byte-for-byte, identical: dedupe output, wrapper blob name and
content hash, wrappers digest, prune outcome and state file,
wrapper-path digests and resolution, generated wrapper files
for the per-module and nested fixtures (the full tree,
including `_manifest.tsv`), item and trait `Debug` dumps over
the itoa and ryu rustdoc documents (33,774 bytes, sha256s
match), and the wrapper fingerprint over the same documents.
The lowering dump is identical except one line per mode: the
async unsupported entry this port adds where the Rust abi
profile emits a block-on fn (see Deviations). The ensure
dump is identical except the Rust GC lease file under the
global cache, which this port does not write (the 7e
precedent; the file name carries a pid and expiry, so it is
not byte-stable across runs either).

Phase 7c equivalence uses a temporary Rust binary in
`/tmp/opencode/rustdep7c-oracle/` with a path dependency on
`compiler/frontend`, calling `lower_items`, `collect_*`, and
`exports_from_items` directly on synthetic items, and the gated
`abiDumpEvidence` test on this side over the same items. Dumps
cover BridgeFn fields (symbol, alias, facade parameters, native
args, prelude, buffer types, plain/async/static flags), import
lines, bridge Rust source, wrapper bodies, the collect maps,
CExport records, and the final wrapper rnx source. Evidence
lives in `/tmp/opencode/rustdep7h-evidence-oracle/` (Rust) and
`/tmp/opencode/rustdep7h-evidence-rnx/` (rnx). All 30 fixture
cases are byte-identical on both sides: the original 23 (scalar,
string, owned string, slice, vector result, bool/char/float mix,
void, unit, Result return, tuple return, struct
return/param/borrow, enum return/param, option-scalar param,
opaque param by value and by reference, opaque return, method on
an inferred owner, and three callback shapes) plus seven added
tagged and Result parameter cases (enumtag, resultboth,
resultopt, enumfloat, resulttuple, enumstruct, enumopaque).
`resultparam` (`Result` as a parameter) now takes the buffer-slot
tagged path and matches the oracle byte for byte, retiring the
one 7c divergence. Generic monomorph lowering is covered by unit
tests on both text shapes (turbofish call, suffix naming)
rather than the dump, because the oracle dump path takes no
monomorphs. Nested `Result` parameters
(`Result<Result<...>, ...>`) lower through the same buffer-slot
path and the generated prelude matches the oracle's line for
line, but the rnx runtime aborts during the lowering call on a
malformed ARC handle (see Deviations), so nested parameters are
blocked from a byte-level dump comparison and are documented
structurally instead.

The Category 2 slice extends the same harness with twelve
fixtures covering the shapes that were previously reported
unsupported: option returns (scalar, `&str`, enum, and
enum-with-struct-payload), fixed arrays as results and as struct
fields, `Vec<unit-enum>` results and borrowed/owned enum-slice
struct fields, `Vec<struct>` results and payload-slice struct
fields, and `Vec<tuple>` results plus tuple-view struct fields
with stride 2. The oracle binary lives in `target/abi2-out/`
(gitignored) with the extended case list in its `src/main.rs`
and the dumps in `evidence-oracle/` and `evidence-rnx/` under
the same directory. All 42 fixture cases are byte-identical on
both sides, and the combined 21-item lowering produces the same
11076 bytes of bridge plus wrapper text on both sides. The
ported `#[cfg(test)]` cases cover the enum-slice tag width
table (2/256/257/65537 variants), borrowed versus owned enum
slice fields, the fieldless-enum tag view result, fixed array
result and field kinds, the payload-slice result decode loop,
the stride-2 tuple-view result and field, and the option return
tag-and-payload encodings.

The parameter-side slice lands the Category 2 kinds on the
parameter path and extends the harness to 66 fixtures: box
parameters, fixed-array parameters, immutable and mutable
`&[unit-enum]` slice parameters, enum-slice and payload-slice
parameters (buffer, field-slice, and opaque-element variants),
tuple and tuple-of-tuple parameters, `Vec<tuple>` parameters,
tagged slice parameters, `Vec<char>` parameters, option
float/bool/opaque/struct parameters, a borrowed mutable-struct
parameter, an opaque pointer parameter, five Category 2
struct-field fixtures, and a combined 24-function corpus that
merges the Category 2 field shapes under unique type names. The
oracle binary lives in `target/abi3-out/` (gitignored), with the
dumps in `evidence-oracle/` and `evidence-rnx/` under the same
directory. All 66 fixture cases are byte-identical on both sides.
Two oracle-only dumps stay excluded by design: `nestedresult`
and `optenumparam` both trip the latent runtime ARC defect
documented under Deviations, so the oracle keeps them as
structural evidence while the harness omits them. Ported
`#[cfg(test)]` cases added to `tests/abi.rnx`: the box-value
parameter unwrap, consumed opaque-slice handle clearing, the
option-opaque nullable handle slots, the borrowed value-struct
reference parameter (which also pins the `this` to `this_`
identifier escape every lowered parameter name goes through),
the fieldless-enum tag-view `Vec` parameter, and the payload-slice
`from_bits` decode.

Category 2 lowering perf over the combined 21-item fixture set
(the twelve new fixtures merged into one `lower_items` call,
median of three in-process runs, both sides): Rust oracle
0 ms, rnx JIT 0-1 ms across repeated runs. Both sides are
sub-millisecond at this scale, so no meaningful ratio exists;
the Cat1 ~21x JIT gap was measured over 2000 functions and is
unchanged by this slice.

The Category 4 slice lands the state globals (call-site hints,
seeded bitflags, type identities) as an explicit `AbiState`
threaded through the lowering entries, plus async lowering in
both modes: block-on wraps the call once with `rnx_block_on`,
and promise mode emits the future bridge, poll and drop
functions, and the promise wrapper. The oracle binary lives in
`target/abi4-out/` (gitignored), with the case list in its
`src/main.rs` and the dumps in `evidence-oracle/` and
`evidence-rnx/` under the same directory. All 34 fixture dumps
are byte-identical on both sides: twelve block-on async shapes
(scalar, float, bool/char, string, Result, unit, void, enum
return, multi-param, method with `&mut self` and a slice
parameter, opaque return, callback rejection), sixteen promise
shapes (the same cores plus struct, option, tuple, `Vec<f64>`,
method, opaque, unit rejection, and a borrowed-struct
rejection), three hints cases (unique tuple selects one
unsuffixed monomorph with a turbofish call, ambiguous tuples
keep both suffixed monomorphs, and a three-pass set/update/clear
sequence), and three state cases (type-identity install
sequence, seeded bitflags replace, and full snapshot install,
clear, and reinstall). Ported `#[cfg(test)]` cases added to
`tests/abi.rnx`: the ambiguous-hints monomorph rule narrowed to
the lowering level, the hints snapshot sequence, the
seeded-bitflags lookup paths (joined, last segment, unique
suffix, missing, ambiguous), the type-identity install sequence,
snapshot install replacing all state, the block-on call wrap,
the promise fn shape, and the promise unit and borrow-result
rejection reasons. The generic single-monomorph rule now matches
the Rust `instantiate`: one variant produces no suffix, several
produce per-variant suffixes; the infer `l1UsedNames` generic
assertion ports to the observable single-monomorph name, since
the oracle compares against the workspace candidate surface that
stays unported.

The opaque method table slice extends the Cat3 harness with the
`ctormethod` fixture (28 mirrored fixtures, all byte-identical;
the two facade fixtures stay unmirrored). `opaqueMethodFnsOf`
reads the `TypeIndexes` enum ordinal buckets (normalized last,
rnx name, rust last segment) and the opaque rnx/facade buckets,
with the ordinal merge and strict path-suffix comparison the
Rust `merge_candidates` / `path_segments_match_strict` do. The
tagged result rebuild reuses the landed `fieldWrites`,
`rustVariantPattern` / `rustVariantExpr`, `taggedSlotWidth`, and
`taggedWrapperResultInto` helpers. Ported `#[cfg(test)]` cases
added to `tests/abi.rnx`: ten method tests covering the template
receiver and positional substitution, the struct-array slice
decode, the mut-bytes slice, the scalar/option/result signature
parse, the external inherent and conversion call lowering, the
Self-result class-over-enum-twin preference, the plain-result
boxing and declared-result unwrap templates, the enum and string
result value decodes, the scalar-result unsafe assignment, and
the undeclared-type reasons. The `class_declarations` assertions
inside the two oracle tests that call it stay deferred with the
facade slice; every other assertion ports verbatim. The 2000-function
perf fixture is unchanged at 1186513 bytes on both sides.

The facade class declaration slice extends the Cat3 harness with
the `facadesimple` and `facadeadapter` fixtures (30 mirrored
fixtures, all byte-identical). `classDeclarations` ports the Rust
`class_declarations` emission: facade-name grouping with
concrete-first ordering, unique-suffix specialized classes with
`#[RustSpecialization]` attributes, generic facade classes with
tag-dispatched constructors and methods, facade default values
(scalars, unit enum variants, all-default structs), the
noop-callback wrapper argument, retained buffer views,
destroy-alias index resolution, out-slot preludes, cast-target
rebinds, and the keep-alive invalidation inserts. The deferred
assertions are restored: four append to
`opaqueMethodsLowerExternalInherentAndConversionCalls`, and
`opaqueConstructorGeneratesStaticWrapperAndBoxingExport` (the
other call-site test, which the opaque slice left unported) is
ported in full with its class assertion. The generic
multi-variant path has no oracle fixture, so a scratch probe in
`target/abi8-out/oracle-probe/` compares three synthetic cases
byte for byte against a temporary Rust binary calling
`class_declarations` on the same synthetic `OpaqueInfo` and
`BridgeFn` data: two monomorphs with unique suffixes (specialized
classes plus the generic class with rebind casts, tag dispatch,
buffer-view and static-void methods), duplicate-suffix collapse
with a missing constructor (handle init and plain wrap), and a
single generic monomorph with a doc comment. All three are
byte-identical; the probe source is archived under
`target/abi8-out/rnx-probe/`.

The resolution-chain slice extends the Cat3 harness with the
`boundfn`, `implboundfn`, `boundreject`, and `hintunique`
fixtures (34 mirrored fixtures, all byte-identical): an `Into`
bound argument selects one free-function monomorph over two, a
unique `impl_bound_implementor` selects `f32` over the module
monomorph, two implementors fall back to the module monomorph and
the bounds filter reports `impl bounds not satisfied by monomorph
String`, and a unique call-site hint selects the unsuffixed
monomorph through the full pipeline. The oracle probe crate lives
in `target/abi9-out/oracle-probe/` (a copy of the Cat3 oracle with
the four cases added), with dumps in `target/abi9-out/evidence-oracle/`
and `target/abi9-out/evidence-rnx/`; the 30 prior fixture dumps
regenerate byte-identical against the untouched `target/abi5-out/`
baseline. Ported `#[cfg(test)]` cases added to `tests/abi.rnx`:
the bound-argument method instantiation, the two taffy
impl-bound tests and the owner-mismatch test, the direct
`resolveItemMonomorphOf` hint test, the two payload-layout
struct-versus-opaque rank tests, and the assoc-constraint bounds
test. The blanket-impl owner substitution loop now ships with
byte fixtures: the fn-loop gate slice extends the probe with
`blanketswap`, `blanketrescue`, and `blanketownerid` (37
mirrored fixtures, all byte-identical), a copy of the oracle
probe crate in `target/abi10-out/oracle-probe/`, with dumps in
`target/abi10-out/evidence-oracle/` and
`target/abi10-out/evidence-rnx/`; the 34 prior fixture dumps
regenerate byte-identical on both sides against the untouched
`target/abi5-out/` and `target/abi9-out/` baselines. The three
cases pin the gate family end to end: `blanketswap` substitutes
the blanket owner to `f32`, finds no opaque class for it, and
reports `trait method dropped: owner ... has no generated opaque
class for trait ...` (the shaped `Device` opaque itself drops
out through the generic-parameter registration gate, so the dump
carries no opaque key and no destroy fn); `blanketrescue` keeps
the method past the gate through the def-path rescue and lowers
it as the owner-class static method (`rustDeviceMake`), with the
trailing sweep reporting the original owner item;
`blanketownerid` rescues through the owner-id table (a shaped
opaque carrying an item id registers under its aliased-reexport
naming) and lowers the same way. Ported `#[cfg(test)]` cases
added to `tests/abi.rnx`: the generic-impl-monomorph report
(1:1 with the Rust test), the trait-method-drop report, the
def-path and owner-id rescues, the callback-mixing report, and
the method-generic-parameter report. Perf
bytes are unchanged at 1186513 (parameter-side 2000-function run)
and 220521 (adapter 600-item run).

The generic opaque specialization slice extends the probe with
`genericowner`, `genericsuffix`, and `genericnolmono` (40
mirrored fixtures, all byte-identical), a copy of the oracle
probe crate in `target/abi11-out/oracle-probe/`, with dumps in
`target/abi11-out/evidence-oracle/` and
`target/abi11-out/evidence-rnx/`; the 37 prior fixture dumps
regenerate byte-identical on both sides against the untouched
`target/abi5-out/`, `target/abi9-out/`, and `target/abi10-out/`
baselines. The three cases pin the specialization end to end:
`genericowner` registers the single-monomorph generic owner
opaque under the unsuffixed key with the monomorph rendering in
the rust path and lowers the impl-trait method as the owner
class static (`rnx_probe_Line_make` with the turbofish call
`<crate::probe::Line::<f32> as probe::Maker>::make()`);
`genericsuffix` registers both
suffixed variants (`LineF32`, `LineString`) with per-variant
destroy symbols and lowers two suffixed method instances whose
owner-class aliases carry the variant suffix
(`rustLineF32MakeF32`); `genericnolmono` reports `generic opaque
type has no monomorph binding for its 1 type parameter(s)` for
the by-value-used generic opaque and drops the caller with the
marshalling reason. Ported `#[cfg(test)]` cases added to
`tests/abi.rnx`: the no-monomorph-binding report (1:1 with the
Rust `generic_opaque_without_monomorph_is_reported`) and the
duplicate-suffix collapse to the base class (1:1 with
`duplicate_generic_suffixes_collapse_to_the_base_class`). Perf
bytes are unchanged at 1186513 and 220521.

The ref-name harvest slice extends the probe with `harvestreg` and
`harvestunbound` (42 mirrored fixtures, all byte-identical), a copy
of the oracle probe crate in `target/abi12-out/oracle-probe/`, with
dumps in `target/abi12-out/evidence-oracle/` and
`target/abi12-out/evidence-rnx/`; the 40 prior fixture dumps
regenerate byte-identical on both sides against the untouched
`target/abi5-out/`, `target/abi9-out/`, `target/abi10-out/`, and
`target/abi11-out/` baselines. The two cases pin the harvest end to
end: `harvestreg` registers the harvested opaque from a qualified
signature reference (`Thing` from `probe::Thing`) and lowers the
caller through it with the opaque handle return and the
`rnx_probe_Thing_destroy` export; `harvestunbound` reports the
unbound generic parameter error for the one-segment single-uppercase
reference `A` and drops the caller with the marshalling reason.
Ported `#[cfg(test)]` cases added to `tests/abi.rnx`: the unbound
generic destroy export report and skip (1:1 with the Rust
`unbound_generic_destroy_exports_are_reported_and_skipped`). Perf
bytes are unchanged at 1186513 and 220521.

The external-type gate family slice extends the probe with `gatedeep`,
`gateshallow`, and `gatenoshape` (45 mirrored fixtures, all
byte-identical), a copy of the oracle probe crate in
`target/abi13-out/oracle-probe/`, with dumps in
`target/abi13-out/evidence-oracle/` and
`target/abi13-out/evidence-rnx/`; the 42 prior fixture dumps
regenerate byte-identical on both sides against the untouched
`target/abi12-out/` baseline. The three cases pin the gate family end
to end: `gatedeep` reports `external type has a deep definition path
and cannot be named as an opaque class` for the by-value
three-segment reference and drops the caller with the marshalling
reason; `gateshallow` pins the shallow site's observable effect (the
name is neither registered nor pushed, because the owner/by-value gate
cannot fire for a name outside `entry_names`); `gatenoshape` reports
`external type has no shape definition or owner items and cannot be
named as an opaque class` for the single-segment by-value parameter.
Ported `#[cfg(test)]` cases added to `tests/abi.rnx`: the
bare-borrower defining-path and same-leaf external collection tests
(1:1 with the Rust
`external_opaque_bare_borrower_name_keeps_defining_path` and
`opaque_external_same_leaf_as_public_external_is_still_collected`
false-push guards), plus reason-pinning tests for the deep,
no-shape, shallow-skip, and external-non-opaque pushes (no Rust test
asserts these reason strings; the Rust suite asserts
`unsupported.is_empty()` around the sites, so the reason pins are
port-side additions in the Rust test shape). Perf bytes are unchanged
at 1186513 and 220521.

The resolution slice extends the probe with `resambig`, `resalias`,
and `rescanon` (48 mirrored fixtures, all byte-identical), a copy of
the oracle probe crate in `target/abi14-out/oracle-probe/`, with dumps
in `target/abi14-out/evidence-oracle/` and
`target/abi14-out/evidence-rnx/`; the 45 prior fixture dumps regenerate
byte-identical on both sides against the untouched `target/abi13-out/`
baseline. The three cases pin the resolution end to end: `resambig`
registers two same-leaf non-public structs from different defining
modules under the qualified keys `probe::alpha::Widget` and
`probe::beta::Widget` with the module-qualified rnx names
(`WidgetProbeAlpha`, `WidgetProbeBeta`), their qualified destroy
aliases, and the by-id key values; `resalias` resolves a harvested
reference to the defining leaf of a renamed re-export through the
alias map to the defining item's id, registers the reference under
the bare leaf key with the defining item's path and rnx name while
the shaped entry keeps the defining-path naming; `rescanon` rewrites a
canonical local name to its def path through the canonical map, which
skips the no-shape gate the earlier slice approximated with a
name-keyed check and registers the reference under the module-rooted
canonical path. Ported `#[cfg(test)]` cases added to `tests/abi.rnx`:
the ambiguous same-leaf qualified-key registration, the alias reexport
reference resolution, the local-canonical no-shape gate skip, and the
owner-only module-rooted registration. The Rust suite has no direct
test for the ambiguous or alias registration arms, so these four are
port-side additions in the Rust test shape (the gate-slice precedent).
Perf bytes are unchanged at 1186513 and 220521.

The external-key slice extends the probe with `extkeyowner`,
`extkeysets`, and `harvestowner` (51 mirrored fixtures, all
byte-identical), a copy of the oracle probe crate in
`target/abi15-out/oracle-probe/`, with dumps in
`target/abi15-out/evidence-oracle/` and
`target/abi15-out/evidence-rnx/`; the 48 prior fixture dumps
regenerate byte-identical on both sides against the untouched
`target/abi14-out/` baseline. The three cases pin the owner-side
registration end to end: `extkeyowner` registers an owner-only
generic opaque with no local shape item under the external
`{name}{arg_suffix}` key (`Box2String`, fed by the single `String`
monomorph) with the base class name, the defining rust path, and
the `(owner-id, suffix)` by-id key value; `extkeysets` pins the
external-args sets feeding the generics independently of the
monomorph pool (the `f32` monomorph collapses to the base suffix
while the key and generic text carry `String` from the qualified
`host::Box2<String>` reference); `harvestowner` registers a
non-method owner through the owner push (the owner pass covers
every reachable owned item, not just methods) under the bare
external key with an empty arg suffix, and its associated `new`
lowers as the owner-class static exactly as the oracle does. The
fn-loop owner gate now keys on owner presence instead of item
kind, matching the oracle for owned associated functions. Ported
`#[cfg(test)]` cases added to `tests/abi.rnx`: the external
arg-suffix owner key with its by-id value, and the non-method
owner push registration (the Rust suite has no direct test for
either arm, so these are port-side additions in the Rust test
shape, the gate-slice precedent). Perf bytes are unchanged at
1186513 and 220521.

The reader slice extends the probe with `hintenum` and
`hintenumnohint` (53 mirrored fixtures, all byte-identical), a
copy of the oracle probe crate in `target/abi16-out/oracle-probe/`,
with dumps in `target/abi16-out/evidence-oracle/` and
`target/abi16-out/evidence-rnx/`; the 51 prior fixture dumps
regenerate byte-identical on both sides against the untouched
`target/abi15-out/` baseline. The two cases pin the hint readers
end to end: `hintenum` registers two same-leaf enums whose rust
leaves differ from their rnx names, so the leaf map lookups miss
and the per-instance owner-module hint selects the defining enum
through the rust-leaf branch (the ambiguous-leaf identity chain
agrees on the same pick); `hintenumnohint` moves the caller to a
non-matching module, so the hint branch finds nothing and the
identity chain rejects the ambiguous leaf, dropping the method
with the marshalling reason exactly as the oracle does. Ported
`#[cfg(test)]` cases added to `tests/abi.rnx`: the enum hint
branch beyond the map keys, the identity-chain ambiguous-leaf
gating (empty state ignores the hint, set state applies it), the
struct-leaf hint ambiguity (the peniko-style twin scenario), the
opaque path find hint branch, and the tagged bearer gate in both
directions (bearer rejects without a hint preference, the hint
prefers the enum and keeps the tagged payload). The method
wrapper void branch now emits `return this` for owned methods as
the oracle does. Perf bytes are unchanged at 1186513 and 220521.

The ParamState opaque-arg slice extends the probe with `paramref`
(54 mirrored fixtures, all byte-identical), a copy of the oracle
probe crate in `target/abi17-out/oracle-probe/`, with dumps in
`target/abi17-out/evidence-oracle/` and
`target/abi17-out/evidence-rnx/`; the 53 prior fixture dumps
regenerate byte-identical on both sides against the untouched
`target/abi16-out/` baseline. The opaque param lifts now render
through the oracle's `opaque_rust_path_ix` transcription: the base
path is the registered rust path stripped at `<`, trimmed, and
public-normalized, then the param type args render through
`qualifiedRustTy` and join as `base<args>`, falling back to the
public registered path when args are empty or any arg fails to
render. The re-render fires at all four oracle lift sites: the
borrowed (`&T`) and pointer (`*T`) opaque params and both by-value
opaque arms. The `paramref` fixture pins the divergence the re-render
fixes: the bare owner registers rust path `probe::Box2` with no
generics, the borrowed param carries `Box2<String>`, and the oracle
lift reads `probe::Box2<String>` while the raw registered path used
to lift `probe::Box2`. The by-value arms cannot diverge on their own
(the lookup suffix-matches the param args against the registered
suffix, so the registered generics and the param args always agree);
they carry the transcription for oracle fidelity. The tag-dispatch
branch now skips the tagged encoding when an opaque class twin shares
the rust leaf, and the by-value opaque lookup falls back to the path
hit beyond the map-key chain, so
`namedParamWithOpaqueClassTwinEncodesAsHandleNotTagged` ports 1:1
(the test drives `lowerParam` directly through the exported
`ParamState`). Perf bytes are unchanged at 1186513 and 220521.

The routed and twin slice extends the probe with `routeshaped`,
`routeref`, `routedtwin`, `routedtwinext`, `routedtwinroute`, and
`routedtwinkeep` (66 mirrored fixtures, all byte-identical), a
copy of the oracle probe crate in `target/abi19-out/oracle-probe/`,
with dumps in `target/abi19-out/evidence-oracle/` and
`target/abi19-out/evidence-rnx/`; the 60 prior fixture dumps
regenerate byte-identical on both sides against the untouched
`target/abi18-out/` baseline. The slice lands the routed rust_path
arm and the routed-twin machinery from the oracle's collect loop.
`routedPathFor` finds the routed path by item name, and
`abiRoutedRustPath` renders the oracle's three forms: the
generated-root `crate::` join, the module-prefixed
`crate::<module>::` join for deeper routes, and the bare join. The
arm takes precedence over the borrower arm at every landed site:
the shaped alias and normal branches, the owner and ref clean-parts
and rust_path arms, and the specialization rust_path arm. The twin
machinery ports `applied_static_owners` (owners whose items are
`new` or carry a first non-self parameter stay exempt from the
twin skip), the twin candidate set (`abiTwinCandidatesOf`: the
identity path, the joined path with two or more normalized
segments, the `crate::`-prefixed routed and defining paths, and
the alias join, sorted and deduplicated), the bucket-ordered first
match (`firstTwinRustPathOf` over the additive
`structNormLastOrd`, `structModuleLastOrd`, and `enumModuleLastOrd`
buckets on `TypeIndexes`, mirroring the oracle's
`first_normalized_path_match`), the lenient
`sameRustTypePathOf` comparison (which strips the `_types`
first-segment suffix, so `crate::wgpu_types::geometry::Origin3d`
matches `crate::wgpu::Origin3d`), and `retainTwinExternals`, which
drops from-config entries whose rust path matches the twin. The
from-config externals pre-insert moves from `lowerAbiCore` into
`collectOpaques` before the registration loop, matching the
oracle's ordering that the retain and contains-key checks depend
on; `rustdoc.rnx` calls `collectOpaques` with null externals and
is unaffected. The twin gate lands in the owner pass (before the
known-struct/known-enum skip) and the ref pass (after the
struct-or-enum match, before the skip), and the
`externals_match_is_twin` exemption lands at the ref-pass gate.
The fixtures pin the behavior end to end: `routeshaped` registers
the shaped non-public external under the generated-root form
(`crate::wgpu::hal::FenceValue`); `routeref` registers the routed
reference under the module-prefixed form
(`crate::probe::wgpu::routemod::Handle`); `routedtwin` drops both
the routed and the owner registration when the routed struct twin
matches; `routedtwinext` shows the twin gate's retain dropping the
from-config entry whose rust path matches the twin modulo `_types`
normalization; `routedtwinroute` points the externals entry at the
twin path itself and the retain drops it; `routedtwinkeep` adds a
static `create`, so the owner joins `applied_static_owners`, the
twin gate stays inert, the externals exemption waives the
struct-or-enum skip, and both the from-config entry and the routed
registration (`wgpu::Origin3d`) survive. Ported `#[cfg(test)]`
cases added to `tests/abi.rnx`:
`routedStructDoesNotAlsoRegisterDefiningPathOpaqueTwin`,
`routedStructTwinSkippedWithDefiningExternalsEntry`,
`routedStructTwinSkippedWithRoutedExternalsEntry`, and
`routedStructTwinKeptWhenAppliedStaticsExist` (1:1 with the
oracle tests over the shared routed Origin3d fixture builders).
The file now carries 140 tests and the rustdep suite 423. Perf
bytes are unchanged at 1186513 and 220521.

The externals-lookup and external-multi slice extends the probe
with `exlookshaped`, `exlookref`, `errcore`, `borzipc`, `borrootd`,
and `borzipjoin` (72 mirrored fixtures, all byte-identical), a
copy of the oracle probe crate in `target/abi20-out/oracle-probe/`,
with dumps in `target/abi20-out/evidence-oracle/` (the 6 new
cases) and `target/abi20-out/evidence-rnx/` (all 72); the 66
prior fixture dumps regenerate byte-identical against the
untouched `target/abi19-out/` baseline. The slice lands the
externals-lookup rust_path arm at the shaped, owner, and ref
registration sites: an external entry whose name hits the
externals map (exact key, or the unique longer suffix key) takes
the externals value as its rust path, ahead of the local-canonical
and single-segment arms. The exact-key branch stays unreachable
through registration because the from-config pre-insert registers
the same key first and the contains-key check skips the entry; only
a seeded-bitflags key (which the pre-insert skips) can reach it, so
the fixtures pin the suffix form. The external-multi arm lands too:
a core-rooted `Error` takes the `std::io::Error` special, and the
two borrower forms follow: the zip-divergence form (the borrowed
path differs from the resolved clean parts element-wise, with the
borrower root a module-routed root outside the known roots) and the
synthetic-roots form (installed generated roots non-empty, empty
shape-def path, and no by-id entry). `exlookshaped` registers the
shaped external under the suffix-lookup path, `exlookref` the
harvested reference under the same lookup, `errcore` the
core-rooted Error as `std::io::Error`, `borzipc` the zip-divergent
borrower through `crate::probe::routemod::Widget`, `borrootd` the
synthetic-root borrower through the same shape, and `borzipjoin`
the negative control that keeps the plain joined path when neither
borrower form's conditions hold. Ported `#[cfg(test)]` cases added
to `tests/abi.rnx`: the three externals-lookup site tests, the
core-rooted Error special, the two borrower forms, and the joined
control. The Rust suite has no direct test for the externals
lookup or the borrower multi-arms (the `std_error_field` test pins
the std-rooted join, not the core special), so these seven are
port-side additions in the Rust test shape (the gate-slice
precedent). Perf bytes are unchanged at 1186513 and 220521.

The specialization rust_path arm slice extends the probe with
`specrouted`, `specexlook`, `specborzip`, `speclocal`, `specambig`,
and `specbitflags` (78 mirrored fixtures, all byte-identical), a
copy of the oracle probe crate in `target/abi21-out/oracle-probe/`,
with dumps in `target/abi21-out/evidence-oracle/` (the 6 new cases)
and `target/abi21-out/evidence-rnx/` (all 78); the 72 prior fixture
dumps regenerate byte-identical against the untouched
`target/abi20-out/` baseline. The slice lands the remaining
specialization rust_path arms in the oracle's order: the
defining-external arm with its two borrower forms (gated on empty
generic text, which generic entries almost never satisfy,
transcribed for fidelity), the externals-lookup arm (the inline
direct-or-unique-suffix read over the pre-built key list; the
generic text is real inside specialization and appends to the
looked-up path), the local-canonical re-export arm (module plus
canonical clean parts, `crate::` join, and the canonical rewrite now
runs inside the specialization body instead of only at the call
sites), and the external-multi arm with the core-rooted `Error`
special plus the borrower zip-divergence and synthetic-roots forms
(the synthetic form keeps its empty-generic-text gate; the zip form
appends the generic text). The specialization body also lands the
aliased-reexport and misattributed-shape clean-parts branches with
their skip gate, the shape-def-path root form, the ambiguous-name
qualified key with the module-qualified rnx name, facade, and
destroy alias, the bitflags `Iter`/`IterNames` class-suffix form
(the suffix over the generics list, the facade-suffix override, and
the generic-types carry; the form is path-based, so no
seeded-bitflags state is needed), and the `routed_arg_paths` first
lookup in the qualified-generics chain. `abiExternalMultiRustPath`
takes the generic text as a parameter; the three non-specialization
sites pass the empty string. Ported `#[cfg(test)]` cases added to
`tests/abi.rnx`: the six arm pins. The Rust suite has no direct test
for any of these specialization arms (the externals-lookup and
borrower arms never had one), so these are port-side additions in
the Rust test shape (the gate-slice precedent). The file now carries
153 tests and the rustdep suite 436. Perf bytes are unchanged at
1186513 and 220521.

The shaped-skip and owner-gate slice extends the probe with
`genstandalone`, `ownunreach`, and `owndeep` (81 mirrored fixtures,
all byte-identical), a copy of the oracle probe crate in
`target/abi22-out/oracle-probe/`, with dumps in
`target/abi22-out/evidence-oracle/` (the 3 new cases) and
`target/abi22-out/evidence-rnx/` (all 81); the 78 prior fixture dumps
regenerate byte-identical against the untouched `target/abi21-out/`
baseline. The slice lands the oracle names-harvest generic skip on the
shaped pass: a generic shaped item (impl trait, type parameters, or
lifetimes) enters registration only through the ext-lifetime opaque
exception (external crate, empty item type parameters, empty
non-public struct shape), exactly as the harvest filters, so a
standalone generic shaped item stays unregistered while owner- or
reference-driven generics enter through their own passes unchanged
(`genericowner` and `genericsuffix` stay byte-identical). The owner
pass gains the harvest reachable filter and the external deep-path
loud-drop gate: an unreachable owned item registers nothing, and a
reachable external owner whose definition path has more than two
segments, with no merged, routed, or externals lookup hit and no
bitflags-iter or std-root exemption, takes the `external type has a
deep definition path and cannot be named as an opaque class` push
before the generic-parameter skip and the twin gate, matching the
oracle registration-loop order. Ported `#[cfg(test)]` cases added to
`tests/abi.rnx`: the standalone generic skip, the ext-lifetime
exception registration, the unreachable owner skip, and the owner
deep-path drop (the Rust suite has no direct test for any of these
arms, so these are port-side additions in the Rust test shape, the
gate-slice precedent). The file now carries 157 tests and the rustdep
suite 440. Perf bytes are unchanged at 1186513 and 220521.

The shaped-reachable and owner-gate slice extends the probe with
`shapenreach`, `ownnonopaque`, `ownplatlocal`, `ownplatext`,
`ownstdwrap`, `owntwinexempt`, and `extlife` (88 mirrored fixtures,
all byte-identical), a copy of the oracle probe crate in
`target/abi23-out/oracle-probe/`, with dumps in
`target/abi23-out/evidence-oracle/` (the 7 new cases) and
`target/abi23-out/evidence-rnx/` (all 88); the 81 prior fixture
dumps regenerate byte-identical against the untouched
`target/abi22-out/` baseline. The slice lands the harvest reachable
filter at the shaped pass: the oracle's outer `filter(reachable)`
precedes the generic skip in the names-harvest loop, so an
unreachable shaped item now registers nothing (`shapenreach` pins
the pre-fix divergence, where the port registered the unreachable
item and the oracle dropped it). The owner pass gains the external
non-opaque reject (the `external type is not an opaque candidate and
has no generated class` loud push, keyed through the owner-id
external-type tables exactly as the oracle's `external_non_opaque`
arm does), the local and external `platform_impl` skips, the
std-wrapper skip, and the `externals_match_is_twin` exemption at the
known-struct/known-enum skip (`owntwinexempt` pins the exemption
through the unique-suffix externals key form, the only shape where
the exemption is observable, since a direct-key hit is already
registered by the from-config pre-insert). The generic-defs entry
path unifies for external items: owner-less external entries take
the public path parts and owned external entries keep the
crate-prefixed path form, as the oracle's `entry_path` harvest does
(`extlife` pins the ext-lifetime registration the earlier slice made
reachable). The no-shape gate stays deferred named: it is dead for
owner entries because the owner names pushed into `names` come from
the same reachable filter that builds `reachable_owner_names`, so
the gate's `!reachable_owner_names.contains(name)` arm can never
fire there. Ported `#[cfg(test)]` cases added to `tests/abi.rnx`:
the unreachable shaped skip, the owner non-opaque reject, the two
platform_impl skips, the std-wrapper skip, the twin exemption (which
fails pre-fix on the suffix-key form), and the ext-lifetime
public-path def entry; the Rust suite has no direct test for any of
these arms, so these are port-side additions in the Rust test shape,
the gate-slice precedent. Pre-fix evidence lives in
`target/abi23-out/scratch/prefix-evidence/` (HEAD `abi.rnx` under the
new harness): each landed gate shows its pre-fix registration or
silent divergence there. The file now carries 164 tests and the
rustdep suite 447. Perf bytes are unchanged at 1186513 and 220521.

The loop-1 completeness slice extends the probe with `ctorreg`,
`ctorunreach`, `extcandreg`, `extcandctor`, `extstdwrap`,
`extplatshaped`, `shapplatlocal`, `shapetwin`, `shapecrate`,
`extstdpre`, `shapeskipname`, `ownrefdrop`, and `extlocalcanon`
(101 mirrored fixtures, all byte-identical), with dumps in
`target/abi24-out/evidence-oracle/` (the 13 new cases) and
`target/abi24-out/evidence-rnx/` (all 101); the 88 prior fixture
dumps regenerate byte-identical against the untouched
`target/abi23-out/` baseline. The slice lands the oracle loop-1
collection at the shaped site: the ext-opaque-candidate all-public
entries and the `has_local_constructor` entries (local, handle-only
fields, owner ctor, not signature-value-used) join the
`Struct{all_public:false}` collection, with the ctor arm reading an
unfiltered signature-used set like the oracle's
`sig_value_used_names` while the reachable-filtered set keeps
feeding the by-value intersection. The shaped registration site
carries the gate chain the oracle's registration loop applies to
loop-1 entries: the local `platform_impl` skip over the shape-def
path, the std-wrapper skip, the external `platform_impl` skip, the
generic-parameter skip, the unbound-generic report, the routed twin
skip with the externals pre-insert retain, the name and primitive
skip, the struct/enum match skip with the `externals_match_is_twin`
exemption, the crate-root skip, and the std-predefined skip. The
external non-opaque reject, the deep-path, shallow-path, and
no-shape gates stay deferred named as dead at the shaped site
(every external loop-1 entry is a merged ext-opaque candidate, so
their `!merged_ext_opaques` arms cannot fire). The shaped site also
lands the local-canonical clean-parts rebuild and its `crate::`
rust-path arm, and the ownerNames/entryNames harvests become
unfiltered like the oracle so unreachable owners feed the loud-drop
owner gate. Ported `#[cfg(test)]` cases added to `tests/abi.rnx`:
the ctor-arm registration, the unreachable-signature ctor drop, the
two ext-candidate registrations, the two `platform_impl` skips, the
std-wrapper and std-predefined skips, the twin skip, the crate-root
skip, the String-name skip, the unreachable-owner loud drop, and
the local-canonical rebuild (the Rust suite has no direct test for
any of these arms, so these are port-side additions in the Rust test
shape, the gate-slice precedent). Pre-fix evidence lives in
`target/abi24-out/scratch/prefix-evidence/` (HEAD `abi.rnx` under
the new harness): each landed arm shows its pre-fix registration or
silent divergence there, except `ctorunreach`, where the pre-fix
drop coincides with the oracle and the fixture pins the unfiltered
set semantics instead. The file now carries 177 tests and the
rustdep suite 460. Perf bytes are unchanged at 1186513 and 220521.

The shaped alias-branch slice extends the probe with
`extaliasreexport`, `aliasendskip`, `aliasendsuse`, `segextname`,
`valshapeu`, `seedskipshaped`, and `mediaskipowner` (108 mirrored
fixtures, all byte-identical), with dumps in
`target/abi25-out/evidence-oracle/` (the 7 new cases) and
`target/abi25-out/evidence-rnx/` (all 108); the 101 prior fixture
dumps regenerate byte-identical against the untouched
`target/abi24-out/` baseline. The slice lands the full oracle alias
chain at the shaped registration site: the `defined_by_id` by-id
check and the uppercase path-alias chain (the def-last-mismatch
skip, the misattributed-shape registration) replace the narrowed
def-last-only condition, so an external re-export shaped item no
longer misroutes through the alias arm and lands on the
defining-external path instead. The single-segment external arm
lands at the shaped site between the local-reexport and
external-multi arms, in the oracle's order; at the shaped site it
is observable only for the synthetic crate-name-equals-item-name
construction (the shaped entry path is always crate-prefixed, so
`rust_parts.len() == 1` needs the empty clean rest and the crate
segment to be the name), which `segextname` pins. The
`value_shape_names` harvest becomes unfiltered like the oracle, so
an unreachable value-shape item still suppresses the
no-monomorph-binding report for a same-named generic entry
(`valshapeu` pins the pre-fix divergence, where the port pushed the
report and the oracle stayed silent). The seeded-bitflags and
media-state skips land at the shaped and owner registration sites
(the ref site already carried them): `seedskipshaped` pins the
seeded skip, `mediaskipowner` the media `QueueState` drop with the
deduped stateful reason. Ported `#[cfg(test)]` cases added to
`tests/abi.rnx`: the by-id alias-arm condition, the path-alias
skip, the misattributed-shape registration, the single-segment
defining-crate arm, the unfiltered value-shape harvest, the seeded
shaped skip, and the media owner skip (the Rust suite has no direct
test for any of these arms, so these are port-side additions in the
Rust test shape, the gate-slice precedent). Pre-fix evidence lives
in `target/abi25-out/scratch/prefix-evidence/` (HEAD `abi.rnx`
under the new harness): each landed arm shows its pre-fix
registration or silent divergence there; the media-state fixture
runs de-stated there because the HEAD ref-site media check crashes
the JIT worker (see Deviations). The file now carries 184 tests and
the rustdep suite 467. Perf bytes are unchanged at 1186513 and
220521.

The call-path and fallthrough slice extends the probe with
`callrouted`, `callexternal`, `callcanon`, `shapejoinext`, and
`ownemptydef` (113 mirrored fixtures, all byte-identical), with
dumps in `target/abi26-out/evidence-oracle/` (the 5 new cases) and
`target/abi26-out/evidence-rnx/` (all 113); the 108 prior fixture
dumps regenerate byte-identical against the untouched
`target/abi25-out/` baseline. The slice lands the oracle
`call_path` builder at the fn-emission site, replacing the
narrowed `crate::<module>[::<owner>]` construction: the routed
branch (the `crate::` join of the routed path minus the trailing
name), the external-crate branch (the crate name plus the
definition path outside `$external`, popping the owner-method
name and pushing the free-function name), and the local branches
(the module plus the clean definition path with the module-equal
first segment skipped, for both free functions and methods that
carry an item id). The oracle `call_path` test assertions port
one-to-one, emission included. The shaped site gains the oracle's
plain-join fallthrough for external entries: an external shaped
entry that hits none of the lookup, single-segment, and
external-multi arms registers the joined clean parts instead of
the `itemPubPaths` form, which carried the def-last uppercase
rewrite (`shapejoinext` pins the divergence). The owner-site
alias arm gains the non-empty shape-definition guard the
oracle's `last().is_some_and()` condition implies, so an owner
entry whose defined record carries an empty definition path stays
on the plain path arm instead of routing through the aliased arm
(`ownemptydef` pins the divergence; the ref-site alias arm needs
no guard because its by-id lookup requires an alias re-export
entry, which only non-empty definition paths produce). Ported
`#[cfg(test)]` cases added to `tests/abi.rnx`: the canonical
re-export call path with its emission assertion, the routed
owner-method call path, the shaped plain-join registration, and
the owner alias-arm guard (the Rust suite has no direct test for
the fallthrough or the guard, so these are port-side additions in
the Rust test shape, the gate-slice precedent). Pre-fix evidence
lives in `target/abi26-out/scratch/prefix-evidence/` (HEAD
`abi.rnx` under the new harness): each landed item shows its
pre-fix divergence there. The file now carries 188 tests and the
rustdep suite 471. Perf bytes are unchanged at 1186513 and
220521.

The RowsResult and facade-validation slice extends the probe with
`rowsvec`, `buildtuple`, `asyncbuild`, `pairplain`, `rowsnontuple`,
`nestedtuple`, and `taggedtuple` (120 mirrored fixtures, all
byte-identical), a copy of the oracle probe crate in
`target/abi27-out/oracle-probe/`, with dumps in
`target/abi27-out/evidence-oracle/` (the 7 new cases) and
`target/abi27-out/evidence-rnx/` (all 120); the 113 prior fixture
dumps regenerate byte-identical against the untouched
`target/abi26-out/` baseline. The slice lands the named tuple-result
synthesis: `namedTupleResultOf` reads the tuple fields from the
`PTuple`, tuple-element `PPayloadSlice`, and single-tuple-field
`PTagged` layouts, `tupleResultNameOf` derives the struct name
(underscore-normalized words capitalized and joined plus `Result`,
deduplicated against the collected rnx names and the builtin names
with an index suffix), and the fn-loop trigger `(isMethod ||
payloadVec)` rewrites the layout rnx type (`Name` for tuples,
`Array<Name>` for payload vectors) and records the `TupleResultInfo`
on the BridgeFn. The consumers land at every oracle site: the
wrapper tuple return constructs the named struct, the payload-slice
decode uses the name as the element type, the wrapper Tagged arm
moves onto the faithful `taggedWrapperResultInto` emission with the
name rewrite (replacing the approximate `taggedReturnWrapper` that
no fixture exercised), the promise plan carries the name through
the fulfill expression, and the dump harness renders the
`tuple_result` Debug field. The slice also ports
`facadeSpecializationUnsupported` (the specialized facade
validation: the no-rnx-suffix reason and the one-monomorph-per-rnx
type collision reason, sorted by module path and name) with two
tests mirroring the Rust `integer_monomorphs_*` tests; its rustdoc
pipeline call site stays deferred with the workspace slice. A
latent divergence the async fixture exposed: the qualified rust
type text rendered a bare `str` as `&str`, where the oracle's
`rust_ty_text` renders `str`; the port now matches. Ported
`#[cfg(test)]` cases added to `tests/abi.rnx`: the payload vector
rows result, the tuple method result, the promise tuple wrapper,
the free-function pair negative, the non-tuple vector negative, the
nested tuple field type, the tagged tuple variant, and the two
facade monomorph tests (the Rust suite has no dump fixture for the
named tuple synthesis, so the seven dump cases are port-side pins
in the Rust test shape, the gate-slice precedent). Pre-fix evidence
lives in `target/abi27-out/scratch/prefix-evidence/` (HEAD
`abi.rnx` under the new harness): the tuple and vector cases show
their pre-fix plain tuple and `Tuple_` element shapes there. The
file now carries 197 tests and the rustdep suite 480. Perf bytes
are unchanged at 1186513 and 220521.

The tail normalization slice extends the probe with `sweepconfig`,
`reprefixconfig`, and `reprefixorder` (123 mirrored fixtures, all
byte-identical), a copy of the oracle probe crate in
`target/abi28-out/oracle-probe/`, with dumps in
`target/abi28-out/evidence-oracle/` (the 3 new cases) and
`target/abi28-out/evidence-rnx/` (all 123); the 120 prior fixture
dumps regenerate byte-identical against the untouched
`target/abi27-out/` baseline. The slice lands the oracle
`collect_opaques` tail pair: the whole-map `public_rust_path` sweep
runs over every collected entry after the ref pass, so a
config-externals value carrying the `$external::` prefix, a
`wgpu_types` private module, or the `core::num::error` module is
rewritten like every other class (the per-entry applications at the
owner and ref sites stay as idempotent redundancy, and the shaped
site already registers the public form); then the generated-roots
re-prefix loop re-roots a `crate::` path whose first segment is
outside the installed roots and the module and is not `std`, `core`,
or `alloc`, with more than two segments, gated on installed roots
being non-empty. `reprefixorder` pins the pair order: the sweep
produces the `crate::`-rooted form that the re-prefix loop then
rewrites, so reversing the order would keep the marker in the path.
Ported test-shape cases added to `tests/abi.rnx`: the
config-externals sweep across the three rewrite kinds, the
re-prefix unknown-root reroute with its installed-root, std-root,
and two-segment controls, and the sweep-before-re-prefix order (the
Rust suite has no direct test for the tail pair, so these are
port-side additions in the Rust test shape, the gate-slice
precedent). Pre-fix evidence lives in
`target/abi28-out/scratch/prefix-evidence/` (HEAD `abi.rnx` under
the new harness): all three cases show their pre-fix unwrapped or
un-re-prefixed paths there. The dead `qualifiedRustPath` helper is
removed with the slice (grep-verified zero callers at edit time).
The file now carries 200 tests and the rustdep suite 483. Perf
bytes are unchanged at 11076, 519560, 1186513, 220521, and
1484010.

The declaration slice extends the probe with `declstruct`, `declenum`,
`decldefault`, `decltuple`, `declgeneric`, `declshape`, `declharvest`, and
`declcat2mixed` (131 mirrored fixtures, all byte-identical), a copy of the
oracle probe crate in `target/abi29-out/oracle-probe/`, with dumps in
`target/abi29-out/evidence-oracle/` (the 8 new cases) and
`target/abi29-out/evidence-rnx/` (all 131); the 123 prior fixture dumps
regenerate byte-identical against the untouched `target/abi28-out/`
baseline. The slice lands the `type_declarations` emission body as
`typeDeclarations`: the Option enum header, the struct loop (rnx-name
dedup, doc comments, field lines, and the default-ctor decode branch with
the opaque-twin merge check), the Tuple_ struct harvest from struct
fields, enum variant payloads, and harvested tagged fields, the declared
enum group emission with the seen-arity merge, payload layouts, and the
generic-variant field-type and known-name gates, and the harvested enum
emission behind the undeclared-name gate. The oracle probe drives the same
synthetic items through `lower_module` and `type_declarations`; the
pre-fix state is the function's absence, since the harness could not build
at HEAD. The collision-disambiguation and opaque-field-upgrade pre-passes
stay deferred with the fixtures collision-free, and the bitflags struct
branch stays deferred with the collect side never populating it. The file
now carries 200 tests and the rustdep suite 484. Perf bytes are unchanged
at 11076, 519560, 1186513, 220521, and 1484010.

The bitflags declaration slice lands the collect-side population and
the struct decl branch. `BitFlagsInfo.accessors` become four-field
records (name, rust name, symbol, alias) mirroring the oracle
`BitFlagsAccessor`; `collectBitflagsEntries` mirrors the oracle
`collect_bitflags_entries` (path dedup, name-collision counts, the
two-segment qualifier, and the `rnx_` symbol and `rust` alias
forms); `collectStructs` installs the empty-field bitflags
`StructInfo` entries under the oracle key set; and
`typeDeclarations` emits the accessor `static fn` bodies and the
`default_` member behind the enum/opaque guard. The rustdoc
pruning site retains accessors by alias like the oracle
`prune_unkept_declarations`. The probe gains `declbitflags` (132
mirrored fixtures; the 123 prior cat3 and 8 decl dumps regenerate
byte-identical). The pre-fix state shows the bitflags item absent
from the struct map entirely. A port-side unit test pins the
collect population and the decl text. The file now carries 201
tests and the rustdep suite 485. Perf bytes are unchanged at
11076, 519560, 1186513, 220521, and 1484010.

Phase 7d equivalence uses a temporary Rust binary in
`/tmp/opencode/rustdep7d-oracle/` with a path dependency on
`compiler/frontend`, calling the `infer.rs` entry points directly
on the same synthetic items and fixture sources the rnx tool in
`tools/infer-dump.rnx` builds. Evidence lives in
`/tmp/opencode/rustdep7d-evidence/`. The dumps cover monomorph
inference (defaults, bound implementors, call-site type
arguments, suffixed names, opaque local bindings, specialized
constructors, generic impl owner+method combinations, trait-keyed
call sites, cross-owner and window-attribute non-bindings),
binding diagnostics (missing type arguments naming the parameter
and bound, method parameters, stdlib-name collisions, opaque
type arguments, commented-out arguments, symlink cycles), async
rejection (used, unused, and promise modes, module order), the
no-argument method call-site hint, and dependency-package source
scanning. All 25 small cases are byte-identical on both sides.
Two larger runs are also identical: a generated 240-file corpus
(about 960 KB of sources with varied instantiations) and a walk
over this `compiler/selfhost` tree (202 `.rnx` files, about
5.4 MB) with the same synthetic items, which infers no
monomorphs on either side.

The opaque-field-upgrade slice lands the `type_declarations`
pre-passes: `structForOpaqueFieldIx` (the twin gate over explicit
twin names, the normalized-last bucket loop, the exact rust-path
dedup pass, and the last-segment suffix rule), `upgradeOpaqueEnumFieldIx`
(the opaque-to-struct and enum-to-tagged upgrades, the optional and
borrowed-opaque arms, nested struct/tuple recursion, and the tagged
rebuild behind the candidate paths with the variant-list and
opaque-free checks), `refreshClassTwinNames` (referenced signature
leaves minus the owner-self name, module-path group prefixes, and the
group membership rule), and the `TypeIndexes` opaque normalized-last
bucket. `typeDeclarations` runs the upgrade pre-pass between the
collision-disambiguation pass and the main index build, over a
snapshot of the disambiguated maps with empty trait impls, carrying
the twin names as an explicit fifth parameter; production call sites
pass the empty set, mirroring the oracle, whose `CLASS_TWIN_NAMES` is
restored to empty by the time the rustdoc pipeline calls
`type_declarations`. The oracle probe is an in-crate `abi` descendant
module driving the private `CLASS_TWIN_NAMES`, `struct_for_opaque_field_ix`,
and `refresh_class_twin_names` over the same synthetic maps; the six
fixture dumps (`decluptag`, `declupstruct`, `decluptwingate`,
`declupoptional`, `decluptagbuild`, `decluptwinrefresh`) are
byte-identical on both sides (253, 265, 49, 268, 277, and 36 bytes).
The pre-port divergence shows in `decluptagbuild`: without the pre-pass
the tagged rebuild never runs and the `Off` variant drops because its
opaque payload names a type outside the known set; with the pre-pass
the rebuild from the declared enum restores it. The file now carries
14 tests and the rustdep suite 487. Perf bytes are unchanged at 11076,
519560, 1186513, 220521, and 1484010.

The bitflags fn-side slice lands field lowering and accessor bridge
emission. `StructFieldKind` gains `BitFlagsF(rust_path, bits_rust)`;
`bitflagsInfoForField` mirrors the oracle's four-step field resolution
(struct bitflags info on the joined path, joined and leaf hits in the
bitflags map, the unique-candidate scan through `suffix_prefix_is_known_tag`,
and the parent-root disambiguation), with the seeded fallback left to the
seeded-state slice. `lowerStructFields` resolves bitflags before named
resolution and lowers the field to `Int`, the optional-inner arm maps a
bitflags inner to `Int`, `structFieldPayload` builds the scalar `PConvert`
(`from_bits_truncate` in, `.bits()` out), `lowerStructLiteral` emits the
same conversion, and `bitflagsAccessorFns` mirrors `bitflags_accessor_fns`
(one static bridge per accessor calling `path::FLAG.bits() as i64`), wired
into `lowerAbiCore` ahead of the destroy and trait fns like the oracle's
`out.extend` site, so the rustdoc prune keeps the accessor aliases alive.
`payloadRnxType` checks the bitflags conversion first and maps bitflags
payloads to `Int`; the `struct_for_payload` fallback stays out. The
optional-inner branch gains the oracle kind list (Tuple and PayloadSlice
join Struct, BorrowedStruct, and Tagged on the inner-rnx-type path), so
an `Option<(Int, String)>` field takes `Tuple_Int_String` from the tuple
lowering instead of re-deriving `(Int, String)` through `payloadRnxType`.
The tuple-name fix swaps the `payloadRnxType` Option arm from the
character-stripping `tupleTypeName` (removed) to the oracle-faithful
`tupleTypeFromText`, so an `Option<(Int, String)>` payload renders
`Tuple_Int_String?` instead of `IntString?`; scalar and named-struct
Option payloads are unchanged. The dump harness gains `bitflagsfield`
and `opttuplefield`, and four unit tests pin the field kind, the payload
mapping, the tuple prefix, and the accessor bridge text.

The seeded-state slice lands the bitflags seeded fallbacks. The oracle's
`SEEDED_BITFLAGS` and `SEEDED_STRUCTS` are not constant tables: the
registry builds `SEEDED_BITFLAGS` from every module's bitflags items
before lowering, and `lower_module_with_shared_enums` injects the
caller's shared-struct map into `SEEDED_STRUCTS` and merges the shared
and owner struct bitflags at entry, restoring both after. There is
nothing to port as a table; the port carries the seeded bitflags map as
explicit state and the population sites stay with the workspace slice,
so the fallbacks are inert until the registry wiring lands. The
selfhost pipeline installs no seeded state today. `bitflagsInfoForField`
gains the oracle's fifth step: when the four local steps miss,
`seededBitflagsFor` resolves the field path against the seeded map
(joined, leaf, unique suffix, canonical). `hints` threads through
`collectStructs`, `lowerStructFields`, `lowerNamedStructField`,
`tryLowerPayloadSliceField`, and `bitflagsInfoForField`; `lowerAbiCore`
passes hints into collection and wires the seeded map onto `TypeIndexes`
beside the resolution hints. `payloadRnxType` consults the seeded map
for a named payload the struct lookup misses or that carries no
bitflags, mirroring the oracle's `bitflags_conversion_ix` fallback, and
`seededBitflagsFor` splits into a map core plus the state wrapper. The
`seeded_struct_for` field fallbacks (oracle `lower_named_struct_field`
and the opaque-branch qualified chain) stay narrowed with the simplified
lookup chains. The dump harness gains `abiSeededEvidence` (field via
seeded fallback, payload via seeded map) and two unit tests pin the
field kind and the payload mapping. The pre-port divergence shows the
struct absent (empty "window key:") where the oracle collects the `Int`
bitflags field; post-port dumps are byte-identical against the
transient oracle probe (abi.rs reverted to md5
0ef291a4c2c3c06a73602e688342ba0b). The rustdep suite passes 494. Perf
bytes are unchanged at 11076, 519560, 1186513, 220521, and 1484010 with
block 146560.

## Performance

Conversion wall time on spike_huge (7.9 MB, includes dump
formatting and file IO on both sides), median of three runs:

- Rust oracle (release build): 0.32 s wall, 0.30 s in `parse_rustdoc_json_with_dropped`, 188 MB RSS
- rnx compiled binary (`rnx build` on `tools/dump.rnx`): 1.88 s wall, 1.72 s in `parseRustdocJsonWithDropped`, 88 MB RSS

The port is roughly six times slower than the Rust oracle and uses
half the memory. The spike kill criterion (over 5 s compiled or
over 2 GB RSS on a 20 MB document) is not approached at 7.9 MB;
linear extrapolation puts a 20 MB document near 4.5 s, so the
margin is real but not wide.

Phase 7c lowering over 2000 synthetic scalar functions (in-process
time, both sides, generated bridge plus wrapper bytes identical
at 519560), medians of repeated runs:

- Rust oracle (`lower_items`, release build): ~75 ms (66-89)
- rnx JIT (`lowerItems` under `rnx test`): ~1593 ms (1372-1687)

That is roughly twenty times slower (21x at the medians), the same
ratio the 7c baseline recorded (oracle 24 ms, rnx 470 ms) though
the absolute times are higher in this session. It is past the spike
two-times criterion for JIT execution. A compiled-binary number is not
available yet: `rnx build` on the dump entry exhausts S501
capability fuel, and `rnx run` hits a parser-package compile
error when `RnxTy.Named` is constructed in the entry program.
Both are compiler-side limits outside this package; the gated
evidence test is the current harness until they lift.

The parameter-side slice repeats the 2000-function run with six
cycling shapes (scalar pair, `[f64; 4]`, `&[unit-enum]`,
`Vec<struct>` payload slice, `(f64, i32)` tuple, option scalar),
median of three in-process runs on both sides:

- Rust oracle (`lower_items`, release build): 33 ms
- rnx JIT (`lowerItems` under `rnx test`): 475 ms

Generated bridge plus wrapper bytes are identical at 1186513 on
both sides. That is roughly fourteen times slower at the medians,
the same JIT gap family as the scalar lowering run above (~21x)
and the workspace run (~19x).

Category 3 trait adapters over the 600-item fixture (200 adapter
cases, n=200 repetitions), median of in-process runs:

- Rust oracle (`lower_items`, release build): 17 ms
- rnx JIT (`lowerItemsWithTraits` under `rnx test`): 85 ms
  (84, 85, and 169 across three runs; the 169 is a cold-cache
  outlier)

Generated bytes are identical on both sides at 220521. The ratio
(about 5x at the medians) stays inside the same JIT gap family,
and is the narrowest of the lowering runs because the adapter
path does far less per-item emission work than the scalar path.

Category 4 async lowering over 500 async functions
(`(i32, f64) -> i32`), median of three in-process runs on both
sides:

- Rust oracle: block-on 3 ms, promise 6-8 ms
- rnx JIT: block-on 47-66 ms, promise 95-131 ms

The promise-mode generated bytes are identical on both sides at
1484010. The ratios (about 15x block-on, 16-20x promise) stay in
the same JIT gap family as the scalar and parameter-side runs.

Phase 7d inference over the generated 240-file corpus (in-process
time around the inference call, which includes parsing):

- Rust oracle (release build, rayon parse pool): 4-6 ms
- rnx (`inferFromRnxSourcesWithOpq` under `rnx run`): 176-184 ms

Over the `compiler/selfhost` tree walk (202 files):

- Rust oracle: 109-114 ms
- rnx: 5.25-5.36 s

The port is roughly forty-five times slower than the oracle.
File parsing is serial (see Deviations), and the selfhost parser
does the tokenizing and parsing work the Rust parser does, so
most of the gap is parse throughput rather than inference.

Phase 7e layout planning, in-process time around the planning
call, median of three runs on both sides:

- `generateBuildLayout` over the three-large-files fixture
  (900 declarations): Rust oracle (extracted serial code,
  release build) 65 ms; rnx JIT 9282 ms. Roughly 140 times
  slower. The oracle extraction stubs the rayon maps serial,
  so this is not a parallelism gap; the dedupe twin probes and
  rename passes over the combined body are quadratic in the
  port's string indexing.
- `dedupeNamedDeclarations` over the 4000-iteration large body
  (about 100k lines): Rust oracle 78 ms; rnx JIT 1917 ms.
  Roughly 25 times slower.

This slice is planning logic over generated wrapper text, not
string emission from items. The layout gap is larger than the
7d inference gap; the serial port re-scans the combined body in
several passes (chunk probes, ctor-call arity scans, renames)
where the Rust code leans on indexed tries and slice scans.

Phase 7f lowering over 2000 synthetic scalar functions
(in-process time, both sides; the Rust side times
`lower_bridge_workspace` alone, the rnx side the same call
under `rnx test`):

- Rust oracle (release build): 30-36 ms
- rnx JIT (`lowerBridgeWorkspace`): 596-615 ms

That is roughly nineteen times slower, consistent with the
7c lowering gap. Adding export collection over the same
functions: Rust (full-surface mode) 54-60 ms total; rnx
(used-symbols mode) 733-757 ms total, with identical symbol
lists (4000) on both sides.

## Deviations and deferred work

Deferred to later Phase 7 slices, with their tests:

- The rustdoc orchestration in `rustdoc.rs` beyond the
  Phase 7f narrowed core below (the cargo rustdoc pipeline,
  `rustdoc_request_result` merging, and `pub_use_routes`).
- `abi.rs` beyond the narrowed profile below. In profile:
  scalar, string, and numeric slice/vector parameters; structs
  with all-public fields of scalar, string, borrowed-string,
  view, and nested-struct kinds (parameters flatten to slots,
  returns go through `out_slots`); enums whose variant fields
  are scalars (tag-plus-payload slots both ways); `Result` and
  tuple returns; tagged and `Result` parameters whose variants
  carry strings or aggregates (the buffer-slot path: the tag and
  payload travel as `out_slots`, string payloads through a
  `ByteBuffer`); option-scalar and option-borrowed-string
  parameters; opaque handles (non-public structs, method
  owners with no shape item, by-value and borrowed forms, with
  destroy functions); simple callbacks (scalar and
  borrowed-string inputs, scalar/string/unit outputs, `Fn` and
  `FnMut`); generic free functions over monomorph
  substitutions; and the Category 2 slice: option returns (tag
  plus payload slots, the encoding the oracle uses for tagged
  parameters), fixed arrays as results and struct fields,
  enum-slice and payload-slice struct fields and results, and
  tuple-view strides. The Category 4 slice adds: call-site hint
  selection for generic monomorphs (a unique same-arity tuple
  picks the single monomorph with no suffix; ambiguous hints
  keep every suffixed monomorph), seeded bitflags and type
  identities as lowering state, and async lowering in block-on
  mode (one `rnx_block_on` wrap around the call) and promise
  mode (`lowerItemsWithPromise` emits the future bridge, poll,
  and drop functions plus the promise wrapper, and adds the
  trailing unsupported entry per item whose generated symbol is
  the future name). The Category 3 slice adds: trait adapters
  (single-trait and set generation with per-signature trampoline
  caching, repr(C) vtable statics, tagged callback handles,
  foreign named-type opaque handles, borrowed/by-value/unit
  payload wrapping with post-callback invalidation, and the
  incomplete-impl, missing-binding, and E0225 diagnostics),
  binding through `traitBounds` / `traitBoundArgs` with
  callback-parameter injection so an unrelated monomorph cannot
  hide an adapter, methods on value-struct and enum owners
  (Self substitution with field flattening into `this_` facade
  parameters), constructor synthesis (opaque `Default`
  constructors, value-struct constructors from `hasDefaultCtor`,
  deref view accessors with eager close), the constructor
  side of the opaque config tables (`parseConstructorSignature`
  over scalars, strings, byte slices, opaques, boxed trait
  objects, array parameters, and const-expression templates,
  with type-identity-aware boxed naming), and the method side of
  the opaque config tables (`parseMethodSignature` over
  receivers, scalars, `str`, byte slices, opaques in all four
  reference forms, array and slice elements, template calls, and
  method results covering void, status, scalar, opaque, tagged
  enum, text, and optional shapes, with the enum-bucket result
  resolution and the tagged rebuild). The facade slice adds the
  class-declaration emission (`classDeclarations` with the
  concrete and generic class emitters, the facade default-value
  chain, the noop-callback wrapper, the retained buffer views,
  and the destroy-alias index resolution). Out of profile, each
  reported unsupported with a reason rather than emitted
  differently: bitflags and std scalar conversions, Cow slices,
  and string-pair slices.
  The parameter side of the
  Category 2 field kinds stays in: a struct parameter carrying
  an array, enum-slice, tuple-view, or payload-slice field lowers
  through the same buffer-slot paths as the result side, and box,
  fixed-array, pointer, tuple, and slice-shaped parameters match
  the oracle byte for byte. The named tuple-result synthesis for
  payload-vector results (the `RowsResult`-style declaration
  rewrite) is ported. The rest of the Category 3 surface stays
  deferred: the workspace emission wiring (the `emit_one_module`
  assembly around the ported `typeDeclarations` and `classDeclarations`),
  the workspace-registry wiring into the collect path
  (`registry.rnx` lands the registry core and `prepareWorkspace`
  inert; the external-path family, shared-arg harvest, seeded
  bitflags, shared-struct collect, canonical struct aliases,
  and field-path registration stay out with it), the lower-module
  collect-path upgrade call site that runs the pre-passes over the
  collected maps (`type_declarations` runs both pre-passes inside
  `typeDeclarations` itself with explicit twin-name state), and the
  `facadeSpecializationUnsupported` rustdoc pipeline call site (the
  validation function is ported). One narrowing
  stays inside the landed adapter path: for a generic function
  whose parameters are also callback-bound, hint tuples align
  against the filtered parameter list instead of the oracle's
  positional filtering; no fixture exercises that combination.
  The unsupported reason
  for a deferred lowering matches the Rust oracle verbatim:
  `signature needs an explicit marshalling rule: <Debug-quoted
  signature>`. Two reason details stay deviations: an
  unsupported callback is rejected with that generic
  marshalling reason instead of the Rust `callback_reason`
  chain (payload does not lower, more than seven arguments,
  borrowed-reference return), and `payloadLayout` enforces the
  Rust inner-kind restriction on `Option` payloads, so
  `Result<i32, Option<String>>` is unsupported on both sides
  (the `resultopt` fixture confirms the byte-identical
  rejection).
- The `abi.rs` state globals have no thread-local equivalent in
  rnx, so call-site hints, seeded bitflags, type identities,
  media modules, and generated roots land as an explicit
  `AbiState` threaded through `lowerItemsWithHints`,
  `lowerItemsWithPromise`, and the snapshot helpers. The
  resolution slice lands `RESOLUTION_HINTS` as an explicit
  `resolutionHints` map on `TypeIndexes`: the per-item owner
  hints (from `rust_def_path`), the per-instance owner-module
  leaf hints, and the payload struct-versus-opaque rank reader
  are ported. The reader slice lands the remaining consumers:
  the `enumFor` rust-leaf hint branch (one transcription covers
  both oracle sites, the free `enum_for` and `EnumIndex::enum_for`,
  which select the same candidate set), the
  `OpaqueIndex::find_opaque_path` hint branch
  (`findOpaquePathHitHintOf`, with the `by_rust_base_last` bucket
  added to `TypeIndexes`), the `ambiguous_leaf` identity chain
  (`rustTypeIdentityMatchesOf`, `structIdentityMatchesOf`,
  `structLeafIsAmbiguousOf`) with the ambiguous-leaf set computed
  from the collected struct/enum/opaque maps at `TypeIndexes`
  init (mirroring the oracle's `leaf_paths` computation inside
  `lower_module`), and the `tagged_info` bearer gate with its
  enum-hint producer, variant defining retry, and variant
  conversions. Narrowing that stays: the ported `enumFor` and
  `structFor` keep their simplified lookup chains (the oracle's
  clean-joined bucket block, suffix/qualified/suffixed arms, and
  `struct_for_payload` bucket logic stay unported); the identity
  chain reads type identities only through an explicit `AbiState`
  where the caller carries one, and `enumFor`/`structFor` pass no
  state, so the oracle's global `TYPE_IDENTITIES` read stays
  workspace-bound; the wrapper void branch's `consume_self`
  handle clear stays narrowed (the owned-method `return this` is
  ported). The twin-name state is ported as explicit state:
  `typeDeclarations` takes a fifth `twinNames` parameter and
  `refreshClassTwinNames` mirrors `refresh_class_twin_names`; the
  oracle's production population (the `lower_module` refresh and
  restore) and the `SEEDED_STRUCTS` and media/generated-root
  consumers stay in the Category 3 workspace slice. The full `resolve_item_monomorph`
  bound-resolution chain (`bound_arg_implementor_ix`,
  `impl_bound_implementor`, owner defaults, opaque facade
  buckets) is ported by the resolution slice; callback items keep
  the narrowed hint alignment named above. The
  infer-to-abi hints bridge stays an out-parameter seam because
  the port's infer surface returns a flat name set.
- The fn-loop gate family and the generic opaque specialization
  are ported (see the equivalence evidence above): the
  `generic_defs`/`external_args` harvest with the substitution
  fixpoint, the monomorph variant table with suffix naming,
  dedup and single-variant collapse, suffixed registration with
  `(item_id, suffix)` by-id keys, the `generic opaque type has
  no monomorph binding` report, and the owner-class resolution
  through the landed gates. The ref-name harvest is ported too,
  with the external-type gate family: names referenced from struct
  fields, enum variant payloads, and signature parameters and
  results enter registration in the oracle's order after the shaped
  and owner passes, with the associated-type path filter, the
  generic-parameter skip, the single-uppercase report, the
  known-name skip chain (well-known names, trait bounds, primitive
  names, crate-root paths, std wrapper names, and collected struct
  and enum names), the full exempt union (well-known wrappers,
  externals keys, caller exempt names, impl-trait names, trait
  names, trait-bound names, seeded bitflags), the loud-drop pushes
  for the external non-opaque, deep-path, shallow-path, and
  no-shape-definition reasons, the `platform_impl` skips, and the
  media-state and seeded-bitflag rejects (state-driven through
  `AbiState`; the workspace wiring that populates them stays with
  the workspace slice), generic-def delegation to the
  specialization pass, and the plain registration branch. The owner
  pass covers every reachable owned item, so the harvest loop's owner
  push registers non-method owners too (associated functions and
  consts), deduped against the earlier registrations exactly as the
  oracle's `out.contains_key` does. The routed clean-parts and
  rust_path arms are ported at the shaped alias and normal
  branches, the owner and ref clean-parts and rust_path arms, and
  the specialization rust_path arm, taking precedence over the
  borrower arm at every site. The routed-twin machinery is ported
  too (see the equivalence evidence above), with the twin gate in
  the owner and ref passes and the `externals_match_is_twin`
  exemption at the ref-pass gate. The borrower-path and
  defining-external rust_path arms land at the shaped, owner, and
  ref sites, and the trait and type-alias reason gates land at the
  owner, ref, and specialization sites. The externals-lookup
  rust_path arm and the external-multi arm (the core-rooted
  `Error` special plus the borrower zip-divergence and
  synthetic-roots forms) land at the shaped, owner, and ref sites
  too, in the oracle's precedence order. The specialization body
  carries the same arm set now (see the specialization rust_path
  arm slice in the evidence section and the narrowing list at the
  end of this bullet). Narrowings around the landed arms: the
  shaped pass carries no twin gate (all-public
  ext-candidate items never reach the rnx shaped pass as harvest
  entries, so the twin is unobservable in fixtures there), the
  exact-key lookup branch is unreachable through registration
  (the from-config pre-insert registers the same key first), the
  owner-pass known-struct/known-enum skip keeps its name-keyed
  approximation without the twin exemption, ref-pass registrations
  do not record the oracle's `(item_id, suffix)` by-id value, and
  the bare-join routed form (routed root outside the generated
  roots with two or fewer segments) stays unexercised in fixtures.
  The canonical/ambiguous/alias resolution, the `defined_by_id`
  and `alias_reexports` plumbing, the `local_canonical`
  rewrite (replacing the no-shape gate's name-keyed approximation),
  the `std_predefined_name` skip, and the item-id-keyed
  `external_type_ids` arm are ported; for harvested references the
  resolved id always names a local defined item, so the external-id
  branch stays effectively unreachable there as in the oracle. The
  oracle's final `public_rust_path` sweep over the whole map is
  ported as a tail loop after the ref pass, followed by the
  generated-roots re-prefix loop gated on installed roots; the
  per-entry applications at the owner and ref sites stay as
  idempotent redundancy.
  The shallow-path loud-drop push is dead in the oracle: its
  `!entry_names` condition contradicts the loud_drop owner/by-value
  gate, because `owner_names` and `by_value_names` are subsets of
  `entry_names`; the port mirrors the site verbatim and
  `gateshallow` pins the skip-without-push behavior.
  The specialization carries the oracle's external key branch: an
  external entry registers under `{name}{arg_suffix}` (the suffix
  over the generics list, with the external-args sets feeding the
  generics when they exist, per the oracle's unfiltered sets loop)
  and the `(item_id, suffix)` by-id value follows the same key. The
  external clean-parts and rust_path arms mirror the owner pass
  (module-free clean path, defining-crate single-segment form, plain
  join). The specialization now carries the remaining rust_path
  arms in the oracle's order (the defining-external arm with its two
  borrower forms, the externals-lookup arm, the local-canonical
  re-export arm, and the external-multi arm with the core-rooted
  Error special and both borrower forms), the canonical rewrite
  inside the body, the ambiguous-name qualified key with the
  module-qualified rnx name, facade, and destroy alias, the bitflags
  `Iter`/`IterNames` class-suffix form (path-based, so no
  seeded-bitflags state is needed), and the `routed_arg_paths`
  first lookup in the qualified-generics chain. Narrowing that
  stays: the qualified-generics enum lookup reads the last segment
  only (the oracle passes the full path split, which matters only
  for multi-segment generic args that hit an enum by leaf). The
  generic def entry path now carries the oracle's external forms:
  owner-less external entries take the pub-path parts and owned
  external entries keep the crate-prefixed path.
  The shaped pass carries the names-harvest generic skip (a generic
  shaped item enters registration only through the ext-lifetime
  opaque exception) and the harvest reachable filter. The owner pass
  carries the harvest reachable filter, the deep-path loud-drop
  gate, the external non-opaque reject, the local and external
  `platform_impl` skips, the std-wrapper skip, and the
  `externals_match_is_twin` exemption at the known-struct/known-enum
  skip. The no-shape gate stays deferred named: it is dead for
  owner entries because the owner names pushed into `names` come
  from the same reachable filter that builds `reachable_owner_names`,
  so the gate's `!reachable_owner_names.contains(name)` arm can
  never fire there (the shallow gate is dead the same way). The
  seeded-bitflags and media-state skips now land at the shaped,
  owner, and ref registration sites; the media check reads a
  precomputed queue-state name set because the direct read crashes
  or miscompiles the JIT worker (see the deviation below). Loop-1
  completeness landed at the shaped site:
  the shaped pass collects the oracle's ext-opaque-candidate
  all-public entries and the `has_local_constructor` entries next
  to `Struct{all_public:false}`, with the unfiltered signature-used
  set the ctor arm reads (the reachable-filtered set stays for the
  by-value intersection, matching the oracle's two sets). The
  shaped registration site carries the oracle gate chain in order:
  the local `platform_impl` skip over the shape-def path, the
  std-wrapper skip, the external `platform_impl` skip, the
  generic-parameter skip, the unbound-generic report, the routed
  twin skip with the externals pre-insert retain, the name and
  primitive skip, the struct/enum match skip with the
  `externals_match_is_twin` exemption (identity-strict, name-keyed,
  and ambiguous path-match arms), the crate-root skip, and the
  std-predefined skip. The external non-opaque reject, the
  deep-path and shallow-path gates, and the no-shape gate stay
  deferred named as dead at the shaped site: every external loop-1
  entry is an ext-opaque candidate, so the `!merged_ext_opaques`
  arms of those gates can never fire for shaped entries. The
  shaped site now carries the local-canonical clean-parts rebuild
  (`module` + canonical path, with the `crate::` rust-path arm
  behind it), the single-segment external arm (between the
  local-reexport and external-multi arms, in the oracle's order;
  at the shaped site it is observable only for the synthetic
  crate-name-equals-item-name construction, because the shaped
  entry path is always crate-prefixed), and the full oracle alias
  chain: the `defined_by_id` by-id condition plus the uppercase
  path-alias chain (the def-last-mismatch skip and the
  misattributed-shape registration with the module-plus-clean-def
  clean parts). The narrowed def-last-only condition misrouted
  external re-export shaped items through the alias arm; they now
  land on the defining-external path instead. The `value_shape_names`
  harvest is unfiltered like the oracle, so an unreachable value-shape
  item still suppresses the no-monomorph report for a same-named
  generic entry.
  The ownerNames/entryNames harvests are unfiltered like the oracle
  (owner entries include unreachable owners), which feeds the
  loud-drop owner gate for ref-driven drops.
  The method alias uses the resolved opaque class name but falls
  back to the raw owner name for struct/enum owners whose rnx
  name differs from the owner segment.
- Borrowed struct results (`&Named` without a Copy/Clone trait
  record) are rejected with the generic marshalling reason,
  because the trait-impl registry behind the oracle's
  `BorrowedStruct` copy expressions is not ported. Option
  results keep the tag-plus-payload encoding on the plain path
  and take the oracle's dedicated `None`/`Some` encoding in
  promise mode.
- Nested `Result` parameters (`Result<Result<...>, ...>`) fall
  within the buffer-slot profile and lower to the shape the
  oracle emits, and the generated prelude matches the oracle's
  line for line. The rnx runtime aborts during the lowering
  call, though: a malformed ARC handle (a small integer read as
  a pointer) reaches `rnx_release`, tripping the runtime's
  alignment assertion in debug builds and segfaulting in
  optimized ones. It reproduces before and after the recent
  runtime-registry changes, `abi.rnx` carries no `unsafe` and
  is safe rnx throughout, and neither object churn nor large
  string traffic reproduces it on its own, so it is a latent
  runtime/JIT defect in the parallel agent's territory, not a
  port bug. It is outside this package's edit scope, so nested
  parameters ship without a dump fixture or unit test.
- `Option<enum>` parameters (an enum payload behind `Option`,
  the `PTagged` option path) hit the same defect family: the
  generated program dies with `rnx_release` on a zero count, and
  a control probe shows the untouched Category 1 path
  (`Result<i32, Mode>` as a plain parameter) crashing
  identically, which pins the defect as pre-existing rather than
  something this slice introduced. The `optenumparam` fixture
  lowers to the same prelude shape the oracle emits, so the
  oracle dump stays as structural evidence while the harness
  excludes the case; the unit test for the shape is skipped for
  the same reason.
- The ref-pass externals lookup ships as an inline read over a
  pre-built sorted key list instead of a helper function call:
  calling `externalsLookupPath(externals, name)` as a function at
  the deep harvest-loop site crashes the JIT with an
  `rnx_free` size mismatch or hangs, on both the abi18 stable
  binary and a fresh release build, while the interpreter passes
  the same code in about two seconds. The inline shape
  (`extKeyList` plus a direct `get` with a unique-suffix fallback)
  passes in sub-millisecond time and keeps the oracle's
  direct-or-unique-suffix lookup semantics, so the twin and gate
  logic is unaffected. Like the two defects above, this is a
  runtime/JIT issue in the parallel agent's territory, not a port
  bug, and it is outside this package's edit scope.
- The alias map stores manually built segments instead of a
  `String.split` result: storing the result of
  `(item.aliasTarget as String).split("::")` into the alias map
  crashes the JIT worker with `rnx_release on zero count` or an
  `rnx_retain` segfault (the same ARC defect family), and the
  interpreter is not involved in test runs. The `borzipc` fixture,
  the first to exercise an `alias_target` item, exposed it. The
  port builds the segments with the `splitDoubleColon` loop, which
  passes and matches Rust's `str::split` semantics. Root cause stays
  in the compiler/runtime territory; this is the port-side
  workaround.
- The media-state check at the registration sites cannot use the
  oracle's direct read under the JIT: calling `MediaStateModel.get`
  inside `collectOpaques` aborts the worker (exit code 1 before the
  test completes), and reading the bindings map field inline makes
  the `== MediaBinding.QueueState` comparison always evaluate false,
  so the skip silently fails to fire. The port precomputes the
  queue-state name set once before the registration loops (walking
  the model's sorted names at the shallow position) and the shaped,
  owner, and ref sites test set membership, which passes and matches
  the oracle byte for byte (`mediaskipowner`). The root cause stays
  in the compiler/runtime territory; this is the port-side
  workaround, same family as the two defects above.
- The shim-import merge inside `requests_from_config` (`shim.rs`
  is a separate module outside the three 7b files) and the three
  `graph.rs` shim signature tests. Measurable effect: descriptor
  output for `compiler/stdlib/src/app` differs only by the
  shim-added opaque paths, constructors, and methods. The
  remaining `resolve_rust_graph_with_requests` stages after the
  cargo-metadata probe (rustdoc generation and validation,
  monomorph inference, surfaces, and build layout) are likewise
  deferred; `probeCargoMetadata` in `bridge.rnx` covers the probe
  slice.
- `oci_bridge.rs` (stays Rust per the spike).
- The `rustdoc.rs` pipeline beyond the Phase 7f narrowed
  core. Ported: `lowerBridgeWorkspace` under an
  identity-prepare gate (single-owner types, no external
  items, no media modules, no main class, no native trace,
  no cross-module type references; each condition throws an
  unsupported error naming it, because the ported registry core
  and `prepareWorkspace` are not wired into the collect path;
  config opaque path, constructor, and method tables are one
  exception and flow per module into `collectOpaques` and
  `lowerItemsWithConfig` instead of throwing, and the
  synthetic style/grapheme/Range items are the other:
  `abiItemsForModule` (oracle `rustdoc.rs:2962`) injects
  them per module at the lowering call site, so `parley`
  modules lower, `Range` references resolve locally, and the
  gates read the raw user items only, with the synthetic
  names kept out of `definedIn`), `generateWrappers` only for modules
  whose lowered type maps are empty (non-empty maps throw; the workspace
  emission wiring that calls the ported `classDeclarations`
  per module is not ported, and the workspace call site of the
  ported `typeDeclarations` is not ported), `cExportsFromLowering` /
  `cExportSymbolsFromLowering` in both used-symbols mode and
  full-surface mode (full-surface mode runs the ported
  validator, see `validator.rnx`), `dedupeTopLevelDefs`, the wrapper blob
  store and digest, `stageGenerated`, the wrapper cache
  pruning family, `wrapperPath`, and the rustdoc planning
  helpers (`rustdocBatchPackages`,
  `rustdocFingerprintForPackage`, `canonicalLockPackageName`,
  and the path-manifest digest inside the fingerprint helper).
  Still deferred, each throwing an unsupported error:
  `generateRustdocJson` and `generateHiddenRustdoc` (the
  cargo rustdoc spawns stay host-side; only their planning
  helpers are ported), `rustdoc_request_result` and the
  external-document merge. HTML rendering does not exist in
  `rustdoc.rs`;
  nothing in this tree renders docs. Plain rustdoc JSON
  consumption stays with the 7a conversion (`docs.rnx`).
- `ensureLayout` and variants plus `wrapperFingerprint` from
  `build_layout.rs` are ported in `ensure_layout.rnx` and
  `fingerprint.rnx` over the narrowed lowering, so the cold
  path inherits the lowering and emission gates above. The
  fingerprint hints component is the empty map (the 7c abi
  port has no call-site-hint global), GC lease writes are
  skipped as in 7e, and `ensureLayoutWithLoweringFn` takes an
  eager lowering instead of the Rust closure, so a warm hit
  still pays for a lowering the Rust closure would skip.
- `pub_use_routes` and the resolved-routes family, and
  `referenced_external_values` (bridge inputs), including their
  tests.
- The synthetic style/range/grapheme value items are ported in
  `docs.rnx` as `styleValueItems`, `graphemeValueItems`,
  `rangeValueItem`, and `styleValueExclusions`, with the oracle
  tests plus a structural dump test. They are consumed by the
  narrowed `lowerBridgeWorkspace`: `abiItemsForModule`
  (oracle `rustdoc.rs:2962`) drops shaped `StyleProperty` and
  appends the style and grapheme items for `parley`, and
  `rangeValueItem` lands last in every module; the lowering
  loop feeds the injected items into the collect and lower
  calls, and `styleExclusionsForModule` (oracle
  `rustdoc.rs:3013`) appends the style exclusion entries after
  lowering (oracle `rustdoc.rs:4154`). The emit-side call site
  (oracle `rustdoc.rs:4224`) stays deferred with the emit
  assembly, since the selfhost emit has no `all_items` harvest
  yet.
- The rustdoc value cache and resolved-slot tests. Those cover
  Rust-side caching of a shared serde tree; the convert-once
  design has no cache to test.

Invalid-input error text also differs. The Rust oracle reports
`invalid rustdoc JSON: <serde error>` and this port reports
`invalid rustdoc JSON: <@std/json error>`; the messages name the
same failure at generally different offsets. The no-`index`
error (`rustdoc JSON has no \u0060index\u0060 object`) matches
byte for byte.

Phase 7b deviations, in addition to the deferred list above:

- The selfhost `modules` config model validates but drops
  config-declared `opaqueConstructors` and `opaqueMethods`, so
  those tables cannot reach requests from a config file on this
  side. Encoded tables already present in `opaquePaths` work,
  and now flow through the retired workspace table gates into
  `collectOpaques` and `lowerItemsWithConfig`. The harvest of
  the nested config tables into `DepSpec` parallel arrays is
  blocked by a JIT defect: retaining a text payload extracted
  from a config map nested two levels below a dependency bag
  corrupts the heap (`rnx_free size mismatch` or garbage
  reads), in every extraction and helper shape tried. Keys at
  any nesting level, constants, and single-level value
  payloads harvest cleanly; the profiles' own three-level
  extraction also reads back clean, so the defect is specific
  to the retained nested-table shape, not to nesting depth
  alone.
- `effectiveJobs` has no ambient resolved config to consult:
  explicit `jobs` wins, then `OS.cpuCount()`, then 4. The memory
  cap counts as unset, matching the Rust defaults. Callers with a
  resolved config pass its jobs through `BridgeInputs.jobs`.
- The cache-key `rnx:` line hardcodes the frontend package
  version `0.5.1` (the Rust `CARGO_PKG_VERSION`).
- The metadata probe skips the GC lease write.
- `graph.rnx` carries local copies of the semver satisfaction
  and artifact-digest predicates instead of importing `fetch`:
  importing `fetch` alongside `modules` config values breaks
  `CfgValue` enum identity in the stage-0 compiler (pattern
  matches silently fall through to the default case).
- `pruneCacheAt` delegates to the selfhost cache pruning, which
  reads the global activity index with a quadratic upsert. On a
  machine with a large index (64k rows here) a prune takes
  minutes. The prune tests point `RNX_CACHE_HOME` at a fresh
  scratch directory, as the cache package tests do with their
  scratch roots. Fixing the index scan belongs to the cache
  package.
- Backend evidence: the default cranelift backend passes every
  test in this package when run per test. Two graph tests fail
  under the interpreter inside `cfgeval` config parsing
  (`field of null`); the modules package's own config test fails
  the same way under the interpreter, so this is a pre-existing
  interpreter issue, not 7b code. Eight pre-existing docs tests
  also fail under the interpreter. `rnx build` on the dump tool
  stops at the S501 capability-fuel limit, so dump evidence uses
  `rnx run`.

Phase 7d deviations, in addition to the deferred list above:

- Call-site hints go through the `inferFromRnxSourcesWithHints`
  out-parameter. The Rust pass publishes them into an `abi.rs`
  global (`set_call_site_hints` / `call_site_hints_snapshot`),
  and the 7c abi port has no globals; `infer.rnx` exposes the
  same observed map through the out-parameter instead.
- File parsing is serial. The Rust rayon pools (`parse_rnx_files`
  workers, per-module compute) only change wall time; results
  merge in file order on both sides, so outputs match. The
  `RNX_TIMING` stderr lines are dropped.
- `localOverrideDir` covers the `RNX_VENDOR_DIR` and
  `anchor/.vendor` branches of the Rust `local_override_dir`.
  The patch vendor-root branch reads an in-memory registry the
  Rust compiler populates from project patch config; there is
  no registration to consult in this tree, so that branch is
  omitted.
- `rejectedAsyncFromLowering` takes the small
  `BridgeLoweringModel` stand-in defined in `infer.rnx` (per
  module, the lowered and legacy fn name/symbol pairs) instead
  of the `rustdoc.rs` `BridgeLowering`, which is a later slice.
- The used-name selection inside `rejectedRustItemsWithPromise`
  runs the narrowed 7c lowering, which reports every async item
  unsupported where the Rust abi lowering emits one. Async items
  with simple scalar or string signatures are therefore selected
  by a small fallback in `l1UsedNames` (symbol formed the same
  way, gated on the same simple types). This matches the Rust
  selection on the ported tests; generic async items are not
  covered by the fallback.
- The dependency-scan test writes its `Project.config` fixture
  through a shell heredoc, as the fetch package tests do,
  because the `@std/fs` runtime refuses direct writes to
  protected project configuration paths.

Phase 7e deviations, in addition to the deferred list above:

- Cache store falls back to plain files for large texts: the
  selfhost gzip codec writes stored DEFLATE blocks, which are
  never smaller than the input, where flate2 at level 6
  shrinks compressible JSON below the `gz.len() < text.len()`
  gate. Loads stay interoperable in both directions (the
  port inflates flate2 streams; flate2 reads stored blocks).
  A pre-existing Rust-written blob is still linked by symlink
  on store; there is no hardlink in `@std/fs`, so the
  hardlink fallback becomes a byte copy of the compressed
  payload.
- `copyAndHash` does not preserve file permissions (no chmod
  in `@std/fs`); the ported test drops the Rust permission
  assert. Prune timestamps use modified time (the stat
  surface exposes no access time), and hardlinked files count
  once per path instead of once per inode, as in the cache
  package note.
- `TargetLock` (flock) has no port. `planBridgeCargoGc` and
  `pruneBridgeCache` take the selfhost cache lock file
  instead; a held lock still yields no plan / zero freed.
- Fastpath store/restore and the prune walk skip GC lease
  writes, as the 7b metadata probe does.
- `buildBridge`, `internalizeRustSymbols`, and
  `windowsHostImport` throw unsupported errors: cargo build,
  `llvm-nm`/`objcopy`, and `dlltool` spawns stay in the Rust
  host. Their pure planning halves are ported
  (`bridgeCargoEnvs`, `bridgeCargoBuildArgs`,
  `bridgeRustflags`, `bridgeArtifactPaths`,
  `windowsHostImportDefText`,
  `parseCargoBuildScriptMessages`,
  `targetCrateVersionsFromJson`). The `cargo metadata` spawn
  inside `target_crate_versions` is likewise deferred; only
  its JSON parse half is ported. `rustdocExternalCrates`
  skips the blocking rustdoc lock file.
- `publishDir` error bodies name the rnx fs error where Rust
  names the io error; the not-a-directory case matches.
- The usage import scan (`importedWrapperPaths`) is a textual
  scanner over `.rnx` sources, not the Rust lexer token walk.
  It skips strings and comments and recognizes `from "..."`
  and side-effect `import "..."` specs; a string literal
  containing `from "..."` outside an import would need the
  preceding identifier to be exactly `from`, which the Rust
  token walk also requires in most shapes.
- `generateBuildLayout` is serial where Rust maps chunks in
  parallel; `dedupeNamedDeclarationsParallel` accepts the
  flag and ignores it. Outputs collect in input order either
  way. `stagingPath` uses an `AtomicInt` counter slot
  (726000001) for the Rust process atomic.

Phase 7f deviations, in addition to the deferred list above:

- `lowerBridgeWorkspace` runs an identity prepare: modules
  lower through the 7c `lowerItems` plus the legacy untyped
  exports and the reconcile pass, with no workspace registry
  substitutions. Modules with constructor or method tables
  lower through `lowerItemsWithConfig` and feed their
  per-module externals into `collectOpaques`. The gate that
  keeps this byte-identical throws an unsupported error for
  external items, duplicate or cross-module type names, media
  modules, a main class, native trace, and async-promise mode
  with async items. The gate reads the raw user items only:
  the synthetic `Range` and parley style/grapheme names are
  injected at the lowering call site and resolved through a
  separate synthetic-name set, so they never enter `definedIn`
  and cannot trip the duplicate or cross-module branches.
  Within the gate the module order is the sorted map order,
  which is what the Rust registry order reduces to when no
  cross-module edges exist.
- Async items still take the 7c unsupported path: the port
  reports them unsupported where the Rust abi lowering emits
  a block-on fn, and `cExportsFromLowering` text therefore
  lacks the emitted async fn (the `RnxWaker` shim header is
  still emitted when a module holds a simple-signature async
  item, matching the Rust filtered cases). Generic async
  items keep the 7d fallback behavior in `infer.rnx`.
- `bridgeLoweringRejectedAsync` in `rustdoc.rnx` now answers
  the async-rejection question from the real narrowed
  lowering; the `BridgeLoweringModel` stand-in in `infer.rnx`
  stays for its existing callers and tests.
- Wrapper generation is gated to modules with empty lowered
  type maps. `generateWrappersWithLowering` throws for any
  module with structs, enums, or opaques, and for routed
  items, instead of emitting an approximate declaration
  block; the empty-map emission (imports, Option enum,
  tuple-result and missing-handle declarations, wrapper
  bodies, manifest, unsupported report) is byte-identical.
- `cachedWrapperDigests` recomputes on every call instead of
  using the Rust process cache; outputs are the same, only
  the re-reads differ. `linkBlobOrWrite` links by symlink
  only (no hardlink in `@std/fs`) with a byte-copy fallback,
  as in 7e. `stageGenerated` and `ensureLayout` skip GC
  lease writes, as the 7e artifact port does.
- Prune timestamps use modified time (the stat surface
  exposes no access time), as in 7e. The test-global
  suppression checks the `NEXTEST` environment variable,
  which is the detectable half of the Rust `cfg!(test)`
  condition in this runner.
- `generateRustdocJson` and `generateHiddenRustdoc` keep
  their throwing stubs (the cargo spawns stay host-side);
  only their planning halves are ported, as named helpers.
  The `pathManifestDigest` helper is module-private in
  `rustdoc.rnx` and reaches the fingerprint helper; it has
  no direct test, matching its internal Rust role.
- The ensureLayout tests clear `RNX_VENDOR_DIR` while
  `layoutUsedPaths` runs, as the 7e layout test does: with
  the vendor tree set, the usage scan walks the whole
  stdlib tree and takes minutes under the JIT.

Test count: 497 listed across the eighteen test files, run with a
hard timeout on every invocation. The largest files are abi (207),
docs (59), build_layout (53), infer (30), bridge (29), and
lowering (26); the gated
harness tests live in `abi_dump_evidence`, `layout_dump_evidence`,
`lowering_dump_evidence`, and `validator_dump_evidence` and are
no-ops without their dump-dir variables. Ported
surface fraction: of the roughly 10,400 production lines in
`rustdoc.rs` before its test module, the 7e cache subset plus
this slice land the cache identity, pruning, blob store, path
resolution, dedupe, narrowed lowering/exports/emission, and
planning helpers (about 2,700 rnx lines in `rustdoc.rnx` and
`fingerprint.rnx` against about 3,900 Rust lines for those
entry points); the 7g slice adds the full-surface validator in
`validator.rnx` (about 6,400 rnx lines plus a 1,100-line test
suite) against the oracle `FullSurfaceRules` family and its
tests. The cargo spawns, the request-result merge, and
`pub_use_routes` remain host-side or deferred as listed above.

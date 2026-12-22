# lir (self-host port, phase 8a: IR foundation)

Port of the LIR intermediate representation core from
`compiler/lir/src/instr.rs` (1376 lines) and `compiler/lir/src/verify.rs`
(549 lines) to rnx. Rust sources in `compiler/lir` are the oracle and are
not modified by this port.

## Survey of the Rust crate (before writing code)

`compiler/lir/src/lib.rs` is a flat module list, no facade types:

- `instr.rs` - the IR data model plus type/module helpers. Depends only on
  `diagnostics::Span` and on `crate::perflint` for three container fields
  of `Module` (`transform_receipts`, `missed_reductions`, `perf_lints`).
  No `Display`, no `Debug`-based dump surface beyond derived `Debug` on
  the types, and no `#[cfg(test)]` suite in the file.
- `verify.rs` - the verifier (`verify`, per-function `verify_one` used by
  `verify_parallel`). Depends on `crate::opt::{instr_reads, term_reads}`
  pub(crate) helpers defined in `opt.rs` (lines 887-1077) for the
  tuple-escape check. No tests in the file. All diagnostics are
  `Code::E108` with messages built inline; spans are never attached
  (`Diagnostic::new` only, no `with_span`), so the rendered form is
  `error[E108]: <message>` with no span suffix.
- `lower/builder.rs` (533 lines) - surveyed, see below.
- `test_support.rs` - test-only lowering helper (macro expansion plus
  desugar of a source string). It belongs to the lowering slice, not the
  IR core. No snapshot/dump helpers exist in the crate.
- Everything else (`lower/` AST lowering about 16k lines, `opt.rs`,
  `arc_opt.rs`, `escape.rs`, `bce.rs`, `sroa.rs`, `licm.rs`, `tco.rs`,
  `accum.rs`, `temp_sweep.rs`, `loopdep.rs`, `parallel.rs`, `perflint.rs`,
  `reach.rs`, `codegen_hash.rs`, `asm_table.rs`) is optimization-pass or
  lowering code.

### builder.rs decision: deferred to 8b

`lower/builder.rs` is not independent IR-construction plumbing. Its
`Builder` struct lives in `lower/mod.rs` and carries lowering state typed
by the frontend AST (`defaults`, `param_info`, `param_tys`, `ret_tys`,
`generic_fns`, `extensions`, `mod_consts` and similar maps keyed from AST
types). Its emit helpers track lowering-only facts: `emit_copy` maintains
tuple/record/range shape maps, precise-type maps, payload chains and
any-array boxing decisions; `emit_cast` decides reference transfer
ownership; `finish` reports unterminated blocks through lowering
diagnostic helpers. Porting it without the AST lowering would mean
inventing a second, divergent builder API. It moves to 8b with the rest
of `lower/`. The one pure helper in the file, `term_targets`, is only used
by `Builder::finish`; it is deferred with the file.

## Slice boundary (8a)

In scope, ported faithfully:

- `instr.rs` in full: `LirType`, `Lit`, `FloatKind`, `ArithOp`, `CmpOp`,
  `NumKind`, `ConvertKind`, `VecKind`, `VecOp`, `VecUnaryOp`, `Instr`
  (all variants, field order preserved), `AsmRegKind`, `AsmOperand`,
  `InlineAsmData`, `CallData`, `CallTarget`, `SwitchPat`, `Terminator`,
  `Block`, `Function`, `FieldDesc`, `ClassDesc`, `IfaceMethod`,
  `InterfaceDesc`, `MethodRef`, `VariantDesc`, `EnumDesc`, `NsExport`,
  `NsKind`, `NamespaceDesc`, `ForeignFn`, `Module`, `IsDecision`.
- Module/type helpers from `instr.rs`: `field_offset`, `instance_size`,
  `enum_max_payloads`, `enum_instance_size`, `flat_sig`,
  `is_union_enum`, `lir_ty_matches`, `union_variant_for`,
  `class_idx_by_name`, `iface_idx_by_name`, `ancestors_of`,
  `is_subclass_of`, `subclasses_of`, `resolve_is`, size/tag helpers
  (`used_native_symbols_pairs`, `used_native_symbols`, `native_libs`,
  `clean_native_lib`, `is_c_abi`, `elem_size`, `pretty_kind`,
  `pretty_kind_code`, `pretty_field_desc`, `pretty_variant_desc`,
  `pretty_namespace_desc`, `parse_namespace_desc`, `type_key`),
  `Instr.span`.
- The `perflint.rs` descriptor types that `Module` stores
  (`TransformReceipt`, `MissedReduction`, `PerfLint` and their enums
  `ReceiptKind`, `MissedReason`, `PerfCode`), as data holders only. The
  perflint pass itself is deferred.
- `instr_reads` and `term_reads`, extracted from `opt.rs` into
  `reads.rnx` unchanged in behavior. `opt.rs` as a pass is deferred;
  these two read-set helpers are IR plumbing that `verify.rs` needs.
- `verify.rs` in full: `verify`, `verify_parallel` (sequential here;
  see deviations), and the internal `check_instr`, `check_term`,
  `check_no_tuple_escape` logic with identical codes, messages and
  emission order.
- A canonical text dump (`dump.rnx`, `dumpModule`) defined for this
  port. The Rust crate has no dump, so the Rust oracle in
  `/tmp/opencode/lir8a-oracle` mirrors this format function by function
  using the real `type_key`, `pretty_*` helpers where they exist. The
  dump is the byte-equivalence oracle surface for 8a and later slices.

Deferred to later 8x slices, by name:

- `lower/` AST lowering: `mod.rs`, `stmt.rs`, `expr.rs`, `views.rs`,
  `closure.rs`, `closures.rs`, `classes.rs`, `traits.rs`,
  `signatures.rs`, `builder.rs`, `calls/`, `parallel.rs`.
- All optimization passes: `opt.rs` (beyond the two read helpers),
  `arc_opt.rs`, `escape.rs`, `bce.rs`, `sroa.rs`, `licm.rs`, `tco.rs`,
  `accum.rs`, `temp_sweep.rs`, `loopdep.rs`, `parallel.rs`,
  `perflint.rs` (pass logic), `reach.rs`, `codegen_hash.rs`,
  `asm_table.rs`.
- `test_support.rs` (lowering test helper).

Any in-scope entry point that needs a deferred piece fails loud: there
is no such entry point in 8a (`verify` needs only `instr_reads` /
`term_reads`, ported; `Module` needs the three perflint descriptor
types, ported as data).

## Representation notes (rnx idioms, following earlier phases)

- Rust enums with payloads become rnx enums with positional payloads in
  the same field order (`Instr`, `LirType`, `Lit`, `Terminator`,
  `CallTarget`, `SwitchPat`, `AsmOperand`, `IsDecision`, op enums).
- Descriptors become classes with an `init` assigning every field, in
  Rust declaration order. `Arc<str>` becomes `String`, `Arc<[T]>` and
  `Vec<T>` become `Array<T>`, `BTreeMap` becomes `Map` from
  `@std/collections` with `sortedKeys()` snapshots wherever iteration
  order is observable (the Rust `BTreeMap` order is lexicographic, which
  is what `sortedKeys()` gives).
- `Module.specializations` has key type `(Arc<str>, Arc<str>)`. It is
  stored as `Map<String, String>` keyed by `specKey(a, b)` (both names
  joined with a U+0001 separator), with `specKeyPart0` / `specKeyPart1`
  accessors. Iteration is over sorted keys.
- `Option<usize>` fields (parents, deinit/dtor slots, `asm_export`,
  catch tuples, optional locals in pool/thread instructions) become
  nullable rnx fields. Optional index fields that the verifier or dump
  read unconditionally are initialized to `null` in descriptor
  constructors and rendered as `-1` (or `-` for names) in the dump, so
  no nullable local is ever read back as a bare `Int?`.
- `Result<usize, String>` helpers (`class_idx_by_name`,
  `iface_idx_by_name`, `resolve_is`) keep the rnx `Result` shape.
- `Module.fn_id` returns `Int` with `-1` for "absent" instead of an
  optional, matching the sentinel style used elsewhere in the self-host
  ports (nullable `Int` returns miscompile in the JIT).
- `walk_instrs` (closure callback in Rust) is ported as
  `flattenInstrs`, which collects the same preorder sequence (instruction,
  then its `Defer` body recursively) into an `Array<Instr>`.

## Deviations

- `verify_parallel` runs sequentially. The Rust version parallelizes
  per-function verification across a rayon pool and concatenates the
  per-function diagnostic vectors in function order, so the output is
  identical to sequential `verify`; only wall time differs. The rnx
  port keeps the `jobs` parameter for API parity and ignores it.
- Float literals dump by unsigned bit pattern (`Float(<bits>,<kind>)`
  via `Float.toBits()` plus a decimal conversion, matching the data-import
  port's choice of bits over `Debug` formatting). Rust `Debug` float
  formatting is not reproduced; bits are exact and order-stable. Negative
  bit patterns print as unsigned decimals, the same rendering the Rust
  `pretty_namespace_desc` uses for `float=` constants.
- Nullable `Int` values are never passed as function parameters or
  returned from functions in this package: both corrupt in the JIT (a
  known stage-0 pitfall, confirmed by probe). Optional fields are read
  inline by the owning function or by a helper that takes the owning
  object. The two rnx-only parse helpers (`parseI64Text`,
  `u64BitsParse`) therefore return an `IntParseResult` holder instead of
  `Int?`. Relatedly, an `Int?` payload holding `Some(0)` reads back as
  null in the JIT; the evidence fixtures avoid `arg = %0` on
  `PoolSubmit` for this reason (the Rust oracle uses `%1` too, so the
  comparison stays honest).
- `Lit::UInt` stores an rnx `Int`. Values above `i64::MAX` share the
  parser port's existing limitation (the frontend AST also stores
  `UInt` as a signed 64-bit `Int`).
- `instr.rs` asserts `size_of::<Instr>() <= 56` in Rust. That is a Rust
  layout invariant with no rnx equivalent and is not ported.

## Equivalence evidence

The Rust oracle at `/tmp/opencode/lir8a-oracle` (path dependency on
`compiler/lir`) builds the same fixtures as
`tests/dump_evidence.rnx` and dumps them with a printer that mirrors
`dump.rnx` line by line, using the crate's own `type_key` and
`pretty_*` functions for the parts that exist in Rust. With
`RNX_8A_DUMP_DIR` set, the rnx test writes its dumps; without it the
test is a no-op. Fixtures cover every `Instr` variant, every
`Terminator` variant, all descriptor kinds, namespace pretty-print and
parse round trips, the `resolve_is` decision table, and one verify
diagnostic case per `verify.rs` check (same codes, messages and order).

## Survey of `lower/` (phase 8b, recorded before coding)

Rust tree at HEAD `97b4719`: `lower/mod.rs` 3971 lines, `stmt.rs` 3667,
`expr.rs` 3454, `calls/mod.rs` 2742, `calls/intrinsics.rs` 3751,
`views.rs` 1371, `closure.rs` 794, `signatures.rs` 543, `builder.rs` 533,
`classes.rs` 459, `traits.rs` 434, `closures.rs` 308, `parallel.rs` 281
(22,308 lines total). The task list omits `calls/` and `parallel.rs`;
`calls/` is not separable from `expr.rs` (`lower_expr_call` delegates
there), so call lowering is deferred whole in 8b (see below).

Entry points (`mod.rs`): `lower` = `expand_traits` +
`expand_inheritance` (both mutate a cloned AST, in `traits.rs`) then
`lower_expanded_impl`: `classes` (enums first, then classes/structs/
records/interfaces, then trait interfaces), `link_parents`,
`signatures`, `collect_foreign`, `collect_consts`, `collect_namespaces`,
`link_members`, `build_variant_index`, `bodies`, statics finish,
`synthesize_dtors`, `resolve_arena_dtors`. `lower_expanded` skips the
trait/inheritance expansion. Incremental variants reuse previous
function bodies; deferred in 8b (no reuse source in the selfhost port).

Input contract. Lowering consumes exactly one input: the frontend AST
`Module` (post macro expansion and desugar). It does not consume
semantic-checker output. Every extra fact is rebuilt inside
`Lower::new`/`signatures`/`classes` from the AST itself:

- `defaults`: per-class `(field name, value expr)` from field
  initializers, merged along the ancestor chain in `link_one_parent`.
- `param_info` / `param_tys`: per qualified function name, from
  `record_params` in `classes.rs` (also validates that no mandatory
  parameter follows a defaulted one).
- `ret_tys`: qualified name to declared return `Type` (default `Any`).
- `generic_fns`: `GenericSig { tparams, params, ret }` for functions
  and methods with type parameters.
- `extensions` / `ext_self`: `(target short name, method)` to function
  id, and extension-self target types, from `register_extension`.
- `mod_consts`: name to `(Lit, LirType, Simple)` from top-level
  `const` declarations (`collect_consts`/`const_lit`, which can read
  earlier consts by name).
- `runtime_alias`: runtime-import local name to manifest name.
- `field_opt` / `field_targs` / `nub_fields`: `Result<T, E>` field
  payload types, field type arguments, and nullable Int/Bool/Float
  fields, from `class_desc`.
- `variant_all`: variant name to `(enum id, variant id)` pairs.
- `macro_fns`: names of `#[Macro]` functions (from the AST decls).
- Shape maps are not inputs: `Builder` builds `tuples`, `records`,
  `ranges`, `precise`, `precise_err`, `payload_chain`, `local_targs`
  during the walk (consumed by `emit_copy`, return lowering, and the
  views helpers).
- Monomorph substitutions are not an input either: desugar's
  monomorph pass rewrites the AST before lowering; lowering only
  resolves type arguments it finds on calls/`new` itself.

What the selfhost ports already produce (verified against their
`lib.rnx` exports and READMEs):

- `lexer` (`lib.rnx`): the full AST data model. Type names used below
  are the lexer package's: `Module`, `Decl`, `Expr`, `Stmt`, `Type`,
  `FnDecl`, `Param` (its default field is `defaultValue`, not
  `default`), `Spanned<T>` (fields `node`, `span`), `ClassMember`,
  `FieldDecl`, `FnBody`, `Block`, `IfCond`, `Else`, `SwitchCase`
  (AST), `Pattern`, `BinOp`/`UnOp`/`PostfixOp`/`AssignOp` value enums,
  `Visibility`. `Decl.Class` payload order is
  `(access, name, typeParams, extends, with, members, attrs, docs)`,
  matching Rust field order.
- `parser`: `parseModule(src): Result<Module, Diagnostic>` and
  `parseModuleAll`. Single-file only; no module graph.
- `desugar`: `desugarModule`, `expandSyntax`, `expandComptime`,
  `stripTarget`, plus `runPipeline`/`expandAll`. Caveats from its
  README: no comptime runner (`runner = None` paths only), host
  `TargetFacts` hard-coded, `rnx build` hits S501 on large entries
  (JIT/test evidence only).
- `semantic`: `check` etc. exist but lowering does not consume them;
  the checker is not run by the 8b lowering entry point. (The Rust
  compiler runs semantic before lowering as a separate gate; that
  ordering is a driver concern, not a lowering input.)

Pipeline shape mirrored from `test_support.rs`
(`resolve_for_lowering`): `ModuleGraph::from_source` (resolves the
checkout prelude and imports), `expand_syntax`, `expand_comptime`
(no runner), `desugar`. The selfhost equivalent used by the 8b
evidence harness is `parseModule` + `desugarModule` on a single
source string. Delta, recorded honestly: no import graph, so
fixtures must be self-contained (no `@std/*` code, no prelude
extension methods, no macro bodies that live in stdlib); macro
expansion is skipped, so fixtures avoid macro calls. The oracle
below uses the real Rust `resolve_for_lowering` pipeline on the same
fixture sources, which coincides on self-contained inputs.

Land order outcome (adjusted after survey): `calls/` (6.5k lines)
makes a complete walker port disproportionate for one slice, and
land-order step 3 as written ("the AST walkers - the bulk") cannot be
byte-verified whole here. Per the brief's hard rule, 8b lands:

1. Type/shape plumbing in full: `types.rnx` (`map_ty`, `resolve_ty`,
   `erase_tparams`, `meth_ty`, `shell`, attribute readers, `Simple`,
   `nub_ty`, `option_arg`/`result_err_arg` shapes),
   `signatures.rnx` (`iface_desc`, `signatures`, extensions,
   conformance), `classes.rnx` (descs, parents, members,
   `record_params`), `traits.rnx` (trait interfaces, trait and
   inheritance expansion, init-throws propagation, super planning),
   plus `collect_foreign`/`collect_consts`/`collect_namespaces`/
   `build_variant_index` in `lower.rnx`.
2. Builder core in full: `builder.rnx` (scope stack, `emit`/`local`/
   `def`/`lookup`, `emit_copy`/`emit_cast` including the any-boxing
   crossings from `views.rs` that those two call, `finish` with
   reachability and `term_targets`, diagnostics helpers), and the
   `Lower` state + entry functions in `lower.rnx`.
3. Walkers (`walker.rnx`): a gated subset ported faithfully and
   byte-verified - function/init bodies, `bind_params` for
   single-slot parameters, literals, identifiers (locals, module
   consts, nullary variants), `this`/`super`, binary arithmetic/
   comparison/bitwise/logic (including string `+`/compare and
   enum-tag compare), unary neg/not/bitnot, ternary, interpolation,
   var declarations (non-static), assignment to identifiers, expr
   statements, assert, if (expr condition), while, do-while,
   return, break, continue, pass/empty. Everything else (calls,
   `new`, member/index access, arrays, records, maps, closures,
   switch, for, try/defer/guard/throw, destructure, static lets,
   tuple/range parameters and values, `is`/cast narrowing, async,
   generic-specialization constructs, field assignment) fails loud
   with an explicit deferred diagnostic instead of an approximate
   emission. Dtor synthesis is ported for class/enum/array dtors
   under a gate: modules needing the GenRef-invalidation reachability
   scan (any `GenRef` type, foreign functions under an entry point,
   naked functions, inline asm) fail loud before synthesis.

Perf baseline: verify plus dump over the largest fixture (200 generated
functions, 5 blocks of 20 arithmetic instructions each; 1,299,094-byte
dump), 10 iterations on both sides. Rust oracle (release binary, in-process
timer): 75 ms. rnx (`Clock.mono()` inside the gated perf test, JIT):
725 ms. Both sides do the same work (identical byte totals:
12,990,940), so the rnx port runs about 9.7x slower than the Rust
oracle on this workload before any pass exists; later pass slices
should re-measure against this baseline.

## Phase 8b results (AST lowering)

Landed, in land order: `types.rnx` (type mapping, `shell`, attribute
readers, can-throw predicates), `state.rnx` (`LowerState`,
`StaticAlloc`, holder/entry classes), `signatures.rnx` (signatures,
extensions, conformance, class/record/enum/interface descriptors,
parent and member linking), `traits.rnx` (trait interfaces, trait
and inheritance expansion, init-throws propagation, super planning),
`builder.rnx` (Builder core plus the `views.rs` helpers `emit_copy`
and `emit_cast` call), `walker.rnx` (gated statement/expression
subset, see the survey section), and `lower.rnx` (entry points,
foreign/const/namespace collection, bodies scheduling, dtor
synthesis, arena-dtor rewriting). `calls/`, `closures.rs`,
`closure.rs` capture analysis, `parallel.rs`, incremental reuse,
and most of `views.rs` array conversions remain deferred whole;
unsupported forms fail loud with an E108 diagnostic reading
"lowering of ... is deferred in the selfhost port (phase 8b)".

Equivalence evidence (under `/tmp/opencode/`): the Rust oracle in
`/tmp/opencode/lir8b-oracle` (path dependencies on `compiler/lir`
and `compiler/frontend`) lowers the fixtures in
`/tmp/opencode/8b-fixtures` through parse, macro expansion,
desugar, and `lower::lower`, dumping with the 8a dump surface. The
rnx side runs `tests/lowering_evidence.rnx` (parse, the one
desugar step the fixtures need replicated in the harness, then
`lowerModule`) and writes dumps to `RNX_8B_DUMP_DIR`. Byte-identical
results: `f01_literals`, `f02_vars`, `f03_control`, `f04_binary`,
`f05_strings`, `f06_classes`, `f07_consts`, `f08_typed`,
`f09_extend`, `f10_inherit`, `f11_init`, `f12_this`, the generated
200-function `biggen` fixture, and the error fixtures
`e01_unknown`, `e02_break`, `e05_mixed_uint_int` (single-line
`ERR ...` diagnostics, including spans). Expected divergences, by
design: `e03_deferred_call` and `e04_deferred_member` lower cleanly
in Rust and fail loud on the rnx side. An oracle A/B run with the
desugar stage disabled (`RNX8B_NO_DESUGAR=1`) confirms desugar is
the identity on every fixture except `f07_consts`, where it
synthesizes the `Main` entry returning 0 for a const-bearing
module; the evidence harness replicates exactly that step
(`synthesizeConstMain`) because importing the desugar package into
this package's test graph trips a stage-0 checker bug in
`desugar/async_expand.rnx` (one E304, `FnDecl` bound as `Int`).

Perf (lower plus dump, 10 iterations, 200 generated functions,
identical 1,666,910-byte dumps on both sides): Rust oracle 22-24 ms,
rnx (JIT) 343-356 ms, about 15x slower. Method: oracle `perfgen`
mode and the gated `perfEvidence` test, each timing
lowering plus dump in-process with the front half outside the
timer.

Representation deviations specific to 8b: nullable `parent`,
`deinitFn`, and `dtor` descriptor fields are mirrored by sentinel
`Int` fields (`parentSentinel`, `deinitSentinel`, `dtorSentinel`,
default -1) because values written into nullable fields after
construction read back garbage in the JIT (the known `Int?`
corruption; constructor-initialized values read fine, which is why
the dump falls back to the field when the sentinel is -1, keeping
8a dumps unchanged). Parent lookups during lowering go through a
`LowerState.parentOf` map with -1 sentinels instead of casting the
nullable field. Several functions were reshaped to avoid stage-0
JIT subset limits in this import graph (tag dispatch instead of
enum switches returning copied payloads, param-typed helper
functions instead of switches over payloads extracted from array
elements, and inlined list building instead of `Array<LirType>`
parameters); these changes are mechanical and do not alter output.
`block_uses_super` is a deep search where Rust skips else branches
and switch-case bodies, which can only matter for an `init` whose
sole `super` mention sits in one of those spots. The
GenRef-invalidation reachability scan is gated: modules with
`GenRef` types, foreign functions under an entry point, or inline
asm fail loud before dtor synthesis instead of approximating the
mark set. Static variables, tuple/range parameters and values,
closures, calls, member/index access, arrays, records, maps,
switch, for, try/defer/guard/throw, destructuring, casts, and
`is` narrowing are deferred whole as listed above.

## Survey of calls (phase 8c, recorded before coding)

`lower/calls/mod.rs` (2742 lines): `lower_ext_call`, iface dispatch
(`iface_target`, `lower_iface_call[_values]`, `lower_iface_dispatch`),
child attach (`check_child_receiver`, `lower_add_child`, out of slice),
`lower_call`/`lower_call_ident`/`lower_call_member` (the call walker,
about 1200 lines), `try_lower_implicit`/`try_lower_expected_enum`,
arg plumbing (`lower_arg_with_slot`, `lower_value_arg`,
`lower_call_arg`, `resolve_call_args`, `unify_generic`,
`emit_array_syncs`, `call_fn_ex`, `emit_checked_call`),
`lower_map_literal`, `lower_new`, `lower_enum_construct`,
`lower_macro` (deferred whole in 8c). `lower/calls/intrinsics.rs` (3751
lines): `closure_ret_seed`/`solve_generic`/`resolve_explicit` (generic
solving, deferred whole in 8c), `call_fn`, `call_foreign` (ported),
`lower_construct` and `lower_field_defaults` (ported),
`lower_genref` (ported), `lower_vec_new` (ported), and the method
tables deferred whole: `lower_float_static`, `lower_vec_static`,
`lower_string_method`, `lower_pointer_method`,
`lower_pointer_from_address`, `lower_prim_method`,
`lower_array_method` (except `push`, which lives in
`lower_call_member`), `lower_prelude_enum_method`, `lower_thread`,
`lower_pool_init`, `lower_cpu`, `lower_hw`/asm tables,
`lower_pool_method`, `lower_channel_send`, `lower_json_parse_typed`.
From `expr.rs`: `lower_expr_call` dispatch, `lower_expr_array`/
`lower_array_elems`/`finish_array`, `lower_expr_record`,
`lower_expr_index`, `lower_expr_member`/`lower_member_on`,
`lower_expr_cast`, `lower_expr_is`. From `stmt.rs`:
`lower_stmt_assign` member and index arms. From `views.rs`:
`emit_value_call`, `elem_size_of`, `nub_arg`, the `is` emit helpers
(`emit_tag_check`, `emit_class_check`, `emit_iface_check`,
`emit_const_bool`, `static_type_name`), and `find_extension`.
`math_arity`/`intrin_sig` read the frontend runtime manifest
(`compiler/frontend/src/runtime.rs`, 369 declarations); 8c embeds that
table as data generated from the Rust source (name, module, return
name, arity, all-Float-params flag) and parses it at lookup time.

## Phase 8c results (calls, construction, access)

Landed in `walker.rnx` (appended phase 8c section) plus small
`builder.rnx` additions (`nubArg`, `elemSizeOf`, `emitValueCall`,
`checkField`, `checkMethod`, record-locals mirror):

- Ident calls: local value calls, class construction, variant
  construction, `GenRef(...)`, `blackBox`, `typeOf`, the
  `UInt`/`Float`/`Float32`/`FastFloat*`/`Int` conversions, foreign
  calls, `assert`, `__testCheck`, `__rnx_test_event`, the
  `__rnx_clock_mono` special case, math-arity builtins, and
  manifest intrinsics. Named/defaulted argument resolution
  (`resolve_call_args`, both paths).
- Member calls: `super.method(...)` and `super(...)`, static class
  and namespace functions, enum member construction, object methods
  (including the re-lowering `resolve_call_args` does for
  named/defaulted calls, which the oracle dump confirms byte for
  byte), closure-typed fields, interface dispatch, extension
  calls, `GenRef.get`, `asFast`/`asStrict`, `Array.push`, and the
  `Dyn` fallback. `call_fn_ex` slot coercion with nub arguments
  and array syncs; precise/payload-chain result bookkeeping.
- Construction and access: `new` class construction (field
  arguments by position or name, field defaults, parent `init`
  call, own `init` call), `Vec4f`/`Vec4i` lane construction, enum
  construction, array literals, record literals, map literals,
  member access (record fields, namespace consts, object fields,
  array/string length, by-name fallback), index access, member
  and index assignment (plain and compound, including the nub
  field arms), casts (including the unsigned-width mask), and
  `is` checks (const, tag, class, interface, enum variant).
  Enum-typed variables and returns take the Rust expected-enum
  early path (copy with the value span).

Still deferred whole, failing loud with named E108 diagnostics:
closures and closure hints/seeds (so generic solving
`solve_generic`/`unify_generic` is not ported and generic calls
defer), throwing calls (no catch stack while `try` is deferred),
tuple/range signatures and values, trailing-block calls, string/
array/primitive/pointer/prelude-enum/vector/float-static/JSON
method tables, thread/pool/CPU/hardware/asm statics, channel
send, operator hooks (`op_index`, `op_index_set`), range index
and `stride`, array spread (`emit_array_extend`), arena
construction, asm labels, macro calls, generic-specialized
`new`, switch, for, try/defer/guard/throw, destructure, statics.
The GenRef-invalidation gate from 8b is unchanged: modules that
need it still fail loud before dtor synthesis.

Equivalence: fixtures f13_calls, f14_methods, f15_intrinsics,
f16_new, f17_arrays_records, f18_field_assign, f19_casts_is,
f20_enum_construct, f21_short_call and error fixtures
e06_unknown_fn, e07_unknown_static, e08_bad_cast, e10_unknown_param
are byte-identical against the Rust oracle, as are e03 and e04
from 8b, which flip from deferred to identical. e09 turned out
not to be an error case: the Rust `resolve_call_args` fast path
does not arity-check, so the short call lowers cleanly on both
sides and the fixture graduated as f21. The three fixtures that
still differ by design are e11_deferred_closure,
e12_deferred_strmethod, and e13_deferred_generic (rnx fails loud
with a deferred diagnostic; Rust lowers them). Oracle dumps are
under `/tmp/opencode/8c-rust`, rnx dumps under
`/tmp/opencode/8c-rnx`, fixture sources under
`/tmp/opencode/8c-fixtures`. The oracle binary was built with
`CARGO_TARGET_DIR` pointed at the repo target directory because
`/tmp` (16G tmpfs) hit its quota mid-build.

Perf (lower plus dump, 10 iterations, identical 1,666,910-byte
dumps on both sides): Rust oracle 24 ms, rnx (JIT, gated
`perfEvidence` test) 342 ms, about 14x slower, in line with the
8b baseline. The largest new fixture (f20_enum_construct) lowers
and dumps 10 times in under 1 ms on the oracle (27,260 bytes per
dump).

Deviations specific to 8c: `resolve_call_args` seeds are always
empty because closure hints are deferred with closures; value
calls always allocate an `Any` destination (`closure_call_ret`
has no map in this port); the receiver precise-type adjustments
after method calls (`recv_opt_payload`, `array_ret_targs`) are
skipped; `emit_checked_call` throwing paths defer whole instead
of emitting the BrErr machinery; enum construction and `new`
with explicit type arguments defer whole.

New stage-0 findings: a string literal containing `{` followed
by an identifier (the map-literal error text) breaks the checker
(it reports the following `let` as undefined); that message is
built with a `\u{7b}` escape and concatenation instead. A
`switch` over a local extracted from a `Spanned<T>` generic
field fails with "payload of non-enum"; switches must run over
`Expr`-typed parameters, so member/index/callee extraction goes
through small helpers that take `Expr` parameters. `fn` cannot
be a local variable name, `Span` is a struct constructed as
`Span(...)` not `new Span(...)`, and `MethodRef` must be
imported to cast map values.

## Survey of closures, generic solving, and statement forms (phase 8d, recorded before coding)

- `lower/closure.rs` (794 lines): `infer_closure_ret`/`infer_simple`
  (return-type inference for expression closures, used only for
  generic seeds), the free-variable analysis (`closure_free_vars`,
  `free_stmt`, `free_expr`, pattern binds/uses; journal-disciplined
  scope tracking over a bound set seeded with the closure params),
  and `body_uses_this`/`stmt_uses_this`/`expr_uses_this` plus the
  `block_uses_super` family (the super variant already existed in
  the 8b port as a deep search; see the 8b deviation note).
- `lower/closures.rs` (308 lines): `lower_closure` (capture
  collection in scope order, `this` capture, `ClosureNew` emission
  with a patch recorded for the body-scheduling pass, `PendingClosure`
  queueing), `ext_hint_target`/`ext_closure_hint`/
  `erases_generic_ret`/`closure_hint_for` (closure parameter hints
  and generic-erasure flags for `resolve_call_args`), and
  `lower_closure_body` (param unboxing for boxed scalar params,
  capture binding, expression-body return coercion with a retain
  for captured heap values returned directly).
- Generic solving lives in `lower/calls/intrinsics.rs`
  (`closure_ret_seed`, `solve_generic`, `resolve_explicit`, about
  190 lines) and `lower/calls/mod.rs` (`unify_generic`, about 60
  lines). `solve_generic` runs at the head of `call_fn_ex` in Rust;
  the 8c port deferred generic calls at exactly that point, so 8d
  replaces the deferral with the solving pass and leaves the rest
  of `call_fn_ex` untouched. The seed map normally comes from
  `resolve_call_args` (closure arguments contribute via
  `closure_ret_seed`); the 8c port's restructured argument lowering
  has no seed channel, so 8d solves with an empty seed and records
  that as a deviation below.
- Statement forms in `lower/stmt.rs`: `lower_stmt_defer` (body
  lowered into a scratch block, instrs lifted into an `Instr::Defer`
  in the enclosing block), `lower_stmt_guard` (null compare plus
  diverge check), `lower_stmt_try` (catch trampoline through the
  `catch_stack`; arena exits on the trampoline are a no-op here
  because arena blocks are deferred), `lower_stmt_throw` (catch
  stack lookup, `allows_uncaught_throw` gate), `lower_for` plus
  `lower_for_iter` (range/array indexed loop with a step block for
  `continue`, and the `iterator()`/`next()` object protocol via
  synthetic member calls), `lower_switch` with `lower_pattern`,
  `retype_enum_scrutinee`, exhaustiveness checking, guard
  fallthrough to the next case, and `fallthrough` state on the
  builder, and the three destructure forms. `lower_stmt_try` in
  Rust ignores the `finally` field (desugar handles it upstream);
  the port mirrors that.
- Method tables in `lower/calls/intrinsics.rs`:
  `lower_string_method` ( seven builtins), `lower_array_method`
  (`length`/`len`, `isEmpty`, `pop`, `map`/`filter` with a
  closure-parameter hint of the element type pushed by
  `lower_call_member` before argument lowering). The remaining
  tables (`lower_prelude_enum_method`, `lower_vec_static`,
  `lower_float_static`, `lower_vec_new` is already in,
  `lower_json_parse_typed`, thread/pool/CPU/hardware, channel
  send) stay deferred whole in 8d: they did not fit after items
  1-3 below, and each needs fixtures the single-file harness
  cannot express (prelude `Result` values, JSON types) or handles
  the brief lists as out of scope.

## Phase 8d results (generic solving, closures, statement remainder, string/array methods)

Landed, in land order (items 1-3 from the brief, then item 4's
string and array tables):

1. Generic solving: `solveGeneric`, `unifyGeneric`, and
   `resolveExplicit` in `walker.rnx`, called from `callFnEx`
   exactly where Rust calls `solve_generic`. This retires
   `e13_deferred_generic`, which now lowers byte-identically.
   The array-element conversions generic returns need
   (`erase_any_array`, `box_any_array`, `convert_float_array`
   from `views.rs`) are ported as builder methods and wired into
   `coerceToSlot`, replacing three 8b-era deferrals; the union
   array wrap in the same function stays deferred. Nullable
   primitive parameters, deferred since 8b, now just take the
   `nubMark` Rust takes in `bind_params`.
2. Closures: the free-variable analysis, `lowerClosure`,
   `lowerExprClosure`, and `lowerClosureBody` in `walker.rnx`;
   `Capture`/`PendingClosure` holders in `state.rnx`; builder
   state for the closure sequence, pending queue, patch records,
   hint/erase stacks, `closureRet`, `closureCaptures`, and
   `closureThrows`. `lower.rnx` `bodies` drains each builder's
   pending closures into the job queue (mirroring the Rust
   `VecDeque` order), builds closure shells with `resolveTy`
   (separate param/sig/locals arrays, as in Rust), applies
   `ClosureNew` patches after the owning body finishes, and marks
   direct closure targets at the end. Closure hints are pushed
   from `lowerValueArg` when the declared parameter type has a
   function signature, and the array `map`/`filter` element hint
   is pushed in `lowerCallMember` before argument lowering, as
   in Rust. This retires `e11_deferred_closure`. Trailing-block
   calls stay deferred whole: they need `collect_target`/
   `lower_collect_block` and the child-sink machinery, which is
   a separate collection-block slice.
3. Statement remainder: `switch` (int/range/enum/Is patterns,
   exhaustiveness, guards, `fallthrough` builder state, enum
   payload binding with the `Result` precise-type override,
   scrutinee retyping), `for` (array and range indexed loops
   including tuple bindings, plus the object `iterator()`/
   `next()` protocol through synthetic member calls), `try`/
   `catch`, `defer`, `guard`, `throw` (including bare rethrow),
   `unsafe` blocks, and record/array destructuring including
   `...rest` (array rest uses the ported `emit_array_extend`).
   Range expressions landed with `for` because the range loop
   reads the builder's range tuple; the tuple fields travel in
   dedicated maps and `emitCopy` copies them alongside the
   existing single-entry `ranges` mirror. Throwing calls fell
   out of the try/throw work: `emitCheckedCall` is ported in
   full (catch-target, throws-function, and uncaught-entry
   paths) and `callFnEx` routes through it, with `try` fixtures
   covering the catch-target and throws-function paths. Tuple destructuring stays deferred
   whole: no landed form produces a `tuples` map entry (tuple
   values and tuple/range signatures are still deferred), so the
   form is unreachable in this port.
4. Method tables: `lowerStringMethod` (retires
   `e12_deferred_strmethod`) and `lowerArrayMethod` (`length`,
   `len`, `isEmpty`, `pop`, `map`, `filter`), dispatched from the
   existing string/array branches after the extension check, as
   in Rust. Prelude-enum, vector, float-static, and JSON tables
   stay deferred whole (see the survey note).

Still deferred whole, failing loud with named E108 diagnostics:
views array conversions remainder (union array wrap), thread/
pool/CPU/hardware/asm intrinsics, channel send, operator hooks,
range index and `stride`, array spread in literals (note
`emit_array_extend` itself is now ported for destructure rest),
arena construction, asm labels, macros, statics, tuple/range
signatures and values, tuple destructuring, trailing-block
calls, switch expressions, and incremental reuse. The
GenRef-invalidation reachability gate from 8b is unchanged: it
did not port cleanly in this slice (it needs the cross-function
reachability scan over lowered bodies), so modules that need it
still fail loud before dtor synthesis.

Equivalence: fixtures f22_generic, f23_closure, f24_strmethod,
f26_trydefer, f27_for, f28_destructure, f29_switch,
f30_arraymethod, and the graduated e11/e12/e13 are
byte-identical against the Rust oracle, as are all 8b/8c
fixtures (f01-f21, e01-e10, and the generated `biggen`). Oracle
dumps are under `/tmp/opencode/8d-rust`, rnx dumps under
`/tmp/opencode/8d-rnx-final`, fixture sources under
`/tmp/opencode/8d-fixtures`. The oracle binary from 8b was
reused unchanged (same path-dependency build); no oracle rebuild
was needed. One Rust test from `compiler/lir/tests/lower.rs`
(`while_and_for`, and the `switch_try_defer` shape) is covered
by f27/f29/f26 in dump form rather than as a ported unit test;
the dump comparison is strictly stronger for these shapes.

Perf (lower plus dump, 10 iterations, identical 1,666,910-byte
dumps on both sides): Rust oracle 24 ms, rnx (JIT, gated
`perfEvidence` test) 390 ms, about 16x slower, in line with the
8c baseline (about 14x); the delta is run-to-run noise on this
machine, not a new regression (the 8d changes add no per-instruction
work to the arithmetic-heavy perf fixture).

Deviations specific to 8d: `solveGeneric` starts from an empty
seed (the `resolve_call_args` seed channel and
`closure_ret_seed` integration are not wired; `closureRetSeed`
is ported in `walker.rnx` but not wired to any caller, so
generic calls whose type parameter is inferable only from a
closure argument's return still fail loud with the Rust
"cannot infer type parameter" diagnostic instead of lowering).
Closure erase-ret hints are always false (the
`erases_generic_ret` computation needs the seed channel).
`CatchCtx` drops the arena fields (arena blocks are deferred,
so the depths are always zero and the try trampoline emits no
arena exits). `throw` outside try in a non-throwing entry
function follows the Rust `allows_uncaught_throw` gate.
`CallData.err` gained an `errSentinel` mirror field (default
-1) set through a new `CallData.withErr` factory, because a
non-null `Int?` local reads back garbage in the JIT; dump and
verify read the sentinel first and fall back to the nullable
field, so all 8a-8c dumps are unchanged. Closure patching
records the `ClosureNew` fields in parallel builder arrays at
emit time and rewrites the instruction wholesale during the
patch pass, instead of switching on the extracted instruction.

New stage-0 findings: a `switch` over a case payload extracted
from another enum (the `If` condition inside `freeStmt`, the
`Pattern` payloads inside `lowerSwitchStmt`) fails with
"payload of non-enum" exactly like the `Spanned<T>` case from
8c; the affected dispatches go through helpers that take the
enum as a parameter (`freeIf`, `patternEnumData`,
`patternLiteralExpr`, and friends). `from` cannot be a local
variable name. A `Map<Int, Bool>` `sortedKeys()` call is fine,
but the earlier 8c run from inside the package directory
reported every `sortedKeys` as unknown; that was a wrong-working-directory
artifact (the harness must run from `compiler/selfhost` with
`--project lir`), not a checker change. The 8a `termTargets`
`BrErr` pattern bound the catch-bind local as the catch block
(six-field pattern with the block in the fourth slot); try
fixtures exposed it because it made the merge block falsely
reachable and tripped the finish reachability ICE. Fixed in
`builder.rnx`.

## Survey of the remaining deferred forms (phase 8e, recorded before coding)

Rust tree at HEAD `6ab5d14`, deferred forms still named in
`walker.rnx`/`builder.rnx` after 8d:

- `lower/stmt.rs`: `lower_switch_expr` plus `lower_switch_arm_value`
  (line 3198 onward, shared pattern machinery with the statement
  switch already ported), `lower_collect_block`/`lower_spread`
  (line 462 onward) with the collect-sink guards scattered through
  `lower_stmt_return`/`break`/`continue`/`defer`/`throw` and the
  child-sink arm of `lower_stmt_expr`, `lower_stmt_var_static`
  (line 738 onward, `StaticAlloc` in `mod.rs` line 253,
  `collect_statics` in `mod.rs` line 2631, backing-slot handling in
  the identifier arm of `lower_stmt_assign`), and
  `lower_stmt_destructure_tuple` (line 1060, unreachable in 8d
  because no landed form produced a `tuples` entry).
- `lower/expr.rs`: `lower_expr_call` trailing-block dispatch
  (line 1026: `collect_target` at line 1212, `push_block_arg`, then
  the child-sink path through `check_child_receiver`/
  `lower_add_child` in `calls/mod.rs` line 240), the
  collect-sink throwing-call guards (`call_throws` line 1058,
  `new_throws`, and the `Call`/`New`/`Propagate`/`OptCall` arms),
  `lower_expr_tuple`/`lower_expr_tuple_get` (line 763),
  array-spread elements in `lower_array_elems`/`finish_array`
  (line 587, `emit_array_extend` itself already ported),
  range indexing in `lower_expr_index` (line 1333), and
  `lower_op_hook` (line 1846, used by binary `op_add`/`op_sub`/
  `op_mul`/`op_div`, unary `op_neg`, `op_index`, and
  `op_index_set`).
- `lower/mod.rs`: multi-slot `bind_params` arms and
  `lower_return_value` tuple/range expansion (line 3458
  `expand_value`), plus `call_fn_ex` tuple/range grouping in
  `calls/mod.rs` (line 1961) and the tuple/range arm of
  `lower_iface_dispatch`.
- `lower/views.rs`: `wrap_union_array` (line 801) and the
  union/enum arms of `coerce_to_slot` (line 401), the
  array-element erase/box branches of `emit_copy` in
  `builder.rs` (line 409), and `record_to_str` in `expr.rs`
  (line 1752, needed by forced-hint array literals).
- `lower/mod.rs` `genref_invalidate_classes` (line 1802): the
  unrestricted scan (type scans over fields, enum payloads,
  statics, interface methods, foreign signatures, and function
  locals/params/returns, plus `GenRefOf`/`GenRefGet`/`Cast`/
  `Call`/`InlineAsm` instruction scans) and, when the module has
  a `Main`/`main` entry, a restricted reachability pass that
  first computes the live function/class/enum/interface/slot/
  foreign sets from the entry points and scans only those.
- Generic seed channel: `resolve_call_args` in `calls/mod.rs`
  (line 1716 onward) builds the seed from `closure_ret_seed`
  calls keyed by `closure_hint_for` (`closures.rs`), and
  `solve_generic` consumes it. The 8d port has `closureRetSeed`
  but no `closureHintFor`/`extHintTarget`/
  `erasesGenericRet`, and `ResolveRes` carries no seed.

## Phase 8e boundary

In, in land order (top-down, byte-verified per area, whole areas
deferred rather than half-ported):

1. Switch expressions (`lowerSwitchExprW`/
   `lowerSwitchArmValueW`) and trailing-block calls
   (`collectTargetOf`/`lowerCollectBlockW`/`pushBlockArgW`, the
   `collect`/`childSink` builder state, `checkChildReceiverW`/
   `lowerAddChildW`, `lowerStmtExprW` collect and child-sink
   arms, `lowerSpreadW`, and the collect-sink guards in
   return/break/continue/defer/throw plus the throwing
   call/constructor guards via `callThrowsOf`/`newThrowsOf`).
2. Statics (`collectStatics` in `lower.rnx`, `lowerVarStaticW`
   with a forced destination in `lowerVarInnerForced`, and the
   backing-slot arms of identifier assignment), tuple/range
   expressions, tuple `get`, multi-slot `bind_params`,
   tuple/range return values, tuple/range grouping in
   `callFnEx`, tuple/range interface dispatch
   (`lowerIfaceDispatchW`), tuple destructuring, the union
   array wrap and enum coercion arms of `coerceToSlot`
   (`wrapUnionArray` in `builder.rnx`), and the array element
   erase/box branches of `emitCopy`.
3. Array spread in literals (with the forced element hint,
   including the `Array<Any>` hint in `lowerValueArgInner` and
   `recordToStrW`), range index, range `stride`, and operator
   hooks (`op_add`/`op_sub`/`op_mul`/`op_div`, `op_neg`,
   `op_index`, `op_index_set`).
4. The GenRef-invalidation scan: the unrestricted scan is
   ported (`genrefScanUnrestricted` in `lower.rnx`). The
   restricted reachability pass for modules with a
   `Main`/`main` entry is not ported; those modules keep the
   fail-loud gate (evidence below).
5. `closureRetSeed` wiring: not landed. It does not fall out
   naturally: `closureHintFor` and friends were never ported,
   `ResolveRes` has no seed channel, and threading a seed
   through `solveGeneric`/`callFnEx` touches every call site
   that resolves arguments. The 8d empty-seed deviation stands
   unchanged.

Out, still failing loud with named E108 diagnostics (8f):
prelude-enum/vector/float-static/JSON method tables, thread/
pool/CPU/hardware/asm intrinsics, channel send, arena
construction, asm labels, macros (lowering-side forms),
incremental reuse, `lower_parallel`, the restricted GenRef
reachability scan, and the generic seed channel.

## Phase 8e results (switch expressions, trailing blocks, statics, tuples, spread/range/hooks, GenRef scan)

Landed, in land order: switch expressions (int/range/enum/Is
patterns, guards, block arms, exhaustiveness, scrutinee
retyping, and the arm-yield type check, sharing the statement
switch pattern machinery); trailing-block calls in both forms
(collection blocks with named slots and spread, and the legacy
child-sink form with explicit `addChild` statements allowed);
statics (persistent cells with init-flag slots allocated by a
`collectStatics` walk in declaration order, counted in
`Module.statics`, assignments writing through to the backing
slot); tuple/range values, tuple access, multi-slot parameters,
tuple/range returns, tuple/range call grouping, tuple/range
interface dispatch, and tuple destructuring (now reachable:
tuple literals, tuple/range parameters, and tuple/range call
results all produce `tuples`/`ranges` entries); the union array
wrap plus the union/enum coercion arms of `coerceToSlot` and
the float-array conversions in variable and assignment
positions; the `emitCopy` array element erase/box branches;
array spread in literals; range indexing on arrays and strings;
range `stride`; operator hooks for `+`/`-`/`*`/`/` on objects,
unary `-`, `op_index`, and `op_index_set`; and the unrestricted
GenRef-invalidation scan.

Deferred whole, failing loud with named E108 diagnostics: the
8f list above. Two boundary calls, with evidence: the
restricted GenRef scan stays gated because the reachability
pass (live sets computed by walking call targets, `Dyn`
suffix matches, closure/thread/pool function references, and
class-method closure over parents and interfaces) is a second
large scan whose extractors do not exist yet; forcing it would
risk silent dtor differences in every entry-point module to
land one fixture shape. The unrestricted scan (modules with no
`Main`/`main`) is landed and byte-verified. The
`closureRetSeed` wiring stays unwired for the reasons in the
boundary section; a generic call whose type parameter is
inferable only from a closure argument's return still fails
loud with the Rust "cannot infer type parameter" diagnostic.

Equivalence: fixtures f31_switchexpr, f32_trailing,
f33_statics, f34_tuples, f35_spread_range_op, f36_unionarray,
f37_emitcopy_arrays, f38_genref, and f39_genref_erased are
byte-identical against the Rust oracle, as are the error
fixtures e14_collect_return, e15_switchyield, e16_static_tuple,
and e17_collect_throws. e18_genref_entry differs by design:
the oracle lowers it (Widget3's dtor invalidates); the rnx
side fails loud at the restricted-scan gate. All 8b-8d
fixtures (f01-f30, e01-e13, and the generated `biggen`) are
still byte-identical; the comparison is against the 8d oracle
dump directory file by file. Oracle dumps are under
`/tmp/opencode/8e-rust`, rnx dumps under `/tmp/opencode/8e-rnx`,
fixture sources under `/tmp/opencode/8e-fixtures`. Several
Rust `lower.rs` tests are covered here in dump form (the
collection-block, child-block, spread, and static-let tests
map to f32/f33; the GenRef dtor tests map to f38/f39);
the dump comparison checks every instruction, block, and
local, which is strictly stronger than those tests'
inspect-and-count assertions. Shapes from those tests that
stay deferred are the throwing-call-in-collection-block
rejections beyond the two error fixtures above and the
interface/extension throwing-call variants (the guards are
ported; only the fixture coverage is thinner).

Perf (lower plus dump, 10 iterations, identical 1,666,910-byte
dumps on both sides): Rust oracle 23 ms, rnx (JIT, gated
`perfEvidence` test) 396-473 ms across runs, about 17-20x
slower, in line with the 8d baseline (about 16x); the spread
is run-to-run noise on this machine.

Deviations specific to 8e: trailing-block collection calls
synthesize `CallArg` values naming the `$headN`/`$blockN`
locals instead of carrying `ReadyArg` values through an
`ArgList` trait; the lowering is a lookup either way and the
dumps are byte-identical, but argument re-lowering in
`resolveCallArgs` sees synthesized identifiers rather than
the original expressions (observable only if a head argument
expression's re-lowering would emit instructions, which the
Rust `ReadyArg` path also avoids by construction).
`moduleHasGenRef` now also scans statics, interface methods,
foreign signatures, and function params/returns, so the gate
triggers on GenRef mentions the 8b check missed; modules
gated on those mentions previously lowered with a wrong
(incomplete) invalidation set. The restricted-scan gate
message now reads phase 8e; the builder deferred message for
all remaining forms also moved from phase 8d to phase 8e (no
byte-verified fixture dump contains either string).

New stage-0 findings: a `switch` over `callee.node` extracted
from a `Spanned<CallArg>`-style payload fails with "payload of
non-enum" exactly like the earlier extractions; the affected
dispatch (`isExplicitChildAttachW`) goes through
`attachMemberCheckW`, which takes the callee `Expr` as a
parameter. `lowerExtCall` takes `Array<CallArg>`, not the
spanned-expression list the Rust `ArgList` trait accepts, so
the operator-hook extension path converts. The builder's
`arrayBoxedElem` missed `String` (Rust includes it); the
`emitCopy` erase branch and ternary fixture exposed it, and
the predicate now matches Rust. `rnx fmt --check` flagged
only the new `bindParams` branch indentation in
`walker.rnx`; the formatter was applied to that file and the
result re-verified byte-identical.

## Survey of the remaining defer sites (phase 8f, recorded before coding)

Defer sites at HEAD `ecc4800`, cross-checked against the 8e out-list
and `grep "deferred"` in `walker.rnx`/`builder.rnx`/`lower.rnx`:

- Method-table dispatch in `lowerCallMember` (root-name statics) and
  the instance branches: `Thread`/`std.sync.Thread` spawn,
  `ThreadPool.new`/`byId`, `CPU.has`, hardware statics
  (`Interrupts`, `Asm`, `X86Asm`, `A64Asm`, `Ports`, `SysRegs`,
  `Msrs`, `Cpuid`, `Paging`, `Cache`), `Pointer.fromAddress`,
  `Vec4f`/`Vec4i.splat`, `Float`/`Float64`/`Float32` statics,
  `JSON.parse<T>`/`decode<T>`, pool methods, pointer methods,
  channel `send`, vector methods, prelude `Result` methods
  (enum-typed and `Any`-typed receivers), primitive methods
  (`toString`/`toBits`), thread `join` on `Int`, task `join` on
  `Pointer`.
- `lower/calls/intrinsics.rs` tables behind those sites:
  `lower_float_static`, `lower_vec_static`, `lower_pointer_method`,
  `lower_pointer_from_address`, `lower_prim_method`,
  `lower_prelude_enum_method`, `lower_thread`, `lower_pool_init`,
  `lower_cpu`, `lower_hw`, `lower_pool_method`,
  `lower_channel_send`, `lower_json_parse_typed`, and
  `lower_vec_method` in `lower/mod.rs`. `lower_handle_result`
  lives in `lower/expr.rs`. `lower_asm_table` (with
  `crate::asm_table::lookup_all` form selection and the
  tracked-register helpers) sits behind `X86Asm`/`A64Asm`.
- Arena construction: `lower_stmt_arena_block` in `stmt.rs` plus
  `emit_arena_exit` call sites woven through return, break,
  continue, throw, and try paths, `ObjNewArena` tracking in
  `lower_construct`, and the escape check.
- Macros lowering-side: `lower_macro` (`Assert!`, `PanicIf!`,
  `StaticAssert!`, `CompTime!`, `EmbedBytes!`, `vec!`, macro-fn
  synthetic calls) behind the `Macro` expression defer, and the
  naked-function `label(...)` ident-call defer.
- Attempts from 8e: the restricted GenRef reachability scan
  (`genref_invalidate_classes`, entry-point branch) and the
  generic seed channel (`resolve_call_args` seed,
  `closure_hint_for`, `erases_generic_ret`, `closure_ret_seed`
  wiring into `solve_generic`).

## Phase 8f boundary

In, in land order (top-down, byte-verified per area, whole areas
deferred rather than half-ported):

1. Method tables: vector statics and methods, float statics,
   primitive methods, pointer methods and `fromAddress`, JSON
   typed parse, and the prelude-enum (`Result`) table. For the
   prelude table the single-file harness cannot spell
   `std.prelude.Result`, so both sides rename the fixture's
   `Result` enum declaration to `std.prelude.Result` before
   lowering (the oracle via an env-gated decl rename, the rnx
   harness via a decl rebuild in `lowering_evidence.rnx`); the
   dumps then compare byte for byte.
2. Runtime-facing intrinsics: thread spawn (plain and
   `std.sync.Thread`-wrapped), pool init and methods, `CPU.has`,
   the non-asm hardware tables, channel send, and thread/task
   join through `lower_handle_result`.
3. Asm labels (`label(...)` in naked functions, with duplicate
   and invalid-name checks and finish-time unknown-label
   validation) and the lowering-side macro forms (`Assert!`,
   `PanicIf!`, `CompTime!`, `EmbedBytes!`), plus the full
   `X86Asm`/`A64Asm` form table (`lower_asm_table` with embedded
   operand-kind table generated from `asm_table.rs`).
4. Attempts, landed only if byte-exact: the restricted GenRef
   reachability scan (retires the `e18_genref_entry` gate) and
   the generic seed channel (`closureHintFor` +
   `ResolveRes.seed` + `solveGeneric` seed, with
   `erasesGenericRet` wired through the builder override).

Out, still failing loud with named E108 diagnostics (9x):
arena blocks and arena construction (the exit calls are woven
into return/break/continue/throw/try paths and constructor
tracking, so the statement form alone would be a half-port),
`StaticAssert!` (needs the frontend const evaluator),
`vec!` (desugar rewrites it to an array literal before
lowering; the lowering-side arm is unreachable through the
harness pipeline), macro-fn synthetic calls, incremental
reuse, and `lower_parallel` (pipeline-level; nothing in the
landed areas makes it trivially byte-exact).

## Phase 8f results (method tables, runtime intrinsics, asm, seed channel, restricted GenRef scan)

Landed, in land order: `lowerVecStatic`/`lowerVecMethod`,
`lowerFloatStatic` (both widths), `lowerPrimMethod`,
`lowerPointerMethod`/`lowerPointerFromAddress`,
`lowerJsonParseTyped`, `lowerThread` (bare-function and closure
forms, plus `std.sync.Thread` handle wrapping),
`lowerPoolInit`/`lowerPoolMethod`/`poolTaskTarget`,
`lowerCpu` (feature table embedded from
`frontend::runtime::CPU_FEATURES`), `lowerHw` for
Interrupts/Asm/Ports/SysRegs/Msrs/Cpuid/Paging/Cache,
`lowerChannelSend`, `lowerHandleResult` for thread and task
joins, `lowerPreludeEnumMethod` (`isOk`/`isErr`/`unwrap`/
`unwrapOr`/`map`, with `payloadTypeOf`/`paramPayloadTypeOf`/
`shiftedResultChainOf`/`noteExtractedW` ported from
`intrinsics.rs` and `mod.rs`), `lowerAsmLabel` with builder
label-ref validation at `finish`, `lowerMacroExpr` for
`Assert!`/`PanicIf!`/`CompTime!`/`EmbedBytes!`,
`lowerAsmTable` with `asmFormsOf` form selection over the
embedded kinds table and the tracked-register helpers, the
restricted GenRef reachability scan (`genrefScanRestricted`
with a `ReachScan` extractor, live-set worklist over call,
closure, spawn, construction, static, cast, and asm-sym
edges), and the generic seed channel (`closureHintForW`,
`erasesGenericRetW`, `seedForClosureArg`, `ResolveRes.seed`
threaded through `callFnExSeed`/`callFnPlainSeed` at the
resolve-args call sites).

Equivalence: fixtures f40_vecfloat, f41_pointer,
f42_threadpool, f43_hw, f44_prelude, f45_json, f46_macro_label,
f47_seed, f48_asm, f49_asm_a64, and error fixtures
e19_float_static, e20_vec_splat, e21_cpu_unknown,
e22_pointer_unsafe, e23_thread_bad, e24_prelude_unknown,
e25_json_notarg, e26_channel_bad, e27_hw_unknown,
e28_asm_label_dup, e29_macro_unknown, e30_extseed,
e31_asm_noform, e32_asm_label, e33_asm_sym are byte-identical
against the Rust oracle. `e18_genref_entry` graduates from
kind 2 (deferred) to kind 0 (identical) now that the
restricted scan is landed. All 8b-8e fixtures (f01-f39,
e01-e17, and the generated `biggen`) remain byte-identical;
the comparison re-ran the oracle over every prior fixture
file (excluding `probe_genref.rnx` and 8d's `f25_trailing.rnx`,
which panic the oracle desugar assert and are not harness
fixtures). Oracle dumps are under `target/8f-out/rust` and
`target/8f-out/rust-all`, rnx dumps under `target/8f-out/rnx2`,
fixture sources under `target/8f-out/fixtures` (the `/tmp`
tmpfs hit its quota mid-phase, so the 8f evidence tree lives
on disk in the repo target directory instead of
`/tmp/opencode/8f-*`). The oracle binary from 8b was rebuilt
once with an env-gated `RNX8F_RENAME_RESULT` decl rename for
the prelude fixture.

Perf (lower plus dump, 10 iterations, identical 1,666,910-byte
dumps on both sides): Rust oracle 23-27 ms, rnx (JIT, gated
`perfEvidence` test) 402 ms, about 16x slower, in line with
the 8e baseline (about 17-20x).

Deviations specific to 8f: `ThreadSpawn`/`PoolSubmit`/
`PoolParallelFor` `Int?` payloads are passed directly at
construction (an `Int?` local round-trip reads garbage in
the JIT, the known pitfall); dump renders the `usize::MAX`
function sentinel (`-1` in rnx) as `18446744073709551615` to
match the oracle text. Synthetic `ClosureNew` emissions for
thread spawn and interrupt registration mark their targets
`isClosure` directly, mirroring the Rust backend marking.
The seed channel does not cover the extension fast path
(`lower_call_member` positional-ext hint subst): the oracle
also fails to infer there (see `e30_extseed`, identical error
on both sides), and the closure-param hint subst for
extensions (`ext_closure_hint`) remains unported as a
pre-existing 8c gap. `PanicIf!` with a message argument
emits no copy in this port because the macro-arg lowering
already produces the oracle's `Copy`. Arena blocks stay
deferred whole (see the boundary note).

New stage-0 findings: `guard` cannot be a local variable
name (parser keyword); `Array.pop()` on the reachability
worklist returned garbage indices and panicked, so the
worklist truncates by rebuild instead; `Instr.Neg` binds 4
payloads and `ArraySet` 6 in the rnx IR (patterns in new
extractors must match); a `switch` over an `InterpPart`
extracted from an array fails with "payload of non-enum"
(the usual param-typed helper pattern applies); the
prelude-rename harness transform works because the dump
prints the renamed enum name on both sides.

## Survey of the optimization passes (phase 8g, recorded before coding)

Dependency edges in the Rust crate at HEAD `b526721`, from the call
sites in `opt.rs` (the pipeline) and the pass files' imports:

- `opt.rs` runs, in order: `reach::shake_module_multi`, then per
  function `escape::optimize_stack_allocations_with_blocked`
  (blocked set from `escape::blocked_classes`), `sroa`, `accum`
  (with `licm` facts + `perflint` receipts), `licm`, `bce`,
  `arc_opt::eliminate_redundant_arc` (needs `licm::DominatorTree`
  via `CfgFacts`), `tco`, `temp_sweep`, then
  `escape::mark_local_arc`, then `perflint`. So `reach` runs
  before everything and feeds the rest by shrinking the module;
  `escape` runs twice (stack promotion early, ARC marking late);
  `arc_opt` is the only consumer of `DominatorTree::dominates`
  among the in-scope passes.
- `escape.rs` depends on `opt::{instr_dst, instr_reads,
  term_reads}` only. Its `fresh_array_roots` feeds `accum.rs` and
  `loopdep.rs`; its `is_trivial_dtor` feeds `sroa.rs`. Both
  consumers are deferred whole, so `freshArrayRoots` is ported as
  a leaf API and verified directly.
- `arc_opt.rs` depends on `opt::instr_dst` and
  `licm::DominatorTree` (only `dominates(0, bi)` and
  `compute_dominators`). No other licm surface is needed.
- `reach.rs` depends only on `instr.rs` (`type_key`, `fn_id`,
  `walk_instrs`).
- `codegen_hash.rs` depends only on `instr.rs` and `sha2`. Its
  sole consumer is the CLI build cache (`compiler/cli`), which
  compares `module_salt` and per-function `fn_hash` strings, so
  the values are the oracle: SHA-256 over a deterministic
  little-endian byte stream (domain byte 1 for `fn_hash`, 2 for
  `module_salt`, then every field in declaration order, maps in
  `BTreeMap` order).
- `asm_table.rs`: `lookup_all` is consumed by lowering (ported in
  8f over the embedded kinds table) and by the LLVM backend in
  `compiler/llvm` (outside this package). The singular `lookup`
  (first match) has no callers anywhere in `compiler/`. The
  `template` strings are consumed only by the LLVM backend's
  asm emission. No pass-facing surface remains for a lir pass:
  item 4 of the 8g boundary closes with no code.

## Phase 8g boundary

In, in land order (top-down, byte-verified per area, whole passes
deferred rather than half-ported):

1. `reach.rs` whole: `reachableSet`/`reachableSetMulti`/
   `shakeModule`/`shakeModuleMulti` in `reach.rnx`, plus the
   `ShakeStats` holder.
2. `escape.rs` whole API: `computeEscapeStates`, `markLocalArc`,
   `isTrivialDtor`, `blockedClasses`,
   `analyzeStackAllocations[WithBlocked]`, `applyStackAllocations`,
   `optimizeStackAllocations[WithBlocked]`, `freshArrayRoots` in
   `escape.rnx`; and `arc_opt.rs` whole API: `analyzeArc`,
   `applyArc`, `eliminateRedundantArc` in `redundant_arc.rnx`
   (named to sort after `builder.rnx`; see stage-0 findings),
   with the `licm.rs` dominator subset (`DominatorTree`,
   `computeDominators`) in `cfg.rnx`. The LICM pass itself stays
   deferred. `instr_dst` and a `callErrLocal` helper are added
   to `reads.rnx` (the `opt.rs` helpers `escape`/`arc_opt`
   actually call).
3. `codegen_hash.rs` whole: `fnHash` and `moduleSalt` in
   `codegen_hash.rnx`, accumulating the same byte stream and
   hashing once with the stdlib SHA-256 (`sha256Hex`).
4. `asm_table.rs` remainder: nothing to port (see survey).

Out, still failing loud where they were (9x), named whole:
`opt.rs` core pipeline and its passes (`sroa`, `licm` pass,
`bce`, `accum`, `tco`, `temp_sweep`, `loopdep`, `perflint` pass
logic, `parallel`).

Representation notes: sets are growing `Array<Bool>` flag arrays
indexed once per pass (no per-element map traffic); alias
`Option<Local>` slots are `Int` with -1 for none;
`computeEscapeStates` returns `Int` codes (-1 none, 0 NoEscape,
1 Escapes) and `analyzeArc` returns flag arrays, so no nullable
`Int` crosses a function boundary (existing stage-0 rule).
Dominator rows are `Array<Bool>` instead of bitsets, with the
same iterative intersection and the same unreachable-block
result (`{b}`). `ShakeStats` is a two-field class.

## Phase 8g results (reachability, escape + ARC, codegen hash)

Landed: `reach.rnx` (1437 lines incl. the 8a-style evidence
helpers), `escape.rnx` (2584), `cfg.rnx` (154),
`redundant_arc.rnx` (2066), `codegen_hash.rnx` (1399) with
`reads.rnx` gains (`instrDst`, `callErrLocal`). Tests:
`tests/pass_reach.rnx` (168), `tests/pass_escape.rnx` (443),
`tests/pass_arc.rnx` (390), `tests/pass_hash.rnx` (199),
`tests/pass_corpus.rnx` (158). The Rust `#[cfg(test)]` suites
for reach (5), escape (17) and arc_opt (4 tests + the
differential corpus counts) and codegen_hash (4) are ported
1:1 as always-on assertions, with the lowering-backed escape
tests (`returned_objnew`, `any_param_narrowing`, the fresh-array
source tests) covered in hand-built IR form here and in
lowered form by the corpus below.

Equivalence: gated dumps under `target/8g-out/` (`rnx-dumps/`
vs `rust-dumps/` from a purpose-built oracle in
`target/8g-out/oracle`, path dependencies on `compiler/lir` and
`compiler/frontend`, dump format mirrored from `dump.rnx`).
Byte-identical on both sides: the hand-built reach fixtures
(transitive, iface, value-call), the escape object fixture
(states line, after markLocalArc, after stack promotion), the
nine-case ARC corpus (before/after dumps and retain/release
counts), the hash fixture values (`fn_hash`/`module_salt`
strings over the kitchen module: every `Lit` kind incl. a
non-ASCII string and `UInt` max-bits, tuples, GenRef, pointer,
foreign, namespace consts, all index maps), and the lowered
corpus (f06 classes, f17 arrays/records, f23 closure, f40
vecfloat, f42 threadpool) run through lower + shake + escape
promotion + markLocalArc + ARC elision with dump, salt,
per-function hashes and verify output compared at every stage.
The generated 200-function biggen module is also identical
after the full pass sequence. `rnx test --project lir` passes
(40 tests: 8 pre-existing + 32 new).

Perf (passes only, largest fixture = generated 200-function
module, 10 iterations, lowering/clone outside the timer, dump
outside): Rust oracle 278-573 µs total, rnx (JIT, gated
`passPerfEvidence`) 12 ms total, roughly 25-40x slower, in line
with the 16x lowering baseline order (the pass sequence here is
dominated by per-function analyses over 200 small functions).

Deviations specific to 8g: `verifyParallel`-style shortcuts are
not needed; `analyzeArc` returns a flag array instead of a
`BTreeSet<Local>` and `computeEscapeStates` returns `Int` codes
instead of `Option<EscapeState>` (see representation notes).
Optional-local hashing follows the sentinel-first rule:
`CallData.err` uses the 8d `errSentinel` mirror, and
class/enum deinit/dtor/parent resolve through the sentinel
fields first, so lowering-produced modules hash correctly; a
constructor-set optional local with value 0 (e.g. a
hand-built `ThreadSpawn` closure local 0) still reads back as
absent under the known JIT `Int?` pitfall and would hash as
`None` where Rust hashes `Some(0)`. No fixture exercises that
shape (the 8a evidence avoids it the same way), and emitting a
wrong hash silently is avoided by keeping the limitation
documented rather than guessed at. `DominatorTree` rows are
`Bool` sets (see above).

New stage-0 findings: a `.rnx` file that sorts before
`builder.rnx` alphabetically and imports from `./instr`
breaks JIT-subset resolution (`unresolved field in
state.LowerState.init`) for the whole package, even when the
file is a one-function stub; the ARC file is therefore named
`redundant_arc.rnx`. Stacked switch cases do not share a body:
each case needs its own statements ending in `pass;`/`return;`,
including single-line cases, and a body shared by a stacked
group silently applies only to the last case (this broke the
ARC barrier clear-all group until it was rewritten as a
value-returning kind helper). Switches inside loops over
instructions, and nested switches binding payloads, trip
`jit subset: mixed object copy` in the JIT; the affected
disatches were reshaped to `instrTag` integer dispatch plus
per-instruction helpers that take the instruction as a
parameter, the same pattern as earlier phases. `var` is not a
declaration keyword in rnx (use `let`); module-level functions
exported through `lib.rnx` are plain `fn`, since `export fn`
requires C-ABI signatures; an `Int?` local passed into the
`PoolSubmit` constructor reads back garbage in the test
harness, while the literal passed directly at construction is
correct (the 8f ThreadSpawn finding, reconfirmed).

## Survey of the loop passes (phase 8h, recorded before coding)

Dependency edges in the Rust crate at HEAD `3d9afad`, from the call
sites in `opt.rs` and the pass files' imports:

- `loopdep.rs` is not standalone. It consumes the BCE analysis core
  (`AffineForm`, `AliasClasses`, `CleanCache`, `CountedLoop`,
  `DefMap`, `analyze_counted_with_defmap`, `external_pred_single`,
  `idx_affine_with_defmap`, `iv_range`, `loop_latches_count`,
  `nest_has_exits_slice`, all from `bce.rs`) plus `licm`'s
  `BlockSet`/`DominatorTree`/`find_natural_loops`, and
  `escape::fresh_array_roots` (landed in 8g). `accum.rs` is the
  downstream consumer of `loopdep::analyze_function_with_facts`.
- `licm.rs` needs more than the 8g dominator subset: `find_natural_loops`
  (needs `BlockSet`), `CfgFacts` (dom + loops + edges, reused by
  `opt.rs` across `accum`/`licm`/`bce`/`arc_opt`), and
  `opt::rewrite_target`. The pass itself depends only on
  `instr_dst`/`instr_reads`/`term_reads` (landed in `reads.rnx`).
- `sroa.rs` is standalone given `reads.rnx` plus
  `escape::is_trivial_dtor`. Its `sroa_blocked_classes` is the same
  predicate as 8g's `blockedClasses`, so the port reuses that.
- `bce.rs` splits cleanly into an analysis core (lines 1 across
  1637: `DefMap`, `AliasClasses`, `CleanCache`, header/increment
  recognition, `CountedLoop`, `AffineForm`) and the transforms
  (`elide_loop`, `elide_affine_loops`, loop versioning,
  `nonnull_locals`, exact-count loops, `index_stride_facts`, the
  remaining roughly 2300 lines plus their tests). `loopdep` needs
  only the core; `accum` additionally needs the exact-count and
  index-stride analysis APIs, which stay with the transforms slice.

## Phase 8h boundary

In, landed byte-verified (the preference order inverted by the
survey: the CFG infrastructure and BCE analysis core land first,
because `loopdep` cannot land without them):

1. `cfg.rnx` extension: `BlockSet`, `NaturalLoop`, `termTargets`,
   `findNaturalLoops`, `rewriteTermTarget` (from `opt.rs`),
   `CfgFacts`/`CfgSlot`/`computeCfgFacts`/`ensureCfgFacts`.
2. `licm.rs` whole pass in `licm.rnx` (`loopInvariantCodeMotion`,
   `loopInvariantCodeMotionWithFacts`, `provenNonzeroLocals`):
   candidate marking over `Array<Bool>` rows, worklist as flattened
   pair arrays (no `pop()`), per-instruction extractor helpers.
3. The BCE analysis core in `loopcore.rnx`: `DefMap`, `AliasClasses`,
   `CleanCache` (with the slow-path query), `headerCheck`/
   `headerCheckRotated`, `resolveInit`, `incrementAt`/`incrementOk`,
   `resolveLen`, `externalPreds`/`externalPredSingle`, `constOf`/
   `constBoundOf`, `initShape`, `CountedLoop` recognition,
   `ivRange`, `AffineForm` (add/sub/scale) and `idxAffine`.
4. `loopdep.rs` whole in `loopdep.rnx` (`analyzeLoopDependences`,
   `analyzeLoopDependencesWithFacts`, `permutationValid`,
   `interchangeValid`, plus the deterministic `nestFactsText` /
   `analyzeLoopDependencesText` dump surface that defines the
   byte-equivalence oracle for the analysis-only output).
5. `sroa.rs` whole in `sroa.rnx` (`scalarReplaceAggregates`,
   `scalarReplaceAggregatesP`, `sroaBlockedClasses`).

Out, deferred whole to later 8x slices, named: the BCE transforms
(`elide_loop`, `elide_affine_loops`, `version_counted_loops` and the
versioning machinery, `nonnull_locals`, `exact_count_loops`,
`index_stride_facts`, and with them `idx_interval_d`), `opt.rs`
driver/core transforms, `accum`, `tco`, `temp_sweep`, `perflint`
logic, `parallel`. The BCE transform deferral is deliberate, not a
size fallback: the core is the shared substrate `loopdep` (and
later `accum`) consumes, while the transforms mutate IR through
versioning clones and exit-block rewriting, which is a slice of its
own. `idx_interval_d` goes with `elide_affine_loops`, its only
consumer.

Representation notes: bitsets are `Array<Bool>` flag rows grown on
demand; `BlockSet` additionally carries a count for `len()` parity
with the Rust sort keys. Sets of locals in `sroa` facts are flag
rows indexed once per pass. Alias parents are `Int` with -1 for
none. `i128` ranges and affine coefficients ride in rnx `Int`
(i64); the Rust checked `i128` arithmetic becomes plain `Int`
arithmetic (values here are loop indices and bounds). `DefMap`
stores block/instruction indices in parallel rows; the Rust
`usize::MAX` terminator index for `BrErr` catch binds is the
`DEF_TERM` sentinel. `AliasClasses.aliasMembers` returns an empty
array for out-of-range locals instead of `Option` (no landed
consumer needs the distinction). `CfgFacts` is held in a `CfgSlot`
holder with a `has` flag instead of `Option<CfgFacts>`.

## Phase 8h results (licm, BCE analysis core, loopdep, sroa)

Landed: `cfg.rnx` (465 lines, up from 154), `licm.rnx` (1582),
`loopcore.rnx` (2717), `loopdep.rnx` (1218), `sroa.rnx` (2162),
`reads.rnx` gains (`instrDsts` from `opt.rs`, and the `callReads`
args fix below), `lib.rnx` exports for all of the above. Tests:
`tests/pass_licm.rnx` (164), `tests/pass_sroa.rnx` (210),
`tests/pass_loopdep.rnx` (260), `tests/pass_loop_corpus.rnx` (122).
The Rust `#[cfg(test)]` suites are ported 1:1 as always-on tests:
licm (4: back-edge loop, hoisted add, guarded div kept, heap copy
kept), sroa (5: decompose, call-arg disqualifies, ref fields
disqualify, u64/i8 decompose, scalar-subset split), loopdep (9:
matmul kernel, non-affine, call-in-body, carried C subscript,
float reduction, 4-deep nest, pair cap, gcd parity, Banerjee
range, plus analysis purity), and the two `header_check` tests
from `bce.rs` (detects, rejects-missing). `loopdepCallInBody`
substitutes a `sink(s)` call for the Rust fixture's `println!`
macro call, which the single-file harness cannot spell; the ban
trigger (a `Call` in the loop union) is identical.

Equivalence: gated dumps under `target/8h-out/` (`rnx-dumps/` vs
`rust-dumps/` from a purpose-built oracle in `target/8h-out/oracle`,
path dependencies on `compiler/lir` and `compiler/frontend`). All
18 dump files are byte-identical: the hand-built licm fixtures
(add/div/heap, before + after + verify), the hand-built sroa
variants (base/call/ref/u64/split, same stages), the loopdep
analysis texts for the seven lowered fixtures, and the lowered
corpus stages (`corpus_licm_invariant`, `corpus_licm_matmul` through
licm; `corpus_sroa_pair` through escape promotion then sroa, with
verify output compared at every stage). `rnx test --project lir`
passes (66 tests: 40 prior + 26 new). The 8g gated harness was
re-run against the 8g oracle dumps after the `reads.rnx` changes
below and is still byte-identical on every non-perf file.

Perf (passes only, largest fixture = lowered 3-deep matmul `Main`,
10 iterations, lowering/clone outside the timer, dump outside):
Rust oracle 340-526 us total, rnx (JIT, gated `loopPerfEvidence`)
12-17 ms total, roughly 25-40x slower, in line with the 8g
25-40x baseline. The timed work per iteration is licm + sroa +
loopdep on the one function, on both sides.

Deviations specific to 8h: `sroaBlockedClasses` reuses 8g's
`blockedClasses` (identical predicate; the Rust duplicate is not
ported twice). `sroaDeferBodyOf` returns the `deferBodyOf` copy
instead of a reference into the instruction (callers only read).
`LicmSitePairs` field is named `idxs` (the Rust `is` field name is
a keyword here). `callReads` in `reads.rnx` now pushes call args
after the receiver, matching `opt.rs` (`out.extend(args)`); the 8a
port omitted the args, which made the tuple-escape check and any
arg-sensitive consumer see a smaller read set than Rust's. The 8g
dumps are unchanged by the fix (verified above), but `verify` on
modules with tuple values flowing into call arguments now matches
the oracle where it previously could not. `analyzeNest` follows
Rust's early-null order exactly, including the Rust quirk that
`licm` creates the preheader block before discovering there are no
candidates.

New stage-0 findings: statement switches must be exhaustive in this
checker, including inside single-purpose extractor helpers (a
one-case `switch` over `Instr` is rejected as non-exhaustive); the
landed files' exhaustive style is required, which makes extractor
helpers verbose (generated case lists copied from the `instrTag`
table). A 68-case switch returning `Array<Instr>` tripped an
`array element type mismatch` error with a misattributed location
in an unrelated package file; routing that helper through
`instrTag`/`deferBodyOf` avoided it. A stray `pass;` after a
`return;` is flagged unreachable, also with a misattributed
location (it pointed into `escape.rnx`). `ArraySet` has no dst
payload: the fields are `(span, arr, index, value, elem_size,
unchecked)`, so patterns written dst-first bind `arr` to the index
and silently misbehave (this broke `ldAccessOf` until fixed; the
checker does not catch the type-mismatched bindings because the
slots are all `Int`). Bare `return [];` is rejected where the
element type matters; typed empty-array helpers are the workaround.
`is`, `from`, and `guard` remain unusable as identifiers.

## Survey of the BCE transforms and accum (phase 8i, recorded before coding)

Dependency edges in the Rust crate at HEAD `1953d9b`, from the call
sites in `opt.rs` and the pass files' imports:

- `bce.rs` transforms sit on the 8h analysis core (`loopcore.rnx`)
  plus `licm` facts (`DominatorTree`, `find_natural_loops`,
  `CfgFacts` slot) and `escape`'s alias classes. Entry points the
  `opt.rs` driver calls: `eliminate_bounds_checks` (`elide_loop`
  plus `elide_affine_loops`, the latter consuming `idx_interval_d`)
  and `version_counted_loops_tracked_with_facts` (returns the
  versioned header spans `opt.rs` turns into receipts). `nonnull_locals`,
  `exact_count_loops[_with_dom]`, and `index_stride_facts` /
  `index_unit_stride[_with_facts]` are analysis APIs with no driver
  call site in this slice; `accum` consumes the exact-count and
  interval APIs.
- `accum.rs` consumes only landed surfaces plus one unlanded one:
  BCE core (`AffineForm`, `AliasClasses`, `CountedLoop`, `DefMap`,
  `all_defs`, `analyze_counted`, `external_preds`, `idx_affine`,
  `loop_latches`, `nest_has_exits`), BCE transforms
  (`idx_interval_d`, `exact_count_loops[_with_dom]`), `licm` facts,
  `escape::fresh_array_roots` (8g), `loopdep::analyze_function_with_facts`
  (8h, as `analyzeLoopDependencesWithFacts`), and the read helpers.
  The one unlanded edge is `perflint::subscript_missed`, called from
  `accumulate_interchange_tracked_with_dom` only to fill the
  missed-reason return channel when no candidate matches (the
  Alias/CostGate/ZeroInit reasons are computed inside `accum`
  itself). The transforms are three rewrite shapes (`apply_v1`,
  slab via `apply_slab_inner`, peel via `apply_peel_inner`) over a
  shared all-variant `remap_instr` clone, snapshot/restore on
  check failure, and `check_v1`/`check_peel` verification against
  exact-count pairs and loopdep facts.
- `tco.rs` (292 lines) depends only on `instr_dst`-free plumbing
  plus `opt::rewrite_target` (landed in `cfg.rnx` as
  `rewriteTermTarget`): eligible-body scan, self tail sites in
  return position, header synthesis from block 0, temp-copy
  rewriting.

## Phase 8i boundary

In, landed byte-verified (preference order, top-down):

1. `loopbce.rnx`: the whole transform half of `bce.rs` on
   `loopcore.rnx` — `idxIntervalD`, `elideLoop` +
   `elideAffineLoops` + `eliminateBoundsChecks` (with
   `callPassesArray` over direct instrs and
   `versionCallPassesArray` over the Defer-flattened walk, matching
   the two distinct Rust walks), loop versioning
   (`analyzeVersionable`, `versionOne`,
   `versionCountedLoopsTrackedWithFacts` returning header spans),
   `nonnullLocals`, exact-count loops (`analyzeExact`,
   `exactCountLoops[WithDom]`), and index-stride facts
   (`IndexStrideFacts`, `indexUnitStride[WithFacts]`).
2. `looptco.rnx`: `tco.rs` whole (`optimizeTailCalls`).

Out, deferred whole to later 8x slices, named: `accum.rs` (see
below), `opt.rs` driver/core transforms and pipeline assembly,
`temp_sweep.rs`, `perflint.rs` logic, `parallel.rs`.

The `accum` deferral is deliberate, not a size fallback. Every
dependency edge is landed except the perflint missed channel, and
the transform itself (candidate search, gates, and the
v1/slab/peel rewrites over an all-variant instruction remap with
snapshot restore) is a second slice of pass machinery. Landing the
analysis half (`countedFacts`, `findCandidate`, `matchFires`)
without the rewrites, or the rewrites with a stubbed missed
channel in the tracked entry point the driver consumes, would be
a half-port. The next slice should land it whole, and must name
the file to sort after `builder.rnx` (for example `loopaccum.rnx`)
for the stage-0 reason recorded in 8g.

## Phase 8i results (BCE transforms, TCO)

Landed: `loopbce.rnx` (4576 lines), `looptco.rnx` (536),
`lib.rnx` exports for both. Tests: `tests/pass_bce.rnx` (1076),
`tests/pass_tco.rnx` (116). The Rust `#[cfg(test)]` suites are
ported 1:1 as always-on tests: bce elision (const-bound, nested
offset, affine, push-keeps, conditional-keeps, len-bound,
mul-const, param-bound-keeps), versioning (param versions with
checked fallback, guard counts, skips push/conditional/multi-array/
continue-increment/brerr, nested inner, early break, guard
continue, multi-exit, early return, param-affine inner, strided-iv
stays checked, fib shape, binary-trees shape, strided header,
hand-built switch exit), nonnull (2), exact-count (6), and tco
(2: rewrite, non-tail preserved). That is 39 new tests; the suite
is 105 passing (66 prior + 39).

Equivalence: gated dumps under `target/8i-out/` (`rnx-dumps/` vs
`rust-dumps/` from a purpose-built oracle in `target/8i-out/oracle`,
path dependencies on `compiler/lir` and `compiler/frontend`). All
21 dump files are byte-identical: seven elision fixtures, six
versioning fixtures (stage0 lowered, after versioning, after
elision, verify at every stage), the hand-built switch-exit and
BrErr versioning fixtures, the nonnull bitsets, the exact-count
tables, the index-stride true-row table over the matmul fixture,
and the hand-built TCO sum function. The 8g and 8h gated harnesses
were re-run against their oracle dumps and are still
byte-identical on every non-perf file.

Perf (passes only, largest fixture = lowered 3-deep matmul
`Main`, 10 iterations, lowering/clone outside the timer, dump
outside): Rust oracle 135 us total, rnx (JIT, gated
`bcePerfEvidence`) 6-9 ms across runs (whole-millisecond
measurement), roughly 45-65x slower. The timed work per iteration
is versioning plus bounds-check elimination on the one function,
on both sides. This is above the 8g/8h 25-40x band; the dominant
cost there is the versioning candidate scan rebuilding defmaps
and alias classes per round.

Deviations specific to 8i: `versionOne` failure paths preserve
Rust's partial mutation exactly (the five guard locals are pushed
before the clone loop, so a failed clone leaves them in
`locals`), including the pred-term check after cloning.
`VersionCandidate` carries the access triples and guard bases in
parallel arrays instead of tuples. The stride dump surface prints
only true `indexUnitStride` rows (`b,ii,iv,true`) because
`CountedLoop` fields are crate-private in Rust and an external
oracle cannot enumerate counted IVs; the rnx side scans all locals
the same way over the public API. `accum` is deferred whole (see
the boundary note); no accum entry point exists in this package.

New stage-0 findings: `init` cannot be used as a field or
parameter name in expression position (the parser reads it as the
Init token; holders use `initVal`). In string literals `\}` is a
bad escape while `\{` is accepted: sources use `\{` for open
braces and plain `}` for close. `ArithOp` has eleven variants
(`BitXor` included); an opcode table missing it reports a
non-exhaustive switch misattributed to an unrelated package file
(`parser/astdump.rnx`), the known misattribution pattern. A
`while true` loop whose only returns are inside the loop trips
an internal compiler error ("can reach the end without returning
a value"); bounded guard-counter loops are the workaround. New
files `loopbce.rnx` and `looptco.rnx` sort after `builder.rnx`
and import `./instr` cleanly, confirming the 8g sort rule.

## Survey of perflint, accum, and temp_sweep (phase 8j, recorded before coding)

Dependency edges in the Rust crate at HEAD `9990a02`, from the call
sites in `opt.rs` and the pass files' imports:

- `perflint.rs` (1956 lines) public surface: `lint_module`,
  `lint_module_with_cache`, `lint_module_with_cache_gated`,
  `to_diagnostics`, plus the descriptor types `instr.rnx` already
  stores from 8a (`ReceiptKind`, `TransformReceipt`, `PerfCode`,
  `MissedReason`, `MissedReduction`, `PerfLint`). The one
  crate-private entry, `subscript_missed`, is consumed only by
  accum's tracked entry point to fill the missed channel when no
  candidate matches. Perflint in turn consumes accum's
  crate-private `LoopFacts` triples for `subscript_missed` (via
  `role_skeleton`/`check_roles`) and the plain constant
  `accum::MIN_ACCUM_TRIP` (16) for the P201 gate, the P202 scan
  thresholds, and the P203 gates. The search scan itself needs
  only landed surfaces: `licm` facts (`CfgFacts`), the BCE counted
  core and `idx_affine`, and the read helpers. So perflint cannot
  land whole before accum's `LoopFacts`, and accum cannot land
  its tracked entry point without perflint's missed channel. The
  8i boundary call deferred accum for exactly this edge; 8j lands
  both in one slice.
- `accum.rs` (3576 lines) public surface: `match_fires` and
  `accumulate_interchange` (the tracked variants are
  `pub(crate)`, consumed by the `opt.rs` driver). Every substrate
  edge is landed: BCE core (`AffineForm` via `loopcore.rnx`),
  BCE transforms (`idx_interval_d`, `exact_count_loops[_with_dom]`
  in `loopbce.rnx`), `licm` facts, `escape::freshArrayRoots`
  (8g), and `loopdep::analyze_function_with_facts` (8h). The
  transforms are three rewrite shapes (`apply_v1`, slab via
  `apply_slab_inner`, peel via `apply_peel_inner`) over an
  all-variant `remap_instr` clone, with snapshot/restore on check
  failure (`check_v1`/`check_peel` against exact-count pairs and
  loopdep facts).
- `temp_sweep.rs` (3043 lines) has no `#[cfg(test)]` suite in the
  file at all. Its public surface (`sweep_temps`,
  `sweep_temps_inner[_with_facts]`, `release_old_sites`,
  `callee_may_consume`, `fresh_builtin`, `SweepShared`) is
  consumed only by the `opt.rs` driver
  (`SweepShared::from_parts` plus `sweep_temps_inner_with_facts`),
  and two crate-private helpers (`consuming_builtin`,
  `alias_root`) by `opt.rs` core transforms. The pass is a dense
  ownership lattice (`ReachingInfo` unique-reaching-def queries,
  the `OwnCat` meet/transfer analysis, dead-temp and overwrite
  release insertion) whose only byte oracle in Rust is the full
  opt pipeline. With the driver deferred whole (see below),
  there is no honest isolated equivalence surface for it in this
  slice: temp_sweep is deferred whole, with the driver.

## Phase 8j boundary

In, landed byte-verified (preference order, top-down):

1. `perflint.rnx`: `lintModule[WithCache][Gated]`,
   `toDiagnostics`, `subscriptMissed`, and the tracked accum
   wrapper `accumulateInterchangeTracked[WithDom]` (the one
   `subscript_missed` caller; lives here so the file import graph
   stays acyclic: `loopaccum.rnx` exposes the core tracked
   result plus the located nest triples).
2. `loopaccum.rnx` (named to sort after `builder.rnx` per 8i):
   accum whole - `countedFacts`/`LoopFacts`, candidate search
   (`findCandidate`), reduction shape, alias/zero/cost gates,
   `matchFires`, `accumulateInterchange[Core][WithDom]`, and the
   V1/slab/peel rewrites with snapshot restore.

Out, deferred whole to the last lir slice, named: `temp_sweep.rs`
(see the survey note), `opt.rs` driver/core transforms and
pipeline assembly (reach -> escape -> sroa -> accum/licm/bce ->
arc_opt -> tco -> temp_sweep -> markLocalArc -> perflint),
`parallel.rs`.

## Phase 8j results (perflint, accum)

Landed: `loopaccum.rnx` (5524 lines), `perflint.rnx` (2854),
`lib.rnx` exports for both. Tests: `tests/pass_accum.rnx` (582),
`tests/pass_perflint.rnx` (735). The Rust `#[cfg(test)]` suites
are ported as always-on tests with the adaptations below: accum
9 tests (fires on matmul-256, zero-filled V1, garbage peel,
aliased roots, non-target identical, V1/peel late-failure
restore, plus the gated evidence/perf tests), perflint 18 tests
plus 2 gated (matmul-256 P101-only, alias P201, garbage peel +
zero-init P201, small-trip costgate P201, subscript-role P201,
tiny silent, near-miss shapes silent, nested/str scan P202,
indexOf P202, concat/method P203, inner-alloc P203, P202/P203
near-miss silent, diagnostics warn codes, gated-scan-off,
versioned-loop P102, dead-function receipt coverage). The suite
is 134 passing (105 prior + 29 new).

Equivalence: gated dumps under `target/8j-out/` (`rnx-dumps2/` vs
`rust-dumps/` from a purpose-built oracle in
`target/8j-out/oracle`, path dependencies on `compiler/lir` and
`compiler/frontend`; the perflint oracle runs the full Rust
`optimize_lir` pipeline and dumps the module's receipts, missed
records, perf_lints, and diagnostics). All 19 compared dump
files are byte-identical: 4 accum cases (action line, before and
after dumps, verify output) and 15 perflint cases (receipts,
missed records, lints, diagnostics). `pf_inlineprobe` is
excluded from the oracle set by design: Rust drops `Fill` via
the opt.rs inliner (deferred whole with the driver), so the rnx
side keeps it; the rnx dump is still written for inspection.
The 8g gated harness was re-run against `target/8g-out/rust-dumps`
after the new files landed and is still byte-identical on every
non-perf file.

Perf (passes only, largest fixture = lowered matmul-256 `Main`,
10 iterations, lowering/clone outside the timer, dump outside):
accum - Rust oracle 2 ms total, rnx (JIT, gated
`accumPerfEvidence`) 46-112 ms across runs, roughly 25-50x
slower; perflint lint - Rust oracle under 1 ms (whole-ms
measurement), rnx (gated `perflintPerfEvidence`) 14-24 ms. The
accum figure is in the 8i BCE band (45-65x); perflint is dominated
by per-function `func_maps` rebuilds.

Deviations specific to 8j: `AccumTimes` fields are zero (`Duration`
budget fields have no rnx equivalent here; the Rust
`pass_time_stays_within_debug_budget` test becomes the gated
perf test). The tracked accum entry point is split across the
two files (core in `loopaccum.rnx`, missed-channel wrapper in
`perflint.rnx`) to avoid a circular file import; the public
`accumulateInterchange` discards the missed channel exactly as
Rust's does. `moved` locals ride in an `AcMoved` holder because
truncating a caller array is a JIT-subset failure (see below).
The perflint test harness (`optLike` in `pass_perflint.rnx`)
replicates the `opt.rs` record-building order with landed
passes (shake, escape promotion, sroa, accum tracked, licm,
BCE versioning/elision, arc_opt, tco, markLocalArc, then lint)
and omits the inliner and temp_sweep (both deferred with the
driver); the 15 oracle-compared fixtures are insensitive to
both. Test-source adaptations, all harness-side: the
matmul-256 fixture drops its `println!` checksum line (macro
lowering is outside the single-file harness; `return total`
keeps the checksum use), the concat fixtures return
`s.length()` instead of printing, and `NEST_CALL`'s
`println!("z:", z)` becomes a `sink(z)` call (same veto trigger
for the scan lint). Not ported from the Rust suites: the bench
corpus walks (`bench_corpus_fire_set_is_matmul_only`,
`corpus_receipt_note_audit`; bench sources need the module
graph and macro expansion the harness lacks), the
parallel-stream tests and timed-row/driver-gate tests
(`lint_stream_matches_across_jobs`, `perflint_row_present_and_bounded`,
`perf_scan_gate_in_opt_*`, `library_opt_skips_search_scan`;
driver deferred), and `receipt_spans_resolve_to_source_lines`
(covered in dump form by the oracle comparison, which checks
every span). The dead-function test asserts receipt coverage
for whichever functions survive the harness shake, since the
inliner that drops `Fill` in Rust is deferred.

New stage-0 findings: a `BrIf` pattern written `(_, tb, _, eb)`
binds the condition local as `tb` (the payload order is span,
cond, then, else) and silently computes empty predecessor sets;
this broke `fill_trip`'s then-pred check until the pattern was
rewritten `(_, _, tb, eb)`. `VecInsert` has five payloads in
both Rust and rnx (span, dst, vec, lane-as-u8, val; no kind) and
`ObjNewArena` has five (span, dst, arena, class, size); pattern
counts must come from the rnx enum, not memory. Assigning
`array.length = 0` to truncate a caller array fails JIT-subset
resolution (`unresolved field` in the owning function); holders
with an assignable array field are the workaround. Implicit-
fallthrough errors for many cases still misattribute to
`diagnostics/theme.rnx`, so counting them is the only signal.

## Survey of temp_sweep, the opt driver/inliner, and parallel (phase 8k, recorded before coding)

Dependency edges in the Rust crate at HEAD `961430e`, from the call
sites in `opt.rs` (the pipeline) and the pass files' imports:

- `temp_sweep.rs` (3043 lines, no `#[cfg(test)]` suite in the file)
  public surface: `SweepShared::from_parts` (classes, class index,
  functions; precomputes per-function return types, flat return
  lengths, method-self flags, may-consume flags, and the memoized
  `returns_fresh_orig` table), `sweep_temps` (module form),
  `sweep_temps_inner[_with_facts]` (the per-function sweep), and
  `release_old_sites` (the ownership-lattice result the LLVM backend
  consumes in `compiler/llvm/src/codegen/lower_fn.rs`, not the
  pipeline). The pipeline calls only `from_parts` plus
  `sweep_temps_inner_with_facts`. Crate-private edges consumed by
  `opt.rs`: `fresh_builtin` (the JSON/string/array builtin name
  table), `consuming_builtin`, `alias_root`, and
  `callee_may_consume` (the inliner's argument checks). Internally:
  `retain_borrowed_returns_shared`, the direct release insertion in
  `sweep_temps_inner_with_facts`, `release_dead_temps_shared`
  (copy-group liveness over eligible groups), and
  `release_overwrites_shared` (reaching-def sites through
  `ReachingInfo`/`unique_reaching_def`, loop innermost facts, and
  `chain_fresh`). The `OwnCat` lattice (`Top/Unsafe/Null/Immortal/
  Owned/SafeMix`, meet, transfer, `own_read_before_def`,
  `escaping_locals`) feeds only `release_old_sites`. temp_sweep has
  its own `term_reads` copy whose `Switch` arm reads only the
  scrutinee (the `opt.rs` one also reads `Is` sources); the port
  keeps the local copy. `rpo_order` is consumed from `opt.rs` by
  `release_old_sites`; in the port it lands in `cfg.rnx` next to
  `termTargets` so neither new file imports the other for it.
- `opt.rs` (4517 lines) splits into: the driver
  (`optimize_lir_impl`, order: shake multi, inliner, escape stack
  promotion with the blocked set, sroa, accum tracked with receipts
  and missed records, licm with facts, then per function BCE
  versioning with receipts, BCE elision, and ARC elision reusing
  the same facts, tco, the fixpoint core, fma reassociation gated
  on the loop facts, temp_sweep with a shared `SweepShared`,
  `mark_local_arc`, dead-function elimination multi, live-record
  retention, and perflint gated lint), the fixpoint core
  (`fixpoint_function` over fold-consts, fma synthesis, branch
  simplification, unreachable pruning, trampoline compaction, and
  dce, with the dirty-bit dependent matrix and the `MAX_PASSES`
  cap of 10), the const walk (`const_walk`/`fold_instr`/
  `track_const`/`arith_const` with checked arithmetic),
  `fma_reassoc_loops`, the inliner (`is_inline_candidate`,
  `remap_instr` over every variant, `shift_term`, callee summaries
  with slot/arg releasability, `splice_call`,
  `inline_call_sites` with the advisory growth budget),
  `eliminate_dead_functions[_multi]` (thin shake wrappers),
  `single_exit[_in_place]` (backend-consumed, LLVM), and
  `rpo_order` (backend- and temp_sweep-consumed). Timings ride in
  `OptTimings`; like accum's `AccumTimes`, duration fields have no
  rnx equivalent here and stay zero (the 8j precedent).
- `parallel.rs` (204 lines) is only a rayon pool cache (`pool_for`/
  `with_pool`, pub(crate)) plus tests. The parallel driver entry
  points live in `opt.rs` (`optimize_lir_parallel[_with_perf_scan]`,
  `optimize_lir_lib_parallel`, `optimize_lir_impl_parallel`): the
  parallel impl differs from sequential in shake form (single
  entry), arc handling (analyze all, then apply all), and dead
  elimination form (single entry), and Rust's own tests assert the
  outputs are identical to sequential for every job count. The
  port drops rayon (prior-slice precedent: `verifyParallel` runs
  sequentially) and ports the parallel impl literally as serial
  loops, so receipts and missed records keep the parallel impl's
  collection order. `lower_parallel` (`lower/parallel.rs`, named
  deferred whole since 8b) gets the same serial treatment: a
  `lowerParallel` delegation to `lowerModule` ignoring `jobs`,
  which is output-identical by the same argument.
- Test suites in these files: `opt.rs` has four `#[cfg(test)]`
  modules (the fixpoint/core suite at line 1347 with 10 tests
  including timing rows, dce/fma tests, and two pipeline tests;
  `dce_tests` at 3736 covering `eliminate_dead_functions` with 5
  tests; `single_exit_tests` with 3; `rpo_tests` with 2).
  `temp_sweep.rs` has none standalone (pipeline fixtures are its
  surface). `parallel.rs` has 5 tests (nested pool, parallel
  lower/opt/verify match sequential, and a timing test).

## Phase 8k boundary

In, in land order (the brief's preference order):

1. `tempsweep.rnx` (sorts after `builder.rnx`): `temp_sweep.rs`
   whole - `SweepShared`/`sweepSharedFromParts`, `freshBuiltin`,
   `consumingBuiltin`, `aliasRoot`, `calleeMayConsume`,
   `sweepTemps`, `sweepTempsInner[_WithFacts]`, and
   `releaseOldSites` with its `ReleaseOldRes` holder (the Rust
   tuple of maps/sets as parallel arrays). Bitsets ride as
   `Array<Bool>` flag rows (the 8g precedent); `OwnCat` rides as
   `Int` codes.
2. `optpipe.rnx` (sorts after `builder.rnx`): `opt.rs` driver and
   core - `OptTimings`, `optimizeLir[_Multi][Lib][Timed][WithPerfScan]`
   and the impl in exact Rust order over the landed passes, the
   fixpoint core (const walk, fma synthesis/reassoc, branch
   simplify, prune, compact, dce), the inliner whole
   (`isInlineCandidate`, `remapInstr`, `shiftTerm`,
   `inlineCallSites`, `spliceCall` with callee summaries),
   `eliminateDeadFunctions[Multi]`, `singleExit[InPlace]`, and
   `rpoOrder` in `cfg.rnx`. Internal fixpoint helpers are exported
   for the ported test suite (`fixpointFunction`,
   `fmaSynthesis`, `dce`, `fmaReassocLoops`).
3. `parpipe.rnx`: `parallel.rs` surface -
   `optimizeLirParallel[WithPerfScan]`, `optimizeLirLibParallel`
   (serial ports of the parallel impl), and `lowerParallel`
   (serial delegation, jobs ignored).

Out: nothing within `compiler/lir/src` if all of the above lands.
The timing-row and wall-clock assertions in the Rust opt suite
(`opt_rows_sum_to_pipeline_total`'s duration comparisons) and the
parallel timing test become gated perf evidence, following the
8j `AccumTimes` precedent. `lower_parallel`'s own parallel body
lowering (`lower/parallel.rs`) stays deferred whole behind the
serial delegation above.

## Phase 8k results (temp_sweep, opt driver/inliner, parallel)

Landed, in land order: `tempsweep.rnx` (4825 lines) -
`temp_sweep.rs` whole: `SweepShared`/`sweepSharedFromParts`,
`freshBuiltin`, `consumingBuiltin`, `aliasRoot`,
`calleeMayConsume`, `sweepTemps`, `sweepTempsInner[WithFacts]`,
and `releaseOldSites` with the `ReleaseOldRes` holder (the Rust
tuple of maps/sets as parallel arrays; `OwnCat` as `Int` codes,
bitsets as `Array<Bool>` rows). `optpipe.rnx` (3311 lines) -
`opt.rs` driver and core: `OptTimings` (zero duration fields, the
8j precedent), `optimizeLir[_Multi][Lib][Timed][WithPerfScan]`
with `optimizeLirImpl` in exact Rust order (shake multi, inliner,
escape promotion with the blocked set, sroa, accum tracked with
receipts and missed records, licm, BCE versioning with receipts,
BCE elision, ARC elision on the same facts, tco, fixpoint core,
FMA reassociation, temp_sweep over one `SweepShared`,
`markLocalArc`, dead-function elimination, live-record
retention, gated perflint), the fixpoint core (`foldConsts`,
`fmaSynthesis`, `simplifyBranches`, `pruneUnreachable`,
`compactTrampolines`, `dce`, the const walk with checked
arithmetic, `fmaReassocLoops`), the inliner whole
(`isInlineCandidate`, `remapInstr` over every variant,
`shiftTerm`, callee summaries with slot/arg releasability,
`spliceCall`, `inlineCallSites`), `eliminateDeadFunctions[Multi]`,
`singleExit[InPlace]`, and `rpoOrder` appended to `cfg.rnx`.
`parpipe.rnx` (248 lines): `optimizeLirParallel[WithPerfScan]`
and `optimizeLirLibParallel` as serial ports of the parallel
impl (single-entry shake, arc analyze-then-apply, single-entry
dead elimination, receipts collected then pushed in order), and
`lowerParallel` as a serial delegation to `lowerModule` ignoring
`jobs`. `lib.rnx` exports for all of the above. Tests:
`tests/pass_optpipe.rnx` (1276 lines, 24 new tests; suite is 158
passing, 134 prior + 24). The Rust `#[cfg(test)]` suites are
ported 1:1 as always-on tests: opt core (folds chain, level-zero
identity, prunes constant-false branch, dce sweep cap, dce
enables FMA, FMA fusion, reassociation fixpoint, three const
worklist tests, opt-zero shake, timings rows adapted to the
zero-duration representation), `dce_tests` (4 dead-function
tests), `single_exit_tests` (3), `rpo_tests` (2), and the
parallel opt/verify match tests (5 job counts, dump-compared).
Not ported: `opt_rows_sum_to_pipeline_total`'s wall-clock and
nonzero-duration assertions (zero-duration `OptTimings`), the
parallel timing test (becomes the gated perf evidence below),
and `nested_with_pool_runs` (no pool surface in the serial
port). `temp_sweep.rs` has no standalone Rust tests, so its
surface here is the direct `sweepTemps` fixtures below plus the
full pipeline fixtures.

Equivalence: gated dumps under `target/8k-out/` (`rnx-dumps/` vs
`rust-dumps/` from a purpose-built oracle in
`target/8k-out/oracle`, path dependencies on `compiler/lir` and
`compiler/frontend`; the oracle calls the real `optimize_lir`
for the pipeline fixtures and the public
`temp_sweep::sweep_temps` entry point for the sweep fixtures).
All 15 compared dump files are byte-identical: 10 full-pipeline
fixtures (dump at pipeline end, verify output, receipts, missed
records, perf lints, and diagnostics) - `pipe_inlineprobe`
(Fill inlining; this retires 8j's harness-side inliner
adaptation, and the 8j `optLike` harness is unchanged), matmul-256,
float matmul, stencil, inner-alloc, concat accumulators, const
folding, dead-function elimination, and a pure-arithmetic inline
candidate - and 5 direct sweep fixtures (before/after dumps and
verify). Regressions: the 8g, 8h, 8i, and 8j gated harnesses
re-ran against their stored oracle dumps and are byte-identical
on every non-perf file (12, 18, 21, and 19 files). The oracle
cargo target directory was removed after the run; oracle
sources, fixtures, and dumps stay under `target/8k-out/`.

Perf (full pipeline, largest fixture = lowered matmul-256
`Main`, 10 iterations, lowering/clone outside the timer, dump
outside): Rust oracle 7 ms total, rnx (JIT, gated
`pipelinePerfEvidence`) 134 ms total, roughly 19x slower, in
line with the 8j accum band (25-50x) and better than it; the
timed work per iteration is the whole `optimize_lir` pipeline
on both sides.

Deviations specific to 8k: `slotReleasableFn`/`argReleasableFn`
read the checked local through `instrReads` (the Rust arms check
the single source/obj operand of Copy/Cast/AddrOf/GenRef/ARC
instructions, whose read sets are exactly that operand).
`ThreadSpawn`/`PoolSubmit`/`PoolParallelFor` optional locals
read through the nullable payloads, so a closure local of 0
reads back as absent under the known JIT `Int?` pitfall (the
8g codegen_hash caveat, unchanged; no fixture exercises it).
`releaseOldSites` returns parallel arrays in `ReleaseOldRes`
instead of the Rust `BTreeMap`/`BTreeSet` tuple; map insertion
order is the Rust sweep order (block, instruction, dst order),
and overwrites replace in place as a `BTreeMap` does. The
memoized fresh-return analyses pop their recursion stack by
writing a sentinel (the `Array.pop()` garbage rule), which is
invisible to the contains checks. `singleExit` returns the
input function itself when no merge applies (the Rust
`Cow::Borrowed` case); the owned case deep-copies blocks and
locals.

New stage-0 findings: `let mut` does not exist here (plain
`let` is the mutable binding; `let mut x` parses `mut` as the
variable name and cascades undefined-variable errors).
`(dirty & bit) != 0` needs the parentheses: `dirty & bit != 0`
binds the comparison first and reports a bitwise-on-Bool error.
A single-line statement case in a statement switch still needs
an explicit terminator even when the statement is one push or
assignment. The `RNX_VENDOR_DIR` value must be the absolute
repo path when the shell working directory is
`compiler/selfhost` (a `$PWD`-relative value silently points
at a nonexistent tree and every `sortedKeys` call fails).

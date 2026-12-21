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

Perf baseline: verify plus dump over the largest fixture (200 generated
functions, 5 blocks of 20 arithmetic instructions each; 1,299,094-byte
dump), 10 iterations on both sides. Rust oracle (release binary, in-process
timer): 75 ms. rnx (`Clock.mono()` inside the gated perf test, JIT):
725 ms. Both sides do the same work (identical byte totals:
12,990,940), so the rnx port runs about 9.7x slower than the Rust
oracle on this workload before any pass exists; later pass slices
should re-measure against this baseline.

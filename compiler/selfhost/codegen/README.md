# codegen

The x86_64 SysV asm-text emitter (CORE-2a tranche 1). It turns a
selfhost-lir `Module` into GAS intel-syntax assembly text that `cc -c`
assembles and the runtime archive links, with no LLVM or Cranelift
involvement. This package is a library plus a differential corpus; it
is not wired into the `rnx` build path yet.

## Input contract

Production consumption is the in-memory lir IR: `emitModule` and
`emitEntryModule` take a `Module` from the lir package and return
`EmitOut { ok, text, error }`. The lir package exports every type the
emitter needs (`Module`, `Function`, `Instr`, `Terminator`, the
`prettyFieldDesc`/`prettyNamespaceDesc` helpers), and codegen sits
above lir with no cycle, so no text round-trip is needed on the
production path.

`dump.rnx` is a frontend for corpus work: it parses the canonical
dump text produced by `compiler/selfhost/lir/dump.rnx` (`dumpModule`)
into a `Module` for the tranche-1 instruction subset and runs the
same emitter. The dump parser pads sparse block ids with unreachable
placeholder blocks so array indices keep matching branch targets.
Dump `Str("...")` literals are unescaped (`\n`, `\t`, `\\`, `\"`) by
the frontend; the real dump format does not escape, so a string
containing a backslash followed by one of those letters parses
differently through text than through IR. The IR path is unaffected.

`main.rnx` is a small CLI (`emit <input.lir> <output.s>`, entry
`Main`). Note that `rnx run` on it currently fails in diagnostics
elaboration in this tree; the corpus harness drives emission through
the package test runner instead (see `tests/run_corpus.sh`).

## Emission model

Slot machine, following the surveyed prototype: every local is an
8-byte stack slot at `[rbp-8*(n+1)]`, parameters are spilled from
`rdi,rsi,rdx,rcx,r8,r9` or `[rbp+16+8k]`, frames are 16-byte aligned,
and stack arguments are `push`ed with the odd-count pad so `rsp` is
16-byte aligned at every `call`. The internal ABI matches the LLVM
path (`meta_ty` in `compiler/llvm/src/codegen/lower_fn.rs`): every
non-vector value is one i64 GP slot. Each function carries GAS
`.cfi_startproc` directives from day one so runtime backtraces walk
emitted frames. Per-function trap blocks call `rnx_fatal_span` and
return zero, mirroring the LLVM div-by-zero and null-field traps.
String literals are emitted as runtime string structs (the
`declare_strings` layout) in `.rodata`; static cells are zero-filled
`.bss` slots named by index. The entry glue mirrors
`synthesize_glue`: `rnx_init(argc, argv)`, `__rnx_closure_init`,
`rnx_set_assert_strict(1)`, the entry call, then `rnx_report_fatal`
(exit 1) and `rnx_error_take`/`rnx_report_uncaught` handling.
Panic-handler and global-allocator setter calls are not emitted yet.

Div/Mod semantics match `compiler/llvm/src/codegen/instr/arith.rs`:
an explicit zero-divisor check traps through `rnx_fatal_span` with
the instruction span and returns zero from the function, and the
signed `INT64_MIN / -1` overflow case selects the dividend (quotient
`INT64_MIN`, remainder 0) instead of trapping in `idiv`. Unsigned
div/mod go through `div`. Shifts use `cl` (hardware masking).

`ObjNew` emits the full LLVM sequence: `rnx_alloc(size, 8)`, the
`{i32 1, i32 0, i64 class+1}` header, zeroed field slots,
`rnx_note_type(class+1, short_name)`, `rnx_heap_track(ptr, 3 /*HEAP_OBJ*/,
dtor_ptr_or_0, size)` when the class descriptor exists,
`rnx_note_fields(class+1, prettyFieldDesc)`, and
`rnx_note_namespace` when a namespace descriptor exists.

## Coverage (tranche 1)

Classes follow the CORE-2 survey classification (`T` trivial slot
machine, `R` runtime call, `M` medium, `H` hard). Anything not
landed is a loud `E108` naming the instruction and its class.

| Instruction | Class | Tranche 1 |
| --- | --- | --- |
| Const Int/UInt/Bool/Null/Str | T | landed |
| Const Float | M | deferred (float class) |
| Copy, Cast (scalar, same-width) | T | landed; heap/Any/float-width copies deferred (M) |
| Arith int Add/Sub/Mul/BitAnd/BitOr/BitXor/Shl/Shr/Zshr | T | landed |
| Arith Div/Mod int + unsigned | T | landed with LLVM zero/overflow semantics |
| Arith/Cmp/Neg float, Fma, Convert | M | deferred |
| Cmp int (6 ops, signed + unsigned) | T | landed |
| Not, Neg int | T | landed |
| Concat | R | landed (`rnx_string_concat`) |
| ToStr (I64/I8/U64/Any sources) | R | landed; float sources deferred |
| ObjNew (+ note_type/heap_track/note_fields/note_namespace) | M | landed |
| GetField/SetField, GetFieldByName/SetFieldByName | T | landed for scalar fields; heap-typed field access deferred (M, ownership) |
| EnumTag, EnumPayload | T | landed; heap-typed payload deferred (M) |
| EnumNew, StackAlloc, ObjNewArena | M | deferred |
| AddrOf | T | landed |
| PtrLoad/PtrStore (I8/Bool/F32 widths, zero-extend) | T | landed; volatile deferred (M) |
| RangeLo/RangeHi/RangeStep, Range, Stride, Extract | M | deferred (the LLVM path rejects these too) |
| StaticLoad/StaticStore | T | landed (per-module cells) |
| Call Fn, Call Method, Call Builtin (plain symbol) | T/R | landed, non-throwing, at most one dst |
| Call throwing, Call Value, Call Dyn, Call Foreign | M/H | deferred |
| Ret (0/1 slot), Br, BrIf, Unreachable, AsmLabel | T | landed |
| Ret multi-slot, Tuple/Range/Vec params and returns | H | deferred |
| Retain/Release/ReleaseAs/ReleaseField | M | deferred (ARC dispatch) |
| ArrayNew/Push/Pop/Len/Get/Set | R | deferred |
| GenRefOf/Get/Invalidate/Empty | R | deferred |
| ThreadSpawn/Join, Pool* | R | deferred |
| VecNew/Splat/Extract/Insert/Arith/Unary/Dot | H | deferred |
| ClosureNew | M | deferred |
| Defer, RunDefers | M | deferred |
| Assert, Panic | R | deferred (LLVM routes these through builtins) |
| Switch, Throw, BrErr, Rethrow | M | deferred |
| InlineAsm | H | deferred |

Function-level gates: `naked` functions, per-function target
features, Tuple/Range/Vec signatures, and Mach-O/PE section syntax
are loud defers. `asmExport` renames the emitted symbol; a non-empty
ELF `section` and power-of-two `align` are honored.

## Tests

- `tests/smoke.rnx`: emitter text assertions (CFI/glue shape, div
  trap + INT_MIN guard, ObjNew side calls, loud-defer errors, dump
  round-trip). Run: `rnx test -p codegen` from `compiler/selfhost`.
- `tests/corpus/`: execution-differential cases. Each `.lir` input
  has a `.expected` stdout capture taken from `rnx run` on the
  matching source in `corpus-oracle/` at corpus-build time; trap
  cases also store `.expected_exit` and `.expected_err` (the JIT
  oracle renders fatals as source diagnostics, while the emitted
  binary prints the plain `fatal: <msg>` line from
  `rnx_report_fatal`, so trap stderr compares by substring plus exit
  code). `t5_deferred` expects a loud emitter error naming
  `VecArith`. Oracle sources live in `corpus-oracle/` at the package
  root, not under `tests/`, because test discovery elaborates
  `tests/**/*.rnx` as package sources.
- `tests/run_corpus.sh`: emits via `tests/corpus_driver.rnx`, then
  `cc -c`, links `libruntime_native.a`, runs, compares, checks
  `.eh_frame` presence with `readelf`, and reports assemble time for
  the largest case. Paths come from `RNX_BIN` / `RNX_RUNTIME_LIB`
  (defaults under `target/core2-out/`).

## Tranche 2 needs

The M/H classes above, in roughly survey order: ARC ownership
dispatch (retain/release at copy/cast/call/field sites), closure
boxes + dispatch table + thunks, Dyn/Foreign/throwing calls, Switch
and throw/catch terminators, Defer/RunDefers, arrays and GenRef
substrate calls, StackAlloc/EnumNew/ObjNewArena, statics init and
cross-CGU sharing, float scalar ops + Convert + Fma, string-global
and entry-glue completion (panic/allocator setters), multi-slot
signatures with SysV classification, Vec ops, InlineAsm, and the
Builtin intrinsic-name mapping table. CGU splitting and the `cc -c`
driver land with the cli wiring slice.

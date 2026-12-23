# codegen

The x86_64 SysV asm-text emitter (CORE-2a tranche 2). It turns a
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
into a `Module` for the supported instruction subset and runs the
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

Integer and enum switches compare full-width values in arm order and
jump to the default when none match. A scrutinee of enum type uses the
tag at byte offset 16. LLVM can use a switch table for these arms; the
asm emitter uses a comparison chain.

Checked direct calls return in the normal GP slots. The LIR `BrErr`
terminator drains defers to its recorded depth, consumes
`rnx_error_take`, stores the payload in the catch binding and chooses
the catch or success block. It does not branch on the LIR error
temporary or use `rnx_error_take_last` (which returns a runtime error
record handle). A local `Throw` can branch directly to the catch; an
escaping throw sets the pending slot and returns zero. Catch bindings
own their payloads: the emitter clears them after explicit release,
releases overwritten bindings, and drops remaining bindings on
function exit. Forwarding an existing tagged error retains the
aligned pointer and preserves its tag. The LLVM `Throw(Error)` path
passes the raw tagged word to its retain helper and does not drain
the remaining catch bindings on that exit.

Functions with defers save the runtime stack length in the frame.
`Defer` registers a body ID and `RunDefers` pops and dispatches bodies
in LIFO order until the stack reaches the saved depth plus `keep`.
The emitter assigns IDs per registration site; LLVM deduplicates
identical bodies. Bodies run inline with access to the enclosing
function's slots.

Float constants occupy GP slots as bit patterns. Narrow values are
zero-extended. Scalar conversions use SSE2 and `FloatToInt`
truncates toward zero, saturates out of range, and returns zero for
NaN. Scalar `Fma` calls `fma` or `fmaf` from libm, so it works without
an FMA CPU feature. Scalar arithmetic and comparisons use SSE2.
Comparisons are ordered except `NotEq`, which is true for NaN.
`FastFloat` uses the same instructions without LLVM's relaxed
optimizations. Internal scalar calls still use GP slots.

Switch arms are tried in source order. `Is` uses the LIR decision
and its source local for runtime tag and class queries. Enum variant
tests read the switch discriminant; scalar payload binding is a separate
`EnumPayload` in the matched block. A `Const(false)` decision skips
its own arm; LLVM's filtered arm list can misalign later targets.
LLVM rejects `Range` arms. This emitter handles them with signed or
unsigned bounds comparisons.

## Coverage

Classes follow the CORE-2 survey classification (`T` trivial slot
machine, `R` runtime call, `M` medium, `H` hard). Anything not
landed is a loud `E108` naming the instruction and its class.

| Instruction | Class | Status |
| --- | --- | --- |
| Const Int/UInt/Bool/Null/Str | T | landed |
| Const Float | M | landed for F32/F64 bits |
| Copy, Cast (scalar, same-width) | T | landed; heap/Any/float-width copies deferred (M) |
| Arith int Add/Sub/Mul/BitAnd/BitOr/BitXor/Shl/Shr/Zshr | T | landed |
| Arith Div/Mod int + unsigned | T | landed with LLVM zero/overflow semantics |
| Fma, Convert | M | landed for scalar float widths and signed-integer conversions |
| Arith/Cmp/Neg float | M | landed for add/sub/mul/div, all six predicates, and sign negation |
| Cmp int (6 ops, signed + unsigned) | T | landed |
| Not, Neg int | T | landed |
| Concat | R | landed (`rnx_string_concat`) |
| ToStr (I64/I8/U64/Any/F32/F64 sources) | R | landed |
| ObjNew (+ note_type/heap_track/note_fields/note_namespace) | M | landed |
| GetField/SetField, GetFieldByName/SetFieldByName | T | landed for scalar fields; heap-typed field access deferred (M, ownership) |
| EnumTag, EnumPayload | T | landed; heap-typed payload deferred (M) |
| EnumNew, StackAlloc, ObjNewArena | M | deferred |
| AddrOf | T | landed |
| PtrLoad/PtrStore (I8/Bool/F32 widths, zero-extend) | T | landed; volatile deferred (M) |
| RangeLo/RangeHi/RangeStep, Range, Stride, Extract | M | deferred (the LLVM path rejects these too) |
| StaticLoad/StaticStore | T | landed (per-module cells) |
| Call Fn, Call Method, Call Builtin (plain symbol) | T/R | landed, non-throwing, at most one dst |
| Call throwing Fn/Method | M | landed for plain single-slot values, with `BrErr` routing |
| Call Value, Call Dyn, Call Foreign | M/H | deferred |
| Ret (0/1 slot), Br, BrIf, Unreachable, AsmLabel | T | landed |
| Ret multi-slot, Tuple/Range/Vec params and returns | H | deferred |
| Retain/Release/ReleaseAs/ReleaseField | M | only `Release` for owned catch bindings; general ARC dispatch deferred |
| ArrayNew/Push/Pop/Len/Get/Set | R | deferred |
| GenRefOf/Get/Invalidate/Empty | R | deferred |
| ThreadSpawn/Join, Pool* | R | deferred |
| VecNew/Splat/Extract/Insert/Arith/Unary/Dot | H | deferred |
| ClosureNew | M | deferred |
| Defer, RunDefers | M | landed for inline bodies using supported instructions |
| Assert, Panic | R | deferred (LLVM routes these through builtins) |
| Switch | M | landed for integer, enum, `Is`, and integer `Range` arms |
| Throw, BrErr | M | landed for integer, bool, string, float, and existing error payloads |
| Rethrow | M | deferred |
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
  `switches` uses a frame-backed enum tag in the hand-written dump so
  it can exercise enum dispatch before `EnumNew` lands. `throw_caught`
  covers direct catches and checked-call propagation, and
  `throw_uncaught` checks a void call and the entry error exit.
  `defers` covers LIFO and a nonzero `keep`, and `float_scalar`
  covers exact fused rounding at both widths, signed zero, and
  truncation and saturation at the integer boundary.
  `switch_is` covers all decision kinds and a scalar enum payload.
  Its oracle uses an explicit enum pattern for the payload because
  the JIT crashes on the equivalent union `is` narrowing in this case.
  `switch_range` uses equivalent bounds comparisons in its oracle.
  `float_arith` covers both widths, rounding, NaN comparisons,
  signed zero and formatting. `throw_float` checks caught F64 and
  uncaught F32 payload formatting.
- `tests/run_corpus.sh`: emits via `tests/corpus_driver.rnx`, then
  `cc -c`, links `libruntime_native.a`, runs, compares, checks
  `.eh_frame` presence with `readelf`, and reports assemble time for
  the largest case. Paths come from `RNX_BIN` / `RNX_RUNTIME_LIB`
  (defaults under `target/core2-out/`).

## Remaining tranche 2 work

1. Finish error handling: tagging an object pointer is straightforward,
   but balancing the payload retain against the source local's ownership
   needs general ARC cleanup. Other throwing targets and heap-typed call
   slots need dispatch or ABI work. Explicit `Rethrow` needs to drain
   defers to the recorded depth and preserve ownership of the existing
   error local across the target edge; LLVM rejects that terminator too.
   Source-level bare `throw;` currently lowers as `Throw` of the catch binding.
2. Switch dispatch is covered. Arm bodies still defer heap enum payloads
   and narrowing that requires an owning `Any` cast or object retain.
3. Finish defer bodies: nested registration and nested drains need
   recursive body planning; throwing calls need an error branch in
   the body representation. Inline asm is still deferred, and its
   labels would need per-expansion names.
4. Finish scalar floats: unsigned conversions and implicit call/return
   width adaptation remain deferred. Explicit `Convert(F32ToF64)` and
   `Convert(F64ToF32)` are already supported. Float remainder is rejected,
   as in LLVM. Foreign and multi-class SysV ABI classification stays
   outside this slice.

General ARC dispatch, closures and dynamic dispatch, arrays, GenRef,
thread/pool calls, StackAlloc, EnumNew, ObjNewArena, statics init and
cross-CGU sharing, panic/allocator setters, multi-slot signatures,
Vec ops, and InlineAsm are still deferred. Builtin name mapping and
CGU/`cc -c` wiring belong to later slices.

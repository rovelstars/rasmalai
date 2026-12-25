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
tag at byte offset 16. A scrutinee that is already a tag local (the
generated enum destructor shape) is compared directly. LLVM can use a
switch table for these arms; the asm emitter uses a comparison chain.

Checked direct calls return in the normal GP slots. The LIR `BrErr`
terminator takes the pending payload before draining defers to its
recorded depth. A deferred call can run its own checked calls without
consuming the saved payload. `BrErr` then stores the payload in the
catch binding and chooses the catch or success block. It does not
branch on the LIR error temporary or use `rnx_error_take_last` (which returns a runtime error
record handle). A local `Throw` can branch directly to the catch; an
escaping throw sets the pending slot and returns zero. Catch bindings
own their payloads: the emitter clears them after explicit release,
releases overwritten bindings, and drops remaining bindings on
function exit. Object throws retain the pointer before tagging it.
Tracked object slots release their reference on explicit `Release` or
function exit, except when the reference is returned to the caller.
Local catch edges keep those slots live
until a LIR release or exit; releasing all of them on a local catch
edge would drop values the handler can still read. The entry path
releases an uncaught object after reporting it. The runtime report
already consumes uncaught string payloads.

`Rethrow` drains to its recorded depth and forwards the existing
binding to its target block. It holds a reference across the drain
even if a defer releases the binding. LLVM rejects explicit
`Rethrow`, retains raw tagged words in `Throw(Error)`, and relies on
LIR cleanup rather than dropping remaining local slots in its
`Throw` terminator. The emitter masks the tag before retaining.

Functions with defers save the runtime stack length in the frame.
`Defer` registers a body ID and `RunDefers` pops and dispatches bodies
in LIFO order until the stack reaches the saved depth plus `keep`.
The emitter plans IDs for nested registration sites and emits one
shared dispatcher per function. LLVM deduplicates identical
bodies. An emitted defer body shares the enclosing frame and can
register and drain further bodies.

Float constants occupy GP slots as bit patterns. Narrow values are
zero-extended. Direct calls adapt mismatched F32/F64 widths at
argument loads and result stores, including stack arguments. A `Ret`
adapts its value to the declared return width after exit cleanup.
Integer slots need no additional adaptation: LLVM passes I8, I64
and U64 in the same internal i64 slots and only adapts float widths.

Scalar conversions use SSE2. `FloatToInt` truncates toward zero,
saturates out of range, and returns zero for NaN. For a U64
destination, negative inputs map to zero and inputs at or above
2^64 map to `u64::MAX`. In [2^63, 2^64) the emitter subtracts
2^63 before converting and restores the high bit afterward.
`IntToFloat` interprets U64 as unsigned; the high half of its range
is converted directly to the target precision using a sticky low bit
before doubling. LLVM in this tree uses signed conversion for both
LIR operations regardless of U64 tags. The emitter's unsigned
behavior applies to typed LIR and does not add a source conversion.

Scalar `Fma` calls `fma` or `fmaf` from libm, so it works without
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
| Copy, Cast (scalar, same-width) | T | landed; object `Copy` supports proven fresh call moves and retaining copies from direct locals; `Any`-to-`Any` copies route through `rnx_any_retain`/`rnx_any_release` with the source word spilled across the calls; other heap/float-width copies deferred (M) |
| Cast (object) | M | concrete class upcasts and downcasts with a proven object move; borrowed parameter upcasts with an adjacent retaining copy or a terminal retain |
| Arith int Add/Sub/Mul/BitAnd/BitOr/BitXor/Shl/Shr/Zshr | T | landed |
| Arith Div/Mod int + unsigned | T | landed with LLVM zero/overflow semantics |
| Fma, Convert | M | landed for scalar float widths and signed/unsigned 64-bit integer conversions |
| Arith/Cmp/Neg float | M | landed for add/sub/mul/div, all six predicates, and sign negation |
| Cmp int (6 ops, signed + unsigned) | T | landed |
| Not, Neg int | T | landed |
| Concat | R | landed (`rnx_string_concat`) |
| ToStr (I64/I8/U64/Any/F32/F64 sources) | R | landed |
| ObjNew (+ note_type/heap_track/note_fields/note_namespace) | M | landed |
| GetField/SetField, GetFieldByName/SetFieldByName | T/M | landed for scalar fields, a first concrete object store into a fresh receiver with no prior reads, heap loads consumed in the same block (move copy into a non-parameter local, adjacent discard, or direct return) from a parameter or entry-block tracked receiver, including catch-handler, inner-block and exclusive checked-success blocks and functions with defers when no defer body reads the load temporary or destination or writes the temporary, destination or receiver; heap stores admit in defer functions under the same fresh receiver rules when no defer body reads or writes the receiver or the incoming source, and in non-defer multi-block functions under the release-proof rules below, and in later blocks with a single incoming edge under the rules below (including qualifying loop bodies); other heap stores deferred |
| EnumTag, EnumPayload | T/M | landed, including heap payloads (String, object, admitted array, enum, closure payloads retain on extract); Any payloads deferred (M) |
| EnumNew | M | landed for scalar and heap payloads: `rnx_alloc(24 + max*8, 8)`, `{i32 1, i32 0, i64 enum\|1<<63}` at +8, tag at +16, payloads at +24 with tail slots zeroed, `rnx_heap_track(ptr, 4 /*HEAP_ENUM*/, dtor, size)`, `rnx_note_enum`. Enum boxes are not registered for exit cleanup and copies never release the old share, matching stock (tempsweep emits no releases for enum locals) |
| StackAlloc, ObjNewArena | M | deferred |
| AddrOf | T | landed |
| PtrLoad/PtrStore (I8/Bool/F32 widths, zero-extend) | T | landed; volatile deferred (M) |
| RangeLo/RangeHi/RangeStep, Stride, Extract | M | deferred (the LLVM path rejects these too); Range values as flat four-slot params and returns are landed (builder desugars range loops to scalar blocks) |
| StaticLoad/StaticStore | T | landed (per-module cells) |
| Call Fn, Call Method, Call Builtin (plain symbol) | T/R | landed for non-throwing calls with at most one dst; fresh direct object results can move or be discarded |
| Call throwing Fn/Method | M | landed for plain single-slot values and fresh object results, with `BrErr` routing, including escaping `Throw` catch edges |
| Call Value | M | landed via `rnx_closure_invoke_many` (tranche 5), including checked `err=Some` calls: the result word (0 on throw) lands in the dst and a separate `BrErr` routes the pending payload to the catch binding (dump-only shape; handler-receives oracle) |
| Call Dyn | M | landed: class-switch dispatch over `ClassDesc.methods` (`rnx_any_unbox_heap` + `rnx_obj_class`, one direct call arm per method-bearing class, receiver as arg 0); interpreter oracle governs (`a_dyn`/`c_generic` exit 11; both stock backends reject Dyn, the `closure_float_capture` precedent). Unknown method and dead receivers trap `unknown method` via `rnx_fatal_span` (exit 1); dead-object reports unknown method instead of the interpreter's `dead object` (word-level indistinguishable, documented deviation) |
| Call Foreign | M/H | landed for real SysV scalar signatures from libc/libm: integer/bool/byte params in GP registers, float params in xmm registers, stack spill past six GP or eight xmm args, scalar returns zero-extended or width-adapted as LLVM does; checked foreign calls, Pointer/Any params, other native libs, and defer-body foreign calls deferred |
| Ret (0/1 slot), Br, BrIf, Unreachable, AsmLabel | T | landed |
| Ret multi-slot, Tuple/Range params and returns | H | landed for flat tuple and range signatures up to seven slots (builder already flattens params, call args, destinations and return values; return slots travel in rax, rdx, rcx, r8, r9, r10, r11 in order, checked error exits zero them); Vec params and returns deferred |
| Retain/Release/ReleaseAs/ReleaseField | M | terminal `Retain` of a returned object parameter or retained-copy local, `Release` for owned catch bindings, tracked object slots, proven discards, String slots and Any temps; `ReleaseField` for object, String and admitted-array fields in their registered destructors; general ARC dispatch deferred |
| ArrayNew/Push/Len/Get/Set | R | landed for eight-byte scalar elements, packed F32 (four-byte stride), String elements, nested arrays (inner retain/release through the synthesized `__arrdtor` destructor), and `Any` elements via the boxing path; object elements stay loud |
| ArrayPop | R | deferred (typed instr has no LLVM lowering and no builder emission); the `__rnx_array_pop` builtin shape is landed |
| GenRefOf/Get/Invalidate/Empty | R | landed via `rnx_genref_create/get/invalidate` (seqlock and pinning live in the runtime; Get retains, Empty is the zero word); GenRef returns landed: the packed genref word is a single scalar slot returned in rax (interpreter oracle `genref_return` exit 255; both stock backends reject them as non-scalar) |
| ThreadSpawn/Join, Pool* | R | landed via `rnx_thread_spawn_closure`/`rnx_thread_spawn`, `rnx_thread_join` (builder joins use the `__rnx_thread_join_val`/`join_err` checked pair), `rnx_thread_pool_init/submit_closure/submit_handle/parallel_closure/parallel_for/join/shutdown`, with spawn/submit retaining closure boxes in the runtime; task awaits use `__rnx_task_await_val`/`await_err` |
| VecNew/Splat/Extract/Insert/Arith/Unary/Dot | H | deferred |
| ClosureNew | M | landed for Int/Bool/String/closure/float/object/array captures; indirect calls via `rnx_closure_invoke_many` with registration in `__rnx_closure_init` |
| Defer, RunDefers | M | landed for nested straight-line bodies; checked calls and terminating bodies fail with `E108` |
| Assert, Panic | R | `Assert` landed: condition check plus the uncaught `Throw` path (`rnx_error_set` + entry glue); interpreter oracle governs (`assert_true` exit 0, `assert_false` exit 1 stderr `Uncaught exception: bad`; neither stock backend executes `Instr.Assert`). `Instr.Panic` stays deferred: no builder emission site (`PanicIf!` lowers to Throw, landed) |
| Switch | M | landed for integer, enum, `Is`, and integer `Range` arms |
| Throw, BrErr | M | landed for integer, bool, string, float, tracked object, and existing error payloads |
| Rethrow | M | landed for in-function targets sharing an owned error binding |
| InlineAsm | H | deferred |

Function-level gates: `naked` functions, per-function target
features, Tuple/Range/Vec signatures, and Mach-O/PE section syntax
are loud defers. `asmExport` renames the emitted symbol; a non-empty
ELF `section` and power-of-two `align` are honored.

Scalar arrays use the runtime's header and buffer. `ArrayNew` calls
`rnx_array_new`, tracks the allocation as `HEAP_ARRAY` with no
element destructor, and records the element kind for printing.
`ArrayLen` reads the length at byte offset 16 after the LLVM-style
null trap. Push, checked get/set, and unchecked get/set call the
runtime helpers in place of LLVM's inline fast paths.
Checked indexes use unsigned bounds, so negative indexes also trap.
Unchecked access still relies on the LIR bounds proof.

String-element arrays follow the LLVM retain sites. Push retains the
incoming string before the native push. A get retains the materialized
word before replacing the destination slot, releasing the word the
destination previously owned. A set retains the new word, reads the
old word through the matching (checked or unchecked) get helper,
publishes the new word, then drops the old array share with
`rnx_release_str`. That internal old-word release is separate from
the builder's own materialized get and its swept release, so both
shares drop exactly once. The tracked allocation registers an
element destructor that loads the stored pointer from the slot
address and jumps to `rnx_release_str`: the tracked heap destroy
path (`compiler/runtime/src/native/collections.rs`, `heap_destroy`)
passes the address of each element slot, unlike `rnx_release_array`,
which passes the element value. Releasing the array therefore drops
one share per remaining element. Non-parameter String slots in a
String-array function join the tracked slots: string constants,
concatenations and gets release the previous slot word before
storing, a fresh same-block producer can move into a slot through a
single-use swept non-retaining copy, explicit releases clear the
slot, and exit cleanup drops what remains. String results, other
String uses (calls other than the length builtin, conversions,
terminator operands) and copies without that fresh-move proof stay
loud in such functions.

A fresh literal can move to a non-parameter slot after its same-block
pushes. The pushes and the copy must be the allocation slot's only
uses, and `releaseOldSites` must report a non-retaining copy and a
destination write. Array allocation and move destinations start null.
Replacing a destination releases its previous share; a move clears the
source. Explicit swept releases clear the slot, so exit cleanup cannot
drop it twice. Eight-byte scalar elements never acquire a share. Packed F32 elements
take the same no-share path with a four-byte stride: `ArrayNew`, push,
and checked/unchecked get/set pass `elem_size=4`, and the element kind
record is `(9, 0)` on both backends.

Nested arrays mirror the LLVM retain sites. Push retains the inner
array before the native push. A get retains the materialized inner
pointer before replacing the destination slot, releasing the word the
destination previously owned through `rnx_release_array` with the
inner element's destructor. A set retains the new inner array, reads
the old word through the matching get helper, publishes the new word,
then drops the old share. `ArrayNew` for an array-of-array registers
the inner array's synthesized `__arrdtor_<id>` destructor (keyed by
the inner type in `arrayDtors`) as the tracked element destructor, so
the outer heap destroy releases each inner array exactly once through
`rnx_release_array`. Nested f32 (`Array<Array<F32>>`) keeps the
frontend's four-byte outer stride, which truncates inner pointers to
their low 32 bits; the emitter mirrors the stock core dump (empty
stdout, exit 139) instead of repairing it. `Any`-element arrays land
for the boxing path: push, get and set route through `rnx_any_retain`
and `rnx_any_release`.

Object elements stay loud: the LLVM object-element replacement routes
the old word through `rnx_release_array` as if it were an array header,
and no corpus proof establishes that equivalence for this emitter.
Array copies without a fresh move stay
loud. Functions combining arrays with defers admit when no defer
body reads or writes an array or String local; defer bodies run
before exit cleanup releases those slots, matching stock order.

Array arguments and results follow the object call planners. A direct
call may borrow an array parameter or a tracked array local; the
callee must not consume parameters (`calleeMayConsume`), and the
parameter type must match. A fresh literal array may pass as an
argument when its only reads are its own pushes, the call, and one
later release in the same block; for a checked call that release
becomes a pre-`BrErr` argument drop, released on both edges, exactly
as for a fresh object argument. A fresh array result (the callee's
`releaseOldSites` fresh fact) must be a single-use temporary consumed
by an adjacent move copy, an adjacent discard release, or the first
instruction of an exclusive checked-success block. A function may
return a tracked array local directly, or a borrowed array parameter
only behind a terminal `Retain` of that parameter, which is the share
the caller receives. Builtin array results (other than the pop
builtin below) and consuming callees stay loud. The staged CLI accepts these
scalar- and String-array local and signature candidates and uses the
emitter's ownership proof before assembling or linking them; array
signatures with unadmitted element kinds still use the host seam.

Closures follow the runtime box ABI. `ClosureNew` calls
`rnx_closure_new` with the function index as the closure tag (the
AOT epoch is zero, so the tag is the index), retains each heap
capture, and stores it with `rnx_closure_set`; the box is tracked
as `HEAP_BOX`, so tracked release runs the runtime capture
destructors. Indirect calls go through `rnx_closure_invoke_many`
with the explicit arguments on the stack; captures follow them in
the callee signature, matching the builder layout. Every closure
function is registered with `rnx_closure_register` from
`__rnx_closure_init`. Capture types admitted are Int, I8, Bool,
String and closure (the inline and heap tags LLVM accepts without
descriptors), plus F32/F64 (inline float tag, no retain), objects
(instance size and class destructor travel in the capture descriptor)
and admitted-element arrays (eight-byte element size in the
descriptor; String elements release through the array's tracked
destructor). Heap captures are retained at capture time and released
when the box destructor runs; the object corpus case pins the
destructor order with a static counter. Any, U64, Null, decayed-this
and unadmitted-element array captures stay loud, as do checked
indirect calls (both stock backends print the thrown value as
uncaught instead of reaching the handler) and closures in defer
bodies. Stock backends reject float captures outright; the AOT
emitter admits them. Generic closures: the argument shape monomorphizes
to a plain closure parameter and lands; the return shape with a scalar
type parameter leaves an `obj:T` parameter whose terminal retain runs
`rnx_retain` on an inline word, which segfaults at runtime (the stock
JIT core dumps on the same shape). Closure arguments borrow
like array arguments; closure results and returns follow the fresh
move/discard and terminal-retain rules above.

Interface dispatch needs no vtable: the builder lowers a call on
an interface-typed receiver to `__rnx_obj_class` (mapped to the
runtime `rnx_obj_class`), a `Switch` on the class id, one direct
method call per implementing class copying its result to a shared
local, and a dead-object throw on the default arm. All of those
shapes were already admitted; the dispatch tranche adds the
builtin mapping, an ObjNew-to-interface-slot move link in the
object copy planner, and checked-arm receiver admission when the
declaring class implements the receiver's interface. String
results write the shared local directly in each arm (the builder's
temp-plus-copy shape for heap results is not admitted). Calls on
`Any` receivers (`CallTarget::Dyn`) emit a class-switch dispatch
over the classes that define the method name, with the receiver as
arg 0: both stock backends reject Dyn in their verify passes, so
the interpreter governs the oracle (exit 11 for `a_dyn`/`c_generic`),
the same regime as `closure_float_capture`. The default arm traps
`unknown method` for missing methods and dead receivers.

Heap field stores generalize past the fresh-receiver rules: any
store whose value type exactly matches the field type, whose
class destructor drops the field, with no release of the receiver
reaching the store and no defer body touching receiver or value,
emits the store with retain-new and release-old. Multiple store
sites and parameter receivers are admitted under the same rules;
the old value is released with the field type's destructor
(object), `rnx_release_str`, or tracked dispatch for arrays and
interface-typed fields. `PanicIf!` needs no new lowering (it is a
conditional Throw). `Instr.Assert` emits a condition check that
throws the message through the uncaught path on failure; neither
stock backend executes it, so the interpreter oracle governs
(`assert_true` exit 0, `assert_false` exit 1 with
`Uncaught exception: bad`). Typed `ArrayPop` stays loud (no builder
emission, no LLVM lowering); the builder's `__rnx_array_pop`
builtin shape is admitted, with the popped word transferred
through Any box/unbox temp releases.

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
  `array_scalar` covers literal construction, push growth, checked
  replacement, length, unchecked reads in a bounded loop, and the
  swept release. `array_get_oob` and `array_set_oob` pin the runtime
  error and exit status for negative and upper-bound indexes.
  `array_string` covers a concatenated element, a push, a checked get
  held past a checked replacement, an unchecked get, a same-slot
  unchecked replacement, and length, with the driver asserting the
  tracked slot destructor and eight retained shares (two pushes, four
  materialized gets, and two replacement retains).
  `array_string_get_oob` and
  `array_string_set_oob` pin the same runtime error and exit status
  for String elements. `array_arg_borrow`, `array_arg_fresh`,
  `array_arg_checked` and `array_arg_fresh_checked` cover borrowed
  and fresh-literal array arguments on unchecked and checked calls;
  the caller keeps reading its array after each call.
  `array_return_fresh`, `array_return_param`, `array_result_checked`
  and `array_result_discard` cover fresh, retained-parameter, checked
  and discarded array results. `array_string_arg` and
  `array_string_return` cover the same shapes for String elements.
  `array_obj_elem` pins the object-element stop as a loud defer: both
  stock backends destroy the three probes in id order (counter 123),
  which neither the verified forward slot iteration in
  `heap_destroy`/`rnx_release_array` nor the name-sorted scope
  releases reproduce, so the proof stays incomplete.
  `scope_inner_overwrite` covers an inner-block assignment into an
  outer slot (destroy order 6, 8, 6, 86 in stock); the variant
  without the trailing alias prints counter 68 in stock, an exit
  release order not derivable from the verified sites, and stays
  out. `defer_array` covers arrays in a defer function whose body
  touches no array or String local.
  `enum_payload_obj`, `enum_overwrite` and `enum_return` cover
  `EnumNew` with object and String payloads, extraction in switch
  arms, overwrites, and enum returns (stock counters 7, 6, 0 and
  0, 0, 0, 8, 0: boxes and payloads are not released).
  `foreign_int`, `foreign_float`, `foreign_void` and
  `foreign_stack` cover real SysV foreign calls (abs/labs,
  sqrt/ldexp/pow, void srand, and eight/seven-argument calls
  spilling to the stack; the stack callee is an internal
  function whose prologue reads SysV locations).
  `tuple_ret`, `tuple_param`, `tuple_heap`, `tuple_checked`,
  `range_param` and `range_ret` cover flat tuple and range
  signatures (heap tuple slots follow tempsweep move sites;
  the probe counter reaches 7 at scope exit, as in stock).
  `thread_spawn`, `thread_pool` and `thread_parallel` cover
  spawns, pool submits and parallel ranges (spawn joins
  42/42 plus a null-closure Err arm -1, pool results
  42/42, atomic counter 40, all deterministic).
  `genref_basic`, `genref_empty`, `genref_cycle` and
  `genref_param` cover generational handles (dead-target
  reads return null; the cyclic pair counters reach 73 in
  the back-edge read and 273 after both destroys).
  `switches` uses a frame-backed enum tag in the hand-written dump so
  it can exercise enum dispatch before `EnumNew` lands. `throw_caught`
  covers direct catches and checked-call propagation, and
  `throw_uncaught` checks a void call and the entry error exit.
  `arc_checked_escape_assigned`, `arc_checked_escape_discarded` and
  `arc_checked_escape_defer` cover checked fresh moves and discards
  whose failure escapes through a propagation `Throw` block, with a
  tracked holder and a pending defer observing the cleanup order.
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
   `float_unsigned` covers `u64::MAX`, values on both sides of 2^63,
   the last F64 below 2^64, negative input, NaN, infinity, and an
   F32 rounding midpoint plus one. The LLVM-built oracle computes
   the unsigned reference with signed conversion and range splits;
   it prints the result bits as signed decimals.
   `float_abi` covers both widths at argument, call-result, and
   return sites, including mixed widths in the seventh and eighth
   argument slots. Its LLVM-built source spells out the conversions
   because the frontend can reject implicit mixed-width source.
  `object_throw_caught` compares a bare-rethrow oracle with explicit
  `Rethrow` at two depths. Its emitted destructor counts prove the
  unrelated object drops on exit, the payload remains alive through
  both rethrows, and the caught payload drops once when released.
  It also covers a direct local object catch. `object_throw_uncaught`
  checks the reported class and exit status. `nested_defers` checks
  registration and a nested drain that leaves an older defer pending.
  Its source oracle spells out the inner cleanup in order because
  a call with its own defer inside that body misdispatches in the JIT.
- `tests/run_corpus.sh`: emits via `tests/corpus_driver.rnx`, then
  `cc -c`, links `libruntime_native.a`, runs, compares, checks
  `.eh_frame` presence with `readelf`, and reports assemble time for
  the largest case. Paths come from `RNX_BIN` / `RNX_RUNTIME_LIB`
  (defaults under `target/core2-out/`).

## Remaining tranche 2 work

1. Both LIR builders reject defer bodies with terminators or additional
  blocks. `Instr.Defer` carries `Array<Instr>` with no terminator, catch
  binding, or continuation for an error edge. Checked calls used to
  leave a detached `BrErr` with an invalid target. Supporting abnormal
  exit from a defer needs a control-flow representation and a rule for
  which exit wins when a defer interrupts an active return or throw.
2. The emitter uses `lir.releaseOldSites` on the final module to prove
   freshness of direct object results. A single-use temporary can move
   into a non-parameter slot on the adjacent `Copy` or, for a checked
   call, on the first instruction of the exclusive `BrErr` success
   block. The retain fact must be false. The overwrite fact calls for
   releasing the old reference before replacing it. Functions with
   defers also release before replacing because deferred writes are
   outside the per-site state. A discarded result is released at the
   adjacent `Release`. For a checked discard, temp sweep places that
   instruction before `BrErr`; the emitter tests the pending error
   first and releases only on success, before draining defers.
   A borrowed object parameter can return when its block ends with the
   temp-sweep `Retain` of that same parameter immediately before `Ret`.
   `releaseOldSites` records copy decisions, so the explicit instruction
   is the return-site proof. It runs after any preceding `RunDefers`;
   function-exit cleanup leaves the borrowed parameter slot alone.
   The retained result is an owned share: the same call freshness facts
   allow one move or an adjacent discard `Release`. The
   `arc_borrowed_return`, `arc_borrowed_twice` and `arc_borrowed_discarded`
   cases observe that the original owner survives the caller's releases
   and that its final release destroys the object once.

   A direct object `Copy` into a non-parameter local may retain a borrowed
   parameter, a tracked fresh slot, or the destination of another
   admitted retaining copy. `releaseOldSites` must report retain
   at `(block, instruction)` and an overwrite record for the destination.
   If that record says the old value is owned, the emitter retains the
   source before releasing the old value. The new slot is tracked for
   explicit scope drops and exit cleanup; the source slot is unchanged.
   Writes through defers to either slot remain deferred. Retaining
   chains have no depth limit. The planner follows eligible copy writes
   until no new slot or borrowed provenance is found. Any chain from a
   borrowed parameter makes the destination require a terminal `Retain`
   with `local=false` on return. A retained-copy slot with only fresh
   origins can return without that marker. In both cases the last copy
   already acquired the share to transfer.
   Exit cleanup skips the returned slot and releases the other tracked
   slots after any `RunDefers`. Returning the fresh source works the
   same way: the source transfers and the copy is released. The corpus
   checks that each fresh-source return case emits exactly one retain
   and that the caller keeps the object until its own release. The chain
   cases check three consecutive retaining copies, borrowed and fresh
   returns, and a fresh overwrite of the middle slot while the last
   copy is live. The stock swept LIR has a terminal `Retain` for
   `arc_chain_return_param`. The stock dev backend prints `8`, `0`, `0`:
   the final owner release leaves a share behind. This emitter prints
   `8`, `0`, `8`.
   The surveyed inner-scope assignment into an outer slot has an
   overwrite record, but the stock LIR has no `Release` of the middle
   slot on the scope edge. Synthesizing that scope-edge drop is deferred.

   A concrete class `Cast` preserves the object pointer and its runtime
   class tag. For a tracked source, a false retain fact and a record that
   the destination holds no old share let the emitter move the share,
   clear the source, and track the destination. An unchecked fresh call
   can feed the cast directly if its
   result is single-use. Cast moves and the following move copies carry
   the same provenance and return rules as retaining copies. When a cast
   feeds an assignment into an occupied local, the overwrite record is
   on the following `Copy`; that copy releases the previous value.
   The fresh-upcast case destroys the old value before reading the new
   value outside the source scope. The roundtrip, direct-call and fresh
   return cases each transfer one share without a retain.

   A borrowed parameter upcast with a false retain fact can feed an
   adjacent retaining `Copy` when that copy is the temporary's only use.
   The cast temporary has no drop; the copy adds and releases one share,
   leaving the caller's reference intact. A direct parameter upcast return
   has a true cast retain fact and a terminal `Retain`. The emitter acquires
   one share and transfers it to the caller, matching stock. For the
   non-returning upcast, stock prints `9`, `0`, `9`, then aborts with
   `rnx_release on zero count` at the caller's release. This emitter
   prints `9`, `0`, `0`, `9`, with destruction at the final release.

   Direct checked calls borrow concrete object parameters and tracked
   object slots without retaining or releasing them at the call.
   A tracked slot still follows its explicit releases and the existing
   catch and exit rules. The argument must match the concrete parameter
   type, and a consuming callee is rejected. A borrowed argument can
   also accompany a checked object result moved on the success edge.

   A fresh argument needs an unchecked direct producer in the same
   block, a fresh result and empty overwrite site in `releaseOldSites`,
   and exactly two reads: the checked call and a non-local `Release`
   before its `BrErr`. The emitter takes the pending error before
   releasing those arguments in LIR order and before running defers.
   Both continuations see the destruction, and the temporaries do not
   enter exit cleanup. Mixed parameter, slot and fresh arguments use
   the same checks for each argument.

   Stock skips the tracked slot's drop on implicit propagation in
   `arc_checked_arg_borrow_escaping`: the caller's handler sees `0`;
   this emitter drops the slot on exit, so the handler sees `3`.
   The surveyed fresh argument with a same-class checked result has a
   pre-`BrErr` release in swept LIR, but stock observes no argument
   destruction until after the result is dropped. Fresh arguments
   paired with checked object results remain deferred.

   The staged CLI classifier still routes heap call results and heap
   copies away from this emitter. Casts to or from interface slots,
   downcasts from untracked sources, casts in checked-call success blocks,
   and direct casts over an owned value or into a parameter slot remain
   deferred. Interface calls in the
   oracle dispatch on the runtime class tag; the cast itself emits no
   table adjustment. Copies without retain or move proof, retaining
   copies of untracked call temporaries, borrowed-source returns without
   a terminal retain, checked arguments directly from casts or unproven
   sources, consuming arguments and indirect writes also remain deferred.

   **Object field ARC:** `arc_field_store_fresh_receiver` stores a
   fresh call result from a tracked local into a concrete object field.
   The receiver comes from a same-block `ObjNew`, directly or through a
   single-use adjacent move. No receiver read precedes the store; a
   later explicit release is required. With no initializer call, alias
   or intervening receiver use, the old field is null. Both stock backends retain the
   incoming value, publish it, then release the old value. The store
   leaves the source share in its local. The registered receiver
   destructor releases the field after `deinit`; the source local's
   release drops the other share. The fixture observes `0` before
   cleanup and `92` afterward: receiver marker `9`, then child `2`.

   A parameter can arrive with a null field or a constructor-installed
   share. A fresh call result proves ownership of the receiver slot
   without saying what its constructor put in the fields.
   `releaseOldSites` records slot writes and copy decisions without
   recording field contents. Parameter and constructor-backed stores,
   overwrites, field chains, interface fields and checked-edge field
   access still fail with `E108`. The store gate now requires one
   receiver write and no receiver reads before the store; reads after
   the store (a later load, or passing the receiver to a call) cannot
   change the proven-null field, so those shapes admit. The escaped
   receiver case still fails loud.

   A heap load retains in the backend; the following move-copy has a
   false retain fact. The emitter replicates that retain on the load
   temporary, before the copy's overwrite release of the destination.
   A load admits in a function with no defers when the temporary is
   consumed in the same block as the load (a move `Copy` into a
   non-parameter local with a provenanced copy site, an adjacent
   discard `Release`, or a direct return from that block), the
   temporary is single-use across the whole function, and the field
   and temporary types are the same concrete object class. The
   receiver is a parameter in any block, or a non-parameter slot with
   exactly one write in the entry block: a same-block `ObjNew`
   directly or through one adjacent move, or a slot an earlier planner
   already tracks (a retaining copy, a fresh move or a cast result).
   The receiver must not be addressed and must not be released before
   the load. There is no dominance information in the planner inputs,
   so a tracked receiver written outside the entry block stays loud.
   A move-copy destination must already be tracked or carry an
   explicit swept `Release` somewhere in the function. That swept
   release is the scope-edge evidence: stock traces for a catch-block
   or inner-block destination whose field share is dropped inside the
   block show the destination destroyed before the first observe after
   the block, and the swept `Release` sits at the end of that block.
   A destination with neither a tracked slot nor a swept release keeps
   the load loud, because this emitter has no block-exit cleanup to
   synthesize. It joins the tracked object slots otherwise: explicit
   releases clear it, overwrites release before replacing (including
   an outer destination assigned from an inner block), and exit
   cleanup drops it. In a checked-call success block the load admits
   only when the block has a single incoming edge. Returning the
   loaded temporary directly admits too, from any block. The backend
   retain at the load is the share the return transfers, so no
   terminal `Retain` marker appears or is accepted; stock traces for
   the return shape destroy the object exactly once (make, store and
   load retains against local, field and caller releases). The sole
   owner case also traces clean: a loaded local keeps the object
   alive after the receiver field is overwritten.

   A discarded load admits under the same receiver and field rules
   when the next instruction in the same block is the swept non-local
   `Release` of the single-use temporary, in any block. The emitter
   retains on the load and releases at that adjacent instruction,
   before the next statement; the temporary never joins the tracked
   slots or exit cleanup, mirroring the discarded fresh call. The
   sole-owner case traces clean: the field is the only remaining
   share at the load, the retain-and-release pair leaves it intact,
   and the object is destroyed once by the later field drop. Loads
   from field chains or interface-typed receivers or fields,
   multi-use or cross-block temporaries, non-adjacent discard
   releases, destinations with no swept release outside a defer
   function, and loads in non-exclusive checked-success blocks still
   fail with `E108`.

  A heap load also admits in a function with defers, under the same
  receiver, field and single-use rules, when no defer body reads the
  load temporary or the move destination and no defer body writes the
  temporary, destination or receiver. A body read of the temporary was
  already loud through the single-use count, which recurses into defer
  bodies; the destination and receiver checks keep scope-capture shapes
  loud. The destination joins the tracked object slots exactly like an
  `ObjNew` slot. Lowered return paths carry no scope `Release` for the
  destination: the `RunDefers` instruction drains first and the exit
  cleanup after it is the release, so a destination with no swept
  `Release` admits when the function has defers. A direct return admits
  when only `RunDefers(0)` instructions sit between the load and the
  end of the block, which is the lowered return shape. On a `BrErr`
  edge the drain to the recorded depth runs before the catch block and
  the destination slot is preserved through the handler, as for tracked
  slots. The `arc_field_load_defer_before`,
  `arc_field_load_defer_after`, `arc_field_load_defer_error`,
  `arc_field_load_defer_return` and `arc_field_load_discarded_defer`
  cases cover registration before and after the load, a checked failure
  draining inside the try, a returned load and an adjacent discard.
  Stock traces for the sole-owner variants show the destination alive
  through the drain and destroyed by the exit cleanup after it. The
  stock JIT prints a premature holder marker in the before, after,
  discarded and return cases (an earlier holder release at the
  parameter return); the corpus expectations follow the LIR ordering,
  as in the other documented deviations. Loads inside defer bodies
  remain loud: body emission carries no load plan.

   A concrete object store also admits in a function with defers, under
   the same fresh receiver rules (entry-block `ObjNew` receiver, direct
   or through one adjacent move, proven-null field, destructor field
   drop), when no defer body reads or writes the receiver slot or the
   incoming source slot. A defer body that reads the receiver field
   reads the receiver slot, so it stays loud, as does a body that
   passes the receiver or the source to a call. The store still plans
   only in block 0; a defer function may span blocks through a `BrErr`
   or `Throw` edge with the receiver written in block 0. Lowered return
   and throw paths carry no swept receiver `Release`: the drain runs
   first (`Ret` cleanup, or `Throw` cleanup after its drain) and that
   cleanup is the release, as for a defer-function load destination
   with no swept release. The `arc_field_store_defer_before`,
   `arc_field_store_defer_error` and `arc_field_store_defer_throw`
   cases cover registration before the store, a checked failure
   draining to depth zero before the catch handler with the field
   already published, and an explicit throw after the store. Stock
   traces show the same premature holder marker family (the throw
   case also skips the drain), so the expectations follow the LIR
   ordering. Stores inside defer bodies remain loud: body emission
   carries no store plan.

   A concrete object store also admits in a non-defer multi-block
   function when the store sits in block 0 and the receiver release
   path is proven: one receiver write in the whole function, no
   release of the receiver before the store in block 0, and no edge
   back to block 0. A swept receiver release after the store may sit
   in block 0 or a later block. With no swept receiver release, the
   exit cleanup is the release, as in the defer case: a `Ret` drops
   tracked slots and an escaping `Throw` drops them after its drain,
   while a local catch keeps the slot until a later release or exit.
   The `arc_field_store_multiblock_checked`,
   `arc_field_store_multiblock_branch_return` and
   `arc_field_store_multiblock_cleanup` cases cover a checked failure
   after the store, an early branch return, and a loop that reads the
   receiver after the store with no swept receiver release. In the
   checked and branch cases the swept releases sit at the end of
   block 0 in LIR order; stock traces hold the source share past
   those releases (the premature holder family), so the expectations
   follow the LIR ordering. The cleanup case traces the same in both:
   the receiver stays alive through the loop and drops at the return.
   Stores outside block 0 were loud until the later-block admission below.

    A concrete object store also admits in a later block B under the
    same fresh receiver rules (one receiver write in block 0, direct or
    through one adjacent move, destructor field drop), when B has a
    single incoming edge, B is outside any cycle, exactly one store
    site for that field sits in the function, and no instruction or
    terminator outside B, the store itself, and non-local releases
    reads the receiver anywhere in the function. No release of the
    receiver may sit in a block that can reach B, or in B before the
    store. The release path follows the multi-block rules above: an
    explicit swept release after the store, or the `Ret`/`Throw` exit
    cleanup. The planner sees successors through `termTargets` and
    derives predecessors, ancestors, and cycles from them; it imports
    no dominator facts. The `arc_field_store_branch`,
    `arc_field_store_checked_success` and `arc_field_store_catch`
    cases cover a store in an if branch (taken and skipped), in an
    exclusive checked-success block, and in a catch block, with the
    receiver written in block 0 in each case. Stock traces match the
    swept order in all three: a skipped branch leaves the field null
    and drops only the holder, a taken branch publishes the value,
    and the catch store survives to the join cleanup. Loop-body
    stores admit under the loop rules below; the backend
    release-old counts trace clean across iterations. Two store sites for one
    field stay loud even in exclusive branches, because the planner
    cannot prove the sites mutually exclusive. Stores after an
    early-return guard fall under the same single-incoming rule when
    their block qualifies; multi-incoming store blocks stay loud.

   The receiver write itself may also sit outside block 0. A later
   store admits when the single receiver write sits in a block W that
   dominates the store block B (W may equal B), W is outside any
   cycle, and the `ObjNew` proof (direct, or through one adjacent
   move) is found in W; when W equals B the proof must precede the
   store. Dominance comes from the lir package (`computeDominators`
   and `DominatorTree` in `cfg.rnx`, re-exported by `lir/lib.rnx`),
   computed per function at plan time. The other rules carry over:
   one receiver write and one store site fn-wide, no receiver read
   outside the store and non-local releases anywhere in the function,
   and the release path proven as above (ancestors of B include W,
   so a receiver release in W before the store stays loud). The
   `arc_field_store_receiver_branch` and
   `arc_field_store_receiver_catch_sameblock` cases cover a receiver
   written in an if branch with the store in a later block that block
   dominates, and a receiver written and stored in the same catch
   block. A receiver written in a checked-success block with the
   store after the join stays loud: the success block does not
   dominate the two-incoming join, pinned by
   `arc_field_store_receiver_join_negative`.

   A store in a loop body admits when the body block has a single
   incoming edge from the loop header, the header dominates the
   body, the header is entered from a block outside any cycle, the
   receiver write dominates the body, and no release of the receiver
   sits in the body or any block that can reach it (the header, the
   latch, and the preheader included). The first iteration releases
   a null old field; each later iteration releases the previous
   iteration's share, and the last value drops with the receiver at
   the loop exit or the early return. The
   `arc_field_store_loop_0iter`, `arc_field_store_loop_2iter` and
   `arc_field_store_loop_return` cases cover a loop that never runs,
   a two-iteration loop, and an early return inside the body.
   Nested loop bodies and multi-incoming store blocks stay loud.

   A checked call in the body after the store also admits when its
   error edge leaves the iteration. The `BrErr` catch path must not
   reach the store block again, must not release the receiver in a
   block that can still reach the store block, and must release the
   iteration source or reach a `Ret` or `Throw` exit whose cleanup
   drops the tracked source slot. Stock lowering places the source
   release in the checked-success block, so the error path relies on
   the exit cleanup in the shared join block; the receiver release
   sits in that join block on both the normal and error edges. The
   `arc_field_store_loop_checked_fail1` and
   `arc_field_store_loop_checked_fail2` cases cover a failure on the
   first iteration and on the second, after the first value's
   release-old. Both traces match stock exactly. A catch inside the
   body may rejoin the latch when one block on the catch path
   releases the iteration source and every path from the catch to
   the store block passes through that block: the next iteration
   then overwrites a cleared source slot, and the receiver release
   rule still applies on every block that can reach the store
   block. The swept source release in the latch is that block in
   the builder layout for this shape. The checked-result move and
   its release sit in the exclusive success block, so the discard
   runs on the success edge only, exactly as in the swept LIR.
   The `arc_field_store_loop_catch_inside` and
   `arc_field_store_loop_catch_inside_fail2` cases cover a failure
   on the first iteration and on the second, each continuing the
   loop. Both traces match stock exactly. A splice that keeps the
   source release only in the success block stays loud through
   the same proof, because no block on the catch path releases
   the source before re-entry. Pure cyclic discards need no store
   proof: a pre-`BrErr` checked discard and a checked move whose
   swept release sits in the cyclic success block each release
   once per iteration in the emitter, which the
   `arc_cycle_discard_ok` and `arc_cycle_discard_catch_continue`
   cases pin. The stock JIT prints a leading `0` for those two
   cases (it releases after the success observe), so their
   expectations follow the LIR ordering, as
   `arc_discarded_checked` does.

   A checked call before the store also admits when the store sits
   one instruction after the fresh-move `Copy` in an exclusive
   checked-success block inside the loop. The block's sole
   predecessor must end with the planned checked call and branch
   here on success (its `BrErr` error local matches the call), and
   a swept non-local release of the source after the store in the
   same block clears the slot before the latch, so the next
   iteration's move overwrites a cleared slot. The predecessor is
   reached only through the cycle, so the loop entry proof admits
   it when the single receiver write is acyclic and dominates the
   predecessor (with dominance of the store block by the
   predecessor already required): every path to the store then
   passes that one write exactly once before the loop. The error
   edge proof is unchanged. The
   `arc_field_store_loop_checked_before_fail1`,
   `arc_field_store_loop_checked_before_fail2` and
   `arc_field_store_loop_checked_before_ok2iter` cases cover a
   failure on the first iteration (field still null at the catch),
   a failure on the second (the first value still published at the
   catch), and two successful iterations. All three traces match
   stock exactly. A receiver written inside the loop stays loud:
   the write block is in a cycle, so a holder created per iteration
   does not admit even when its release sits in the success block
   after the store. A failure that escapes the function through a
   `Throw` catch block admits under the same rules: the success
   exclusivity proof carries over to the escaping edge and the loop
   error-edge proof accepts the `Throw` exit.

   Source-level bare `throw;` currently lowers as `Throw` of the catch
   binding.

   **Local `Throw` cleanup timing:** like `BrErr`, local `Throw`
   preserves tracked slots through the handler. The stock backend
   drops try-local objects before the direct `Throw` handler.
   `arc_local_throw` expects `0`, then `8` from this emitter; the stock
   backend prints `8`, then `8`. Both destroy the object once. Escaping
   throws clean up before the caller's handler. The stock dev backend
   did not drop an earlier binding on implicit propagation of a failed
   checked object call: its handler observed `0` where this emitter's
   handler observed `3`. `arc_checked_escaping` uses a local catch
   followed by an explicit escaping throw; both backends print `3`.

   **Escaping checked results:** a checked call inside a throwing
   function without a local catch lowers to `BrErr` with the catch
   targeting a propagation block that ends in `Throw` (the
   `emitCheckedCall` throwing-function path). The emitter does not
   inspect the catch target kind: the fresh move and discard proofs
   are the exclusive-success-block rules, and the escaping edge needs
   no release of the result because the result temporary is unbound
   there. The discard shape takes the pending error before its swept
   release and releases only on success; the move shape binds only in
   the exclusive success block. Tracked slots still drop through the
   escaping `Throw` cleanup after its drain, before the caller's
   handler. The `arc_checked_escape_assigned`,
   `arc_checked_escape_discarded` and `arc_checked_escape_defer`
   cases pin that order: the defer drains first (prints `0`), the
   tracked holder drops next (count becomes `3`), and the caller's
   handler observes `3`. The stock backend skips the tracked drop on
   implicit propagation of a failed checked call and prints `0` where
   these expect `3`, the same missed-drop family as
   `arc_checked_escaping`. Removing the success move or the swept
   discard release stays loud through the fresh-result gate. A
   propagation `Throw` block shared by several `BrErr` terminators
   admits too: the move binding lives in the exclusive success block
   and the other error edges never bind the temporary.
   The loop-escape shapes keep the same proof. A checked fresh call in
   a loop body sends failure to the propagation `Throw` block, and the
   exclusive success block carries the move. Each successful iteration
   releases the moved local at the swept scope edge, and a failed
   iteration escapes through the `Throw` cleanup after its drain.
   `arc_checked_escape_loop_assigned` and
   `arc_checked_escape_loop_discarded` cover the move and discard
   forms. Both expect the emitter trace, where the escaping iteration
   drops the tracked holder; stock skips that drop and prints the
   lower count, the same missed-drop family. A shared propagation
   block admits too: two `BrErr` terminators bind the same error local
   into one `Throw` block, and a move in one exclusive success block
   still binds because the error edges never bind the temporary. Stock
   lowering gives each sequential checked call its own propagation
   block, and the bare-catch rethrow shares a catch trampoline instead
   of the `Throw` block, so `arc_checked_escape_shared_throw` splices
   two single-escape lowers into one shared `Throw` block. Its oracle
   source is the sequential shape, behaviorally equivalent.
3. Switch dispatch is covered, including heap enum payloads in arm
   bodies. Narrowing that requires an owning `Any` cast, and `Any`
   enum payloads, still defer.
4. Mixed-width `Copy`/`Cast`, foreign calls and multi-class SysV ABI
   classification remain deferred. Float remainder is rejected, as
   in LLVM.

General ARC dispatch, closures and dynamic dispatch, object-element arrays, GenRef,
thread/pool calls, StackAlloc, ObjNewArena, statics init and
cross-CGU sharing, panic/allocator setters, multi-slot signatures,
Vec ops, and InlineAsm are still deferred. Asm labels inside defer
bodies also remain unsupported. Builtin name mapping and
CGU/`cc -c` wiring belong to later slices.

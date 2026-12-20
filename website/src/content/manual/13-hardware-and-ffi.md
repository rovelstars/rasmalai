---
title: "Hardware and FFI"
description: "unsafe boundaries, from-native imports, C-ABI export, files, and process control."
section: "Memory, Systems, and Concurrency"
icon: "Cpu"
---

# Hardware and FFI

## What unsafe means

Safe Rasmalai covers applications, servers, simulations, and tooling. The remainder, raw pointers, hardware registers, and C libraries, is spelled `unsafe` and `native`. `unsafe` does not suspend checking; it assigns responsibility through containment: every foreign call and every raw-memory operation must sit inside an `unsafe` block (or an `unsafe fn`), and the compiler verifies the whole call graph to a fixpoint. A function that reaches foreign code only through a justified block stays safe itself, so wrappers contain rather than spread `unsafe`. Bounds, types, and ownership keep working inside `unsafe` exactly as outside it.

```rnx
unsafe fn Raw(x: Int): Int { return x * 2 }

unsafe { println!(Raw(21)); }
```

Calling an `unsafe fn` or a foreign function outside an `unsafe` block is an `E201` error; address-of or `Pointer` arithmetic outside one is `E202`. An `unsafe` block that reaches no foreign or raw-memory authority at all is a `W202` warning. As an expression, `unsafe { ... }` runs the block and yields `null`, so it slots into statement position without affecting surrounding code.

Deliberately excluded from `unsafe`: intentional reference cycles (they waste memory at worst; see [Cycles and Handles](/manual/12-cycles-and-handles)) and data-race-free threading through `@std/sync`. `unsafe` is reserved for raw memory, C-ABI calls, and genuine data races.

> [!CAUTION]
> Keep `unsafe` blocks small: address-taking, pointer math, and foreign calls only. Business logic inside the block belongs outside it.

## Native declarations

Foreign functions declare inline with `from native "lib"`: plain signatures using `Int`, `Float`, `Byte`, `Bool`, `Pointer<T>`, and `: Ret`. No headers, no build-script bindings. At `rnx build` time the linker appends `-l<lib>` automatically (`"c"` is already in the default set); at `rnx run` time the JIT resolves each symbol from the host loader. A missing library or symbol fails the build with the symbol name attached.

```rnx
import {
    fn compressBound(sourceLen: Int): Int
} from native "z"

// Re-export without wrappers: downstream users import straight from your package.
export {
    fn compress(
        dest: Pointer<Byte>,
        destLen: Pointer<Int>,
        src: Pointer<Byte>,
        srcLen: Int
    ): Int
} from native "z"
```

Only C-ABI types cross the boundary; managed values (`String`, `Array`, objects, closures) are rejected with `E108` until converted to primitives or raw addresses explicitly.

Calling a foreign function requires containment: the call must sit in an `unsafe` block (or an `unsafe fn`), verified across the call graph. A direct call outside one is `E201`. The safe wrapper pattern keeps the perimeter small:

```rnx
import {
    fn compressBound(sourceLen: Int): Int as rawBound
} from native "z"

fn bound(n: Int): Int {
    let out = 0;
    unsafe {
        out = rawBound(n);
    }
    return out;
}
```

`bound` is safe to call anywhere; the single `unsafe` block justifies the foreign authority, and `rnx check` lists `bound` on the containment boundary for audit.

## Generating bindings with rnx bindgen

`rnx bindgen` reads C headers and writes `bindgen.rnx` plus `bindgen.oci.json` (the registry annotation set: kind, role, target, generator, upstream digest, title). The header parser is built in, with no clang needed, with fixed per-target preprocessor defines, so the same inputs produce byte-identical output on any machine. Only value-shaped surface emits: scalars, fixed-size POD pointers, strings, and opaque handles as `Pointer<Byte>`; each emitted function becomes an `unsafe fn` wrapper over a private native import (unsafe-by-construction, so hand wrappers own containment). Callback, `void*`, and variadic surface warns instead of emitting.

The output is a build artifact. Keep it under `.rnx-cache/` or a `target/` directory and do not commit it. Non-source artifacts are OCI images, not repository files and not registry chunks (`requirements/15_REGISTRY.md` section 19), so publishing stages the generated tree as an image with `run.rasmalai.kind=bindings`. A wrapper that ships generated bindings declares its `artifacts` ref and the digest travels in the publish frame.

An opaque C handle must be written as `typedef struct x_t* x;`. A `typedef void*` is skipped by the parser, which is easy to miss because the generator warns per function rather than failing the run.

```sh
rnx bindgen --header /usr/include/sqlite3.h --native-lib sqlite3 \
    --pkg-name sqlite3 --out ./gen --include /usr/include
rnx bindgen --header ./gen-check.h --native-lib sqlite3 \
    --pkg-name sqlite3 --out ./gen --check
```

`--prefix` keeps only matching symbols (empty means everything), `--skip` drops exact names, and `--check` fails when the checked-in output drifted from the generator.

`--case camel` (or `pascal`) converts the emitted wrapper and parameter names to that style; `--rename old=new` (repeatable) pins one symbol to an exact name. The default `--case keep` leaves every name verbatim. Renames never touch the link: the `from native` line keeps the C name in the left-hand position (`fn sqlite3_open(...) as __ffi_sqlite3_open`), and the wrapper calls through the `__ffi_` alias, so the recorded foreign symbol is always the C name. `#define` constants still emit verbatim. When two C names map to one wrapper name, the later one (in C-name order) gains a digit suffix (`fooBar`, `fooBar2`), so output stays deterministic. The `__ffi_` prefix is reserved for declared foreign aliases: like runtime `__rnx_*` internals, `__ffi_*` names get no scope auto-resolve, so an undeclared `__ffi_*` use is a scope error (E303). Undeclared `__rnx_*` uses are scope errors too; the only legal way to name a runtime internal is a declared `import { fn name(params): Ret } from runtime "mod"` inside registry-verified `@std/*`, and user code must call the owning `@std/*` wrapper instead.

Comments in the header travel with the declaration they precede: a `//` line or `/* ... */` block directly above a function or `#define` becomes a `/** ... */` doc comment on the emitted wrapper or constant, so the API reference shows the upstream prose. Banner stars are stripped, prose ends at the first `*/`, and empty comments never emit. Trailing comments on the same line as code are left behind, and a blank line ends the attachment. The file opens with a `//!` line naming the generator, the source headers, and the upstream digest. Declared bindgen outputs count as package surface: `rnx doc` and the publish-time API snapshot include them even when no entry-reachable file imports them.

C documentation idioms convert to plain JSDoc-friendly prose on the way through, so the API page never shows raw header markup. The rule is structure, never truncate: the first line becomes the summary and the full body follows, with shared intros staying whole on their first symbol. CAPI3REF markers convert as follows: a leading `CAPI3REF:` (or `CONSTRUCTOR:` / `DESTRUCTOR:` / `METHOD:`) keyword becomes the summary title, bare taxonomy lines such as `CONSTRUCTOR: sqlite3` drop out, `^` line prefixes and `^(...)` span markers disappear, `[link]` and `[display | target]` brackets keep their display text, `[[symbol]]` section anchors route that section to the named function (so one comment block covering `sqlite3_backup_init`, `sqlite3_backup_step`, and `sqlite3_backup_finish` documents each of them instead of piling everything onto the first), `<ul>` / `<ol>` wrappers drop out, `<li>` items become `- ` bullets, and every other tag keeps its inner text (`` `code` `` keeps backticks). Doxygen `@param` / `@return` / `@brief` (and `\param`, `\return`, `\brief`, `\c word`) map to `@param` / `@returns` / summary text, and KernelDoc `- @name:` dash lists become `@param` entries. Anything unrecognized degrades to plain text, and an inner `*/` still sanitizes to `* /` so the emitted block always parses.

```sh
rnx bindgen --header /usr/include/sqlite3.h --native-lib sqlite3 \
    --pkg-name sqlite3 --out ./gen --case camel --rename sqlite3_open=openDb
```

## Raw pointers

A `Pointer<T>` is a raw 64-bit address (`Int`/`Float`/`Byte`/`Bool` pointees; `Byte` accesses are exactly one byte wide). Mint one from real memory with `Pointer.fromAddress<T>(addr)`, for example `buf.address()` on a `ByteBuffer`, which must outlive the pointer. Inside `unsafe`, `ptr.read()` loads `T`, `ptr.write(v)` stores it, `readVolatile`/`writeVolatile` mark the access volatile on every backend, and `*ptr` / `*ptr = v` sugar works the same. Pointer arithmetic is raw byte addition.

On `Pointer<Int>` and `Pointer<Byte>`, four atomic operations work on the pointee directly. All of them are sequentially consistent, so a store by one thread is visible to the next load by any thread. `atomicLoad()` reads the value, `atomicStore(v)` replaces it, `atomicFetchAdd(delta)` adds `delta` and returns the value from before the add, and `atomicCas(expected, newVal)` stores `newVal` only if the current value equals `expected` and returns whether it swapped. A failed `atomicCas` leaves the value untouched. These operations exist only for `Int` and `Byte` pointees; using one on any other pointee is an `E108` error. Like every other pointer operation on this page, they require an `unsafe` block.

```rnx
import { ByteBuffer } from "@std/bytes";

let buf = ByteBuffer.allocate(8);
unsafe {
    let p = Pointer.fromAddress<Int>(buf.address());
    p.atomicStore(41);
    println!(p.atomicFetchAdd(1), p.atomicLoad());
    println!(p.atomicCas(42, 7), p.atomicLoad());
    println!(p.atomicCas(42, 9), p.atomicLoad());
}
```

Taking `&local` yields an opaque token, not a readable address: dereferencing it fails cleanly at runtime, and native backends reject `&local` at compile time. For real memory, use `fromAddress`.

## unsafe and pointer reference

| Operation | Spelling | Outside `unsafe` |
|---|---|---|
| call an `unsafe fn` | `unsafe { Raw(21); }` | `E201` error |
| take an address | `&x` | `E202` error |
| pointer arithmetic | `ptr + n` (raw byte addition) | `E202` error |
| load / store | `ptr.read()` / `ptr.write(v)` | `E202` error |
| volatile access | `readVolatile` / `writeVolatile` | `E202` error; every backend issues a volatile access |
| atomic access | `atomicLoad` / `atomicStore` / `atomicFetchAdd` / `atomicCas` | `E202` error; `Int` and `Byte` pointees only, other pointees are `E108` |
| deref sugar | `*ptr` / `*ptr = v` | `E202` error |
| mint from memory | `Pointer.fromAddress<T>(addr)` | `E202` error |

As an expression, `unsafe { ... }` runs the block and yields `null`, so it slots into statement position without affecting surrounding code. Keep `unsafe` blocks small: address-taking, pointer math, and foreign calls only.

```rnx
import { ByteBuffer } from "@std/bytes";

let buf = ByteBuffer.allocate(8);
buf.writeInt32BE(0, 42);
unsafe {
    let p = Pointer.fromAddress<Byte>(buf.address());
    println!(p.read());
}
```

`buf` must outlive the pointer: the address borrows the buffer's memory, and using it after the buffer drops reads freed memory.

## Interrupts on freestanding targets

Kernel code for a none target uses `@std/hardware`. The package declares the `hardware` capability, so the import builds only where the target descriptor provides that facility. `x86_64-unknown-none` provides it. `aarch64-unknown-none` does not yet, and a host target never does, so importing the package there fails with `E108` naming `hardware`.

`Interrupts.register` installs a handler on a line, `enable` and `disable` control delivery, `enabled` reports the current state, and `end` acknowledges a line so it can fire again. `Asm` in `@std/hardware/asm` holds `waitForInterrupt`, `pause`, and `memoryBarrier`, which lower to `hlt`/`wfi`, `pause`/`yield`, and `mfence`/`dsb sy` per architecture.

<!-- rnx-example: fragment freestanding kernel code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { Interrupts } from "@std/hardware";
import { Asm } from "@std/hardware/asm";
import { Irq } from "@std/hardware/asm/x86_64";

let ticks = 0;

fn onTimer(): Void {
    ticks = ticks + 1;
}

fn Main(): Int {
    if Interrupts.register(Irq.Timer0, onTimer) == false {
        return 1;
    }
    Interrupts.enable();
    while ticks < 10 {
        Asm.waitForInterrupt();
    }
    Interrupts.disable();
    return ticks;
}
```

A handler runs in interrupt context. Keep it short: count, set a flag, or drop a value in a buffer, then return. Do not allocate, take a lock, block, or throw inside a handler, and do not call code that can do any of those things. The interrupted code may hold the allocator or the lock, so waiting in the handler would wait forever. Ordinary code picks the work up after the handler returns.

The two architectures name lines differently. On x86_64 the sixteen PC/AT IRQ lines are the `Irq` enum in `@std/hardware/asm/x86_64`, and the CPU vector for a line is `32 + IRQ`. `register` accepts an `Irq` variant or a raw vector `Int`. Port input and output (`Ports.in`, `Ports.out`) live in the same module and stay inside `unsafe` blocks. On AArch64 there are no fixed lines: a handler registers by its interrupt ID (INTID) as a raw `Int`, and `@std/hardware/asm/aarch64` provides system register access through `SysRegs.read` and `SysRegs.write` with the `SysReg` enum. Reading `SysReg.IccIar1El1` claims the pending interrupt, so that read consumes it.

The `x86_64-unknown-none` descriptor carries `-red-zone` in its CPU features. Once interrupts are enabled, a handler can land at any point, so compiled code must not use the SysV red zone below the stack pointer. AArch64 has no red zone and needs no equivalent flag.

### More assembly intrinsics

`Asm` in `@std/hardware/asm` also offers `rdtsc()`, which reads the timestamp counter (`rdtsc` on x86_64, `CNTVCT_EL0` on AArch64), plus three barriers: `dsb()` and `dmb()` for data ordering (`dsb sy` and `dmb sy` on AArch64, both `mfence` on x86_64) and `isb()` for instruction ordering (`isb` on AArch64, `lfence` on x86_64).

The x86_64 module (`@std/hardware/asm/x86_64`) holds three more catalogs. `Msrs.read(index)` and `Msrs.write(index, value)` read and write a model specific register by its raw MSR number, so common indices belong in named constants in caller code. `Cpuid.eax`, `ebx`, `ecx`, and `edx` each take a leaf and a subleaf (0 for most leaves) and return that register zero-extended; an unsupported leaf faults, so check the maximum leaf first. `Paging.cr3Read()` returns CR3, `Paging.cr3Write(value)` loads a new page-table root, and `Paging.invlpg(addr)` invalidates one translation entry. The writes and `invlpg` are `unsafe`. CR3 holds the physical address of the page-table root, so writing it switches tables and the caller owns the consequences.

<!-- rnx-example: fragment freestanding x86_64 code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { Cpuid, Msrs } from "@std/hardware/asm/x86_64";

const IA32_EFER: Int = 0xC0000080;

fn maxLeaf(): Int {
    return Cpuid.eax(0, 0);
}

fn efer(): Int {
    return Msrs.read(IA32_EFER);
}
```

The AArch64 module (`@std/hardware/asm/aarch64`) adds `Cache.dcCvac(addr)`, which cleans the data cache by virtual address to the point of coherence, and `Cache.icIvau(addr)`, which invalidates the instruction cache by virtual address to the point of unification. Both are `unsafe`. Run them after loading code into memory and before executing it, so instruction fetch sees the new bytes. The `SysReg` enum there also names the physical timer and counter registers, `Ttbr0El1`, `Ttbr1El1`, and `SctlrEl1`; `CntfrqEl0` and `CntvctEl0` are read-only.

<!-- rnx-example: fragment freestanding AArch64 code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { Asm } from "@std/hardware/asm";
import { Cache } from "@std/hardware/asm/aarch64";

fn makeExecutable(addr: Int): Void {
    unsafe {
        Cache.dcCvac(addr);
        Cache.icIvau(addr);
    }
    Asm.isb();
}
```

These catalogs are mechanisms only. Paging setup, timer arming, and device initialization sequences live in caller code, built out of these single instructions.

### Writing assembly instructions

The catalogs above are the first tier. Each one names a small set of instructions as ordinary statics, such as `Ports.in` or `SysRegs.read`, and the compiler lowers those calls to the target instruction. The second tier is instruction calls: a leading-dot call such as `.mov(...)` or `.cpuid()` names an instruction from the compiler's instruction table and takes typed operands. Operands are `Reg` values (from the `Reg` enum in the architecture module, used with `X86Asm` on x86_64 and `A64Asm` on AArch64), `Int` immediates, or a memory operand built with `mem(base, index, scale, disp)`, which returns an `Int` address. Pass `Reg.None` as the index when there is no index register; `scale` must be 1, 2, 4, or 8. `read(reg)` is a special form alongside the instruction names: it returns a register's value after the instructions earlier in the same asm scope. There are no template strings at either tier, and instruction calls sit inside an `unsafe` block.

An instruction call resolves through an `#[InferFrom(...)]` context. The argument is an architecture variant such as `.X86_64` or a type name, and several arguments form a set for the scope. An inner `#[InferFrom(...)]` shadows any outer one instead of adding to it. If a leading-dot call matches more than one member of the set, the compiler reports `E108` rather than guessing. The context also determines which `Reg` enum the leading-dot operands read against, so `.Rax` in an x86_64 context and `.X0` in an AArch64 context name registers of different types. On AArch64 there are no 32-bit W registers in this version, and 32-bit instruction forms are not supported.

<!-- rnx-example: fragment freestanding x86_64 code; it needs a none target with the hardware capability and the instruction-call catalog, so the standalone checker does not run it -->
```rnx
import { X86Asm, Reg } from "@std/hardware/asm/x86_64";

#[Target(.isX86_64)]
#[InferFrom(.X86_64)]
fn cpuid7Ebx(): Int {
    unsafe {
        .mov(.Rax, 7);
        .mov(.Rcx, 0);
        .cpuid();
        return .read(.Rbx);
    }
}
```

Some instructions read or write registers that are not in their operand list. The compiler appends those registers as implicit operands, so `read(Reg.Rax)` after the call returns the value the instruction left there, and an explicit operand naming the same register is taken as the input the instruction reads first:

- `div` and `idiv` divide `Rdx:Rax` by their operand. The quotient lands in `Rax`, the remainder in `Rdx`.
- One-operand `mul` and `imul` multiply `Rax` by their operand. The low half lands in `Rax`, the high half in `Rdx`. Two- and three-operand `imul` write only their destination operand and have no implicit registers.
- `rdtsc` writes `Rdx:Rax`; `rdtscp` writes `Rax` and `Rdx` and `Rcx` (the TSC{AUX} value).
- `syscall` takes the syscall number in `Rax` and returns in `Rax`. It destroys `Rcx` and `R11`, so a tracked value in either register does not survive the call.
- `cmpxchg` compares against `Rax` and writes the accumulator back to `Rax` on failure.
- `cbw`, `cwde`, and `cdqe` sign-extend `Rax`; `cwd`, `cdq`, and `cqo` sign-extend `Rax` into `Rdx`.
- `xgetbv` takes its index in `Rcx` and writes `Rdx:Rax`.
- The string operations (`movsb`, `stosb`, `lodsb`, `cmpsb`, `scasb`, and the `rep_` forms) advance `Rsi` and `Rdi` and, in the `rep_` forms, count `Rcx` down to zero.
- `cpuid` writes `Rax` through `Rdx` at 32-bit width, zero-extended into the 64-bit tracking slots.
- `call` and `bl` write the return register (`Rax` on x86_64, `X0` on AArch64), so `read()` after a call returns the callee's result.

Instruction calls execute only through the LLVM backend, which lowers them to inline assembly. The Cranelift backend and the interpreter diagnose them with `E108` instead, so code that uses this tier needs LLVM. RISC-V has no instruction-call catalog yet, because there is no RISC-V backend to lower one to.

The instruction table also covers single-instruction VMX primitives (`vmxon`, `vmxoff`, `vmclear`, `vmptrld`, `vmptrst`, `vmread`, `vmwrite`, `vmcall`, `vmlaunch`, `vmresume`, plus `invept` and `invvpid`), memory forms of the common data instructions, locked forms, and a set of miscellaneous system instructions (`pause`, `sysenter`, `sysexit`, `int`, `invpcid`, `clflush`, `clflushopt`, `clwb`, the FS and GS base read and write forms, and `rdpid`). Field numbers for `vmread` and `vmwrite` are raw caller constants; the compiler does not name VMCS fields. `vmread` takes the field register first and the destination second, and `vmwrite` takes the value first and the field register second, matching the order in the Intel manual.

Memory operands work the same way in the new forms as in `lea`: build the address with `mem(...)` and pass it where the form takes `mem`. Locked forms are separate `lock_` names such as `lock_xadd` and `lock_inc`, because the operand model has no prefix operand. A plain `cmpxchg` or `xadd` memory form carries no lock prefix.

On AArch64 the table adds `dsb` and `dmb` with a numeric barrier option (15 is `sy`, 11 is `ish`), `isb`, `smc`, `hvc`, `hlt`, `sevl`, and the exclusive and acquire/release atomic families (`ldxr`, `stxr`, `ldaxr`, `stlxr`, `ldar`, `stlr`, and the byte and halfword forms). The byte and halfword forms and the `stxr` status operand take X register names and emit W register names, as the existing `crc32b` forms do.

Some instructions need registers that are not in their operand list, and the table only carries a form when the compiler declares those registers (see the list above). `vmfunc` stays out because its complete implicit register set cannot be verified from the manual in the tree. AMD SVM instructions (`vmrun`, `vmload`, `vmsave`, `stgi`, `clgi`, `invlpga`, `skinit`, and the SVM spelling `vmmcall`) also stay out, because there is no AMD manual in the tree to verify them against and the Intel manual does not describe them. AArch64 system register access by encoding (`mrs` and `msr` with a raw encoding) and symbol relocation forms such as `adrp` with `:lo12:` are not in the table either. Both need a new operand kind, not more rows.

The compiler now declares the implicit registers for `monitor` (`Rax` address, `Rcx` extensions, `Rdx` hints), `mwait` (`Rax` hints, `Rcx` extensions), the `xsave` family (`xsave`, `xrstor`, `xsaveopt`, `xsavec`, `xsaves`, `xrstors`, each taking the requested-feature mask in `Rdx:Rax` and a memory operand), `xsetbv` and `rdpmc` (`Rcx` selects the register or counter, `Rdx:Rax` carries the value), `rdpkru` (`Rcx` is zero on entry, `Rdx:Rax` receives the key rights), and `wrpkru` (`Rax` holds the value, `Rcx` and `Rdx` are zero). A locked compare-exchange is `lock_cmpxchg` with a memory operand, taking `Rax` as the expected value like `cmpxchg`. Shift and rotate forms by `CL` (`shl`, `shr`, `sar`, `rol`, `ror` on a register or on memory) take the count from `Rcx`: set `Rcx` first, then call the form with the destination alone. `vmfunc` stays out. Volume 2 of the Intel manual names only the function selector in `EAX`, and the leaf-specific registers are not described there, so the complete implicit set cannot be verified from the manual in the tree.

### Root-level assembly functions

Plain tier-2 calls still run inside a normal compiled function, so the compiler emits its usual prologue and epilogue around them. `#[RootASM]` removes that frame. The whole function is assembly: the compiler adds no prologue and no epilogue, and the function body is lowered to the instructions as written. The attribute goes on an `unsafe fn`, and the body may hold tier-2 instruction calls only. Ordinary Rasmalai statements do not belong there, and there is no `return` statement to fall back on.

Every `#[RootASM]` body must end in a terminator instruction: `ret`, `iretq`, `sysret`, `eret`, or `jmp`. Trailing label definitions after the terminator do not count against this rule; the last statement other than a label must be the terminator. Control reaches the terminator by falling through the earlier calls, and the terminator decides where execution goes next. A body that ends any other way is an `E108` error, because there is no epilogue to fall into. A value comes back the way it would from hand-written assembly, in the architecture's return register, so an `Int` result sits in `Rax` before the final `ret`.

Labels name positions inside a `#[RootASM]` body. Write `label(name);` where control should land, and branch to that name with a bare identifier, as in `X86Asm.jmp(done);`, `X86Asm.jne(again);`, or `X86Asm.call(helper);`. Forward and backward references both work. Labels exist only in `#[RootASM]` bodies: the LLVM backend merges a naked body into a single asm statement, so the assembler sees the definitions and the branches together.

`sym(name)` is a tier-2 operand form, available in ordinary functions as well as in `#[RootASM]` bodies. It passes the address of a named function to an asm instruction, for example `X86Asm.call(sym(handler));` inside an `unsafe` block, after which a following `read` can pick up the result. The name must be a function declared in the program; an unknown name is an `E108` error. On x86_64, `sym` works in the operand positions the instruction table accepts an immediate. On AArch64, use `sym` with branch forms.

Three companion attributes can stack with `#[RootASM]` to place the function. `#[Section(".text...")]` puts it in the named section, `#[Align(n)]` sets its alignment, and `#[Export]` or `#[Export("name")]` gives it a link-visible symbol under the function's own name or the name in the string. A root-level function is never inlined, so the symbol and placement you asked for are the ones that reach the output. Combining `#[RootASM]` with `#[TargetFeature(...)]` on the same function is an `E108` error at check time.

Root-level functions are LLVM-only. The LLVM backend lowers the function as a naked function whose body is the instruction calls. The Cranelift backend rejects such a function with `E108` naming `RootASM`, and the interpreter cannot run one either, so code that depends on a root-level function needs LLVM throughout.

<!-- rnx-example: fragment freestanding x86_64 code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { X86Asm, Reg } from "@std/hardware/asm/x86_64";

#[RootASM]
#[Section(".text.entry")]
#[Align(16)]
#[Export("entryPoint")]
unsafe fn entryPoint(): Int {
    X86Asm.mov(Reg.Rax, 41);
    X86Asm.ret();
}

fn Main(): Int {
    unsafe {
        return entryPoint();
    }
}
```

Reach for `#[RootASM]` only when the compiled frame itself is the problem, for example an entry point that must run before any stack is set up, or a trampoline whose registers must arrive untouched. For instruction sequences inside ordinary Rasmalai code, plain tier-2 calls inside an `unsafe` block keep the compiler's frame, its parameter handling, and its `return` statements, and they need no terminator of their own.

### Per-function CPU features

A function can ask for CPU features beyond the baseline of the build target with `#[TargetFeature(...)]`. Each argument is a feature name as a string, such as `"avx2"` or `"fma"`, and several arguments enable several features for that one function. The names are validated for the target architecture before lowering. An unknown name fails with `E108` and the diagnostic names the feature. In the LLVM backend the attribute becomes a target-features setting on the function, so instructions that need those features (for example the `ymm` registers in the second tier above) compile inside that function while the rest of the program stays at the baseline level. That is the usual reason to use it: a baseline build rejects `ymm` operands, and the attributed function compiles.

Execution splits by backend. The Cranelift backend rejects a function that carries the attribute with `E108`, so attributed code needs LLVM. The interpreter ignores the attribute for ordinary code and runs the function as written. Tier-2 assembly is still diagnosed with `E108` there, because the interpreter does not execute instruction calls at all.

The attribute changes what the compiler may emit. It does not check the machine the program runs on, and it inserts no runtime dispatch. Calling an attributed function on a machine without the feature faults, so guard the call yourself. `CPU.has(name)` reports the running machine (see [Macros and Comptime](/manual/19-macros-and-comptime)): the runtime probes one cached feature bitmask, and `CPU.has(name)` tests one named bit such as `"avx2"` or `"sha"`. Separate from this manual attribute, release builds clone eligible functions for every feature bundle (baseline, x86-64-v2, x86-64-v3, and x86-64-v4 on x86_64; baseline and SVE on AArch64) and dispatch at startup to the best bundle the machine supports. A `#[TargetFeature]` function is not cloned: it stays a single manual version, so its caller still guards it. Passing `--cpu-versions baseline` to `rnx build` turns the automatic clones off. Check the individual features first, then call:

<!-- rnx-example: fragment freestanding x86_64 code; it needs a none target with the hardware capability, so the standalone checker does not run it -->
```rnx
import { X86Asm, Reg } from "@std/hardware/asm/x86_64";

#[TargetFeature("avx2")]
fn addVectorBytes(): Int {
    unsafe {
        X86Asm.vmovdqu(Reg.Ymm0, Reg.Ymm1);
        X86Asm.vpaddb(Reg.Ymm0, Reg.Ymm0, Reg.Ymm0);
        X86Asm.mov(Reg.Rax, 41);
        return X86Asm.read(Reg.Rax);
    }
}

fn Main(): Int {
    if !CPU.has("avx2") || !CPU.has("avx-os") {
        return 0;
    }
    return addVectorBytes();
}
```

When every function needs the feature, a per-function attribute on each one is the wrong tool. Put the feature in the target descriptor instead. The descriptor's CPU features set `Target.level` for the whole build, and every function compiles with them from the start.

## Shipping C-compatible libraries

The reverse direction, calling Rasmalai from C, is `rnx build --lib`. It compiles the manifest's C surface to a static archive plus a `<basename>.h` header, instead of an executable. Normal builds never provide C symbols.

`export` means package visibility, not a C symbol. The C surface is exactly the `export fn` declarations written in the file named by `entries.cabi`. A package whose public API is classes and structs points `cabi` at a small wrapper file and exports only C-safe functions there:

<!-- rnx-example: config -->
```rnx
// Project.config
export default {
    project: { name: "grid", version: "0.3.0" },
    entries: {
        main: "src/main.rnx",
        cabi: "src/cabi.rnx",
    },
}
```

`rnx check` parses that file as a second root even when nothing imports it, so a broken surface fails before a C artifact is built. A declared surface with a non-representable signature fails with `E108` naming the function and the type. `export struct`, `export class`, and `export enum` in the cabi file are package API; they never become symbols. Imports are not the surface: a helper declared in another file is not exported, even when it carries `export`.

Each `export fn` in the surface must be C-representable: no async, no throws, no unannotated or `Void` parameters, and nothing outside `Int`/`Float`/`Byte`/`Bool`/`String`/`Pointer<Byte>` (params) and `Int`/`Float`/`Byte`/`Bool`/`Void` (returns). Each `Pointer<Byte>` parameter needs a sibling `<name>_len: Int` length. Duplicate short names and reserved names fail with `E108` before codegen. (`pub`/`public` still parse as deprecated aliases with `W204`.)

Without `entries.cabi`, `rnx build --lib` falls back to `entries.lib`, then to `entries.main` or the path passed on the command line, and validates every `export fn` reachable from that entry. The graph-wide rule is unchanged for projects that never declare a surface. Declaring a cabi file is the fail-fast path: it scopes the check to one reviewable file instead of the whole import graph.


Each export becomes a C wrapper with a true C signature (`Int` to `int64_t`, `Float` to `double`, `Bool` to `bool`, `Void` to `void`, `String` params to `const char*` copied in for the call, `Pointer<Byte>` to `const uint8_t*` borrowed for the call only). The header carries `RNX_<PACKAGE>_H` guards, `RNX_ABI_VERSION`, `rnx_init`/`rnx_last_error` declarations, and any `/** */` doc comments from the exports. `--lib-prefix <p>` renames every export to `p_<name>`; bare names stay the default.

Ownership: the host owns every buffer it passes in. Borrowed pointers are valid for the call only, so copy what you keep. Nothing heap-owned crosses back: `String` and `Pointer` returns are rejected, and throwing exports are rejected at compile time.

Embedding: `rnx_init(argc, argv)` is available for argv control, but a host that never calls it still works. The first wrapper call runs a thread-safe once-guard that installs guard pages and readies the runtime. Wrappers never unwind or abort into the host: a panic or uncaught throw inside an export returns the sentinel for its type (`INT64_MIN`, `false`, quiet NaN, nothing for `Void`) and stores the message for `rnx_last_error()`, which is per-thread, cleared on entry, and carries only the message. Check it after any sentinel return.

## Auditing the surface

`unsafe` surface is counted: `rnx audit` reports `unsafe {}` sites, raw `Pointer`/`Address` uses, and `from native` imports per package for CI gating. Manifests carry the badge (`has_hazard: bool`), surfaced by `rnx doc` and `rnx audit` alike. `rnx audit --licenses` reports the license graph instead: per-package SPDX, effective linkage, obligation class, and conflict notes, with `--deny-license` failing the audit on denied ids.

## Files

Filesystem work lives in `@std/fs`: `import fs, { File, Path } from "@std/fs";`. `File.open(path, mode)` returns a buffered OS handle; `mode` is `OpenMode.Read`, `Write`, `Append`, or `ReadWrite`. A refused open gives `isOpen == false` instead of throwing, and every other fallible handle operation answers `Result`. `File.create(path, mode)` opens for writing with `WriteMode.CreateNew`, `Create`, `Overwrite`, or `Append`. Opened files require `close()`. The text path (`readText`/`writeText`) and the binary path (`readBytes`/`writeBytes`) share the handle cursor; `seek`/`tell` move and read it, `len` measures the file, `flush` pushes to the OS while `sync` forces durable storage, and `lockSync`/`tryLockSync`/`unlockSync` take an advisory lock shared by every handle on the same path. The binary path moves bytes directly between the OS handle and a `ByteBuffer` with no intermediate copy.

```rnx
import { File, OpenMode } from "@std/fs";
import { ByteBuffer } from "@std/bytes";

let f = File.open("/tmp/rnx-notes.txt", OpenMode.Write);
f.writeText("hello bytes");
f.close();
let g = File.open("/tmp/rnx-notes.txt", OpenMode.Read);
let buf = ByteBuffer.allocate(32);
let n = g.readBytes(buf, 0, 11).unwrapOr(-1);
g.close();
println!(n, buf.readString(0, n));
```

Reads on a closed handle answer `Err`, and a refused open reads as `isOpen == false`. One-shot work lives on the `fs` namespace, and every fallible call answers `Result`. Only `File.open`/`File.create` keep the `isOpen` sentinel for a refused open:

| Call | Purpose |
|---|---|
| `fs.readText` / `fs.writeText` | whole-file text I/O (`WriteMode` picks create, overwrite, or append) |
| `fs.readBytes` / `fs.writeBytes` | whole-file binary I/O through `ByteBuffer` |
| `fs.stat` | metadata snapshot (`FileStat`: size, kind flags, modified time, mode bits) |
| `fs.exists` / `fs.isFile` / `fs.isDir` | boolean probes that never fail |
| `fs.readDir` / `fs.glob` | directory names / pattern matches, both sorted for deterministic builds |
| `fs.mkdir` / `fs.mkdirAll` | one level / recursive directory creation |
| `fs.copy` / `fs.move` / `fs.rename` | copy with `CopyMode`, cross-filesystem move, same-filesystem rename |
| `fs.remove` / `fs.removeAll` | one file or empty directory / full tree |
| `fs.symlink` / `fs.readLink` | create / read symbolic links |
| `fs.chmod` / `fs.truncate` / `fs.fsync` | permission bits / resize / flush to durable storage |

`Path.exists`, `Path.isFile`, `Path.isDir`, `Path.join`, `Path.dir`, `Path.base`, `Path.ext`, and `Path.isAbs` cover path queries without opening handles.

The bare name is sync and blocks the caller; appending `Async` queues the same work on the process-wide fs pool and returns a `Promise`. Await it, writing out the `Result` type, since `await` erases to `Any`:

```rnx
import fs from "@std/fs";

fs.writeText("/tmp/rnx-hello.txt", "hello", .Overwrite);
let back: Result<String, String> = await fs.readTextAsync("/tmp/rnx-hello.txt");
println!(back.unwrapOr("missing"));
```

That prints `hello`. Every `Async` twin (`readTextAsync`, `writeBytesAsync`, `statAsync`, `readDirAsync`, `globAsync`, `copyAsync`, `moveAsync`, `renameAsync`) settles with the same `Result` its sync original returns.

`fs.mmap(path, mode)` maps a whole file into memory and `fs.mmapAnon(len)` maps zeroed pages; both build an `Mmap` whose raw start comes from `address()` for `Pointer.fromAddress`. Construction and `address()` both require `unsafe`, and writes through a `.ReadWrite` map reach the file after `flush()`:

```rnx
import fs from "@std/fs";

fs.writeText("/tmp/rnx-map.bin", "xxxxxxxx", .Overwrite);
unsafe {
    let m = fs.mmap("/tmp/rnx-map.bin", .ReadWrite).unwrap();
    let p = Pointer.fromAddress<Byte>(m.address());
    p.write(72);
    m.flush();
    m.close();
}
println!(fs.readText("/tmp/rnx-map.bin").unwrapOr("?"));
```

That prints `Hxxxxxxx`. The lifetime rule is load-bearing: `close()` unmaps the region, so every address taken from it must be forgotten first. Using one afterwards reads freed memory. And when another process truncates the file below a mapped page, the next touch faults in a way nothing can catch: the OS delivers SIGBUS on POSIX (an access violation on Windows), which no `Result` and no `catch` can cover. Size the file before mapping it and never truncate a mapped file.

## Terminal I/O

Terminal work lives in `@std/io`: `import io, { ColorLevel } from "@std/io";`. The default import binds the module namespace holding the free functions below; file I/O stays in `@std/fs`. Streams are `stdin()` / `stdout()` / `stderr()` calls returning `File` handles, each duplicating its descriptor, so closing the handle never closes descriptors 0, 1, or 2:

```rnx
import io from "@std/io";

let inn = io.stdin();
println!(inn.isOpen);
inn.close();
```

`write` prints one value with a trailing newline on stdout; `writeError` matches it on stderr so error text stays separate when either side is piped; `writeRaw` writes bytes as-is with no newline and no pretty-printing:

```rnx
import io from "@std/io";
import { ByteBuffer } from "@std/bytes";

io.write("hello");
io.write([1, 2, 3]);
io.writeRaw(ByteBuffer.fromString("AB"));
io.writeError("boom");
```

One shared renderer formats every value: arrays as `[a, b]`, maps in insertion order as `{k: v}`, class instances in declaration order as `Name{field: value}`, results as `Ok(v)` and `Err(e)`. Nesting deeper than 3 renders as `...`, and a value that contains itself renders as `<cycle>`. Strings print as-is, never quoted and never re-escaped. Colors follow `colorProfile()` when stdout is a terminal and stay out otherwise. `print` forwards each of its arguments through this same renderer and joins them with spaces:

```rnx
import io from "@std/io";
import { Map } from "@std/collections";

let m = new Map<String, Int>();
m.set("ore", 7);
io.write(m);
io.write(Result.Ok<Int, String>(42));
io.write(Result.Err<Int, String>("boom"));
println!([1, 2], "x");
```

That prints `{ore: 7}`, `Ok(42)`, `Err(boom)`, and `[1, 2] x`. A `Point(1, 2)` struct would render as `Point{x: 1, y: 2}`.

Input answers `Result`: `read` reads stdin to EOF, while `readLine` writes its prompt with no newline first, reads one line, and strips the trailing newline. Pipe input or type a line when running these; `readLine` reports `Err` on EOF with no bytes read:

```rnx
import io from "@std/io";

let r = io.read();
println!(r.isOk());
```

```rnx
import io from "@std/io";

let line = io.readLine("> ");
println!(line.isOk());
```

Size and color queries adapt to the terminal: `isTTY` reports whether stdin is a terminal, `width` and `height` fall back to 80 by 24 when the size cannot be read, and `colorProfile` derives the `ColorLevel` tier from `NO_COLOR`, `COLORTERM`, `TERM`, and the TTY state:

```rnx
import io, { ColorLevel } from "@std/io";

println!(io.isTTY() == true || io.isTTY() == false);
println!(io.width() > 0);
println!(io.height() > 0);
println!(io.colorProfile() == ColorLevel.Ascii || true);
```

`setRawMode` toggles character-at-a-time, no-echo input and answers `Result` rather than throwing. `Ok(true)` reports success and `Err(message)` reports stdin that is not a TTY. Callers restore with `setRawMode(false)`; the runtime also restores the saved mode automatically at process exit. `clear` homes the cursor with TTY-guarding: a no-op returning normally when stdout is not a TTY, never an error:

```rnx
import io from "@std/io";

let r = io.setRawMode(false);
println!(r.isOk() || r.isErr());
io.clear();
```

`print` stays in the prelude as a shim over `io.write`, so existing programs keep working with no import. Color, newline, and pretty-printing decisions belong to `@std/io`.

## Process control

Child-process I/O uses `ByteBuffer` on both ends. `Process.spawn` returns a `ChildProcess` with piped `stdin`/`stdout`/`stderr`; `Process.run` captures a command to completion into `ProcessOutput` with `exitCode`, `stdoutText()`, and `stderrText()`.

```rnx
import { Process } from "@std/process";

let out = Process.run("echo", ["hello"]);
println!(out.exitCode);
println!(out.stdoutText().contains("hello"));
```

For interactive children, `writeStdin`/`readStdout` move `ByteBuffer` contents, `tryWait` polls (`null` while running, the code after exit), `wait` reaps and returns the exit code, and `kill(signal)` defaults to `15` (SIGTERM). Dropping a child detaches it; spawned children require `wait()`.

## Handle, path, and process reference

Fallible handle operations answer `Result`; only `File.open`/`File.create` keep the `isOpen` sentinel for a refused open, and reads on a closed handle answer `Err`.

| Call | Answers | Notes |
|---|---|---|
| `File.open(path, OpenMode.Read/Write/Append/ReadWrite)` | handle; `isOpen == false` when refused | buffered OS handle; opened files require `close()` |
| `File.create(path, WriteMode.CreateNew/Create/Overwrite/Append)` | handle; `isOpen == false` when refused | opens for writing |
| `readText` / `writeText` | `Result` | text path; shares the handle cursor |
| `readBytes(buf, off, n)` / `writeBytes` | `Result` | binary path; zero-copy between OS handle and `ByteBuffer` |
| `seek` / `tell` / `len` | `Result` | move, read, and measure the cursor |
| `flush` / `sync` | `Result` | push to OS / force durable storage |
| `lockSync` / `tryLockSync` / `unlockSync` | `Result` | advisory lock shared by every handle on the path |
| `close()` | — | required; `mmap` `close()` unmaps the region |

| Path query | Returns |
|---|---|
| `Path.exists(p)` / `Path.isFile(p)` / `Path.isDir(p)` | `Bool`, never fails |
| `Path.join(a, b)` / `Path.dir(p)` / `Path.base(p)` | `String` |
| `Path.ext(p)` / `Path.isAbs(p)` | `String` / `Bool` |

The bare name is sync and blocks the caller; appending `Async` queues the same work on the process-wide fs pool and returns a `Promise`. Await it, writing out the `Result` type, since `await` erases to `Any`. Every `Async` twin settles with the same `Result` its sync original returns.

| Child call | Returns |
|---|---|
| `Process.spawn(cmd, args)` | `ChildProcess` with piped `stdin`/`stdout`/`stderr` |
| `Process.run(cmd, args)` | `ProcessOutput`: `exitCode`, `stdoutText()`, `stderrText()` |
| `tryWait()` | `null` while running, the code after exit |
| `wait()` | exit code; reaps the child (required) |
| `kill(signal = 15)` | signals; default is SIGTERM |

```rnx
import { Process } from "@std/process";

let out = Process.run("echo", ["hello"]);
assert(out.exitCode == 0, "exit code");
assert(out.stdoutText().contains("hello"), "captured");
```

## Summary

- `unsafe` scopes three operations (`E201`/`E202` enforce the boundary); `from native "lib"` declares foreign functions.
- `rnx build --lib` exports C-ABI wrappers plus headers; `rnx audit` counts the surface.
- `File.open`/`create` with text and zero-copy binary paths plus `close`; `Path` for queries; `fs` one-shots with `*Async` pool twins; `mmap` under `unsafe` with OS-level fault rules.
- `io.write`/`writeError` with pretty-printing plus `writeRaw` for exact bytes; `read`/`readLine` answering `Result`; `isTTY`/`width`/`height`/`colorProfile` queries; `setRawMode` with `Result` and TTY-guarded `clear`; `print` as a prelude shim over `io.write`.
- `Process.spawn`/`run` with `ByteBuffer` pipes; `wait` reaps, `kill` signals, `tryWait` polls.

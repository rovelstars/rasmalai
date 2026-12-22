# linker

A port of the Rust linker's object-format writers (`compiler/linker/src`) to rnx.
The native ELF path is complete and verified byte-for-byte against the Rust code
on fixture inputs. The Mach-O, PE, and wasm writers are ported the same way.

## Modules

| File | Rust source |
| --- | --- |
| `bytesx.rnx` | shared byte helpers (no single Rust file; replaces `Vec<u8>` plumbing) |
| `obj.rnx` | `core/obj.rs` |
| `strtab.rnx` | `core/string.rs` |
| `symdb.rnx` | `core/symdb.rs` |
| `target.rnx` | `target/{mod,elf,x86_64,aarch64}.rs` |
| `graph.rnx` | `core/graph.rs` |
| `layout.rnx` | `core/layout.rs` |
| `writer.rnx` | `core/writer.rs` |
| `archive.rnx` | `core/archive.rs` |
| `native.rnx` | byte-level core of `native.rs` plus archive bundling from `lib.rs` |
| `macho.rnx` | `macho.rs` |
| `pe.rnx` | `pe.rs` |
| `wasm.rnx` | `wasm.rs` |
| `lib.rnx` | package facade |

The ELF entry point is `linkStaticBytes`:

```
linkStaticBytes(inputs: Array<ByteBuffer>, labels: Array<String>,
    commandLines: Array<Bool>, entry: String, machine: Int, staticLink: Bool,
    strip: Bool, icf: Bool, pie: Bool, base: Int): LinkResult throws
```

`machine` is 62 for x86_64 and 183 for aarch64. `LinkResult` carries the output
image plus counters (`total`, `keptSections`, `gotSlots`, `pltEntries`,
`folded`). The pipeline runs parse, mark, ICF fold, TLS and common collection,
the eh_frame plan, slot planning, synthetic sections, layout, symbol table,
section/segment table, output write, and the build-id patch when `strip` is set.
`bundleStaticLibraryWithSeeds` and `writeDeterministicArchive` cover the
archive side.

The Mach-O entry point is `linkMachBytes`:

```
linkMachBytes(objectBytes: Array<ByteBuffer>, objectLabels: Array<String>,
    libraryBytes: Array<ByteBuffer>, tbdTexts: Array<String>,
    tbdLabels: Array<String>, entry: String): MachLinkResult throws
```

`MachLinkResult` carries the output image plus counters (`imageSize`,
`sections`, `imports`, `symbols`, `codeSignatureSize`). The pipeline parses
objects and `.tbd` stubs, selects archive members, merges sections by
segment/name pair, collects definitions, commons, and undefined symbols,
classifies imports (stub sections when any import exists), lays out the
`__PAGEZERO`/`__TEXT`/`__DATA_CONST`/`__DATA`/`__LINKEDIT` segments, assigns
GOT slots and stub instructions, applies relocations (branch, page, GOT-load,
unsigned, subtractor pairs, TLS variables), builds the nlist/string tables plus
the chained-fixup bind and rebase byte streams, and emits the image with an
adhoc code signature. Path-based inputs (`ObjectPath`, `LibraryPath`, the mmap
reader) and the file write are deferred; the entry takes in-memory bytes and
returns the image, the same shape as the ELF facade.

The PE entry point is `linkPeBytes`:

```
linkPeBytes(objectBytes: Array<ByteBuffer>, objectLabels: Array<String>,
    libraryBytes: Array<ByteBuffer>, entry: String, subsystem: Int): PeLinkResult throws
```

`PeLinkResult` carries the output image plus counters (`imageSize`, `imports`,
`baseRelocations`, `sections`). The pipeline parses objects and import-library
archives, pulls the archive members a symbol reference needs, drops metadata
sections, dedupes COMDAT groups, merges sections by output name, allocates
commons, collects definitions (with weak-external fallbacks), classifies imports
and reserves thunk stubs, assigns RVAs, builds the import data
(ILT/IAT/hint-name/DLL bytes and the import directory), fills the thunks,
applies COFF relocations with addends in place, sorts `.pdata`, writes the base
relocation blocks, and emits the PE32+ image with the DOS stub. Path-based
inputs (`ObjectPath`, `LibraryPath`, the mmap reader) and the file write are
deferred; the entry takes in-memory bytes and returns the image, the same shape
as the ELF and Mach-O facades.

The wasm entry point is `linkWasmBytes`:

```
linkWasmBytes(objectBytes: Array<ByteBuffer>, archiveBytes: Array<ByteBuffer>): Bytes throws
```

The pipeline parses relocatable wasm objects (type/import/function/table/memory/
global/element/code/data sections, the `linking` custom section with the symbol
table, and the `reloc.CODE`/`reloc.DATA` custom sections), indexes archive
members by their defined symbol names, pulls members on demand until no new
undefined name resolves, collects definitions with weak-strong replacement,
dedupes function types across objects, assigns import slots (external modules
keep imports; `env`-module imports resolve against definitions or the synthetic
names), synthesizes the stack-pointer global plus `__memory_base`/`__table_base`
globals, lays out function indices, table slots (slot 0 stays empty, element
segments and table-index relocations feed it), and the linear-memory data image
(`DATA_BASE`-relative, 16-aligned), applies the wasm relocations into the padded
LEB sites, and emits one command module with the `memory`/`_start` exports, the
data-count section when data is non-empty, and the data segment. Path-based
inputs (`ObjectPath`, `ArchivePath`, the mmap reader) and the file write are
deferred; the entry takes in-memory bytes and returns the image, the same shape
as the ELF, Mach-O, and PE facades.

## Equivalence

Each pipeline test in `tests/elf.rnx`, `tests/macho.rnx`, and `tests/pe.rnx` assembles fixture
objects with `llvm-mc`, links them through the port, and byte-compares the
result against the Rust oracle.

The ELF oracle lives in `/tmp/opencode/linkoracle` (outside the repo): a
Cargo workspace that path-depends on `compiler/linker`, replays the same
pipeline from the crate's public primitives plus verbatim copies of the private
helpers (`seed_synthetics`, `synth_list`, `fill_synthetics`, the `pie_*` set,
`patch_build_id`, `member_symbols`), and writes the golden image. Build it once:

```sh
cd /tmp/opencode/linkoracle && cargo build
```

Usage: `linkoracle <x86_64|aarch64> <entry> <out.bin> <obj...>`. The tests look
for the binary at `/tmp/opencode/linkoracle/target/debug/linkoracle`; set
`LINK_ORACLE` to point elsewhere. All four ELF tests pass:

- `x86StaticPipelineMatchesOracle`: static `_start` + `foo`, byte-compare.
- `x86StaticPipelineWithDataMatchesOracle`: `.data`, `.bss`, `.init_array`,
  RIP-relative loads, byte-compare.
- `aarch64StaticPipelineMatchesOracle`: same shape on aarch64 ELF,
  byte-compare (base `0x400000`, machine 183).
- `strippedPipelineDropsSymtabAndRuns`: structural check that stripping shrinks
  the image and keeps the ELF magic.

The Mach-O oracle lives in `target/macho-out` (inside the repo, gitignored, on
disk because `/tmp` quota is tight): a Cargo workspace that path-depends on
`compiler/linker` and calls `macho::link` from its public primitives on
in-memory object bytes, `llvm-ar` archives, and `.tbd` text. The project is
kept at `target/macho-out` in this working copy; if it is missing, recreate
`target/macho-out/Cargo.toml` with:

```toml
[package]
name = "macholink"
version = "0.1.0"
edition = "2021"

[dependencies]
linker = { path = "<repo-root>/compiler/linker" }

[workspace]
```

and `target/macho-out/src/main.rs` with:

```rust
use std::path::Path;
use linker::macho::{link, MachInput};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let entry = &args[1];
    let out = Path::new(&args[2]);
    let mut inputs: Vec<MachInput> = Vec::new();
    for path in &args[3..] {
        let bytes = std::fs::read(path).expect("read input");
        if path.ends_with(".tbd") {
            inputs.push(MachInput::Tbd(String::from_utf8_lossy(&bytes).into_owned(), path.clone()));
        } else if path.ends_with(".a") {
            inputs.push(MachInput::Library(bytes));
        } else {
            inputs.push(MachInput::Object(bytes));
        }
    }
    let stats = link(&inputs, out, entry).expect("link");
    println!("{} {} {} {}", stats.image_size, stats.sections, stats.imports, stats.symbols);
}
```

Build it once:

```sh
cd target/macho-out && cargo build
```

Usage: `macholink <entry> <out.bin> <input...>`. The tests look for
`target/macho-out/target/debug/macholink` relative to the package directory;
set `MACHO_ORACLE` to point elsewhere. Twelve Mach-O tests pass:

- `tbdReadsInlineAndBlockSymbols`, `tbdWithoutInstallNameIsRejected`: 1:1 ports
  of the two `#[cfg(test)]` cases in `macho.rs`.
- `x86StaticPipelineMatchesOracle`: static `_start` + `foo` with a cross-object
  `call`, byte-compare.
- `x86StaticPipelineWithDataMatchesOracle`: `.data`/`.zero`, GOT_LOAD with the
  `0x8b` to `0x8d` instruction patch, byte-compare.
- `x86ImportPipelineMatchesOracle`: undefined `_exit` resolved through a `.tbd`
  stub (code import stub `ff 25`), byte-compare.
- `x86CommonPipelineMatchesOracle`: `.comm` common symbol laid into `__DATA,__bss`
  zerofill with a common nlist entry, byte-compare.
- `x86PointerPipelineMatchesOracle`: `.quad` pointer rebase plus an import bind
  site in `__data`, byte-compare (exercises the rebase and bind opcode streams).
- `x86ArchivePipelineMatchesOracle`: member selection from an `llvm-ar` archive,
  byte-compare.
- `arm64StaticPipelineMatchesOracle`: cross-object `bl foo` branch, byte-compare.
- `arm64PagePipelineMatchesOracle`: adrp/pageoff12 pair over `.data`, byte-compare.
- `arm64ImportPipelineMatchesOracle`: GOT_LOAD page pair plus a branch import
  stub, byte-compare.
- `crossObjectCommonReferenceRejectedLikeOracle`: structural check that the port
  and the oracle reject a common symbol referenced across objects with the same
  error text (the Rust linker keeps such names in the undefined set).

Fixtures assemble with `llvm-mc --triple=x86_64-apple-darwin` and
`--triple=arm64-apple-darwin`; both triples are available here (LLVM 23).

The PE oracle lives in `target/pe-out` (inside the repo, gitignored, on disk
because `/tmp` quota is tight): a Cargo workspace that path-depends on
`compiler/linker` and calls `pe::link` from its public primitives on in-memory
object bytes and import-library archives. The project is kept at `target/pe-out`
in this working copy; if it is missing, recreate `target/pe-out/Cargo.toml` with:

```toml
[package]
name = "pelink"
version = "0.1.0"
edition = "2021"

[dependencies]
linker = { path = "<repo-root>/compiler/linker" }

[workspace]
```

and `target/pe-out/src/main.rs` with:

```rust
use std::path::Path;
use linker::pe::{link, PeInput};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let entry = &args[1];
    let subsystem: u16 = args[2].parse().expect("subsystem");
    let out = Path::new(&args[3]);
    let mut inputs: Vec<PeInput> = Vec::new();
    for path in &args[4..] {
        let bytes = std::fs::read(path).expect("read input");
        if path.ends_with(".a") {
            inputs.push(PeInput::Library(bytes));
        } else {
            inputs.push(PeInput::Object(bytes));
        }
    }
    let stats = link(&inputs, out, entry, subsystem).expect("link");
    println!("{} {} {} {}", stats.image_size, stats.imports, stats.base_relocations, stats.sections);
}
```

Build it once:

```sh
cd target/pe-out && cargo build
```

Usage: `pelink <entry> <subsystem> <out.bin> <input...>`. The tests look for
`target/pe-out/target/debug/pelink` relative to the package directory; set
`PE_ORACLE` to point elsewhere. Eleven PE tests pass:

- `shortImportMemberParses`, `longImportMemberParses`, `nonImportMembersAreIgnored`,
  `debugSectionsAreMetadata`: 1:1 ports of the four `#[cfg(test)]` cases in `pe.rs`.
- `x86StaticPipelineMatchesOracle`: static `_start` + `foo` with a cross-object
  `call` (REL32), byte-compare.
- `x86StaticPipelineWithDataMatchesOracle`: `.data` with an ADDR64 pointer to a
  cross-object `foo`, a `.comm` common resolved through the commons table, and a
  `.reloc` base-relocation block, byte-compare.
- `x86ImportPipelineMatchesOracle`: undefined `ExitProcess` resolved through a
  synthesized import member (thunk `ff 25`, IAT slot, `.idata` directory),
  byte-compare.
- `x86MultiImportPipelineMatchesOracle`: two import libraries (kernel32.dll,
  msvcrt.dll) exercising DLL group ordering and per-group export sorting,
  byte-compare.
- `x86ArchivePipelineMatchesOracle`: member pull from an `llvm-ar` archive,
  byte-compare.
- `addr32PipelineRejectedLikeOracle`: structural check that the port and the
  Rust writer reject every ADDR32 site with the same error text. pe.rs range-checks
  `IMAGE_BASE + rva + addend` against i32, and IMAGE_BASE `0x140000000` does not
  fit, so kind-2 relocations always fail on both sides.
- `duplicateSymbolRejectedLikeOracle`: structural check that duplicate
  definitions fail with the same error text.

Fixtures assemble with `llvm-mc --triple=x86_64-pc-windows-msvc` and
`--triple=x86_64-w64-windows-gnu` (LLVM 23); the msvc triple crashes llvm-mc
on `.comm`, so the common-symbol fixture uses the gnu triple. Import-library
members are synthesized with the same byte layout as the `pe.rs` test helpers
and bundled with `llvm-ar`.

The wasm oracle lives in `target/wasm-out` (inside the repo, gitignored, on
disk because `/tmp` quota is tight): a Cargo workspace that path-depends on
`compiler/linker` and calls `wasm::link_bytes` from its public primitives on
in-memory object bytes and `ar` archives. The project is kept at
`target/wasm-out` in this working copy; if it is missing, recreate
`target/wasm-out/Cargo.toml` with:

```toml
[package]
name = "wasmlink"
version = "0.1.0"
edition = "2021"

[dependencies]
linker = { path = "<repo-root>/compiler/linker" }

[workspace]
```

and `target/wasm-out/src/main.rs` with:

```rust
use std::path::Path;
use linker::wasm::{link_bytes, WasmInput};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let out = Path::new(&args[1]);
    let mut inputs: Vec<WasmInput> = Vec::new();
    for path in &args[2..] {
        let bytes = std::fs::read(path).expect("read input");
        if path.ends_with(".a") {
            inputs.push(WasmInput::Archive(bytes));
        } else {
            inputs.push(WasmInput::Object(bytes));
        }
    }
    let bytes = link_bytes(&inputs).expect("link");
    std::fs::write(out, &bytes).expect("write output");
    println!("{}", bytes.len());
}
```

Build it once:

```sh
cd target/wasm-out && cargo build
```

Usage: `wasmlink <out.bin> <input...>`; `.a` inputs are archives, everything
else is an object. The tests look for `target/wasm-out/target/debug/wasmlink`
relative to the package directory; set `WASM_ORACLE` to point elsewhere.

The wasm fixtures come from the ported `Builder` from the `#[cfg(test)]`
module of `wasm.rs` (shipped as test-support code in `tests/wasm.rnx`): it
emits wasm object bytes with the `linking` custom section, symbol table, and
`reloc.CODE`/`reloc.DATA` custom sections, so both sides link identical
inputs. llvm-mc cannot assemble wasm32 objects cleanly on the LLVM 23 here
(`drop` type mismatches, sizeless-function crashes), so the Builder is the
fixture surface. Nineteen wasm tests pass:

- `linksTwoObjectsAndExportsStart`, `patchesMemoryAddressesAndIsDeterministic`,
  `assignsTableSlotsThroughElementSegments`, `pullsArchiveMembersOnDemand`,
  `rejectsUnknownRelocationsAndDuplicateSymbols`,
  `resolvesHeapBaseAndStackPointer`, `missingStartIsReported`,
  `readsShortArchiveNames`: 1:1 ports of the eight `#[cfg(test)]` cases in
  `wasm.rs`.
- `lebCanonicalFormsMatchRust`: hand-computed canonical ULEB/SLEB edge values
  (0, 127, 128, u32 max, -1, -64, -65, -128) pin the LEB choices the byte
  parity depends on.
- `wasmSimpleStartMatchesOracle`, `wasmTwoObjectsMatchesOracle`,
  `wasmExternalImportMatchesOracle`, `wasmMemoryDataMatchesOracle`,
  `wasmAddendDataMatchesOracle`, `wasmTableSlotsMatchesOracle`,
  `wasmHeapStackMatchesOracle`, `wasmArchivePullMatchesOracle`: the same
  fixture bytes written to disk, linked through the port and the oracle,
  byte-compared. They cover a static function, a cross-object call through a
  dropped `env` import, a kept `wasi_snapshot_preview1` import (import section
  plus call-to-slot), memory data with a padded-SLEB address site, a negative
  relocation addend, table slots plus the element section, `__stack_pointer`/
  `__heap_base` resolution with global-get initializer translation, and
  on-demand archive member pull.
- `wasmUnknownRelocRejectedLikeOracle`, `wasmMissingStartRejectedLikeOracle`:
  structural checks that the port and the oracle fail with the same error text.

Run from `compiler/selfhost`:

```sh
RNX_VENDOR_DIR="$PWD/../stdlib/src" rnx test -p linker
```

## Deviations from the Rust code

These are deliberate, and none changes output on the tested inputs:

- `Vec<u8>` becomes a `Bytes` class (`Array<Int>` plus a live length). The final
  image is allocate-then-fill; write helpers take absolute `at` offsets instead
  of Rust's sub-slice `&mut [u8]` cursors.
- Output goes to an in-memory `Bytes` and `fs.writeBytes`, not a `memmap2`
  mapping.
- Relocation application bounds-checks against the whole buffer rather than a
  per-section subslice. Offsets are identical on valid inputs; the check is
  just wider.
- `BTreeMap`/`BTreeSet` become `Map`/`Set` from `@std/collections` keyed by
  20-digit zero-padded pair/triple strings, with `sortedKeys()`/`sortedValues()`
  for deterministic ordered iteration.
- `dyn Target` becomes one `Target` class with an integer `machine` field, so
  dispatch is an explicit branch instead of vtable calls.
- Errors are plain `String` payloads matching the Rust message text, thrown as
  `throw` expressions. There is no error-class hierarchy. Throw payloads are
  always inline strings or plain `String` locals; the JIT rejects payloads that
  are lambda call results.
- Archive member names are sized with `String.length()` (character count)
  where Rust uses byte length. Fixture and real-world archive names are ASCII,
  so the two agree; non-ASCII names would diverge.
- Numeric field parsing masks on `UInt` conversion where Rust uses wrapping
  types, so overflow wraps the same way.
- `MarkState` wraps the mark phase's `kept`/`queue` arrays in a class so the
  inner closures can capture them; the JIT cannot capture nested arrays.
  Enum comparisons inside closures also miscompile in the current JIT, so
  section-class predicates live in plain functions (`mergesInFn`, `followFn`)
  with explicit parameters.
- Mach-O `Option<Placement>` becomes a sentinel `-1` out-section index plus a
  parallel offset array; `Option`-carrying return values become small classes
  with `-1` fields (`RelocTarget`, `SitePair`, `ExportHit`).
- Mach-O archive members are `Vec<Option<Object>>` in Rust; the port keeps a
  parallel `taken` flag array. Member bytes are zero-copy `ByteBuffer` views.
- Rust's `checked_*` overflow guards on 64-bit `usize` are unreachable for the
  u32-derived offsets and counts macho.rs adds; the port uses plain `Int`
  arithmetic, which wraps identically on every reachable input.
- Stable sorts by name (Mach-O locals and extdefs) are made explicit with a
  composite key (`name` + `0x01` + zero-padded construction index) so duplicate
  local names keep Rust's order regardless of sort stability.
- Mach-O `MachInput` labels: the port takes caller-provided labels where Rust
  hardcodes `<object>` for in-memory inputs; labels only appear in error text.
- Mach-O section, segment, and symbol-string decoding accepts whatever
  `ByteBuffer.readString` decodes; Rust uses `from_utf8_lossy`. Fixture names
  are ASCII, so behavior matches on every exercised path. Name fields are
  sized with `String.length()` (character count) where Rust uses byte length,
  same as the archive-name note above.
- PE `Symbol.aux` (`Vec<[u8; 18]>`) is flattened to `hasAux`/`auxTag`/`auxSel`
  fields: every Rust read goes through `aux.first()` (the 4-byte tag) or
  `aux[0][14]` (the COMDAT selection byte), so nothing else is stored.
- PE `Option<Placement>` uses the same `-1` sentinel plus parallel offset array
  as Mach-O; `Target` becomes a `PeTarget` class with an `rva`, a `sec` index
  (`-1` for `None`/absolute), and a `secOff`.
- PE `importSymbols` and `absolute` store their `Int` values as decimal strings:
  the JIT misreads a `Some(0)` map value as null, and both maps legitimately
  hold zero (import index 0, absolute value 0). The other PE maps hold values
  that are provably nonzero on reachable inputs and stay `Map<Int, Int>`.
- PE import thunks store the offset inside `.text` data, and `import_target`
  hands that offset out as the target RVA. The Rust code does exactly the same
  (thunk RVAs are only formed in `fill_thunks`, as `rva + off`), so the quirk is
  preserved verbatim rather than fixed.
- The PE `PeImportDef` field is named `exportName`; `export` is a reserved
  token in rnx. The value is identical.
- PE archive `/N` long-name references past the end of the `//` symbol table
  make Rust panic on the out-of-range slice; the port clamps to an empty name
  and skips the member. Valid archives never reach this.
- PE COMDAT dedupe and `.pdata` sorting rely on Rust's stable sorts; the port
  makes the order explicit with composite keys (selection signature, pdata
  first-word + construction index), same pattern as the Mach-O locals.
- wasm `WasmInput` becomes two byte arrays (objects, archives). Rust labels
  in-memory objects `object{index}` by their position in the interleaved input
  list; the port labels by position in the object list, which agrees whenever
  objects precede archives. Labels appear only in error text.
- The wasm test `Builder` keeps its shape but renames the methods that collide
  with rnx reserved words: `ty`/`import`/`import_global`/`function` become
  `addType`/`addImport`/`addImportGlobal`/`addFunction`, `TestSymbol` becomes
  `WasmTestSym`, and the builder global `init` field becomes `initVal`. The
  Rust `start_body` helper is unused by its tests and was not ported.
- wasm relocation sites keep Rust's padded-LEB widths: `write_uleb_width`/
  `write_sleb_width` write into the exact site width scanned from the reloc
  offset, so patching never changes a body length. u32 conversions mask
  explicitly; `align_up`/saturating-add values stay far below the `Int` range,
  so plain arithmetic wraps identically on every reachable input. The
  `checked_add` on a data symbol address is unreachable for u32-derived
  offsets; the `checked_sub` guard in `functionOffset` is kept as an explicit
  `index < base` error path.
- wasm `const_value` and `translate_init` swallow parse errors via manual LEB
  scans that mirror Rust's `.ok()?` control flow exactly. rnx `Int` wraps where
  a debug-build Rust would panic on a malformed 64-bit-shift LEB; well-formed
  objects never reach it.
- wasm maps whose values are legitimately zero (`import_func_slots`,
  `import_global_slots`, `imported_func_map`, `imported_global_map`,
  `type_keys`) store their `Int` values as decimal strings, same as the PE
  `importSymbols`/`absolute` note; `table_slots` holds provably nonzero slot
  numbers and stays `Map<String, Int>`.
- wasm `while true` loops that exit only by returning are rewritten as
  done-flag loops so the checker sees a provable exit; the control flow is
  unchanged. `STACK_SIZE` is spelled `1048576` because const values must be
  literals.
- wasm section and symbol names accept whatever `ByteBuffer.readString`
  decodes; Rust uses `from_utf8`/`from_utf8_lossy`. Fixture names are ASCII,
  so the two agree on every exercised path. `add_name` sizes names with
  `String.length()` (character count) where Rust uses byte length, same as the
  archive-name note above.

## Deferred

Deferred with reasons, no silent stubs:

- cc/ld driver invocation, sysroot/CRT/pack logic, `/usr/lib/gcc` probing:
  the Rust crate builds these on top of `memmap2`, file handles, and process
  plumbing that has no rnx equivalent here yet.
- `plan.rs` cache, `lto.rs`, `selection.rs`: separate crates' worth of logic
  with no byte-level surface to verify against.
- `ArchiveRefKnown` static-lifetime inputs: rnx has no equivalent lifetime
  story for borrowed archive views; members are copied instead.
- `macho.rs` path inputs (`ObjectPath`, `LibraryPath`, the `with_mapped_file`
  mmap reader) and the output file write: the port exposes in-memory bytes
  only, matching the ELF facade shape. The byte-level pipeline itself,
  including archive member parsing and `.tbd` stub parsing, is complete.
- `pe.rs` path inputs (`ObjectPath`, `LibraryPath`, the `with_mapped_file`
  mmap reader) and the output file write: same deferral as Mach-O. The
  byte-level pipeline, including COFF import-library member parsing, is
  complete.
- `wasm.rs` path inputs (`ObjectPath`, `ArchivePath`, the `with_mapped_file`
  mmap reader, the archive mmap reader) and the output file write: same
  deferral as Mach-O and PE. The byte-level pipeline, including `ar` archive
  member parsing, the `linking` symbol table, and the `reloc.CODE`/`reloc.DATA`
  custom sections, is complete.

## Tests

46 tests in `tests/elf.rnx`, `tests/macho.rnx`, `tests/pe.rnx`, and
`tests/wasm.rnx`, all passing. Byte-comparison against the Rust oracles on
x86_64, aarch64, and wasm fixture objects, the eight `wasm.rs` unit-test ports,
the four `pe.rs` unit-test ports, the two `macho.rs` unit-test ports, the LEB
canonical-form pin, and four structural checks (strip, common-reference
rejection, ADDR32 rejection, duplicate-symbol rejection) plus the two wasm
rejection checks.
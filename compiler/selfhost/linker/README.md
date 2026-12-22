# linker

A port of the Rust linker's object-format writers (`compiler/linker/src`) to rnx.
The native ELF path is complete and verified byte-for-byte against the Rust code
on fixture inputs. The Mach-O and PE writers are ported the same way. The wasm
writer is deferred; reasons below.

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
- `wasm.rs` (2767 lines): not ported. It needs its own relocation engine (wasm
  reloc sections) and record writers, plus a new oracle pipeline and fixture
  toolchain wiring; the ELF, Mach-O, and PE ports surfaced repeated
  JIT-subset workarounds (closure captures, throw payloads, enum dispatch,
  return-type inference) that each additional writer would have to rediscover
  against its own code shape. `wasm.rs` additionally carries a `#[cfg(test)]`
  Builder that emits wasm object bytes in Rust, which would need porting before
  any wasm test could compare output.

## Tests

27 tests in `tests/elf.rnx`, `tests/macho.rnx`, and `tests/pe.rnx`, all passing.
Byte-comparison against the Rust oracles on x86_64 and aarch64 fixture objects,
the four `pe.rs` unit-test ports, the two `macho.rs` unit-test ports, and four
structural checks (strip, common-reference rejection, ADDR32 rejection,
duplicate-symbol rejection).
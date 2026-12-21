# linker

A port of the Rust linker's object-format writers (`compiler/linker/src`) to rnx.
The native ELF path is complete and verified byte-for-byte against the Rust code
on fixture inputs. The Mach-O, PE, and wasm writers are deferred; reasons below.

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
| `lib.rnx` | package facade |

The public entry point is `linkStaticBytes`:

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

## Equivalence

Each test in `tests/elf.rnx` assembles fixture sources with `llvm-mc`, links
them through `linkStaticBytes`, and byte-compares the result against the Rust
oracle. The oracle lives in `/tmp/opencode/linkoracle` (outside the repo): a
Cargo workspace that path-depends on `compiler/linker`, replays the same
pipeline from the crate's public primitives plus verbatim copies of the private
helpers (`seed_synthetics`, `synth_list`, `fill_synthetics`, the `pie_*` set,
`patch_build_id`, `member_symbols`), and writes the golden image. Build it once:

```sh
cd /tmp/opencode/linkoracle && cargo build
```

Usage: `linkoracle <x86_64|aarch64> <entry> <out.bin> <obj...>`. The tests look
for the binary at `/tmp/opencode/linkoracle/target/debug/linkoracle`; set
`LINK_ORACLE` to point elsewhere. All four tests pass:

- `x86StaticPipelineMatchesOracle`: static `_start` + `foo`, byte-compare.
- `x86StaticPipelineWithDataMatchesOracle`: `.data`, `.bss`, `.init_array`,
  RIP-relative loads, byte-compare.
- `aarch64StaticPipelineMatchesOracle`: same shape on aarch64 ELF,
  byte-compare (base `0x400000`, machine 183).
- `strippedPipelineDropsSymtabAndRuns`: structural check that stripping shrinks
  the image and keeps the ELF magic.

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

## Deferred

Deferred with reasons, no silent stubs:

- cc/ld driver invocation, sysroot/CRT/pack logic, `/usr/lib/gcc` probing:
  the Rust crate builds these on top of `memmap2`, file handles, and process
  plumbing that has no rnx equivalent here yet.
- `plan.rs` cache, `lto.rs`, `selection.rs`: separate crates' worth of logic
  with no byte-level surface to verify against.
- `ArchiveRefKnown` static-lifetime inputs: rnx has no equivalent lifetime
  story for borrowed archive views; members are copied instead.
- `macho.rs` (2152 lines), `pe.rs` (1836 lines), `wasm.rs` (2767 lines): not
  ported. Each format needs its own relocation engine (Mach-O chained
  fixups, COFF relocation blocks, wasm reloc sections), its own record
  writers, and a new oracle pipeline plus fixture toolchain wiring. The ELF
  port surfaced repeated JIT-subset workarounds (closure captures, throw
  payloads, enum dispatch) that each additional writer would have to rediscover
  against its own code shape. `wasm.rs` additionally carries a `#[cfg(test)]`
  Builder that emits wasm object bytes in Rust, which would need porting before
  any wasm test could compare output.

## Tests

4 tests in `tests/elf.rnx`, all passing. Byte-comparison against the Rust
oracle on x86_64 and aarch64 fixture objects, plus one structural strip check.
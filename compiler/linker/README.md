# Linker

Turns compiled output into host programs.

## API (`src/lib.rs`)

- `host_triple()` — the triple binaries are built for.
- `link_executable()` — statically link an object with the runtime archive
  into a standalone executable.
- `link_executable_dynamic()` — link against an on-disk
  `libruntime_native.so` for fast dev-mode builds.
- `find_shared_runtime_dir()` — locates the shared runtime
  (`$RNX_RUNTIME_DIR`, beside the `rnx` binary, then fallbacks).
- `bundle_static_library()` — produce a static library instead of an
  executable (`rnx build --static`).

The linker shells out to the system toolchain; it contains no codegen of
its own.

## External linker selection (`src/selection.rs`, cc-driver links only)

`link_executable()` and `link_executable_dynamic()` pick a C driver
(`cc`, then `gcc`, then `clang`) and an optional `-fuse-ld=` flag.
Precedence: explicit override (set programmatically), then `RNX_LINKER`,
then `build.linker` in the nearest `Project.config`, then auto.
Values are `auto`, `wild`, `mold`, `lld`, or `system`. Auto order on
Linux is wild, mold, lld (PATH `ld.lld`, else the rustc sysroot
`rust-lld`), then the system linker; wild is Linux-only and skipped on
macOS and Windows. An explicitly requested linker that is not on PATH
warns and falls back. If a chosen external linker cannot be spawned or
the driver rejects its flag, the link retries once with the system
linker; other link failures surface unchanged. The in-house native
linker (`RNX_NATIVE_LINK`) never uses external linkers.

## Native linker (`src/native.rs`, `RNX_NATIVE_LINK=1`)

System files (`crt1.o`, `crti.o`, `crtbeginT.o`, `crtend.o`, `crtn.o`,
`libc.a`, `libm.a`, `libgcc.a`, `libc.so.6`, `libm.so.6`) are found by
searching `$RNX_LIB_DIRS` (colon-separated) first, then
`/usr/lib/gcc/<triplet>/<ver>/`, `/usr/lib/x86_64-linux-gnu`,
`/usr/lib64`, `/usr/lib`, `/lib64`, `/lib`. No compiler driver is run.
Static links always pull the `c` and `m` archives even when the program
has no explicit foreign libraries.

Known gap: native output is `ET_EXEC` (fixed base `0x400000`) in both
static and dynamic modes, while the `cc` reference emits PIE. Release
binaries therefore miss ASLR (RELRO and NX are present). Static PIE
needs `rcrt1.o`/`Scrt1.o` + `crtbeginS.o`/`crtendS.o` selection,
`ET_DYN` output at base 0, `R_X86_64_RELATIVE` entries for every baked
absolute address with a `PT_DYNAMIC` for `_dl_relocate_static_pie`,
working `IRELATIVE` handling in static links, and a 32-bit absolute
relocation audit, plus differential tests against `cc -static-pie`.

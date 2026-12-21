# diagnostics (selfhost port)

rnx port of the Rust `compiler/diagnostics` crate, built and tested with the
stage-0 Rust-built `rnx`. This tree is compiler-internal code. It is not a
published `@std` package and has no stdlib workspace membership; it depends
only on `@std/*` through `RNX_VENDOR_DIR`.

Run the tests from this directory:

```sh
RNX_VENDOR_DIR="$PWD/../../compiler/stdlib/src" rnx test
```

## Layout

- `core.rnx` — `Span`, `Code` (all 56 codes), `Diagnostic`, `LineIndex`,
  `DeclFiles`/`declFile`/`tagNew`, JSON diagnostic rendering.
- `theme.rnx` — `AuraTheme`, `AuraColor`, `ColorMode`, `Stream`.
- `backtrace.rnx` — `FrameOrigin`, `StackFrame`, `nativeFrames`.
- `tree_hook.rnx` — `TreeHook`, `ContextLine`, `render`.
- `lib.rnx` — re-exports, mirroring the Rust crate root.
- `tests/diagnostics.rnx` — the Rust crate's 23 unit tests, ported 1:1.
- `tests/corpus.rnx` — golden rendering corpus (see below).
- `tools/perf.rnx` — rendering loop used for the perf data point.
- `tools/gen_corpus.py` — corpus generator (Rust oracle in `/tmp`, see notes).

The workspace root `compiler/selfhost/Project.config` lists this package as
its only member. There is intentionally no `Project.deplock` in this tree.

## Corpus

`tests/corpus.rnx` holds 58 golden tests: 35 full `render()` cases, 6
`Diagnostic` display strings, 4 JSON outputs, `lineCol`/`lineAt` goldens,
`nativeFrames` and `StackFrame` displays, `declFile`/`tagNew` behavior, and
the full 56-code title table.

Expected bytes were produced by a Rust oracle binary (temporary cargo project
with a path dependency on `compiler/diagnostics`, kept outside the repo)
rendering the same hook table. Eight of the render cases were harvested from
live stage-0 `rnx check` stderr on bad inputs and cross-checked three ways:
the reconstructed hook renders identically in the Rust oracle, in this port,
and to the captured CLI box. The frontend/cli Rust tests assert diagnostic
substrings only, not full boxes, so they contributed no full-render goldens.

## Deviations from the Rust shape

- TTY detection: Rust checks stdout/stderr `is_terminal` per stream. The
  stage-0 public API exposes only stdin TTY (`io.isTTY()` in `@std/io`), and
  importing `__rnx_io_is_tty` from runtime `"io"` is rejected outside
  registry-verified `@std/*`. Both streams use the stdin check. This differs
  only when stdin and the target stream differ in TTY state.
- Global theme state uses `@std/sync` `AtomicInt.byId(773001/773002)` cells.
  rnx has no static fields, and module-level `let` is not assignable from
  functions.
- `Code` methods are extension methods (rnx enums carry no methods).
  `Code.fromStr` is the free function `codeFromStr`. The `ALL` constant is
  `allCodes()`: const arrays of enums and module-level `let` in library files
  are both rejected by the stage-0 checker.
- `StackFrame.native` is `nativeFrame` (`native` is a keyword). `tagNew`'s
  `from` parameter is `startAt` (`from` is a keyword).
- `paintInto` returns the extended string instead of appending through
  `&mut String`.
- `StackFrame.at()` returns a new frame. The stage-0 interpreter corrupts
  `Int?` fields assigned after construction (init-set fields read back
  correctly; mutated ones do not), so the builder constructs fresh.
- `PathBuf` file fields are `String`. Rendering never prints them except
  through caller-built location strings, so output bytes are unaffected.
- `LineIndex` keeps the Rust byte semantics with an explicit UTF-8 walk:
  columns count bytes, and offsets inside a multi-byte character back off to
  its first byte, exactly as the Rust `is_char_boundary` walk.
- `declFile` is a linear exact-key scan instead of a `BTreeMap` lookup; the
  result is identical for every input the map API can express.
- `tagNew` clamps a negative start to 0; Rust panics on out-of-range slices.
- `Span.equals()` is provided because `==` on rnx structs is identity, not
  the Rust derived value equality.

## Quirks reproduced on purpose

- Pointer padding counts raw characters: a tab in the context line expands
  to four spaces but the pointer pad does not account for it.
- Gutter width floor is 2; line numbers right-align inside it.
- `NO_COLOR` presence check is untrimmed and emptiness-based; `TERM=dumb` is
  compared untrimmed; `CLICOLOR`/`CLICOLOR_FORCE`/`FORCE_COLOR` go through
  the trimmed truthy/off helpers.
- Trace tail prefix is `├─` exactly when a footer follows, else `└─`;
  singular/plural follows the shown count only.
- `nativeFrames` trims, drops the `stack backtrace:` header and blank
  lines, caps at 32 frames, truncates names at 120 characters.
- `escapeJson` leaves DEL (`0x7f`) unescaped and writes other controls as
  lowercase `\u00xx`.
- `Diagnostic` display checks perf-note before warning, and never prints
  the file field.
- `allCodes()` preserves the Rust `ALL` order (S codes before W and P),
  which differs from the enum declaration order.

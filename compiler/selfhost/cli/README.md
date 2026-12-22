//! Phase 9a: the `rnx` command-line driver, ported from
//! `compiler/cli/src` (about 48.9k lines at HEAD a356cbb) over a
//! data-only host seam.
//!
//! This file is the survey and the seam design. It was written
//! before the port code, from a read of `main.rs`, `args.rs`,
//! `cmd/mod.rs` (routing), and the per-command modules, plus oracle
//! transcripts from `target/ci-test/rnx`.

## Survey: driver structure in Rust

The Rust driver has four layers.

1. `main.rs` (441 lines). Detects the color mode from raw argv
   (`term::detect_color_mode` scans for `--no-color` and
   `--color[=value]`, last wins, with `always|yes|true` and
   `never|no|false` synonyms). A fast path handles the exact
   two-token forms `--version` (long build record) and `-V` (short
   line) before clap runs. Everything else goes through clap:
   `Cli::command()` with aura styles, `try_get_matches_from`, then
   `Cli::from_arg_matches`. After parsing it applies `--verbose`
   logging, sysroot discovery and validation, `--print`
   (only `sysroot` is supported, anything else exits 2), the
   offline flag, the no-subcommand rule (a terminal stdin starts
   the REPL, a pipe prints `No subcommand given...` to stderr and
   exits 2), target activation, and resolved-config installation
   (profile defaults from `Project.config`, CLI overrides, and the
   `RNX_RUST_LTO*`, `RNX_PREFER_NATIVE`, `RNX_BACKTRACE` env vars).
   Invalid `--backtrace` values exit 2 here, after clap parsing.

2. `args.rs` (1,274 lines). The clap surface: one `Cli` struct,
   41 subcommands, plus subcommand groups `target`, `sysroot`,
   `cache`, `publish bridge`, `bridge shim`. Global options
   (`--no-color`, `--color`, `-v/--verbose`, `-q/--quiet`,
   `--backtrace`, `--prefer-system`, `--prefer-bundled`,
   `--sysroot`, `--print`, `--offline`) are `global = true`, so
   they parse before or after the subcommand and appear in every
   subcommand's help. Hidden options (`--release`, `-O`,
   `--time-passes`, `--expand-macros`, `--trace`, `--backend`,
   `--perf-map`, `--bench-harness` on build/run/test) parse but
   never appear in help. Enums: `ColorWhen` (auto/always/never),
   `CpuVersionsArg` (fat/baseline), `SbomFormat`
   (cyclonedx/spdx), and clap_complete's `Shell`
   (bash/elvish/fish/powershell/zsh). Custom value parsers:
   `--memory-cap` (`parse_memory_cap`: trim, split trailing alpha
   suffix, KB/MB/GB multipliers, u64 overflow check),
   `--tier` (1, 2, or 3), numeric parsers whose error text is the
   Rust `ParseIntError`/`ParseFloatError` message. Conflicts:
   `--prefer-system` with `--prefer-bundled`, `doc --serve` with
   `doc --json`. Requirements: `cache prune --cargo-target-dir`
   requires `--cargo`; `audit --sbom-out` requires `--sbom`.
   `run` and `x` take trailing args after `--` (`last = true`).
   `test --related` takes one or more values per use.

3. `cmd/mod.rs` (1,054 lines). The dispatch table plus shared
   host-side helpers: target activation, pack/runtime resolution,
   context-root resolution, and the `with_status` spinner. Every
   command handler takes the parsed fields and ends in
   `std::process::exit(code)` after printing an outcome struct
   (stdout, stderr, code) in most cases.

4. Per-command modules. The big ones: `lib.rs` (7,611 lines:
   the shared compile pipeline, project resolution, caching —
   the host half), `cmd/build.rs` (2,679), `cmd/cache.rs`
   (1,270), `cmd/test.rs` (1,177), `cmd/mesh_coord.rs` (2,127),
   `lsp/server.rs` (1,728), `repl.rs` (2,630), `mcp.rs` (3,144),
   `dev.rs` (1,375), `test_runner.rs` (1,759), `fix.rs` (2,249),
   `task.rs` (2,259), `report.rs` (1,694), `publish.rs` (1,617).

## Command inventory and the seam boundary

Classification: **pure** means the work is planning, text, or
filesystem transforms over landed selfhost packages (port to
rnx). **Host** means the work needs a capability that stays in
Rust permanently (codegen backends, the cc linker driver,
registry HTTP, mesh/MCP/dev transports, the wasm shim, process
spawns of cargo/rustc/clang). **Split** commands have a pure
planning half that lands in 9a and a host execution half behind
the seam.

| Command | Boundary | Notes |
|---|---|---|
| (no args), `--help`, `-h`, `--version`, `-V`, `help [...]` | pure | main fast path + clap rendering; byte-identical target |
| `build` | split | planning (mode/profile, opt level, context root, jobs/memory-cap, deny-perf-lints, cache-key inputs) is pure; codegen/link execution is host |
| `check` | split | parse + desugar + semantic + capabilities over landed packages is pure; macro expansion host work stays behind the seam |
| `run` | split | same planning as build; JIT execution is host |
| `test` | split | selection/report shapes are planning; the execution engine (`test_runner.rs`) is host |
| `bench` | split | planning only in 9a; timed native runs are host |
| `timings` | split | a build with timing collection; host |
| `fmt` | pure | walks files, formats `.rnx` via the fmt package, diffs, checks |
| `lint` | pure | lint package + renderers (text, JSON, SARIF) |
| `doc` | pure (subset) | doc package rendering; `--open` spawns a browser (host), `--serve` is an HTTP server (host) |
| `explain` | pure | code title from diagnostics package, fix text table from `cli::explain` |
| `cpu-features` | host | reads the runtime CPU mask; emitted as a seam request |
| `target list` | pure | descriptors from the sysroot package table; pack column reads the sysroot store on disk |
| `init` | pure (deferred whole) | scaffold text; no landed package owns it yet |
| `setup` | pure (deferred whole) | writes editor config files |
| `lsp` | host | server transport stays Rust; the symbols/nav/completion packages landed earlier are the pure halves |
| `repl`, `dev`, `watch` | host | interactive loops and watchers (`watch --once` still spawns shell commands) |
| `lock`, `update`, `fetch`, `install`, `download`, `add`, `vendor`, `outdated`, `doctor` | host | registry resolution/transport; `doctor` without `--repair-std` is read-only health text but reads the seeded cache |
| `publish`, `unpublish`, `publish bridge` | host | registry HTTP and OCI pushes |
| `sysroot` actions | split | `list`/`path` are store reads (pure, deferred whole in 9a); `add`/`publish` are OCI transport (host); `build`/`verify`/`prune`/`remove` operate on the store the sysroot package owns (deferred whole) |
| `cache` actions, `clean` | pure (deferred whole) | the cache package owns the store logic; the CLI half is flag plumbing and reporting |
| `bindgen` | split | binding generation is the landed bindgen package; the command spawns clang for preprocessing (host) |
| `bridge shim check|draft|suggest` | host | validates against rustdoc (host spawn) |
| `task` | split | `--list`/`--all`/`--explain` are pure planning over `Project.config`; running a task spawns shell commands (host) |
| `permissions` | pure (deferred whole) | per-package capability analysis over the semantic package; report only |
| `completions` | pure (deferred whole) | clap_complete script generation; the generator itself would need porting to stay byte-identical |
| `pack`, `unpack` | pure (deferred whole) | tar/gzip packages landed; the command half is archive path plumbing |
| `audit` | pure (deferred whole) | capability/license/SBOM reporting over landed semantic/license packages |
| `x` | host | downloads and spawns a tool |
| `mcp`, `node` | host | stdio server and mesh daemon transports |
| `mesh_*` modules | host | mesh coordination/discovery/worker transports |

Deferred-whole means the command parses and routes (help, errors,
and validation are byte-identical), then the dispatch emits a
named seam request and fails loud. Nothing is half-ported.

## The host seam (9a design)

The seam is data only. The driver emits `HostRequest` values to a
host that does not exist in 9a, so executing one fails loud with
the request kind named. Request kinds:

- `codegen` — compile a lowered module with cranelift or llvm.
- `link` — link objects with the cc/mmap linker half.
- `spawn` — run an external program (cargo, rustc, clang, a shell
  command, a browser).
- `transport` — registry HTTP, OCI push/pull, mesh, MCP, dev.
- `cpu-features` — read the host CPU feature mask.
- `schedule` — run the test/bench execution engine.

Each request renders deterministically (`renderRequest` in
`seam.rnx`): kind, command path, and the parsed arguments that
were carried across, one `key=value` per line in declaration
order. Planning functions (`planBuild`, `planRun`, `planCheck`)
build these requests from the parsed argv plus pure config
resolution (mode/profile mapping from `args.rs`, opt-level
validation from `cmd/mod.rs`, cache-key inputs from the cache
package). The transcript oracle compares the rendered plan dumps
for build/check/run against expectations derived from the Rust
planning code by hand-checked fixtures; execution output is never
fabricated.

What never crosses the seam in 9a: stdout/stderr text for landed
pure commands, help text, error text, and exit codes. Those are
produced in rnx and compared byte-for-byte.

## Clap behavior the port reproduces

Observed from the oracle binary, not guessed:

- Help exits 0 on stdout; parse errors exit 2 on stderr. `-h`
  prints the short help and `--help` the long help. They differ
  only at the root (long about text, next-line option layout with
  annotations as their own paragraphs, and the help footer line
  `Print help (see a summary with '-h')` versus
  `Print help (see more with '--help')`). Subcommands print the
  same text for both forms.
- Option layout: inline when the longest invocation is short,
  next-line (help indented under each invocation, no blank lines)
  when one invocation is long. The column is the longest
  invocation in that command plus two spaces.
- Hidden options never appear, but parse, validate, and count
  for duplicate detection.
- Help and version win at the point they are encountered during
  the sequential parse (`build --help --bogus` prints help;
  `--bogus --help` errors). Duplicate-option errors are detected
  during the parse (`-vvv --help` errors). Conflicts and missing
  required arguments are validated after the parse, so help wins
  over them (`--prefer-system --prefer-bundled --help` prints
  help).
- Unknown long flags and subcommands get Jaro-similarity tips
  (`a similar argument exists`, `a similar subcommand exists`,
  plural `some similar ... exist` with a sorted list). A tip
  changes the usage line to the suggested argument form
  (`Usage: rnx build --entry <ENTRY> [PATH]`). Without a similar
  argument, a command with a positional gets the
  `tip: to pass '--bogus' as a value, use '-- --bogus'` line.
- Missing-required usage lists the required arguments plus the
  ones already supplied, in declaration order
  (`Usage: rnx audit --sbom <FORMAT> --sbom-out <PATH> --json`).
- Conflict usage names the first-seen argument
  (`Usage: rnx --prefer-system`).
- `--` at the root makes the next token an unexpected argument
  with the tip `subcommand 'x' exists; to use it, remove the
  '--' before it`. In `run`/`x`, everything after `--` is a
  trailing argument even if it looks like a flag.
- Combined shorts work (`-vq`, `-vV`, `-O2`, `-pfoo`); a short
  that takes a value consumes the rest of the token or the next
  token. `-O` with no value and the next token a flag is a
  missing-value error, not a consumed flag.
- Values starting with `-` are not consumed as option values
  (`--jobs -1` reports `-1` as an unexpected argument).
- A parent command with a required subcommand and no subcommand
  prints its own help to stderr and exits 2. `help` and
  `<parent> help [sub...]` print the long help of the target.
- Color: when the detected color mode is always, clap renders
  with the aura styles from `styles.rs`. The 9a transcript
  matrix runs piped (auto reads as never), so plain text is the
  byte target; `--color=always` styling is a named deviation
  recorded in the phase report.

## Kind mapping used by the parser

- flag: no value; `=value` is an unexpected-value error.
- value: one value, `--name value`, `--name=value`, `-n value`,
  `-nvalue`, `-n=value`.
- optional value (`num_args = 0..=1`): `--deny-perf-lints` bare
  means `ALL`; `--bench-harness` bare means the empty string.
  Both require `=` for an explicit value in the Rust definition
  of `--deny-perf-lints`.
- multi (`num_args = 1..`): `--related` consumes following plain
  tokens until a flag or the end.
- repeatable: Vec fields accept repeated occurrences and never
  raise the multiple-times error. Everything else does.
- enum: invalid values list `[possible values: ...]` and may
  carry a similar-value tip.
- numeric: usize/u64/u32/f64 fields validate with the Rust parse
  error text (`invalid digit found in string`,
  `number too large to fit in target type`,
  `invalid float literal`).
- memory-cap: the `parse_memory_cap` rules above.

## Landed in 9a

- Item 1: the full argument surface. `spec.rnx` carries the clap
  definitions as data, `help.rnx` renders them, `parse.rnx` is
  the sequential parser, `version.rnx` ports `version.rs`,
  `driver.rnx` ports the `main.rs` fast paths and pre-dispatch
  rules (`--verbose` line, `--print`, `--backtrace` validation,
  no-subcommand rule).
- Item 2: routing for every command, with execution landed for
  `fmt`, `lint`, `check` (file and project entry points, JSON
  mode), `doc` (HTML and JSON, no `--open`/`--serve`/`--stdlib`),
  `explain`, and `target list`. `build`/`run`/`check` also emit
  planning seam requests (item 3).
- Item 3: `seam.rnx` planning and deterministic request dumps.

Everything else routes to a named seam failure. The proposed
9b/9c slicing (build execution over a real Rust host, then the
bootstrap fixed-point run) is in the phase report.

## 9a deviations and stage-0 findings

- `--color=always` styling is not reproduced. The transcript
  matrix runs piped (color auto reads as never), where output is
  byte-identical. With an explicit `--color=always`, clap renders
  the aura styles from `styles.rs`; the port prints the plain
  text. Two matrix cases differ only by those escapes.
- `cpu-features` is a seam request, not a ported command. The
  mask comes from the runtime substrate, which stays Rust.
- `doc` generation logic is ported and its output bytes match
  the Rust binary (verified through the doc package into a
  scratch directory), but running `doc` end to end under the
  JIT hits an S301 protected-path panic: the runtime fs sandbox
  refuses writes to any path containing a `target` segment, and
  the doc root is `target/doc` by definition. The command needs
  an ambient grant for its own output tree in 9b.
- `check` is a subset: single-file and project-entry targets run
  parse, macro expansion, desugar, and semantic checks with
  byte-identical diagnostics, JSON mode, and warning handling.
  Manifest/deplock root validation, boundary and security-graph
  reports, LIR lowering verification, and `--expand-macros`
  output stay behind the seam.
- Import-graph collisions constrain the port: the lint package
  and the modules package each define a `Walker` class with
  different method signatures, and the semantic and sysroot
  packages each define a `Capability` enum. Importing both
  members of either pair in one program misresolves methods and
  switches. The driver therefore takes lint from the semantic
  package and carries the target descriptor table as data
  instead of importing the sysroot package.
- `rnx build` on the tools runner fails with S201 (large entry),
  so transcripts run through one batched JIT invocation plus
  single `rnx run` fixture invocations.

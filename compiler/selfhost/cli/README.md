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

## Phase 9b: the Rust host executor

Selection is the `RNX_SELFHOST_DRIVER` environment variable (`1`
or `true`). An argv flag was rejected because it would change the
clap surface this port reproduces byte for byte. With the variable
unset, the stock binary runs its original `main` body unchanged.

### How the stock binary executes the rnx driver

AOT building the driver entry was tried first and is blocked.
`rnx build` on `tools/runner.rnx` and on the thinner
`tools/hostentry.rnx` both fail with:

```
error[S201]: untrusted path mutation: delegated argument modified before reaching `fs:write` sink `__rnx_fs_write_text`
```

Splitting the entry does not fix this. The capability trace runs
over the whole import graph, and the mutated-delegated-path sink
sits inside the landed fmt and doc writers, not in the entry file.
An ambient `fs:write` grant for the driver package is the other
route, but that is a capability decision for a later phase, not
entry surgery.

The host therefore embeds the driver with the interpreter backend
through the library entry point `run_files_cfg` (the same loader
`rnx run --backend interpreter` uses), executing
`tools/hostentry.rnx`. The interpreter backend was chosen over
cranelift/llvm JIT embedding for two measured reasons: captured
driver output stays separated into stdout and stderr files (the
JIT path writes both to the real file descriptors, which is fine
for a terminal but gives the host nothing to suppress when a seam
request follows), and interpreter startup avoids compiling the
whole driver graph to native code inside the host process. Warm
startup is about 0.09s per invocation against 0.01s for the stock
binary on help and error paths; the first load in a cold package
cache measured 1.85s. Determinism is unaffected: the interpreter
is the reference backend.

Protocol: in host mode the driver writes the rendered
`HostRequest` (the `renderRequest` format from `seam.rnx`) to the
file named by `RNX_SEAM_REQUEST_OUT` and returns the sentinel
outcome (exit code 71, empty stdout and stderr). `hostentry.rnx`
writes the driver outcome stdout and stderr to host-chosen files
and returns the outcome code. The Rust side
(`compiler/cli/src/host_exec.rs`, selected in `main.rs`) then
either prints the captured text and exits with that code, or, when
a request file is present, re-enters the stock main path with the
original argv. Re-entry runs the existing clap parse, resolved
config installation, and `cmd::dispatch`, so codegen (cranelift
and llvm pipelines in the cli library), linking (the cc/mmap
linker half), test scheduling (`test_runner`), and process spawns
(cargo, rustc, clang) are the stock implementations, byte for
byte. The request `kind` and `command` fields decide routing; the
`key=value` lines are carried for audit and future use. The driver
has already validated planning (mode, opt level, backend,
deny-perf-lints, context root, no-project) before emitting, and
those errors keep driver-produced text and exit codes.

Host facts (binary path, stdlib label, commit, built stamp,
install reason, target triple, llvm version, host sysroot, stdin
tty) are computed in `main.rs` from the same sources the stock
version record uses (`cli::version` constants, `stdlib_label`,
`checkout::source_stdlib`), so `--version` and `--print sysroot`
stay byte-identical.

### Seam disposition in 9b

Executed by the host: `codegen` for `build` and `run`, `schedule`
for `test`, `cpu-features`, and `doc`. The doc case is the ambient
grant: the runtime protected-path check (`is_protected_path` in
`compiler/runtime/src/native/io.rs`) has no grant API the cli
crate can call, and it traps any write under a `target` segment
below a manifest root, which is where doc output lives by
definition. The host grant is structural: in host mode the driver
emits a `doc` request and the stock dispatch performs the writes
in the host process, outside the interpreter fs sandbox. A pure
`rnx run` of the driver still hits S301 for `doc`; that is
recorded here rather than worked around with a chdir trick.

Still fail-loud with the 9a named seam errors: `bench` and
`timings` (`schedule`), `check --expand-macros` and
`check --package` (`spawn`), and the whole transport and
deferred-whole families from the 9a boundary table (repl, dev,
watch, lsp, mcp, node, publish family, registry commands,
sysroot actions, cache, init, setup, permissions, completions,
pack, unpack, audit, bridge, task execution, x). In host mode
`doc --serve`, `--open`, `--stdlib`, and `--package` ride the
whole-command doc request to the stock handlers.

`cpu-features` in pure driver mode stays a seam request. Answering
it in rnx was tried: `import { fn __rnx_cpu_features(): Int } from
runtime "core"` is rejected with E108 because `__rnx_*` runtime
internals may only be imported from registry-verified `@std/*`
packages, and the cli driver is not one. The host answers it
through the stock handler (`runtime::native::cpu_features`).

### Aura coloring in 9b

`color.rnx` styles driver output when the raw-argv scan resolves
to always (the `term::detect_color_mode` rules, last wins, with
the yes/true and no/false synonyms). The clap styles from
`compiler/cli/src/styles.rs` map to: headers bold bright magenta,
literals cyan, placeholders magenta, the `error:` label bold red,
valid suggestions bright green, invalid values red. The long
version record uses the diagnostics theme 256-color codes
(purple 141 for the version, muted 242 for field names, cyan 117
for commit, green 122 for a non-registry stdlib kind), matching
`version.rs` field rendering. Styling is a post-processor over
the plain driver text, applied centrally in `runCli` to stdout
(help and version shapes) and stderr (clap error templates and
help-on-stderr shapes). Custom errors that merely start with
`error:` (for example the deny-perf-lints and no-project texts)
are left plain, as the stock binary leaves them plain.

Two parse-side usage fixes landed with this so the styled output
also matches where `--color=always` itself is a supplied
argument: subcommand error usages no longer list global options
supplied at the root level (clap positions them by level), and
conflict usages list the supplied options at that level in argv
order, excluding the conflicting partner.

Remaining known color deviations: `rnx --help=x` at the root
prints a clap alternation usage (`<--no-color|--color <WHEN>|...>`)
that the port renders as a smart usage instead, and diagnostic
rendering for `check` and `lint` under `--color=always` stays
plain because `checkdoc.rnx` renders with `AuraTheme.plain()`.

### 9b verification summary

Pure runner matrix against the 9a oracle: 202 of 203 comparable
cases byte-identical (stdout, stderr, and exit code). The two
excluded cases (`fmt` and `lint` with cwd `/tmp`) walk the whole
temp directory and their oracle bytes depend on unrelated temp
state. The one remaining diff is `cpu-features`, seam by design
in pure mode; it is identical through the host path. The two
`--color=always` matrix cases now match.

Host path transcripts against the stock binary: help, version,
cpu-features, parse errors, target list, and explain cases are
byte-identical. `run` fixtures (default, llvm, and interpreter
backends) are identical including exit code. `build` fixtures
produce byte-identical artifacts in release mode (debug artifacts
differ run to run even oracle against oracle; the host matters
not) and identical product behavior; build and test transcripts
differ only in per-pass millisecond timings, which vary between
two stock runs as well. `doc` and `doc --json` produce identical
output files. Evidence is under `target/9b-out/` in the working
tree (not committed).

### Remaining for 9c

The bootstrap fixed point: AOT-build the rnx driver with a driver
built by the rnx driver, which needs the S201 ambient grant
decision above. After that, the still-fail-loud families (bench
timings execution, check package mode, transport commands) move
over the same seam, and diagnostics coloring under
`--color=always` replaces the plain theme in `checkdoc.rnx`.

## Phase 9c: bootstrap fixed point

### Stage definitions for this codebase

The compiler under test is not one artifact. It is a Rust host
binary plus rnx driver sources, and each stage below names both
halves so the comparison is honest about what rebuilds what.

- **Stage 0**: the stock Rust binary (`target/ci-test/rnx`, the
  `ci-test` cargo profile). Driver selection off. This is the
  pre-9c oracle for every transcript.
- **Stage 1**: stage 0 with `RNX_SELFHOST_DRIVER=1`. The driver
  logic is the rnx sources in this package (plus the sibling
  selfhost packages they import), executed by the embedded
  interpreter in `host_exec.rs`. Seam requests (codegen, link,
  schedule, spawns) re-enter the stock dispatch in the same host
  binary, so stage 1 executes with stage 0's codegen and linker.
  What is new in stage 1 is the driver, not the backends.
- **Stage 2**: a native AOT binary built from
  `tools/hostentry.rnx` by stage 1 (`rnx build` through the
  selfhost driver path). Stage 2 has no Rust host: pure commands
  run natively, and seam requests still write the
  `RNX_SEAM_REQUEST_OUT` file and return sentinel 71 for a host
  to execute. Stage 2 is the candidate self-contained driver;
  giving it its own executor is out of scope here.

The stdlib is an input, not a stage artifact: every stage
resolves `@std/*` from the same pinned source
(`compiler/stdlib/src` in the checkout, or `RNX_VENDOR_DIR` when
set, or the seeded registry cache when neither applies). A
stage comparison with different stdlib inputs is not a fixed
point measurement, so the run below pins the stdlib explicitly
and then removes the pin to prove the embedded compile finds
the checkout stdlib on its own (blocker 1).

### Nondeterminism sources in artifact comparison

- `BUILD_TIMESTAMP` and `COMMIT` in the Rust host binary come
  from `compiler/cli/build.rs`. With no embed flag they are
  `unknown`; with `SOURCE_DATE_EPOCH` set the timestamp is that
  epoch in UTC. The 9c host rebuilds pin `SOURCE_DATE_EPOCH`
  so the stamp cannot drift between stage builds.
- The long `--version` record prints the running binary's own
  path. Stage binaries live at different paths, so that one
  line differs by construction and is masked in transcript
  comparisons. It is not embedded in AOT artifacts.
- Cargo fingerprints: `build.rs` emits a sorted toolchain
  fingerprint (relative paths, file contents), which is
  deterministic for identical sources. Absolute build-machine
  paths appear only where the source itself embeds them
  (panic locations), identical when both stages build in the
  same checkout.
- AOT artifacts from `rnx build` embed the entry path as given
  on the command line. Stage builds therefore use the identical
  entry string and working directory, and the artifact is
  copied aside before the next build overwrites it. Debug
  artifacts differ run to run even oracle against oracle (9b);
  release artifacts were byte-identical oracle against oracle,
  and the predicate below uses release mode.
- Per-pass millisecond timings in `build` and `test`
  transcripts vary between two stock runs. They are masked in
  transcript comparison; exit codes and product behavior are
  not.

### Fixed-point predicate

The slice is done when all of the following hold, with evidence
under `target/9c-out/`:

1. `cmp` clean: the stage 2 artifact built by stage 0 (stock
   driver planning, stock codegen) is byte-identical to the
   stage 2 artifact built by stage 1 (rnx driver planning,
   same host codegen), both release builds from the same entry
   string in the same checkout. No masked fields inside the
   artifact; the only tolerated differences are the ones this
   section lists, and each observed difference must be named.
2. Transcripts identical: `--version`, `--help`, `fmt`,
   `lint`, `check`, `doc`, `build`, `run`, and `test` fixtures
   produce identical stdout, stderr, and exit code under
   stage 0, stage 1, and stage 2 (stage 2 invoked through the
   hostentry facts protocol, same facts for every stage),
   modulo the masked binary-path line in `--version` and the
   per-pass timings in `build`/`test` output.
3. Products work: the stage 2 artifact runs (pure commands
   direct; seam commands through the host protocol), and a
   program it builds runs.

### Blocker survey (probed before fixing)

- **Stdlib pinning.** From the repo root with `RNX_VENDOR_DIR`
  unset, `RNX_SELFHOST_DRIVER=1 rnx --version` failed with
  `unknown method sortedKeys on Map` and friends: the embedded
  compile fell back to the stale prebuilt stdlib seed.
  `main.rs` already computes the checkout stdlib for the
  version facts (`checkout::source_stdlib`), but
  `run_embedded_driver` passed `CompileConfig::default()` and
  never forwarded that path, and stdlib resolution in the
  loader keys off `RNX_VENDOR_DIR` (the same mechanism the
  `dev` command and the lib test guards use). Fix: the host
  sets `RNX_VENDOR_DIR` from the facts' stdlib path for the
  duration of the embedded run when the variable is unset,
  and restores it after. Stock dispatch after a seam request
  sees the original environment.
- **S201 AOT block.** `rnx build tools/hostentry.rnx` fails
  with `untrusted path mutation`. The analyzer roots every
  exported function with its parameters tainted `Param`, and a
  parameter concatenated into a path before a sink is
  `Derived`, which is S201 by the security spec (a delegated
  value joined with other strings). The landed sibling
  packages avoid it by building paths through a join helper:
  the call result taints `Ambient`, charged as a dynamic
  ambient grant, which is the package's declared ceiling. The
  cli package has three inline concatenations of exactly this
  shape: `outRoot + "/api.json"` in `checkdoc.rnx`,
  `tripleDir + "/current"` (and the sibling digest join) in
  `commands.rnx`, and `root + "/sysroot.json"` in
  `driver.rnx`. Fix by evidence: route those three through
  join helpers in the same files (option b). No analyzer
  change, no new transparency special case, and the pattern
  matches `doc/core.rnx` `joinPath`. The analyzer already
  special-cases exactly one funnel, `resolveSandboxPath` in
  `@std/fs`; widening that class would weaken S201 for real
  library code to fix three call sites in one package.
- **Hostentry location.** `locate_host_entry` searched the
  filesystem (env override, exe-anchored parents, cwd). For an
  installed layout there is no checkout to find. Decision:
  embed, do not ship. The host binary carries the selfhost
  sources (`*.rnx` plus `Project.config`, 277 files, about
  8 MB at this HEAD) generated by `compiler/cli/build.rs`
  into a static table, and materializes them into its per-run
  scratch directory before the embedded compile. Stage 1 is
  then self-contained in one binary; `RNX_SELFHOST_ENTRY`
  remains as a debug override for live source edits.
  Shipping a `selfhost/` tree beside the executable was
  rejected: it makes the installed layout depend on installer
  packaging this slice does not own, and a stale shipped tree
  next to a newer binary is a silent version skew. Embedding
  ties the driver sources to the host build that executes
  them, rebuilt together by cargo.

### Remaining for 9c (after the fixed point)

The still-fail-loud families (bench/timings execution, check
package mode, transport commands) move over the same seam, and
diagnostics coloring under `--color=always` replaces the plain
theme in `checkdoc.rnx`. Flipping the default driver selection
is a separate decision; stock stays the default.

### 9c results

All three blockers landed. Evidence is under `target/9c-out/`
(not committed).

- **Stdlib pinning.** `host_exec::run_embedded_driver` now
  pins `RNX_VENDOR_DIR` from the facts' stdlib path (only when
  unset, only for a directory that has `app/Project.config`)
  for the embedded compile, and `main.rs` pins it again before
  the stock re-entry, because the re-entry compile of a user
  program hits the same stale-seed fallback. The pin restores
  the original environment afterwards in the embedded phase;
  the re-entry pin lasts for the rest of the process, which
  exits right after. Env-free smoke from the repo root:
  `RNX_SELFHOST_DRIVER=1 rnx --version` is byte-identical to
  stock. One accepted difference: with `RNX_VENDOR_DIR` set in
  the environment, stock prints a "using local packages"
  warning on check/run/build and the rnx `check` does not
  reproduce it; the re-entry warning is suppressed in host
  mode (the driver graph is host machinery, the same reason
  the embedded compile suppresses it), so host mode stays
  warning-free in both configurations. Pre-existing pure-mode
  deviation, not new in 9c.
- **S201 and S501.** The three join sites landed as surveyed.
  That moved the failure to S501: with the joins in place,
  `rnx build` of the driver entry exhausted the capability
  fuel. Measured on the 87-file graph: 33M memo hits charged
  14.9B "burns" at full walk cost, because a replay was charged
  the original walk's burns. Fuel is supposed to bound work
  performed, and a replay only re-records captured findings,
  so `enter_fn_memoized` now charges per finding replayed
  (`8 + 8 * findings`) and `MemoSummary.burns` is gone. That
  alone was not enough (still S501 at 32M per file), so
  `DEFAULT_FUEL` went from 8M to a measured 128M per file
  (the driver graph needs billions of aggregate burns across
  thousands of exported roots at replay cost). Regression
  test: `memo_replay_is_charged_by_findings_not_walk_cost` in
  `compiler/frontend/src/capabilities.rs`. AOT build of
  `tools/hostentry.rnx` then succeeds (release, 27 MB
  artifact, about 60 s wall on this machine, 5.5 GB peak in
  the slowest run). AOT is buildable now; it is not the
  default stage 1 form, because the embedded interpreter in
  the host binary is still what the env selection runs.
- **Embedded sources.** `compiler/cli/build.rs` generates a
  static table of the selfhost sources (`*.rnx` plus
  `Project.config`, sorted, one `rerun-if-changed` per file)
  into the host binary. `run_embedded_driver` materializes
  them into its per-run scratch directory and compiles the
  entry from there. `locate_host_entry` is now only the
  `RNX_SELFHOST_ENTRY` debug override. New unit tests:
  `vendor_pin_uses_facts_path_only_when_unset`,
  `embedded_sources_include_driver_entry`.
- **Fixed point.** With `SOURCE_DATE_EPOCH=1700000000`
  pinned for both host builds: D0 (AOT driver built by stock
  stage 0) and D1 (built by stage 1, env-free) are
  byte-identical (`cmp` clean, sha256
  `81d90a8f...af626af` both). H0 and H1 (cli package clean
  rebuild) are byte-identical (`cmp` clean, sha256
  `a8272f4c...aa8ef87e`). The `.rnx-cache` was deleted before
  each AOT build so neither was a cache hit. Transcript
  battery (`target/9c-out/run-battery.sh`,
  `run-battery2.sh`): version, short version, help forms,
  parse errors, target list, fmt check/write, lint, check
  ok/broken, run, and build fixtures are identical across
  stock, stage 1, and stage 2 modulo the masked binary-path
  line and per-pass timings. Stage 2 seam commands
  (cpu-features, run, build, doc, test) exit 71 with the
  expected request kind; the same commands under stage 1
  execute through the host and match stock transcripts,
  including the `doc` output tree and `doc --json`. Pure
  AOT `doc` without host mode still traps S301 on
  `target/doc` (verified), as in 9a/9b. `rnx test --project
  cli` passes 43 tests.
- **Stretch deviations.** Root `--help=x` is byte-identical
  to stock now (verified; the 9b note is stale). Lint under
  `--color=always` is byte-identical. Check diagnostics
  under `--color=always` remain plain in the driver: stock
  colors the frame and syntax-highlights the source line,
  and the rnx diagnostics `render` appends context lines
  raw. Threading a colored theme into `checkdoc.rnx` was
  tried and reverted: it colors the frame but not the
  source, which matches neither plain nor stock. Coloring
  check output needs highlighting in
  `compiler/selfhost/diagnostics/tree_hook.rnx`, which is
  outside this slice.

## CORE-1: seam completion for the opt-in path

The data-only seam is unchanged: in host mode the driver writes
the rendered `HostRequest` to `RNX_SEAM_REQUEST_OUT` and returns
71, and the Rust host re-enters the stock dispatch with the
original argv. There is no host function table; re-entry is
generic over request kind, so completeness is a driver-side
routing question. This slice closed the routing gaps:

- `bench` and `timings` now emit a `schedule` request in host
  mode, like `test`. Both modes keep the `noProjectOutcome`
  short-circuit. Pure mode still returns the named seam error.
- The catch-all branch now emits in host mode for every routed
  command (`transport`, `spawn`, `schedule`, `cpu-features`,
  and `deferred` kinds from `seamKindFor`), and the
  no-subcommand stdin-tty case emits `transport` for `repl`.
  Pure mode is unchanged: exit 1 with the named seam error.
- `check --expand-macros` emits a `spawn` request in host mode
  from `driver.rnx`. The expansion dump files
  (`.rnx-cache/expansions/`) are not produced by the driver
  check subset, so pure mode keeps the seam error.
- `check --package` and `lint --package` are pure now. Both
  resolve the workspace member with the landed modules package
  (`findWorkspaceRootStrict`, `loadManifest`,
  `resolveWorkspaceMembers`, `workspaceMemberNamed`) and check
  or lint the member entry. An unknown member returns
  `error: error[E108]: unknown workspace member \`name\`` with
  exit 1, matching stock. With paths present, `--package` is
  ignored, matching stock.
- `spec.rnx` gained the `trampoline-archive` build option
  (with its `RNX_TRAMPOLINE_ARCHIVE` env name), which was
  missing from `build --help` and from parsing.

Stage 2 (the AOT `tools/hostentry.rnx` binary, invoked with
the facts protocol from 9c) now behaves as follows per command:

| Class | Commands | Stage-2 result |
|---|---|---|
| pure in driver | `--help`, `--version`, `-V`, parse errors, `fmt`, `lint` (incl. `--package`), `check` subset (incl. `--package`), `doc` subset in pure mode, `explain`, `target list` | executes, byte-identical to stock modulo the masked binary-path line |
| seam, emitted (exit 71 + request file) | `build`, `run` (`codegen`), `test`, `bench`, `timings` (`schedule`), `doc` in host mode (`doc`), `cpu-features`, `check --expand-macros` (`spawn`) | needs a host executor: codegen is the asm-emitter work, `schedule` is the test/bench engine, `cpu-features` needs `__rnx_cpu_features` which non-`@std` packages cannot import |
| seam, emitted (exit 71) | `repl`, `dev`, `watch`, `lsp`, `mcp`, `node`, mesh, registry and publish families, `sysroot *`, `x`, `task`, `bindgen`, `bridge *`, `setup`, `init`, `cache`, `clean`, `permissions`, `completions`, `pack`, `unpack`, `audit` | transport or driver-logic not ported yet; in the opt-in stock binary these execute through host re-entry byte-identically |
| pure-mode seam error (no host env) | every row above except the pure row | exit 1, `error[E108]: host seam request ... is not supported in this build` |

Verification for this slice (targeted, no canonical gate):
a 32-case transcript matrix (stock vs `RNX_SELFHOST_DRIVER=1`
vs stage 2) matches byte-for-byte on every case except
`timings` and `cache status` stdout, whose numbers vary
between two stock runs. Stage-2 seam cases exit 71 with the
request kinds in the table. `rnx test --project cli` passes
45 tests (43 existing, 2 new host-mode and `--package` cases).
The `host_exec` unit tests pass. `rnx check` and `rnx fmt
--check` are clean on the touched files.

Embed change: yes. `driver.rnx`, `checkdoc.rnx`,
`commands.rnx`, `spec.rnx`, and `tests/cli_commands.rnx`
changed, so the embedded selfhost table changes and the
fixed-point (D-leg) re-verification has to rerun. No Rust
files changed; `host_exec.rs` re-entry was already generic.
The user-facing default driver is unchanged: stock stays the
default until that separate decision.

## CORE-2 wiring blocker 3: in-driver cc spawn lane

`planBuild` and `planRun` can now complete a build inside the
driver instead of emitting the `codegen` seam request, under a
narrow opt-in contract. Every condition must hold, or the
request stays byte-identical to CORE-1:

- The archive env pair is set, hash-valid (`runtimeArchiveError`
  in `driver.rnx`), and the archive file starts with the `ar`
  magic. A hash-paired placeholder file is not spawn-eligible.
- The host target is `x86_64-unknown-linux-gnu`, the build is a
  plain executable project build (no `--lib`, `--emit-obj`,
  `--target`, `--package`, `--fix`, mesh, bench harness,
  trampoline archive, trace, or expand-macros), and `run` uses
  the default cranelift backend without `--locked`.
- With `--locked` on `build`, the project `Project.deplock`
  must contain an exact `process:spawn:cc` grant. Without it
  (and always for locked `run`, whose child basename is the
  product name, not `cc`) the seam path runs unchanged.

When eligible, `spawn.rnx` lowers the entry through the full
selfhost pipeline (`buildGraph`, `resolveGraph`, macro
expansion, target strip, desugar, check, `lowerModule`,
`optimizeLir`, `verify`), prunes the module to the entry
closure (`pruneModuleToEntry`: direct calls plus `ObjNew` and
enum destructors, with fn-id remapping), and classifies it
(`classifyModule`) against the codegen README coverage table:
deferred instructions (arrays, closures, threads, vector ops,
`InlineAsm`, volatile pointer ops, heap copies and casts,
multi-slot signatures, and the rest of the loud-defer list)
keep the seam. Failures before classification also keep the
seam, byte-identical. Once a module is classified admissible,
emission and `cc` failures are visible CLI errors; there is
no silent fallback to the seam. Assembly and object files are
staged under `resolveScratchDir`, linked with the linker
package argv builders (`ccStaticArgv`, driver `cc`), and the
finished executable is published to `<project root>/<package
name>` with the staged rename. `run` executes the staged
executable with captured stdio instead of publishing.

Probed grant facts (stage-1 embedded driver, interpreter
lane): unlocked `Process.run("cc", ...)` works. Locked stock
`run` applies `apply_locked_spawn_gate` from
`compiler/cli/src/lib.rs`, which collects exact basenames from
every package's `effectiveRequires`; the runtime
(`spawn_allowed` in `compiler/runtime/src/native/io.rs`)
matches the basename exactly, so a `process:spawn:*` entry
does not cover `cc`. An unapproved spawn aborts the whole
process with `[S401]`; it never returns to rnx. The embedded
driver itself runs before any gate is applied, so in stage 1
the driver-side `cc` spawn is trusted host machinery, like
the Rust linker's own `cc` invocation.

Rust change still needed for a scoped grant (not landed
here): in `compiler/cli/src/host_exec.rs::run_embedded_driver`,
set the spawn allowlist to exactly `cc` around the embedded
run when the archive env pair is present
(`runtime::native::rnx_set_spawn_allowlist` with `"cc"`),
and clear it afterwards (`rnx_clear_spawn_restriction`).
That confines every spawn inside the embedded driver to the
one basename the lane needs, instead of relying on the
default unrestricted state. No user-code permission changes:
the gate in the stock `run` handler is untouched.

Run in the archive lane: when the archive env pair is present
(`runtimeArchiveLaneActive` in `driver.rnx`, after
`runtimeArchiveError` has validated the pair), `run` does not
execute the staged executable in-driver. The scoped host grant
sets the spawn allowlist to exactly `cc` around the embedded
driver window, which covers compile and link, but the staged
product is spawned by its package basename, and the runtime
matches basenames exactly, so that spawn traps S401 after a
successful link. `planRun` therefore skips the staged attempt
entirely for archive-lane `run` and emits the same `codegen`
seam request as the locked and CORE-1 paths. `build` in the
archive lane is unchanged and still completes in-driver, and
non-archive `run` keeps its existing path. No driver-side
allowlist setter exists today; exposing
`__rnx_set_spawn_allowlist` to cli internal FFI would be the
follow-up option if in-driver `run` is wanted later.

Embed change: yes. `driver.rnx`, `checkdoc.rnx`, `lib.rnx`,
and the new `spawn.rnx` are embedded on the next cli build, so
the D-leg fixed-point re-verification has to rerun. No Rust
files changed in this slice.

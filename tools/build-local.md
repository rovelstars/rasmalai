# Fast local builds and tests

This machine (16 cores, ld.lld and clang installed) has a local loop
that skips release linking. It does not replace the release suite.

Commands:

```sh
tools/test-local.sh            # full workspace suite, fast local profile
tools/test-local.sh affected   # packages/binaries touched since HEAD
cargo build -p cli             # dev: opt-level 2, line-table debuginfo, lld
```

CI gate (unchanged, in `.config/nextest.toml` profile `ci`):

```sh
CARGO_PROFILE_RELEASE_LTO=off cargo nextest run --workspace \
  --profile ci --cargo-profile release --no-fail-fast --partition hash:1/1
```

`tools/test-local.sh` mirrors the `ci` profile semantics on the dev
cargo profile: full parallelism, no retries, no fail-fast, the hmr
binaries excluded by default, and the `app_*`/`rust_*` bridge binaries
serialized. `affected` maps `compiler/<pkg>/...` to `package(<pkg>)`
and `compiler/cli/tests/<name>.rs` to `binary(<name>)`; anything else
falls back to the full suite. Set `RNX_TEST_LOCAL_CHANGED="a b"` to
override the path list and `RNX_TEST_LOCAL_DRYRUN=1` to print the
filterset without running. Do not wrap the script in flock: cargo's
own target lock serializes builds, and flock held by a caller
deadlocks against any inner flock on the same file.

## Measured numbers (this machine, Dec 2026)

Baseline, before the lld and debuginfo changes:

- No-op `cargo build -p cli` (dev) recompiled all 10 first-party
  crates every run (5.2s in the cleanest run). Cause:
  `compiler/diagnostics/src/lib.rs` had an mtime of 2032-01-01, the
  only future-dated source file in the tree, so cargo always treated
  diagnostics and everything downstream as dirty. Normalizing that
  one mtime (content unchanged) made a no-op build 0.12s. A fresh
  clone will not have this problem; check with
  `find . -newermt 2027-01-01` if builds look always-dirty.
- Touch `compiler/frontend/src/lib.rs`, `cargo build -p cli` (dev):
  4.88s, 7 crates recompiled, `rnx` binary 586 MB.
- Lib tiers (`frontend`+`lir`+`cli`, `kind(lib)`, 1135 tests):
  cold dev build 286.85s wall including lock contention by other
  agents (test execution 3.1s); warm dev 3.93s wall.
  Release with `CARGO_PROFILE_RELEASE_LTO=off`: 110.07s wall
  (test execution 3.3s). Test execution is the same either way;
  the cost is building and linking test binaries.

After (lld via `.cargo/config.toml`, `debug = 1` in `[profile.dev]`):

- First `cargo build -p cli`: 130.38s, 238 crates recompiled (the
  flag change invalidates fingerprints once), `rnx` 278 MB.
- Same frontend touch: 5.17s. No measurable gain on a single
  relink; recompiling the 7 downstream crates dominates. The lld
  flag is confirmed in the rustc invocation. The size halving is
  from `debug = 1`, not from lld.
- Lib tiers (1137 tests): first run under `tools/test-local.sh`
  453s wall while other agents shared the machine (cargo reported
  a 7m27s build phase for 19 crates; test execution 4.0s). Warm:
  5s wall, 0 crates compiled.
- Affected mode for a `compiler/lir` change: 4s wall, 231 tests.

`debug = 1` keeps line tables: panics and backtraces still show
function names and file:line. Debugger variable/type inspection
is degraded. Release builds are unaffected.

## Serial bridge group

46 binaries, 69 tests match the serial filter. One measured
binary, `rust_dep_gui_layout`, took 133.8s of test time for
3 tests (36s to 55s each) with a warm build cache: each test
runs its own bridge cargo build. Parallelizing them by giving
each test its own bridge target directory was not implemented:
`bridge_target_dir` deliberately ignores its key and shares one
target root (8.8 GB on this machine) so sequential tests reuse
compiled bridge dependencies. Isolation would cold-build those
dependencies per test and multiply disk use across 69 tests.
The serial wall time is the price of that sharing.

## sccache

sccache 0.19.0 is installed but not wired up. It does not support
incremental compilation, which the dev profile relies on, and
setting it as `RUSTC_WRAPPER` in `.cargo/config.toml` would
invalidate every fingerprint on this machine for the benefit of
clean builds, which the warm local target dir already handles.
Revisit only for cold-machine or CI-like builds, via a per-command
`RUSTC_WRAPPER=sccache` rather than committed config.

## Residual risks

- `.cargo/config.toml` now passes `-fuse-ld=lld` for
  `x86_64-unknown-linux-gnu`. CI's `ci`, `farm`, and `sysroots`
  workflows install `lld-23`. The `benchmarks`, `publish-std`,
  and Linux legs of `release` install `llvm-23-dev` without an
  explicit `lld-23`; add it there if a runner lacks `ld.lld`.
  Local escape hatch:
  `CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=` restores
  the default linker.
- Windows and macOS builds are unaffected (target-specific table).
- Full-suite wall time on the fast profile was not measured end
  to end; cold-building all 242 `cli` test binaries in dev is
  the unmeasured cost. Warm, the lib tiers take 5s and the serial
  bridge group dominates what remains.

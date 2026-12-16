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
RNX_VENDOR_DIR="$PWD/compiler/stdlib/src" cargo nextest run --workspace \
  --profile ci --cargo-profile ci-test --no-fail-fast --partition hash:1/1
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

## Cargo target footprint

`target/` is per-checkout by default. Worktrees only share one when
`CARGO_TARGET_DIR` points them at the same directory, which some agent
setups do on purpose. Sharing buys warm reuse across branches. The cost
is accumulation: every distinct source state, profile, and feature set
mints new unit directories under `build/<pkg>/<hash>/` and
`incremental/<crate>-<hash>/`, and Cargo never removes the old ones.
Measured on this tree in Dec 2026: `debug/build` held 2104 hash dirs
(`frontend` 303, `release/build/cli` 1489 from before the build-script
git-watch fix), and `debug/incremental` held 5714 dirs at 45 GiB. The
`ci-test` and `release` profiles have no incremental dirs at all.

Report the footprint without deleting anything:

```sh
tools/cargo-footprint.sh                    # ./target or $CARGO_TARGET_DIR
tools/cargo-footprint.sh --target-dir DIR   # another target directory
tools/cargo-footprint.sh --check            # fail over bounds (below)
RNX_TEST_LOCAL_FOOTPRINT=1 tools/test-local.sh unit
```

`--check` fails when a package in one profile exceeds
`RNX_FOOTPRINT_MAX_PER_PACKAGE` hash dirs (default 256), or when the
whole target or the incremental total exceeds
`RNX_FOOTPRINT_MAX_BYTES` / `RNX_FOOTPRINT_MAX_INCREMENTAL_BYTES` when
those are set. The CI `rust` job runs the same check after the suite
with a bound of 512 and posts the report to the job summary. There it
is a warning only, while restored-cache counts on main are observed;
locally `--check` exits 1.

Clean up with the lock-guarded whole-unit sweep, dry run first:

```sh
rnx cache prune --cargo --dry-run
rnx cache prune --cargo
```

It removes whole `build/<pkg>/<hash>/` and `incremental/<crate>-<hash>/`
directories, keeping the newest two per package plus anything newer
than 24 hours, and it skips the whole run when the target lock is held.
Never delete files inside a hash directory, and never remove parts of
`target/` while a cargo build is running. See the cache section of
`website/src/content/manual/16-project-and-toolchain.md`.

Sharing policy: keep short-lived worktrees on the shared target when
warm reuse matters and prune `--cargo` after branch switches. Give a
long-lived divergent worktree (or a rust-analyzer session) its own
`CARGO_TARGET_DIR`; the cost is one cold build per extra target dir.
Tests already get a separate profile directory (`target/ci-test`, no
incremental, no debuginfo) inside the shared target, so a separate
test target directory would only cold-build dependencies a second
time and is not used.

### Dev profile decision (measured Dec 2026)

Cold `cargo build -p frontend --lib` in isolated target dirs under
`/tmp/opencode`, current dev profile as baseline:

| Variant | Wall | Target size |
| --- | --- | --- |
| dev as-is (opt 2, codegen 16, debug 1, incremental) | 50s | 1.1 GiB |
| `CARGO_PROFILE_DEV_OPT_LEVEL=0` | 26s | 996 MiB |
| opt 2, `debug=0`, incremental off | 47s | 169 MiB |
| codegen-units 256 | 100s | 1.1 GiB |
| codegen-units 1 | 251s | 782 MiB |

The dev defaults stay. opt 0 halves the cold build but slows the test
binaries the profile exists to speed up, and its frontend rlib was
larger (257 MiB vs 197 MiB). Dropping debuginfo and incremental saves
most of the disk but loses file and line backtraces and the warm
touch-rebuild (`cargo build -p cli` after touching
`compiler/frontend/src/lib.rs` took about 5s above). Accumulated units
are now removable by GC, so disk is handled there instead of by
stripping the everyday loop.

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

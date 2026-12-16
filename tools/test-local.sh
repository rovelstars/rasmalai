#!/bin/sh
# Fast local test loop for this machine. Not the CI gate.
#
#   tools/test-local.sh              full workspace suite on the fast
#                                    local profile (dev, opt-level 2,
#                                    line-table debuginfo, lld linker)
#   tools/test-local.sh affected     only the packages/binaries touched
#                                    by uncommitted changes (git diff
#                                    HEAD plus untracked files)
#   tools/test-local.sh unit         full workspace minus the serial
#                                    bridge e2e group (app_*/rust_*)
#   RNX_TEST_LOCAL_CARGO_PROFILE=ci-test tools/test-local.sh ...
#                                    opt into a Cargo profile (the
#                                    release-speed ci-test profile)
#                                    instead of the default dev profile
#   RNX_TEST_LOCAL_FOOTPRINT=1 tools/test-local.sh ...
#                                    after the suite, print the Cargo
#                                    target footprint report (read-only;
#                                    tools/cargo-footprint.sh)
#
# The serial bridge group runs only in `full` mode locally and in the
# CI gate. `affected` excludes it unless the change touches an
# app_/rust_ test binary or compiler/stdlib/src/app itself.
#   tools/test-local.sh <args...>    extra args forwarded to nextest,
#                                    e.g. -E 'package(frontend) and kind(lib)'
#
# The canonical release suite (the CI gate) stays:
#   cargo nextest run --workspace --profile ci --cargo-profile ci-test \
#     --no-fail-fast --partition hash:1/1
# ci-test inherits release with lto = false and debug = 0 (root
# Cargo.toml), so it does not pay the shipped release profile's ThinLTO
# link cost. This script never replaces it; it exists so the everyday
# local loop does not pay even ci-test build or run costs by default.
# Nextest still runs at full parallelism with
# retries off, and the serial app_*/rust_* bridge group is unchanged
# (see the `local` profile in .config/nextest.toml).
#
# This script deliberately takes no flock. Cargo's own target-directory
# lock serializes builds against other cargo runs on this machine.
# Do not wrap this script in `flock /tmp/opencode/rnx-cargo.lock ...`
# either: flock is per open-file-description and not reentrant, so an
# outer flock held by an agent harness deadlocks against any inner
# flock a child cargo/nextest might take on the same file.
set -eu

cd "$(dirname "$0")/.."

# Test runs intentionally abort some programs; skip core dumps.
ulimit -c 0 2>/dev/null || true

export RNX_VENDOR_DIR="${RNX_VENDOR_DIR:-$PWD/compiler/stdlib/src}"

# .cargo/config.toml links through lld. If ld.lld is absent, fall back
# to the default linker instead of failing every build.
if ! command -v ld.lld >/dev/null 2>&1; then
    echo "test-local: ld.lld not found, using default linker" >&2
    export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS=""
fi

mode=full
case "${1:-}" in
    affected) mode=affected; shift ;;
    unit) mode=unit; shift ;;
    full) shift ;;
esac

filterset=""
if [ "$mode" = affected ]; then
    # Changed paths: unstaged, staged, and untracked.
    # RNX_TEST_LOCAL_CHANGED overrides the list (space separated);
    # RNX_TEST_LOCAL_DRYRUN=1 prints the filterset and exits.
    if [ -n "${RNX_TEST_LOCAL_CHANGED:-}" ]; then
        changed=$(printf '%s\n' $RNX_TEST_LOCAL_CHANGED | sort -u)
    else
        changed=$( { git diff --name-only HEAD; git ls-files --others --exclude-standard; } | sort -u )
    fi
    echo "test-local: changed paths:" >&2
    for p in $changed; do echo "  $p" >&2; done
    pkgs=""
    bins=""
    full=0
    want_serial=0
    for p in $changed; do
        case "$p" in
            compiler/cli/tests/suites_serial/*.rs)
                bins="$bins binary(rust_cli_serial)"
                want_serial=1
                ;;
            compiler/cli/tests/suites_parallel_a/*.rs)
                bins="$bins binary(cli_parallel_a)"
                ;;
            compiler/cli/tests/suites_parallel_b/*.rs)
                bins="$bins binary(cli_parallel_b)"
                ;;
            compiler/cli/tests/suites_parallel_c/*.rs)
                bins="$bins binary(cli_parallel_c)"
                ;;
            compiler/cli/tests/*.rs)
                b=$(basename "$p" .rs)
                bins="$bins binary($b)"
                case "$b" in
                    app_*|rust_*|cpu_rust_backend|dev_bridge_autobuild) want_serial=1 ;;
                esac
                ;;
            compiler/frontend/*) pkgs="$pkgs frontend" ;;
            compiler/lir/*) pkgs="$pkgs lir" ;;
            compiler/cli/*) pkgs="$pkgs cli" ;;
            compiler/diagnostics/*) pkgs="$pkgs diagnostics" ;;
            compiler/cranelift/*) pkgs="$pkgs cranelift" ;;
            compiler/llvm/*) pkgs="$pkgs llvm" ;;
            compiler/linker/*) pkgs="$pkgs linker" ;;
            compiler/runtime/*) pkgs="$pkgs runtime" ;;
            compiler/sysroot/*) pkgs="$pkgs sysroot" ;;
            compiler/docgen/*) pkgs="$pkgs docgen" ;;
            compiler/stdlib/src/app/*) pkgs="$pkgs stdlib"; want_serial=1 ;;
            compiler/stdlib/*) pkgs="$pkgs stdlib" ;;
            compiler/wasm_playground/*) pkgs="$pkgs wasm_playground" ;;
            *)
                echo "test-local: '$p' has no package mapping, running full suite" >&2
                full=1
                ;;
        esac
    done
    if [ "$full" = 1 ] || { [ -z "$pkgs" ] && [ -z "$bins" ]; }; then
        filterset=""
    else
        for pkg in $(printf '%s\n' $pkgs | sort -u); do
            if [ -n "$filterset" ]; then filterset="$filterset or "; fi
            filterset="${filterset}package($pkg)"
        done
        for bin in $(printf '%s\n' $bins | sort -u); do
            if [ -n "$filterset" ]; then filterset="$filterset or "; fi
            filterset="${filterset}$bin"
        done
    fi
    if [ -n "$filterset" ] && [ "$want_serial" = 0 ]; then
        filterset="($filterset) and not binary(/^(app_|rust_|cpu_rust_backend|dev_bridge_autobuild)/)"
    fi
    if [ -n "$filterset" ]; then
        echo "test-local: affected filterset: $filterset" >&2
    else
        echo "test-local: running full suite" >&2
    fi
elif [ "$mode" = unit ]; then
    filterset='not binary(/^(app_|rust_|cpu_rust_backend|dev_bridge_autobuild)/)'
    echo "test-local: unit filterset: $filterset" >&2
fi

if [ "${RNX_TEST_LOCAL_DRYRUN:-}" = 1 ]; then
    if [ -n "$filterset" ]; then
        echo "test-local: dry-run filterset: $filterset"
    else
        echo "test-local: dry-run filterset: (full suite)"
    fi
    exit 0
fi

start=$(date +%s)

run_nextest() {
    # Default stays dev; RNX_TEST_LOCAL_CARGO_PROFILE opts into another
    # Cargo profile (for example ci-test) without editing this script.
    if [ -n "$filterset" ]; then
        cargo nextest run --profile local --cargo-profile "${RNX_TEST_LOCAL_CARGO_PROFILE:-dev}" --workspace -E "$filterset" "$@"
    else
        cargo nextest run --profile local --cargo-profile "${RNX_TEST_LOCAL_CARGO_PROFILE:-dev}" --workspace "$@"
    fi
}

rc=0
run_nextest "$@" || rc=$?

end=$(date +%s)
echo "test-local: ${mode} suite finished rc=$rc in $((end - start))s (wall)" >&2

if [ "${RNX_TEST_LOCAL_FOOTPRINT:-}" = 1 ]; then
    # Report only. Deleting Cargo units is `rnx cache prune --cargo`,
    # which takes the target lock itself; never delete units from here.
    sh tools/cargo-footprint.sh || true
fi

exit $rc

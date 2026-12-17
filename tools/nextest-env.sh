#!/bin/sh
set -eu
if [ -z "${NEXTEST_ENV:-}" ]; then
    echo "nextest-env: NEXTEST_ENV is not set" >&2
    exit 1
fi

if [ -n "${RNX_TEST_CARGO_JOBS:-}" ]; then
    jobs=$RNX_TEST_CARGO_JOBS
else
    cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)
    jobs=$cpus
    if [ -r /proc/meminfo ]; then
        kb=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo 2>/dev/null || true)
        if [ -n "${kb:-}" ]; then
            # Budget roughly 1.5 GiB of RAM per rustc job so the big app
            # bridges use the machine's cores without swapping or OOMing.
            mem_jobs=$((kb * 2 / 3 / 1048576))
            if [ "$mem_jobs" -lt "$jobs" ]; then
                jobs=$mem_jobs
            fi
        fi
    fi
    if [ "$jobs" -lt 1 ]; then
        jobs=1
    fi
fi

printf 'CARGO_BUILD_JOBS=%s\n' "$jobs" >> "$NEXTEST_ENV"

# Bridge builds in tests do not need LTO. Thin/fat LTO only pays off in
# shipped release artifacts; leaving it on makes compiling and linking the
# large app bridges slow the suite down by minutes. An explicit RNX_RUST_LTO
# or RNX_RUST_LTO_MODE in the caller wins, so a local LTO validation pass
# remains available. Cargo LTO is separate and must be set by the caller;
# NEXTEST_ENV is applied to test processes after Cargo has already built them.
if [ -z "${RNX_RUST_LTO:-}" ] && [ -z "${RNX_RUST_LTO_MODE:-}" ]; then
    printf 'RNX_RUST_LTO=0\n' >> "$NEXTEST_ENV"
fi

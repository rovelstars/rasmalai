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
    jobs=$((cpus / 4))
    if [ "$jobs" -lt 1 ]; then
        jobs=1
    fi
    if [ "$jobs" -gt 8 ]; then
        jobs=8
    fi
fi

printf 'CARGO_BUILD_JOBS=%s\n' "$jobs" >> "$NEXTEST_ENV"

# Validation builds are not shipping artifacts. Thin LTO is enough to catch
# bridge/link problems and is markedly faster than fat LTO, so make it the
# default for test runs. An explicit RNX_RUST_LTO_MODE in the caller wins,
# which keeps the fat-LTO validation path available.
if [ -z "${RNX_RUST_LTO_MODE:-}" ]; then
    printf 'RNX_RUST_LTO_MODE=thin\n' >> "$NEXTEST_ENV"
fi

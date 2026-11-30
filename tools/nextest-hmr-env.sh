#!/bin/sh
set -eu
if [ -z "${NEXTEST_ENV:-}" ]; then
    echo "nextest-hmr-env: NEXTEST_ENV is not set" >&2
    exit 1
fi

# HMR tests run serially in their own profile, so a bridge Cargo build has the
# whole machine to itself. Unlike the ci profile, no per-test cap is needed.
cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 1)
printf 'CARGO_BUILD_JOBS=%s\n' "$cpus" >> "$NEXTEST_ENV"

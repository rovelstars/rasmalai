#!/usr/bin/env bash
# Print the nextest target list for the crates affected by the current change.
#
# Usage: affected-tests.sh [base-ref]
#
# Outputs one line on stdout:
#   FULL                  nothing mappable, an error, or a non-crate change:
#                         run the whole workspace suite.
#   -p cli -p frontend   only these workspace packages (plus everything that
#                         depends on them) are affected: pass the line straight
#                         to `cargo nextest run --profile ci`.
#
# Fails open by design: every error path prints FULL and exits 0, so CI can
# never silently skip the suite. Unknown file mappings (website/, .github/,
# root manifests, lockfile) also print FULL.
set -u

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BASE="${1:-origin/main}"

fail_open() {
    echo "FULL"
    exit 0
}

cd "$ROOT" || fail_open
git rev-parse --verify --quiet "$BASE" >/dev/null 2>&1 || fail_open
MERGE_BASE="$(git merge-base "$BASE" HEAD 2>/dev/null)" || fail_open
[ -n "$MERGE_BASE" ] || fail_open

CHANGED="$(git diff --name-only "$MERGE_BASE" HEAD -- 2>/dev/null)" || fail_open
[ -n "$CHANGED" ] || fail_open

export RAS_AFFECTED_CHANGED="$CHANGED"

rnx_bin="${RNX_BIN:-$ROOT/target/release/rnx}"
[ -x "$rnx_bin" ] || fail_open
export RNX_VENDOR_DIR="${RNX_VENDOR_DIR:-$ROOT/compiler/stdlib/src}"

err_file="$(mktemp "${TMPDIR:-/tmp}/farmtool-stderr.XXXXXX")" || fail_open
rc=0
"$rnx_bin" run "$ROOT/tools/ci/farmtool.rnx" -- affected "$ROOT" 2>"$err_file" || rc=$?
grep -v 'using local packages from' "$err_file" >&2 || true
rm -f "$err_file"
[ "$rc" -eq 0 ] || echo "FULL"

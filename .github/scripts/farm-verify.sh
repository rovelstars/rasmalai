#!/usr/bin/env bash
set -euo pipefail

index_dir="${1:?usage: farm-verify.sh <index-dir> <stage-dir> [--bridge]}"
stage="${2:?usage: farm-verify.sh <index-dir> <stage-dir> [--bridge]}"
bridge_mode="${3:-}"
script_dir="$(cd "$(dirname "$0")" && pwd)"

root="$(cd "$(dirname "$0")/../.." && pwd)"
rnx_bin="${RNX_BIN:-$root/target/release/rnx}"
[ -x "$rnx_bin" ] || { echo "farm-verify: rnx binary not found at $rnx_bin" >&2; exit 1; }
export RNX_VENDOR_DIR="${RNX_VENDOR_DIR:-$root/compiler/stdlib/src}"

err_file="$(mktemp "${TMPDIR:-/tmp}/farmtool-stderr.XXXXXX")"
rc=0
"$rnx_bin" run "$root/tools/ci/farmtool.rnx" -- verify "$index_dir" "$stage" "$bridge_mode" "$script_dir" 2>"$err_file" || rc=$?
grep -v 'using local packages from' "$err_file" >&2 || true
rm -f "$err_file"
exit "$rc"

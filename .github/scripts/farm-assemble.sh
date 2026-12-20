#!/usr/bin/env bash
set -euo pipefail

stage="${1:?usage: farm-assemble.sh <stage-dir> <out-dir>}"
out="${2:?usage: farm-assemble.sh <stage-dir> <out-dir>}"
mkdir -p "$out/manifests"

root="$(cd "$(dirname "$0")/../.." && pwd)"
rnx_bin="${RNX_BIN:-$root/target/release/rnx}"
[ -x "$rnx_bin" ] || { echo "farm-assemble: rnx binary not found at $rnx_bin" >&2; exit 1; }
export RNX_VENDOR_DIR="${RNX_VENDOR_DIR:-$root/compiler/stdlib/src}"

err_file="$(mktemp "${TMPDIR:-/tmp}/farmtool-stderr.XXXXXX")"
rc=0
"$rnx_bin" run "$root/tools/ci/farmtool.rnx" -- assemble "$stage" "$out" 2>"$err_file" || rc=$?
grep -v 'using local packages from' "$err_file" >&2 || true
rm -f "$err_file"
exit "$rc"

#!/usr/bin/env bash
set -euo pipefail

triple="${1:?usage: farm-bridge-leg.sh <triple> [rnx-binary]}"
rnx_bin="${2:-target/release/rnx}"
stage="farm-stage"
fixture="bridge-fixture"

case "$triple" in
  x86_64-unknown-linux-gnu|aarch64-unknown-linux-gnu) os=linux; arch=amd64 ;;
  x86_64-apple-darwin) os=darwin; arch=amd64 ;;
  aarch64-apple-darwin) os=darwin; arch=arm64 ;;
  x86_64-pc-windows-gnu) os=windows; arch=amd64 ;;
  *) echo "farm-bridge-leg: no platform for $triple" >&2; exit 1 ;;
esac
case "$triple" in
  aarch64-unknown-linux-gnu) arch=arm64 ;;
esac

work="$(pwd)"
mkdir -p "$fixture/src"
cat > "$fixture/Project.config" <<'CONFIG'
export default {
    project: { name: "bridge-fixture", version: "0.1.0" },
    dependencies: { itoa: { rust: "1" } }
}
CONFIG
cat > "$fixture/src/main.rnx" <<'SOURCE'
fn Main(): Int { return 0; }
SOURCE

(
  cd "$fixture"
  "$work/$rnx_bin" --no-color lock
  "$work/$rnx_bin" --no-color build --emit-obj
  "$work/$rnx_bin" --no-color publish bridge --stage-only --target "$triple"
)

mkdir -p "$stage/$triple/rust-bridge"

case "$rnx_bin" in
  /*) rnx_abs="$rnx_bin" ;;
  *) rnx_abs="$work/$rnx_bin" ;;
esac
[ -x "$rnx_abs" ] || { echo "farm-bridge-leg: rnx binary not found at $rnx_abs" >&2; exit 1; }
export RNX_VENDOR_DIR="${RNX_VENDOR_DIR:-$work/compiler/stdlib/src}"

err_file="$(mktemp "${TMPDIR:-/tmp}/farmtool-stderr.XXXXXX")"
rc=0
"$rnx_abs" run "$work/tools/ci/farmtool.rnx" -- bridge-leg "$triple" "$os" "$arch" "$stage" "$fixture" 2>"$err_file" || rc=$?
grep -v 'using local packages from' "$err_file" >&2 || true
rm -f "$err_file"
exit "$rc"

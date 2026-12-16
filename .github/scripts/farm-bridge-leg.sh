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
python3 - "$triple" "$os" "$arch" "$stage" "$fixture" <<'EOF'
import hashlib
import json
import os
import re
import sys

triple, target_os, target_arch, stage, fixture = sys.argv[1:6]
source = os.path.join(fixture, ".rnx-cache", "publish-bridge", triple, "rust-bridge")
metadata_path = os.path.join(source, "bridge.json")
with open(metadata_path, "rb") as fh:
    metadata_bytes = fh.read()
meta = json.loads(metadata_bytes)
with open("compiler/cli/Cargo.toml") as fh:
    found = re.search(r'^version\s*=\s*"([^"]+)"', fh.read(), re.MULTILINE)
if not found:
    raise SystemExit("farm-bridge-leg: cannot read rnx version from compiler/cli/Cargo.toml")
version = found.group(1)
graph_material = "abi:%d\nrnx:%s\nrustc:%s\nllvm:%s\nupstream:%s\n" % (
    meta["bridgeAbi"], version, meta["rustcVersion"], meta["llvmVersion"], meta["upstream"])
graph_digest = "sha256:" + hashlib.sha256(graph_material.encode()).hexdigest()

titles = ("librnx_rust_bridge.a", "librnx_rust_bridge.so",
          "wrappers.tar.gz", "bridge.json")
for title in titles:
    name = title.replace(".", "-")
    blob = "%s/rust-bridge/%s" % (triple, title)
    data = open(os.path.join(source, title), "rb").read()
    os.makedirs(os.path.dirname(os.path.join(stage, blob)), exist_ok=True)
    with open(os.path.join(stage, blob), "wb") as fh:
        fh.write(data)
    leg = {
        "target": triple,
        "role": "rust-bridge",
        "title": title,
        "kind": "binary",
        "generator": "rnx-bridge %s" % version,
        "upstream": meta["upstream"],
        "os": target_os,
        "architecture": target_arch,
        "blob": blob,
        "annotations": {"run.rasmalai.bridge-metadata": graph_digest},
    }
    with open(os.path.join(stage, "%s-rust-bridge-%s.meta.json" % (triple, name)), "w") as fh:
        json.dump(leg, fh, sort_keys=True)
print("farm-bridge-leg: staged %s with graph %s" % (triple, graph_digest))
EOF

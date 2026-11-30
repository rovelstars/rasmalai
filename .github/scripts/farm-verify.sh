#!/usr/bin/env bash
set -euo pipefail

index_dir="${1:?usage: farm-verify.sh <index-dir> <stage-dir> [--bridge]}"
stage="${2:?usage: farm-verify.sh <index-dir> <stage-dir> [--bridge]}"
bridge_mode="${3:-}"
script_dir="$(cd "$(dirname "$0")" && pwd)"
python3 - "$index_dir" "$stage" "$bridge_mode" "$script_dir" <<'EOF'
import hashlib
import json
import os
import sys

index_dir, stage, bridge_mode, script_dir = sys.argv[1:5]

ASCII = set("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789")


def fail(msg):
    sys.stderr.write("farm-verify: %s\n" % msg)
    sys.exit(1)


def is_digest(value):
    return (len(value) == 71 and value.startswith("sha256:")
            and all(c in "0123456789abcdef" for c in value[7:]))


def valid_name(value):
    return len(value) > 0 and all(c in ASCII or c in "._-" for c in value)


def valid_target(value):
    parts = value.split("-")
    return len(parts) in (3, 4) and all(
        len(p) > 0 and all(c in ASCII or c == "_" for c in p) for p in parts)


def canonical_arch(arch):
    return {"x86_64": "amd64", "aarch64": "arm64"}.get(arch, arch)


def role_allowed(kind, role):
    return ((kind == "binary" and role in ("runtime", "wasm", "rust-bridge"))
            or (kind == "bindings" and role == "bindgen")
            or (kind == "media" and role == "media")
            or (kind == "sysroot" and role == "sysroot"))


with open(os.path.join(index_dir, "index.json"), "rb") as fh:
    index_bytes = fh.read()
with open(os.path.join(index_dir, "digest.txt")) as fh:
    asserted = fh.read().strip()
served = "sha256:" + hashlib.sha256(index_bytes).hexdigest()
if served != asserted:
    fail("digest mismatch (asserted %s, index hashes to %s)" % (asserted, served))
if not is_digest(asserted):
    fail("bad digest spelling %s" % asserted)
index = json.loads(index_bytes)
manifests = index.get("manifests")
if not isinstance(manifests, list) or not manifests:
    fail("index carries no manifests")
if index.get("schemaVersion") != 2:
    fail("index schemaVersion is not 2")

staged = {}
for root, _, files in os.walk(stage):
    for name in files:
        if name.endswith(".meta.json"):
            continue
        path = os.path.join(root, name)
        with open(path, "rb") as fh:
            staged["sha256:" + hashlib.sha256(fh.read()).hexdigest()] = path

targets = []
for item in manifests:
    digest = item.get("digest", "")
    if not is_digest(digest):
        fail("bad descriptor digest %s" % digest[:24])
    ann = item.get("annotations")
    if not isinstance(ann, dict):
        fail("descriptor %s carries no annotations" % digest)
    for key in ("run.rasmalai.kind", "run.rasmalai.role",
                "run.rasmalai.target", "run.rasmalai.generator",
                "run.rasmalai.upstream", "org.opencontainers.image.title"):
        if not ann.get(key):
            fail("descriptor %s misses %s" % (digest, key))
    if ann["run.rasmalai.kind"] not in ("binary", "bindings", "media", "sysroot"):
        fail("descriptor %s has bad kind %s" % (digest, ann["run.rasmalai.kind"]))
    if not role_allowed(ann["run.rasmalai.kind"], ann["run.rasmalai.role"]):
        fail("descriptor %s: role %s not admitted by kind %s"
             % (digest, ann["run.rasmalai.role"], ann["run.rasmalai.kind"]))
    target = ann["run.rasmalai.target"]
    if not valid_target(target):
        fail("descriptor %s has bad target %s" % (digest, target))
    name, sep, udigest = ann["run.rasmalai.upstream"].partition("@")
    if not sep or not valid_name(name) or not is_digest(udigest):
        fail("descriptor %s has bad upstream" % digest)
    plat = item.get("platform")
    if ann["run.rasmalai.role"] == "rust-bridge" and (
        not isinstance(plat, dict) or not plat.get("os") or not plat.get("architecture")):
        fail("rust-bridge descriptor %s must carry a platform" % digest)
    if plat is not None and (not isinstance(plat, dict)
            or not plat.get("os") or not plat.get("architecture")):
        fail("descriptor %s has a bad platform" % digest)
    platform = (plat["os"], plat["architecture"]) if isinstance(plat, dict) else (None, None)
    targets.append((target, platform[0], platform[1], ann["run.rasmalai.role"]))
    man_path = os.path.join(index_dir, "manifests", digest[7:] + ".json")
    if not os.path.isfile(man_path):
        fail("manifest file missing for %s" % digest)
    with open(man_path, "rb") as fh:
        man_bytes = fh.read()
    if "sha256:" + hashlib.sha256(man_bytes).hexdigest() != digest:
        fail("manifest bytes do not match %s" % digest)
    man = json.loads(man_bytes)
    cfg = man.get("config", {})
    cdigest = cfg.get("digest", "")
    if not is_digest(cdigest):
        fail("manifest %s carries a bad config digest" % digest)
    cfg_path = os.path.join(index_dir, "blobs", cdigest[7:])
    if not os.path.isfile(cfg_path):
        fail("config blob missing for %s" % digest)
    with open(cfg_path, "rb") as fh:
        cbytes = fh.read()
    if "sha256:" + hashlib.sha256(cbytes).hexdigest() != cdigest:
        fail("config bytes do not match %s" % cdigest)
    layers = man.get("layers")
    if not isinstance(layers, list) or not layers:
        fail("manifest %s carries no layers" % digest)
    for layer in layers:
        ldigest = layer.get("digest", "")
        if not is_digest(ldigest):
            fail("manifest %s carries a bad layer digest" % digest)
        if ldigest not in staged:
            fail("layer %s of %s matches no staged blob" % (ldigest, digest))

if bridge_mode == "--bridge":
    with open(os.path.join(script_dir, "bridge-targets.txt")) as fh:
        required = [line.strip() for line in fh if line.strip()]
    bridge_seen = set()
    graph_digest = None
    upstream = None
    generator = None
    for item in manifests:
        ann = item.get("annotations", {})
        if ann.get("run.rasmalai.role") != "rust-bridge":
            continue
        target = ann["run.rasmalai.target"]
        title = ann["org.opencontainers.image.title"]
        if ann.get("run.rasmalai.kind") != "binary" or not item.get("platform"):
            fail("bridge descriptor %s/%s needs kind binary and a platform" % (target, title))
        key = (target, title)
        if key in bridge_seen:
            fail("duplicate bridge leg %s/%s" % key)
        bridge_seen.add(key)
        gd = ann.get("run.rasmalai.bridge-metadata")
        if not is_digest(gd or ""):
            fail("bridge descriptor %s/%s has a bad bridge-metadata annotation" % (target, title))
        if graph_digest is None:
            graph_digest = gd
            upstream = ann["run.rasmalai.upstream"]
            generator = ann["run.rasmalai.generator"]
        elif gd != graph_digest:
            fail("bridge legs mix graph digests (%s and %s)" % (gd, graph_digest))
        elif (ann["run.rasmalai.upstream"] != upstream
              or ann["run.rasmalai.generator"] != generator):
            fail("bridge legs %s/%s mix upstream or generator" % (target, title))
    for target in required:
        for title in ("librnx_rust_bridge.a", "librnx_rust_bridge.so",
                      "wrappers.tar.gz", "bridge.json"):
            if (target, title) not in bridge_seen:
                fail("missing bridge leg %s/%s" % (target, title))

runtime_legs = [t for t in targets if t[3] == "runtime"]
if runtime_legs:
    for host_arch, want_arch in (("x86_64", "amd64"), ("aarch64", "arm64")):
        matched = [t for (t, o, a, role) in runtime_legs
                   if o == "linux" and canonical_arch(host_arch) == a
                   and canonical_arch(t.split("-")[0]) == want_arch]
        if len(matched) != 1:
            fail("host linux/%s matches %d runtime descriptors, want 1"
                 % (host_arch, len(matched)))
print("farm-verify: index %s ok (%d descriptors%s)"
      % (asserted, len(manifests), ", full rust bridge matrix" if bridge_mode == "--bridge" else ""))
EOF

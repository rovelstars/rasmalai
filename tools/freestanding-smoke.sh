#!/bin/sh
# Reproducible x86_64-unknown-none freestanding pack, link and QEMU boot smoke.
# Boots the real CLI-produced ELF: _start -> rnx_init -> main, with no std.
# Pass: main returns 0, serial prints "main -> 00000000", QEMU debug-exit 1.
# Fail: main returns 7, serial prints "main -> 00000007", QEMU debug-exit 15.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK="$ROOT/.rnx-cache/freestanding-smoke"
BUNDLE_TARGET="$WORK/bundle-target"
ARCHIVE="$BUNDLE_TARGET/x86_64-unknown-none/release/libruntime_native.a"
PACK="$WORK/pack"
APP="$WORK/app"
BIN="$APP/.rnx-cache/build/release/main"
RNX=${RNX_BIN:-$ROOT/target/debug/rnx}

skip() {
    echo "SKIP: $*"
    exit 0
}

fail() {
    echo "FAIL: $*"
    exit 1
}

command -v qemu-system-x86_64 >/dev/null 2>&1 || skip "qemu-system-x86_64 not installed"
command -v ld.lld >/dev/null 2>&1 || skip "ld.lld not installed"
command -v cargo >/dev/null 2>&1 || skip "cargo not installed"
[ -x "$RNX" ] || skip "rnx binary missing at $RNX (set RNX_BIN)"
RUSTLIB="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-none/lib"
[ -f "$RUSTLIB/libcore.rlib" ] || [ -n "$(ls "$RUSTLIB"/libcore-*.rlib 2>/dev/null)" ] \
    || skip "x86_64-unknown-none rustlib not installed (rustup target add x86_64-unknown-none)"

mkdir -p "$WORK" "$APP"
rm -rf "$APP/.rnx-cache"

echo "== archive: x86_64-unknown-none freestanding runtime =="
CARGO_NET_OFFLINE=true timeout -k 10 600 cargo build \
    --manifest-path "$ROOT/compiler/runtime/bundle/Cargo.toml" \
    --target x86_64-unknown-none \
    --profile release \
    --features native-bundle,freestanding \
    --target-dir "$BUNDLE_TARGET" \
    --config profile.release.opt-level=3 \
    --config profile.release.codegen-units=1 \
    --config 'profile.release.panic="abort"'
[ -f "$ARCHIVE" ] || fail "bundle build produced no archive at $ARCHIVE"
NM_T=$(nm -g --defined-only "$ARCHIVE" | awk '$2 == "T" && $3 ~ /^rnx_/ { n++ } END { print n+0 }')
echo "rnx_* T symbols: $NM_T"
[ "$NM_T" -ge 380 ] || fail "runtime archive has only $NM_T rnx_* symbols"

echo "== target pack =="
timeout -k 10 120 "$RNX" sysroot build x86_64-unknown-none \
    --runtime "$ARCHIVE" --out "$PACK" --force
grep -q '"prelude": "@std/freestanding"' "$PACK/sysroot.json" \
    || fail "pack manifest does not declare @std/freestanding"

echo "== minimal program =="
cat > "$APP/main.rnx" <<'EOF'
fn Main(): Int {
    return 0;
}
EOF
RNX_SYSROOT="$PACK" RNX_VENDOR_DIR="$ROOT/compiler/stdlib/src" \
    timeout -k 10 300 "$RNX" build "$APP/main.rnx" \
    --target x86_64-unknown-none --release
[ -f "$BIN" ] || fail "rnx build produced no ELF at $BIN"

echo "== link probe =="
UNDEF=$(nm -u "$BIN" 2>/dev/null | grep -c ' U ' || true)
[ "$UNDEF" -eq 0 ] || fail "ELF has $UNDEF undefined symbols"
NEEDED=$(readelf -d "$BIN" 2>/dev/null | grep -c NEEDED || true)
[ "$NEEDED" -eq 0 ] || fail "ELF has $NEEDED dynamic dependencies"
readelf -n "$BIN" | grep -q 'Xen' || fail "ELF has no Xen PVH boot note"
echo "undefined=0 needed=0 pvh-note=present"

boot() {
    code=$1
    cat > "$APP/main.rnx" <<EOF
fn Main(): Int {
    return $code;
}
EOF
    RNX_SYSROOT="$PACK" RNX_VENDOR_DIR="$ROOT/compiler/stdlib/src" \
        timeout -k 10 300 "$RNX" build "$APP/main.rnx" \
        --target x86_64-unknown-none --release >/dev/null
    set +e
    out=$(timeout -k 10 30 qemu-system-x86_64 -machine pc -display none -serial stdio \
        -device isa-debug-exit,iobase=0xf4,iosize=0x04 -kernel "$BIN" 2>&1)
    rc=$?
    set -e
    printf '%s\n' "$out"
    echo "qemu exit: $rc"
}

echo "== boot smoke: pass path =="
boot 0
printf '%s\n' "$out" | grep -q 'rnx-fs: _start' || fail "missing _start trace"
printf '%s\n' "$out" | grep -q 'rnx-fs: init -> main' || fail "missing init -> main trace"
printf '%s\n' "$out" | grep -q 'rnx-fs: main -> 00000000' || fail "missing main return trace"
[ "$rc" -eq 1 ] || fail "expected debug-exit 1 for pass, got $rc"

echo "== boot smoke: fail path =="
boot 7
printf '%s\n' "$out" | grep -q 'rnx-fs: main -> 00000007' || fail "missing main return trace"
[ "$rc" -eq 15 ] || fail "expected debug-exit 15 for return 7, got $rc"

echo "PASS: freestanding pack, link and QEMU boot smoke"

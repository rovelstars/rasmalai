#!/bin/sh
# Reproducible x86_64-unknown-none PIT interrupt smoke under QEMU.
# Boots the real CLI-produced ELF: _start -> rnx_init -> main, with no std.
# Main programs PIT channel 0 at about 1 kHz, registers a timer handler
# that counts ticks in an 8-byte cell and writes 'T' to COM1, then waits
# for at least 100 ticks.
# Pass: serial prints "main -> 00000000" and at least 100 'T' chars,
# QEMU debug-exit 1.
# Fail: main returns 3 when handler registration fails, serial prints
# "main -> 00000003", QEMU debug-exit 7.
# Set RNX_INTERRUPT_SMOKE_REUSE_PACK=1 to reuse an existing pack under
# .rnx-cache/interrupt-smoke/pack instead of rebuilding bundle and pack.
set -eu

ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK="$ROOT/.rnx-cache/interrupt-smoke"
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
[ -e "$ROOT/compiler/stdlib/src/hardware" ] \
    || skip "@std/hardware stdlib not present under compiler/stdlib/src/hardware"
RUSTLIB="$(rustc --print sysroot)/lib/rustlib/x86_64-unknown-none/lib"
[ -f "$RUSTLIB/libcore.rlib" ] || [ -n "$(ls "$RUSTLIB"/libcore-*.rlib 2>/dev/null)" ] \
    || skip "x86_64-unknown-none rustlib not installed (rustup target add x86_64-unknown-none)"

mkdir -p "$WORK" "$APP"
rm -rf "$APP/.rnx-cache"

if [ "${RNX_INTERRUPT_SMOKE_REUSE_PACK:-0}" = "1" ] && [ -f "$PACK/sysroot.json" ]; then
    echo "== target pack (reused) =="
else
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
fi
grep -q '"prelude": "@std/freestanding"' "$PACK/sysroot.json" \
    || fail "pack manifest does not declare @std/freestanding"

echo "== interrupt program =="
cat > "$APP/main.rnx" <<'EOF'
import { ByteBuffer } from "@std/bytes";
import { Interrupts } from "@std/hardware";
import { Asm } from "@std/hardware/asm";
import { Irq, Ports } from "@std/hardware/asm/x86_64";

fn tickCellAddr(store: Bool, value: Int): Int {
    static let cell: Int = 0;
    if store {
        cell = value;
    }
    return cell;
}

fn onTimer(): Void {
    unsafe {
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(tickCellAddr(false, 0));
        ptr.atomicFetchAdd(1);
        Ports.out(0x3F8, 84);
    }
    Interrupts.end(Irq.Timer0);
}

fn waitTicks(tickCell: Int): Void {
    unsafe {
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(tickCell);
        let ticks = ptr.atomicLoad();
        while ticks < 100 {
            Asm.waitForInterrupt();
            ticks = ptr.atomicLoad();
        }
    }
}

fn Main(): Int {
    let cellBuf = ByteBuffer.allocate(8);
    let tickCell = cellBuf.address();
    if tickCell == 0 {
        return 2;
    }
    tickCellAddr(true, tickCell);
    let divisor = 1193;
    let lo = divisor & 255;
    let hi = (divisor >> 8) & 255;
    unsafe {
        let ptr: Pointer<Int> = Pointer.fromAddress<Int>(tickCell);
        ptr.atomicStore(0);
        Ports.out(0x43, 0x36);
        Ports.out(0x40, lo);
        Ports.out(0x40, hi);
    }
    if !Interrupts.register(Irq.Timer0, onTimer) {
        return 3;
    }
    Interrupts.enable();
    waitTicks(tickCell);
    Interrupts.disable();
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

echo "== boot smoke: PIT interrupt =="
set +e
out=$(timeout -k 10 60 qemu-system-x86_64 -machine pc -display none -serial stdio \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 -kernel "$BIN" 2>&1)
rc=$?
set -e
printf '%s\n' "$out"
echo "qemu exit: $rc"

if printf '%s\n' "$out" | grep -q 'rnx-fs: main -> 00000003'; then
    fail "interrupt handler registration failed (main returned 3, expected debug-exit 7, got $rc)"
fi
printf '%s\n' "$out" | grep -q 'rnx-fs: _start' || fail "missing _start trace"
printf '%s\n' "$out" | grep -q 'rnx-fs: init -> main' || fail "missing init -> main trace"
T_COUNT=$(printf '%s' "$out" | tr -cd 'T' | wc -c | tr -d ' ')
echo "timer 'T' chars: $T_COUNT"
[ "$T_COUNT" -ge 100 ] || fail "handler printed only $T_COUNT 'T' chars, expected at least 100"
printf '%s\n' "$out" | grep -q 'rnx-fs: main -> 00000000' || fail "missing main return trace"
[ "$rc" -eq 1 ] || fail "expected debug-exit 1 for pass, got $rc"

echo "PASS: freestanding pack, PIT interrupt and QEMU boot smoke"

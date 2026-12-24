#!/bin/sh
# Execution-differential corpus harness for the codegen emitter.
# Emits every corpus/*.lir case through the package test driver
# (tests/corpus_driver.rnx), assembles with cc, links the runtime
# archive, runs the result, and compares stdout/exit (and trap
# stderr substrings) against the stored oracle captures.
#
# Environment:
#   RNX_BIN          rnx binary (default: target/core2-out/rnx-target/release/rnx)
#   RNX_RUNTIME_LIB  libruntime_native.a (default: glob under the rnx build tree)
#   RNX_VENDOR_DIR   stdlib vendor dir (default: target/core2a-out/scratch/vendor-full)
# Argument:
#   $1               work directory (default: target/core2a-out/corpus-work)
set -u
REPO=$(cd "$(dirname "$0")/../../../.." && pwd)
RNX_BIN=${RNX_BIN:-$REPO/target/core2-out/rnx-target/release/rnx}
if [ -z "${RNX_RUNTIME_LIB:-}" ]; then
    RNX_RUNTIME_LIB=$(echo $REPO/target/core2-out/rnx-target/release/build/runtime/*/out/libruntime_native.a | cut -d' ' -f1)
fi
export RNX_VENDOR_DIR=${RNX_VENDOR_DIR:-$REPO/target/core2a-out/scratch/vendor-full}
export TMPDIR=${TMPDIR:-$REPO/target/core2a-out/tmp}
mkdir -p "$TMPDIR"
WORK=${1:-$REPO/target/core2a-out/corpus-work}
mkdir -p "$WORK"
CORPUS=$REPO/compiler/selfhost/codegen/tests/corpus
export CODEGEN_CORPUS_DIR=$CORPUS
export CODEGEN_OUT_DIR=$WORK
echo "rnx: $RNX_BIN"
echo "runtime lib: $RNX_RUNTIME_LIB"
echo "work: $WORK"

emit_run() {
    (ulimit -v 12582912; timeout 600 "$RNX_BIN" test -p codegen corpusEmits)
}
(cd "$REPO/compiler/selfhost" && emit_run) > "$WORK/driver.log" 2>&1
if ! grep -q "1 passed" "$WORK/driver.log"; then
    echo "FAIL driver: emission phase failed"
    tail -n 40 "$WORK/driver.log"
    exit 1
fi
echo "PASS driver (emission)"

fail=0
largest_name=""
largest_size=0
largest_ms=0
for lir in "$CORPUS"/*.lir; do
    name=$(basename "$lir" .lir)
    if [ ! -f "$WORK/$name.s" ]; then
        if [ "$name" = "t5_deferred" ] || [ "$name" = "arc_field_store_receiver_join_negative" ] || [ "$name" = "array_obj_elem" ]; then
            if grep -q "$(cat "$CORPUS/$name.expected_err")" "$WORK/$name.err" 2>/dev/null; then
                echo "PASS $name (loud defer)"
            else
                echo "FAIL $name: expected loud defer naming $(cat "$CORPUS/$name.expected_err")"
                cat "$WORK/$name.err" 2>/dev/null
                fail=1
            fi
            continue
        fi
        echo "FAIL $name: driver produced no .s"
        fail=1
        continue
    fi
    start=$(date +%s%N)
    if ! timeout 120 cc -c "$WORK/$name.s" -o "$WORK/$name.o" 2> "$WORK/$name.cc.log"; then
        echo "FAIL $name: cc -c failed"
        cat "$WORK/$name.cc.log"
        fail=1
        continue
    fi
    end=$(date +%s%N)
    ms=$(( (end - start) / 1000000 ))
    size=$(wc -c < "$WORK/$name.s")
    if [ "$size" -gt "$largest_size" ]; then
        largest_size=$size
        largest_name=$name
        largest_ms=$ms
    fi
    if ! timeout 120 cc "$WORK/$name.o" "$RNX_RUNTIME_LIB" -lm -lpthread -ldl -o "$WORK/$name.bin" 2> "$WORK/$name.link.log"; then
        echo "FAIL $name: link failed"
        cat "$WORK/$name.link.log"
        fail=1
        continue
    fi
    if ! readelf -S "$WORK/$name.o" | grep -q eh_frame; then
        echo "FAIL $name: no .eh_frame section (CFI missing)"
        fail=1
        continue
    fi
    timeout 30 "$WORK/$name.bin" > "$WORK/$name.got.out" 2> "$WORK/$name.got.err"
    ec=$?
    exp_exit=0
    if [ -f "$CORPUS/$name.expected_exit" ]; then
        exp_exit=$(cat "$CORPUS/$name.expected_exit")
    fi
    ok=1
    cmp -s "$CORPUS/$name.expected" "$WORK/$name.got.out" || ok=0
    [ "$ec" = "$exp_exit" ] || ok=0
    if [ -f "$CORPUS/$name.expected_err" ]; then
        grep -q "$(cat "$CORPUS/$name.expected_err")" "$WORK/$name.got.err" || ok=0
    fi
    if [ "$ok" = 1 ]; then
        echo "PASS $name (assemble ${ms}ms)"
    else
        echo "FAIL $name: exit=$ec want=$exp_exit"
        echo "--- expected stdout"; cat "$CORPUS/$name.expected"
        echo "--- got stdout"; cat "$WORK/$name.got.out"
        echo "--- got stderr"; head -n 5 "$WORK/$name.got.err"
        fail=1
    fi
done

# Keep the largest case's asm/object as evidence; clean the rest.
for f in "$WORK"/*.s "$WORK"/*.o "$WORK"/*.bin; do
    [ -f "$f" ] || continue
    case "$f" in
        *"$largest_name"*) ;;
        *) rm -f "$f" ;;
    esac
done
echo "largest case: $largest_name (${largest_size} bytes asm, assemble+link spot: cc -c ${largest_ms}ms)"
exit $fail

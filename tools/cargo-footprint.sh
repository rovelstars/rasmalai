#!/bin/sh
# Report Cargo target directory footprint. Read-only: this script never
# deletes anything. Run `rnx cache prune --cargo --dry-run` to preview the
# whole-unit cleanup that `rnx cache prune --cargo` performs.
#
#   tools/cargo-footprint.sh                    report for ./target (or
#                                               $CARGO_TARGET_DIR)
#   tools/cargo-footprint.sh --target-dir DIR   report for DIR
#   tools/cargo-footprint.sh --check            also fail when a bound is
#                                               exceeded
#   tools/cargo-footprint.sh --top N            packages to list (default 10)
#
# Bounds for --check (0 turns a bound off):
#   RNX_FOOTPRINT_MAX_PER_PACKAGE            hash dirs per package in one
#                                            profile (default 256)
#   RNX_FOOTPRINT_MAX_BYTES                  whole target directory
#   RNX_FOOTPRINT_MAX_INCREMENTAL_BYTES      all incremental/ directories
#
# A missing target directory reports as empty and passes --check.
set -eu

mode=report
target_dir=""
top=10

usage() {
    echo "usage: $0 [--target-dir DIR] [--check] [--top N]" >&2
}

while [ $# -gt 0 ]; do
    case "$1" in
        --check)
            mode=check
            shift
            ;;
        --report)
            mode=report
            shift
            ;;
        --target-dir)
            [ $# -ge 2 ] || { usage; exit 2; }
            target_dir=$2
            shift 2
            ;;
        --top)
            [ $# -ge 2 ] || { usage; exit 2; }
            top=$2
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "cargo-footprint: unknown argument: $1" >&2
            usage
            exit 2
            ;;
    esac
done

case "$top" in
    ''|*[!0-9]*) echo "cargo-footprint: --top needs a number" >&2; exit 2 ;;
esac

max_per_package=${RNX_FOOTPRINT_MAX_PER_PACKAGE:-256}
max_bytes=${RNX_FOOTPRINT_MAX_BYTES:-0}
max_incremental_bytes=${RNX_FOOTPRINT_MAX_INCREMENTAL_BYTES:-0}
for value in "$max_per_package" "$max_bytes" "$max_incremental_bytes"; do
    case "$value" in
        ''|*[!0-9]*) echo "cargo-footprint: footprint bounds must be plain numbers" >&2; exit 2 ;;
    esac
done

if [ -z "$target_dir" ]; then
    if [ -n "${CARGO_TARGET_DIR:-}" ]; then
        case "$CARGO_TARGET_DIR" in
            /*) target_dir=$CARGO_TARGET_DIR ;;
            *) target_dir=$PWD/$CARGO_TARGET_DIR ;;
        esac
    else
        script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
        repo_root=$(dirname -- "$script_dir")
        if [ -f "$repo_root/Cargo.toml" ]; then
            target_dir=$repo_root/target
        else
            target_dir=$PWD/target
        fi
    fi
fi

# Strip trailing slashes so prefix removal below stays simple.
while [ "$target_dir" != "/" ]; do
    case "$target_dir" in
        */) target_dir=${target_dir%/} ;;
        *) break ;;
    esac
done

if [ ! -d "$target_dir" ]; then
    echo "cargo target directory not present: $target_dir"
    exit 0
fi

kib_of() {
    if [ -e "$1" ]; then
        du -sk -- "$1" 2>/dev/null | awk '{print $1}'
    else
        echo 0
    fi
}

count_real_dirs() {
    n=0
    for entry in "$1"/*; do
        if [ -d "$entry" ] && [ ! -L "$entry" ]; then
            n=$((n + 1))
        fi
    done
    echo "$n"
}

counts_file=$(mktemp)
trap 'rm -f "$counts_file"' EXIT INT TERM

profile_dirs=""
if [ -d "$target_dir/build" ] || [ -d "$target_dir/incremental" ]; then
    profile_dirs="$target_dir"
fi
for dir in "$target_dir"/*/ "$target_dir"/*/*/; do
    [ -d "$dir" ] || continue
    if [ -d "$dir/build" ] || [ -d "$dir/incremental" ]; then
        profile_dirs="$profile_dirs $dir"
    fi
done

total_kib=0
incremental_kib=0
echo "cargo target directory: $target_dir"

for profile in $profile_dirs; do
    case "$profile" in
        "$target_dir") name=. ;;
        "$target_dir"/*) name=${profile#"$target_dir"/} ;;
        *) name=$profile ;;
    esac
    case "$name" in
        */) name=${name%/} ;;
    esac
    profile_kib=$(kib_of "$profile")
    build_kib=$(kib_of "$profile/build")
    incr_kib=$(kib_of "$profile/incremental")
    deps_kib=$(kib_of "$profile/deps")
    hash_dirs=0
    if [ -d "$profile/build" ]; then
        for pkg in "$profile/build"/*; do
            [ -d "$pkg" ] && [ ! -L "$pkg" ] || continue
            pkg_name=$(basename -- "$pkg")
            count=$(count_real_dirs "$pkg")
            hash_dirs=$((hash_dirs + count))
            printf '%s\t%s\t%s\n' "$count" "$pkg_name" "$name" >> "$counts_file"
        done
    fi
    incr_dirs=0
    if [ -d "$profile/incremental" ]; then
        incr_dirs=$(count_real_dirs "$profile/incremental")
    fi
    total_kib=$((total_kib + profile_kib))
    incremental_kib=$((incremental_kib + incr_kib))
    printf '%-40s total %10s KiB  build %10s KiB  incremental %10s KiB (%s dirs)  deps %10s KiB  hash dirs %s\n' \
        "$name" "$profile_kib" "$build_kib" "$incr_kib" "$incr_dirs" "$deps_kib" "$hash_dirs"
done

printf 'total %10s KiB  incremental %10s KiB\n' "$total_kib" "$incremental_kib"

if [ -s "$counts_file" ] && [ "$top" -gt 0 ]; then
    echo "largest hash-dir counts per package:"
    sort -t "$(printf '\t')" -k1,1nr "$counts_file" | head -n "$top" | \
        awk -F '\t' '{printf "  %6s  %s (%s)\n", $1, $2, $3}'
fi

echo "read-only report; preview cleanup with: rnx cache prune --cargo --dry-run"

if [ "$mode" != check ]; then
    exit 0
fi

fail=0
if [ "$max_per_package" -gt 0 ]; then
    while IFS="$(printf '\t')" read -r count pkgname profname; do
        if [ "$count" -gt "$max_per_package" ]; then
            echo "cargo-footprint: $profname/build/$pkgname has $count hash dirs (bound $max_per_package)" >&2
            fail=1
        fi
    done < "$counts_file"
fi
if [ "$max_bytes" -gt 0 ] && [ $((total_kib * 1024)) -gt "$max_bytes" ]; then
    echo "cargo-footprint: target directory is $((total_kib * 1024)) bytes (bound $max_bytes)" >&2
    fail=1
fi
if [ "$max_incremental_bytes" -gt 0 ] && [ $((incremental_kib * 1024)) -gt "$max_incremental_bytes" ]; then
    echo "cargo-footprint: incremental directories are $((incremental_kib * 1024)) bytes (bound $max_incremental_bytes)" >&2
    fail=1
fi
exit "$fail"

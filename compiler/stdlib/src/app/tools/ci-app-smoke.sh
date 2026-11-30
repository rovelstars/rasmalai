#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
app=$(dirname "$here")
repo=$(cd "$app/../../../.." && pwd)
if [ -x "$repo/target/release/rnx" ]; then
    rnx=$repo/target/release/rnx
elif [ -x "$repo/target/debug/rnx" ]; then
    rnx=$repo/target/debug/rnx
else
    echo "no rnx build found; run: cargo build --release -p cli" >&2
    exit 1
fi

if [ -z "${RNX_VENDOR_DIR:-}" ]; then
    export RNX_VENDOR_DIR="$repo/compiler/stdlib/src"
else
    export RNX_VENDOR_DIR
fi

media_dir="$repo/.rnx-cache/media-ci"
media_video=""
if command -v ffmpeg >/dev/null 2>&1; then
    mkdir -p "$media_dir"
    if [ ! -s "$media_dir/clip.mp4" ]; then
        ffmpeg -y -f lavfi -i testsrc=size=160x120:rate=10 -t 1 -pix_fmt yuv420p "$media_dir/clip.mp4" >/dev/null 2>&1 || true
    fi
    if [ -s "$media_dir/clip.mp4" ]; then
        media_video="$media_dir/clip.mp4"
    fi
fi
export RNX_AUDIO=fast
export RNX_CAMERA=stub
export RNX_TEST_VIDEO="$media_video"
export RNX_PICK_FILE="$repo/website/static/apple-touch-icon.png"

if [ -f /usr/share/vulkan/icd.d/lvp_icd.x86_64.json ]; then
    export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.x86_64.json
elif [ -f /usr/share/vulkan/icd.d/lvp_icd.json ]; then
    export VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json
fi

backend=${RNX_BACKEND:-cranelift}
# Run from a copy outside the stdlib workspace. Inside the workspace `rnx
# build` reads the workspace lock, which has no entry for the test app, and a
# Rust bridge needs a real build to publish its foreign symbols. Keep the
# relative font path used by the tests by linking the website at the same
# depth as the checkout.
smoke_root="$RUNNER_TEMP/rnx-app-smoke"
work="$smoke_root/a/b/c/d/app/tests"
rm -rf "$smoke_root"
mkdir -p "$work/src"
cp "$app/tests/Project.config" "$work/Project.config"
cp -R "$app/tests/src/." "$work/src/"
cp -R "$app/tests/goldens" "$work/goldens"
ln -s "$repo/website" "$smoke_root/a/website"

(cd "$work" && "$rnx" --no-color lock)
(cd "$work" && "$rnx" --no-color build)

(cd "$work" && "$rnx" run --backend "$backend")

out=$(cd "$work" && "$rnx" run --backend llvm)
echo "$out" | grep -q "app tests: ok" || {
    echo "app tests failed under the LLVM backend" >&2
    echo "$out" >&2
    exit 1
}

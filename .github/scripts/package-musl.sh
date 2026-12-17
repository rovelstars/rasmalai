#!/bin/sh
set -eux
TARGET="$1"
stage="rnx-$TARGET"
mkdir -p "$stage/bin" "$stage/lib"
cp target/release/rnx "$stage/bin/rnx.bin"
for lib in libffi.so.8 libz.so.1 libzstd.so.1 libstdc++.so.6 libgcc_s.so.1; do
	cp "$(find /lib /usr/lib -name "$lib" -print -quit)" "$stage/lib/"
done
cat > "$stage/bin/rnx" <<'WRAPPER'
#!/bin/sh
here="$(cd "$(dirname "$0")" && pwd)"
export LD_LIBRARY_PATH="$here/../lib:${LD_LIBRARY_PATH:-}"
exec "$here/rnx.bin" "$@"
WRAPPER
chmod +x "$stage/bin/rnx"
tar czf "$stage.tar.gz" "$stage"

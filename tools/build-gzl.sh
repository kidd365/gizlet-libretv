#!/bin/sh
set -eu

app=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
target=aarch64-unknown-linux-gnu
runtime=${1:?Pass the extracted Gizlet OS Runtime directory}
runtime=$(CDPATH='' cd -- "$runtime" && pwd)
output=${2:-"$app/dist"}
python_bin=${PYTHON:-python3}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$app/target"}
mkdir -p -- "$CARGO_TARGET_DIR"
CARGO_TARGET_DIR=$(CDPATH='' cd -- "$CARGO_TARGET_DIR" && pwd)
linkdir="$CARGO_TARGET_DIR/gizlet-runtime-link"
mkdir -p -- "$linkdir"

for name in raylib gstapp-1.0 gstvideo-1.0 gstbase-1.0 gstreamer-1.0 glib-2.0 gobject-2.0 gio-2.0; do
    version=0
    if [ "$name" = raylib ]; then version=600; fi
    location="$runtime/lib/lib$name.so.$version"
    test -f "$location" || { printf 'Missing %s\n' "$location" >&2; exit 1; }
    ln -sfn -- "$location" "$linkdir/lib$name.so"
done

export GIZLET_RAYLIB_LIB="$linkdir"
if [ "$(uname -m)" = "aarch64" ] || [ "$(uname -m)" = "arm64" ]; then
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER:-cc}
else
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=${CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER:-aarch64-linux-gnu-gcc}
    export BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_gnu=${BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_gnu:--isystem /usr/aarch64-linux-gnu/include}
fi
separator=$(printf '\037')
export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS:+$CARGO_ENCODED_RUSTFLAGS$separator}-L${separator}native=$linkdir${separator}-C${separator}link-arg=-Wl,-rpath-link,$runtime/lib"
export SYSTEM_DEPS_GLIB_2_0_NO_PKG_CONFIG=1 SYSTEM_DEPS_GLIB_2_0_LIB=glib-2.0
export SYSTEM_DEPS_GOBJECT_2_0_NO_PKG_CONFIG=1 SYSTEM_DEPS_GOBJECT_2_0_LIB=gobject-2.0
export SYSTEM_DEPS_GIO_2_0_NO_PKG_CONFIG=1 SYSTEM_DEPS_GIO_2_0_LIB=gio-2.0
export SYSTEM_DEPS_GSTREAMER_1_0_NO_PKG_CONFIG=1 SYSTEM_DEPS_GSTREAMER_1_0_LIB=gstreamer-1.0
export SYSTEM_DEPS_GSTREAMER_BASE_1_0_NO_PKG_CONFIG=1 SYSTEM_DEPS_GSTREAMER_BASE_1_0_LIB=gstbase-1.0
export SYSTEM_DEPS_GSTREAMER_APP_1_0_NO_PKG_CONFIG=1 SYSTEM_DEPS_GSTREAMER_APP_1_0_LIB=gstapp-1.0
export SYSTEM_DEPS_GSTREAMER_VIDEO_1_0_NO_PKG_CONFIG=1 SYSTEM_DEPS_GSTREAMER_VIDEO_1_0_LIB=gstvideo-1.0
cd "$app"
cargo build --target "$target" --locked --release --no-default-features --features gizlet-os,media
cargo metadata --format-version 1 --filter-platform "$target" --locked \
    --no-default-features --features gizlet-os,media > "$CARGO_TARGET_DIR/libretv-metadata.json"
release="$CARGO_TARGET_DIR/$target/release"
"$python_bin" tools/package.py "$release/gizlet-libretv" "$release/libgizlet_libretv_media.so" \
    "$CARGO_TARGET_DIR/libretv-metadata.json" "$output"

#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
app=$(pwd)
python_bin=${PYTHON:-python3}
mode=${1:-}
if [[ $# -gt 0 ]]; then
    shift
fi

RUNTIME_TAG="v0.4.59"
RUNTIME_URL="https://gizlet.io/assets/releases/${RUNTIME_TAG}/runtime/gizlet-runtime-1.sqfs"
RUNTIME_SHA256="fe9bb81b81d121d14322862676c44993e5a8489dbd286d2ae5472d045ad30709"

ensure_runtime() {
    if [[ -n ${GIZLET_RUNTIME_DIR:-} ]]; then
        printf '%s\n' "$GIZLET_RUNTIME_DIR"
        return 0
    fi
    local cache_root="${app}/build/runtime-${RUNTIME_TAG}"
    local sqfs="${app}/build/gizlet-runtime-1-${RUNTIME_TAG}.sqfs"
    if [[ -f "${cache_root}/lib/libraylib.so.600" && -f "${cache_root}/lib/libgstreamer-1.0.so.0" ]]; then
        printf '%s\n' "$cache_root"
        return 0
    fi
    mkdir -p "${app}/build"
    if [[ ! -f "$sqfs" ]]; then
        curl -fsSL -o "${sqfs}.tmp" "$RUNTIME_URL"
        mv "${sqfs}.tmp" "$sqfs"
    fi
    printf '%s  %s\n' "$RUNTIME_SHA256" "$sqfs" | sha256sum -c - >&2
    rm -rf "$cache_root"
    unsquashfs -no-xattrs -no-progress -d "$cache_root" "$sqfs" lib >&2
    printf '%s\n' "$cache_root"
}

case "$mode" in
    run)
        cargo build --locked --features media "$@"
        target_dir=${CARGO_TARGET_DIR:-"$app/target"}
        "$python_bin" tools/assets.py "$target_dir/debug"
        export RAYUI_WINDOW=${RAYUI_WINDOW:-640x480}
        exec cargo run --locked --features media "$@"
        ;;
    build)
        exec cargo build --locked --features media "$@"
        ;;
    test)
        exec cargo test --locked --features media "$@"
        ;;
    package)
        if [[ $# -gt 0 ]]; then
            for target in "$@"; do
                if [[ "$target" != "aarch64-unknown-linux-gnu" ]]; then
                    printf 'Unsupported target %s: PalmReel only packages for Gizlet OS (aarch64-unknown-linux-gnu) because playback relies on Runtime 1 GStreamer.\n' "$target" >&2
                    exit 2
                fi
            done
        fi
        runtime_dir=$(ensure_runtime)
        exec sh tools/build-gzl.sh "$runtime_dir" "$app/dist"
        ;;
    *)
        printf '%s\n' 'Usage: scripts/dev.sh {run|build|test|package} [arguments]' >&2
        exit 2
        ;;
esac

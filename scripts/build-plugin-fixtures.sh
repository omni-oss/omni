#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GUEST="$ROOT/crates/omni_plugin_runtime_wasm/fixtures/rust-guest"
RAW="$GUEST/target/wasm32-unknown-unknown/release/omni_plugin_fixture_guest.wasm"
OUT="$GUEST/plugin.wasm"

if ! command -v wasm-tools >/dev/null 2>&1; then
    echo "wasm-tools 1.263.0 is required" >&2
    exit 1
fi
version="$(wasm-tools --version | awk '{print $2}')"
if [[ "$version" != "1.263.0" ]]; then
    echo "wasm-tools 1.263.0 is required, found $version" >&2
    exit 1
fi

cargo build --locked --target wasm32-unknown-unknown --release \
    --manifest-path "$GUEST/Cargo.toml"
wasm-tools component new "$RAW" -o "$GUEST/plugin.raw.wasm"
wasm-tools strip "$GUEST/plugin.raw.wasm" -o "$OUT"
rm -f "$GUEST/plugin.raw.wasm"
wasm-tools validate "$OUT"
echo "wrote $OUT"

build_extra() {
    local dir="$1" crate="$2" out="$3"
    local raw="$ROOT/crates/omni_plugin_runtime_wasm/tests/fixtures/$dir/target/wasm32-unknown-unknown/release/$crate.wasm"
    cargo build --locked --target wasm32-unknown-unknown --release \
        --manifest-path "$ROOT/crates/omni_plugin_runtime_wasm/tests/fixtures/$dir/Cargo.toml"
    wasm-tools component new "$raw" -o "$raw.raw.wasm"
    wasm-tools strip "$raw.raw.wasm" -o "$ROOT/crates/omni_plugin_runtime_wasm/tests/fixtures/$out"
    rm -f "$raw.raw.wasm"
    wasm-tools validate "$ROOT/crates/omni_plugin_runtime_wasm/tests/fixtures/$out"
    echo "wrote tests/fixtures/$out"
}

build_extra "conformance-guest" "omni_plugin_conformance_guest" "conformance-guest/conformance.wasm"
build_extra "imports/wasi-guest" "omni_plugin_wasi_guest" "imports/wasi-guest/wasi-guest.wasm"
build_extra "imports/unknown-guest" "omni_plugin_unknown_guest" "imports/unknown-guest/unknown-guest.wasm"
build_extra "imports/extra-host-guest" "omni_plugin_extra_host_guest" "imports/extra-host-guest/extra-host-guest.wasm"
echo "pinned: wasm-tools $version, wasmtime 50.0.4, wit-bindgen 0.63.0"

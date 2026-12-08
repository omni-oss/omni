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
echo "pinned: wasm-tools $version, wasmtime 50.0.1, wit-bindgen 0.63.0"

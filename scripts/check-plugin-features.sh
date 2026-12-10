#!/usr/bin/env bash
# RFC 0024 P14.2: build, test and assert the four plugin feature configurations.
#
# Each configuration uses a distinct CARGO_TARGET_DIR so a cached dependency
# graph from another configuration cannot mask an accidental feature.
#
# Environment:
#   PLUGIN_FEATURE_TARGET_ROOT  Target root (default: target/plugin-feature-matrix)
#   SKIP_SIZE=1                 Skip the release binary size comparison
#   SKIP_TESTS=1                Skip the per-configuration tests
#   PLUGIN_FEATURE_BENCH=1      Run the minimal benchmark guard as well
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

TARGET_ROOT="${PLUGIN_FEATURE_TARGET_ROOT:-$ROOT/target/plugin-feature-matrix}"
SIZE_BASELINE="$ROOT/scripts/plugin-feature-size-baseline.json"
BENCH_BASELINE="$ROOT/scripts/plugin-feature-bench-baseline.json"

fail() {
    echo "plugin feature check failed: $*" >&2
    exit 1
}

config_flags() {
    case "$1" in
        default) echo "" ;;
        no-wasm) echo "--no-default-features --features plugin-native-builtins" ;;
        no-native) echo "--no-default-features --features plugin-wasm-rt" ;;
        minimal) echo "--no-default-features" ;;
        *) fail "unknown configuration $1" ;;
    esac
}

# shellcheck disable=SC2086
tree_normal() {
    cargo tree -p omni $(config_flags "$1") -e normal --prefix none
}

# shellcheck disable=SC2086
tree_features() {
    cargo tree -p omni $(config_flags "$1") --prefix none -f "{p}|{f}"
}

has_crate() {
    grep -Eq "^$1 v" <<<"$2"
}

has_feature() {
    local crate="$1" feature="$2" text="$3"
    awk -v crate="$crate" -v feature="$feature" '
        index($0, crate " v") == 1 {
            split($0, parts, "|");
            n = split(parts[2], feats, ",");
            for (i = 1; i <= n; i++) {
                if (feats[i] == feature) found = 1;
            }
        }
        END { exit found ? 0 : 1 }
    ' <<<"$text"
}

assert_crate() {
    local config="$1" tree="$2" crate="$3" expectation="$4"
    local present=false
    if has_crate "$crate" "$tree"; then present=true; fi
    if [[ "$expectation" == present && "$present" != true ]]; then
        fail "$config: expected crate $crate in the normal dependency graph"
    fi
    if [[ "$expectation" == absent && "$present" != false ]]; then
        fail "$config: unexpected crate $crate in the normal dependency graph"
    fi
}

assert_feature() {
    local config="$1" features="$2" crate="$3" feature="$4" expectation="$5"
    local present=false
    if has_feature "$crate" "$feature" "$features"; then present=true; fi
    if [[ "$expectation" == present && "$present" != true ]]; then
        fail "$config: expected feature $crate/$feature"
    fi
    if [[ "$expectation" == absent && "$present" != false ]]; then
        fail "$config: unexpected feature $crate/$feature"
    fi
}

run_tests() {
    local config="$1"
    case "$config" in
        default)
            cargo test -p omni_plugin
            cargo test -p omni_plugin_host
            cargo test -p omni_plugin_runtime_wasm --features plugin
            cargo test -p omni_context --no-default-features \
                --features "plugin-native-builtins plugin-wasm-rt"
            cargo test -p omni_api --test plugin_features
            ;;
        no-wasm)
            cargo test -p omni_plugin
            cargo test -p omni_plugin_host
            cargo test -p omni_plugin_builtins --features plugin-native-builtins
            cargo test -p omni_context --no-default-features --features plugin-native-builtins
            ;;
        no-native)
            cargo test -p omni_plugin
            cargo test -p omni_plugin_host
            cargo test -p omni_context --no-default-features --features plugin-wasm-rt
            cargo test -p omni_plugin_runtime_wasm --no-default-features --features wasm-rt
            cargo test -p omni_api --no-default-features --features plugin-wasm-rt --test wasm_feature
            cargo test -p omni_mcp_core --no-default-features --features plugin-wasm-rt --test wasm_feature
            cargo test -p omni --no-default-features --features plugin-wasm-rt --test wasm_feature
            ;;
        minimal)
            cargo test -p omni_context --no-default-features
            cargo test -p omni_api --no-default-features --test plugin_features
            ;;
    esac
}

check_config() {
    local config="$1"
    local normal features bench_tree
    export CARGO_TARGET_DIR="$TARGET_ROOT/$config"

    echo "==> plugin feature configuration: $config"
    # shellcheck disable=SC2086
    cargo check -p omni $(config_flags "$config")
    normal="$(tree_normal "$config")"
    features="$(tree_features "$config")"

    case "$config" in
        default)
            assert_crate "$config" "$normal" wasmtime present
            assert_crate "$config" "$normal" omni_plugin_runtime_wasm present
            assert_crate "$config" "$normal" omni_plugin_builtins present
            assert_feature "$config" "$features" omni_context plugin-wasm-rt present
            assert_feature "$config" "$features" omni_plugin_builtins plugin-native-builtins present
            ;;
        no-wasm)
            assert_crate "$config" "$normal" wasmtime absent
            assert_crate "$config" "$normal" omni_plugin_runtime_wasm absent
            assert_feature "$config" "$features" omni_plugin_builtins plugin-native-builtins present
            assert_feature "$config" "$features" omni_context plugin-native-builtins present
            assert_feature "$config" "$features" omni_context plugin-wasm-rt absent
            ;;
        no-native)
            assert_crate "$config" "$normal" wasmtime present
            assert_crate "$config" "$normal" omni_plugin_runtime_wasm present
            assert_feature "$config" "$features" omni_context plugin-wasm-rt present
            assert_feature "$config" "$features" omni_context plugin-native-builtins absent
            assert_feature "$config" "$features" omni_plugin_builtins plugin-native-builtins absent
            ;;
        minimal)
            assert_crate "$config" "$normal" wasmtime absent
            assert_crate "$config" "$normal" omni_plugin_runtime_wasm absent
            assert_crate "$config" "$normal" omni_plugin absent
            assert_crate "$config" "$normal" omni_plugin_host absent
            assert_crate "$config" "$normal" omni_plugin_builtins absent
            assert_feature "$config" "$features" omni_context plugin-host absent
            assert_feature "$config" "$features" omni_context plugin-wasm-rt absent
            assert_feature "$config" "$features" omni_context plugin-native-builtins absent
            assert_feature "$config" "$features" omni_plugin_builtins plugin-native-builtins absent
            # `cargo tree -p omni` does not cover bench targets: the minimal
            # bench build must not pull in Wasmtime (RFC 0024 P15 D3).
            bench_tree="$(cargo tree -p omni_bench --no-default-features -e normal --prefix none)"
            assert_crate "$config (omni_bench)" "$bench_tree" wasmtime absent
            assert_crate "$config (omni_bench)" "$bench_tree" omni_plugin_runtime_wasm absent
            ;;
    esac

    if [[ "${SKIP_TESTS:-0}" != "1" ]]; then
        run_tests "$config"
    fi
}

check_size() {
    if [[ "${SKIP_SIZE:-0}" == "1" ]]; then
        echo "==> size: skipped (SKIP_SIZE=1)"
        return
    fi
    if [[ ! -f "$SIZE_BASELINE" ]]; then
        fail "missing size baseline $SIZE_BASELINE"
    fi

    local host
    host="$(rustc -vV | awk '/^host:/ { print $2 }')"
    local baseline_target
    baseline_target="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["target"])' "$SIZE_BASELINE")"
    if [[ "$host" != "$baseline_target" ]]; then
        echo "==> size: skipped (baseline target $baseline_target, host $host)"
        return
    fi

    for config in default minimal; do
        export CARGO_TARGET_DIR="$TARGET_ROOT/$config"
        # shellcheck disable=SC2086
        cargo build -p omni --release $(config_flags "$config") -q
        local binary="$CARGO_TARGET_DIR/release/omni"
        local actual
        actual="$(stat -c %s "$binary" 2>/dev/null || stat -f %z "$binary")"
        python3 - "$SIZE_BASELINE" "$config" "$actual" <<'PY'
import json
import sys

baseline_path, config, actual = sys.argv[1], sys.argv[2], int(sys.argv[3])
data = json.load(open(baseline_path))
entry = data[config]
allowed = entry["max_bytes"]
print(
    f"==> size {config}: actual {actual} bytes, allowed {allowed} bytes "
    f"(baseline {entry['bytes']}, commit {data.get('baseline_commit')})"
)
if actual > allowed:
    raise SystemExit(
        f"plugin feature check failed: {config} binary is {actual} bytes, "
        f"above the {allowed}-byte threshold"
    )
pre = data.get("pre_feature_default_bytes")
if config == "minimal" and pre is not None:
    pre_max = data.get("pre_feature_default_max_bytes", pre)
    print(
        f"==> size minimal vs pre-feature default: {actual} bytes vs "
        f"{pre} bytes (+{int(pre_max) - int(pre)} allowance)"
    )
    if actual > int(pre_max):
        raise SystemExit(
            f"plugin feature check failed: minimal is {actual} bytes, above "
            f"the pre-feature comparison threshold {pre_max} bytes"
        )
PY
    done
}

check_bench() {
    if [[ "${PLUGIN_FEATURE_BENCH:-0}" != "1" ]]; then
        echo "==> bench: skipped (set PLUGIN_FEATURE_BENCH=1 to run)"
        return
    fi
    local measured
    measured="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1])).get("measured", False))' "$BENCH_BASELINE")"
    if [[ "$measured" != "True" ]]; then
        echo "==> bench: no measured baseline recorded yet; skipping the regression comparison"
        return
    fi
    local benchmark benchmark_id
    benchmark="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["benchmark"])' "$BENCH_BASELINE")"
    benchmark_id="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["benchmark_id"])' "$BENCH_BASELINE")"
    export CARGO_TARGET_DIR="$TARGET_ROOT/minimal"
    cargo bench -p omni_bench --no-default-features \
        --bench task_execution -- "$benchmark/$benchmark_id"
    local estimate
    estimate="$(find "$CARGO_TARGET_DIR/criterion" -path "*load_and_run*/$benchmark_id/new/estimates.json" -print -quit)"
    if [[ -z "$estimate" ]]; then
        fail "bench: criterion produced no $benchmark_id load_and_run estimate"
    fi
    python3 - "$BENCH_BASELINE" "$estimate" "$benchmark_id" <<'PY'
import json, sys
baseline = json.load(open(sys.argv[1]))
actual = json.load(open(sys.argv[2]))["median"]["point_estimate"]
median = baseline["median_nanos"]
tolerance = baseline["tolerance_percent"]
benchmark_id = sys.argv[3]
allowed = median * (1 + tolerance / 100)
if actual > allowed:
    raise SystemExit(
        f"plugin feature check failed: minimal {benchmark_id} median {actual:.0f} ns "
        f"exceeds baseline {median:.0f} ns + {tolerance}% ({allowed:.0f} ns)"
    )
print(f"==> bench: minimal {benchmark_id} {actual:.0f} ns within {allowed:.0f} ns")
PY
}

for config in default no-wasm no-native minimal; do
    check_config "$config"
done

check_size
check_bench

echo "plugin feature matrix passed"

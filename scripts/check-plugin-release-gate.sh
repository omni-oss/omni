#!/usr/bin/env bash
# RFC 0024 §14.6 automated release gate.
#
# Runs one deterministic cargo test invocation per §14.6 bullet and fails if
# any invocation matches zero tests (preventing silent regressions from deleted
# or renamed test targets).
#
# Environment:
#   CARGO_TARGET_DIR   Optional target directory (CI reuses the default
#                      plugin-feature-matrix build to avoid recompiling Wasmtime)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

fail() {
    echo "plugin release gate failed: $*" >&2
    exit 1
}

assert_nonzero_passed() {
    local label="$1"
    local output="$2"
    local passed
    passed="$(printf '%s\n' "$output" | sed -n 's/^test result: ok\. \([0-9][0-9]*\) passed;.*/\1/p' | awk '{s+=$1} END {print s+0}')"
    if [ "${passed:-0}" -lt 1 ]; then
        fail "$label matched zero passing tests (possible deleted or renamed test)"
    fi
    echo "PASS [$label]: $passed test(s) passed"
}

run_gate() {
    local label="$1"
    shift
    local output
    if ! output="$(cargo test "$@" 2>&1)"; then
        printf '%s\n' "$output" >&2
        fail "$label failed"
    fi
    assert_nonzero_passed "$label" "$output"
}

if [ "${1:-}" = "--self-test" ]; then
    if (assert_nonzero_passed "zero-match-probe" "test result: ok. 0 passed; 0 failed; 0 ignored;") 2>/dev/null; then
        fail "self-test failed: zero-match guard did not reject 0 passed"
    fi
    echo "PASS [self-test]: zero-match guard rejected 0 passed"
    exit 0
fi

# 1. Old-artifact compatibility fixtures (Wasm + native golden registration)
run_gate "old-artifact-wasm-compat" -p omni_plugin_runtime_wasm --features plugin --test compat
run_gate "old-artifact-native-golden" -p omni_plugin_builtins --features plugin-native-builtins --test golden_registration

# 2. Negotiation & single-seam tier policy (ranges, features, skips, overclaims)
run_gate "negotiation-core" -p omni_plugin --test negotiation
run_gate "negotiation-gate-and-matrix" -p omni_plugin --test negotiation_gate
run_gate "negotiation-single-seam" -p omni_plugin_host --test negotiation_seam
run_gate "wasm-import-export-containment" -p omni_plugin_runtime_wasm --features plugin --test imports

# 3. Contract/WIT digest & version-agreement guards (SDK deviation guard)
run_gate "contract-digest-guards" -p omni_plugin --test contract_guards
run_gate "wit-version-agreement" -p omni_plugin_runtime_wasm --features plugin --test wit

# 4. Explicit activation stays opt-in
run_gate "explicit-activation" -p omni_context --no-default-features --features "plugin-native-builtins plugin-wasm-rt" --test plugin_features

# 5. Migration goldens (legacy baseline, composition, idempotence, stale plan, backups, recovery, refusals)
run_gate "migration-goldens" -p omni_config_migration --test golden
run_gate "migration-runner-contract" -p omni_migration --test contract
run_gate "migration-runner-planner" -p omni_migration --test planner

# 6. CLI & MCP migration surfaces
run_gate "migration-cli-flags" -p omni_cli_core --lib commands::migrate
run_gate "migration-mcp-readonly" -p omni_mcp_core --lib migrate_plan_is_listed

echo "All RFC 0024 §14.6 release gate checks passed."

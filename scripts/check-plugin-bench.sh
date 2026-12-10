#!/usr/bin/env bash
# RFC 0024 P15: advisory plugin benchmark tripwire.
#
# Runs the filtered rows B1 (no plugins), B3 (warm inference, native) and B6
# (Wasm cold start) of the `plugin_discovery` bench twice, takes the better
# (lower) median of the two runs for each row and compares it with
# scripts/plugin-bench-baseline.json (median + tolerance_percent). The bench
# fixes the criterion settings in code (sample size 30, measurement time 5 s).
# It is a coarse tripwire, not the 2% / 10% candidates of the contract.
#
# Environment:
#   PLUGIN_BENCH_BASELINE      Baseline file to compare with (default:
#                              scripts/plugin-bench-baseline.json)
#   PLUGIN_BENCH_TARGET_DIR    Cargo target dir (default: target/plugin-bench)
#   PLUGIN_BENCH_RECORD=1      Write the measured values to the baseline file
#                              instead of comparing (local machines only)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

BASELINE="${PLUGIN_BENCH_BASELINE:-$ROOT/scripts/plugin-bench-baseline.json}"
export CARGO_TARGET_DIR="${PLUGIN_BENCH_TARGET_DIR:-$ROOT/target/plugin-bench}"
RUNS=2

[[ -f "$BASELINE" || "${PLUGIN_BENCH_RECORD:-0}" == "1" ]] || {
    echo "plugin bench check failed: missing baseline $BASELINE" >&2
    exit 1
}

RESULTS="$(mktemp -d)"
trap 'rm -rf "$RESULTS"' EXIT

# Anchored ids over "<group>/<benchmark id>"; criterion takes one regex filter.
FILTERS=(
    'p15_discovery/b1_no_plugins'
    'p15_warm_inference_1000/b3_warm_native'
    'p15_cold_start/b6_wasm_engine_compile_first_invocation'
)
FILTER="^($(IFS='|'; echo "${FILTERS[*]}"))\$"

for run in $(seq 1 "$RUNS"); do
    echo "==> plugin bench run $run of $RUNS"
    cargo bench -p omni_bench --features plugin --bench plugin_discovery -- "$FILTER"
    mkdir -p "$RESULTS/$run"
    for filter in "${FILTERS[@]}"; do
        id="$filter"
        estimate="$CARGO_TARGET_DIR/criterion/$id/new/estimates.json"
        if [[ ! -f "$estimate" ]]; then
            echo "plugin bench check failed: criterion produced no estimate for $id" >&2
            exit 1
        fi
        cp "$estimate" "$RESULTS/$run/$(tr '/' '_' <<<"$id").json"
    done
done

python3 - "$BASELINE" "$RESULTS" "$RUNS" "${PLUGIN_BENCH_RECORD:-0}" <<'PY'
import datetime, glob, json, os, statistics, sys

baseline_path, results, runs, record = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4] == "1"

def medians(benchmark_id):
    name = benchmark_id.replace("/", "_") + ".json"
    return [
        json.load(open(os.path.join(results, str(r), name)))["median"]["point_estimate"]
        for r in range(1, runs + 1)
    ]

if record:
    ids = [
        ("b1_no_plugins", "p15_discovery/b1_no_plugins"),
        ("b3_warm_native", "p15_warm_inference_1000/b3_warm_native"),
        ("b6_wasm_engine_compile_first_invocation",
         "p15_cold_start/b6_wasm_engine_compile_first_invocation"),
    ]
    runner = os.environ.get("PLUGIN_BENCH_RUNNER", "local")
    entries = []
    for benchmark, benchmark_id in ids:
        values = medians(benchmark_id)
        entries.append({
            "benchmark": benchmark,
            "benchmark_id": benchmark_id,
            "median_nanos": round(min(values)),
            "stddev_nanos": round(statistics.pstdev(values)),
            "tolerance_percent": 50,
            "runner": runner,
            "recorded": datetime.date.today().isoformat(),
        })
    with open(baseline_path, "w") as f:
        json.dump(entries, f, indent=2)
        f.write("\n")
    print(f"==> recorded {len(entries)} baselines to {baseline_path}")
    raise SystemExit(0)

failed = []
for entry in json.load(open(baseline_path)):
    values = medians(entry["benchmark_id"])
    best = min(values)
    allowed = entry["median_nanos"] * (1 + entry["tolerance_percent"] / 100)
    status = "ok" if best <= allowed else "REGRESSED"
    print(
        f"==> {entry['benchmark_id']}: best {best:.0f} ns (runs "
        f"{', '.join(f'{v:.0f}' for v in values)}), baseline "
        f"{entry['median_nanos']} ns + {entry['tolerance_percent']}% = {allowed:.0f} ns: {status}"
    )
    if best > allowed:
        failed.append(entry["benchmark_id"])
if failed:
    raise SystemExit("plugin bench check failed: " + ", ".join(failed))
print("plugin bench check passed")
PY

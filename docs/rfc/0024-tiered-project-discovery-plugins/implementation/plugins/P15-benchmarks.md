# P15 benchmark results

This is the authoritative source for P15 numbers. The plan
([P15-build-plan.md](P15-build-plan.md), D3) defines the rows; slice 4 reads
this file for calibration.

## How these were measured

- Bench: `cargo bench -p omni_bench --features plugin --bench plugin_discovery`
  (`crates/omni_bench/benches/plugin_discovery.rs`). Criterion settings are fixed in
  code: sample size 30, measurement time 5 s, default 3 s warm-up.
- Allocation, cache and limit observations: rerun with `P15_STATS=1`. They run once,
  outside the criterion samples, and print `P15-STAT` lines. The counting allocator
  wraps `std::alloc::System` (`omni_bench::alloc_counter`); the bench does not use
  mimalloc, so allocation numbers do not compare with `task_execution`.
- Median and p95 are computed from criterion `new/sample.json`: per-iteration time
  `times[i] / iters[i]`, median of the 30 values, p95 as the 29th ranked value
  (nearest rank).
- Machine: Intel i5-8500T, 6 cores, 15 GiB, Linux x86_64, release (bench) profile,
  shared with other cargo work, so treat absolute values as indicative. One full run
  (2026-12-10); B1, B3 native and B6 Wasm were run a second time for the baseline
  (below).
- Fixtures are generated outside the timed region. B1, B2 and B4 use the
  `JS_LARGE` preset (1,000 explicit projects) and time `Context` construction plus
  load (`with_builtin_plugin_discovery` is attached in all three, so B1 differs from
  B2 only by the enabled plugin). Wasm rows reuse the committed
  `fixtures/rust-guest/plugin.wasm`.
- Bench-only overrides in `host_config`: `MaxHookAttempts` 2^20 and large
  `BudgetConfig`, so 1,000-root passes are not rejected. See "Limit observations".

## Results

| Row | Scenario | Tier | Median | p95 |
| --- | --- | --- | --- | --- |
| B1 | no plugins, 1,000 projects (`load_project_config_entries`) | native | 254.673 ms | 261.218 ms |
| B2 | unmatched markers (`@omni/rust` enabled, no match) | native | 280.400 ms | 301.511 ms |
| B3 | 1,000 roots, warm unchanged inference (disk cache lookup + revalidation, batch 64) | native | 563.764 ms | 573.544 ms |
| B3 | same, Wasm (batch 1, because the guest answers one root per call) | Wasm | 990.508 ms | 1053.267 ms |
| B4 | 1,000 explicit projects, full `into_loaded` | native | 324.692 ms | 337.164 ms |
| B5 | 1 activation at one root | native | 22.02 µs | 23.48 µs |
| B5 | 10 activations at one root | native | 194.55 µs | 203.09 µs |
| B5 | 50 activations at one root | native | 1.025 ms | 1.060 ms |
| B6 | cold start: handler construction + `Host::start` + first invocation | native | 38.09 µs | 40.03 µs |
| B6 | cold start: engine + component compile + first invocation | Wasm | 21.731 ms | 22.036 ms |
| B6 | reference: bare default-allocator engine + component compile (no pooling, no invoke) | Wasm | 10.294 ms | 10.781 ms |
| B7 | host inference stage, 1 root | native | 22.73 µs | 24.44 µs |
| B7 | host inference stage, 8 roots | native | 100.18 µs | 105.49 µs |
| B7 | host inference stage, 64 roots | native | 738.16 µs | 779.43 µs |
| B7 | host inference stage, 256 roots | native | 3.119 ms | 3.206 ms |
| B7 | `CompiledPlugin::invoke`, request with 1 root | Wasm | 56.89 µs | 59.54 µs |
| B7 | same, 8 roots | Wasm | 57.88 µs | 58.84 µs |
| B7 | same, 64 roots | Wasm | 65.54 µs | 69.33 µs |
| B7 | same, 256 roots | Wasm | 93.09 µs | 95.34 µs |
| B7 matched | Wasm, `on-workspace`, no host call, 1 root | Wasm | 47.19 µs | 49.94 µs |
| B7 matched | Wasm, `infer-projects`, one immediately failing host read, 1 root | Wasm | 57.40 µs | 58.26 µs |
| B8 | 64 roots, whole batch fits (1 attempt) | native | 777.47 µs | 817.79 µs |
| B8 | 64 roots, `MaxOutputBytes`=700, split to pairs (63 attempts) | native | 1.247 ms | 1.287 ms |
| B8 | one enabled restart | native | not measured | not measured |
| B9 | publish one 466-byte record (disk) | native | 1.400 ms | 1.525 ms |
| B9 | lookup (disk) | native | 334.50 µs | 358.10 µs |
| B9 | decode | native | 1.98 µs | 2.06 µs |
| B10 | lookup + validation, evidence unchanged | native | 367.65 µs | 432.75 µs |
| B10 | lookup + validation, evidence changed | native | 375.16 µs | 478.02 µs |

Notes on how each row is built:

- B7 native measures the host stage (a fresh `Host` per iteration, built outside
  the timed region, with `max_roots` equal to the batch size). B7 Wasm calls
  `CompiledPlugin::invoke` directly with a request carrying N roots, with the
  `InstancePre` built once. The two are not the same quantity. The committed guest
  answers only the first root of a request, so a Wasm batch of N roots cannot be
  driven through `Host` (the host would reject the incomplete result). That is why
  B3 Wasm runs with batch size 1.
- B7 matched rerun (§10.1): same compiled component, linker and `InstancePre`, 1
  root, and a host operation that returns at once in both rows (no inputs service is
  attached, so the guest's read fails immediately). The 10.2 µs difference between
  the rows is the combined invocation cost (different guest work—`on_workspace`
  returns `"{}"` while `infer_projects` parses the request and builds a project
  response—plus one host import crossing), not host-import overhead alone. The
  per-invocation figure
  (store + instantiate + call) is 47-57 µs, with the pooling allocator, against the
  §10.1 prototype's 10-30 µs. Not measured: the same component with the default
  (non-pooling) allocator. `WasmEngine::new` always pools, and the plan keeps
  `omni_plugin_runtime_wasm` unchanged. The B6 reference row shows the compile cost
  without pooling only.
- B8 restart: not measured. `MaxRestartsPerCommand` is read only by the
  limits validator; the restart loop is `PluginDiscoveryRuntime::max_restarts`,
  whose only setter, `with_max_restarts_for_test`, is `pub(crate)`. The bench
  cannot enable a restart without changing `omni_context`, which is outside this
  slice.
- B9 and B10 use one fixed 466-byte record with one evidence path against a real
  `DiskInferenceCache` and `InputViewEvidence`.

## Allocations, peak memory, reads and cache hits

From `P15_STATS=1` (one pass each, counting allocator; peak is live bytes above the
region's start).

| Row | Allocations | Total bytes | Peak live bytes | Reads and cache |
| --- | --- | --- | --- | --- |
| B1 | 1,413,740 | 203.9 MB | 14.0 MB | not measured: `Context` does not expose input-view reads |
| B2 | 1,502,526 | 208.5 MB | 14.2 MB | not measured (same) |
| B3 native | 2,473,453 | 471.1 MB | 4.60 MB | 1,000 lookups, 1,000 hits, 0 misses, 0 dispatches |
| B3 Wasm | 5,571,453 | 3,459.7 MB | 14.08 MB | 1,000 lookups, 1,000 hits, 0 misses, 0 dispatches |
| B4 | 1,631,895 | 224.6 MB | 22.35 MB | not measured (same) |
| B8 whole batch | 5,755 | 1.28 MB | 0.31 MB | 1 dispatch |
| B8 split | 11,581 | 2.08 MB | 0.31 MB | 63 dispatches, 63 attempts, 384 host work units |
| B9 | 659 | 98.8 KB | 7.4 KB | 466 bytes published, 466 bytes read on lookup, 1 candidate |
| B5, B6, B7, B10 | not measured | | | allocations were not requested for these rows by the plan (B3, B4, B8, B9 only) |

Warm pass assertions in the bench: every B3 warm pass is 1,000/1,000 hits with no
hook dispatch. Cold pass for the same fixtures: native 16 attempts (batch 64) and
1,000 host units; Wasm 1,000 attempts and 1,000 host units. The Wasm warm pass
allocating 3.46 GB, 7x native, is unexplained here and not investigated.

## Findings against the §8.4 candidates

These are measurements, not a calibration decision (slice 4 decides).

- B2 vs B1: +10.1% median (280.4 vs 254.7 ms), against the ≤2% candidate. Noise on a
  shared machine is of that order (the two B1 runs differ by 1%, but the machine
  was also busy with builds); a quiet-machine rerun is needed before relying on it.
- B3 native vs B4: 563.8 / 324.7 = 174%, against the ≤10% candidate. A warm pass
  does 1,000 disk lookups and revalidations. A matching baseline run was 671 ms
  (the run-to-run range is wide). Wasm B3 is 305% of B4. B3 is not within the 10%
  candidate on the disk cache.
- The default `MaxHookAttempts` is 8. A 1,000-root native pass at batch 64 needs 16
  attempts, and at batch 1 (Wasm) it needs 1,000, so the default would reject both.
  The bench raises the limit.

## Limit observations (input for slice 4 headroom)

Largest consumption observed. "This repository" means the 2,721 tracked files of
this checkout, copied to a temp directory, with `generators` and `projections`
removed from `workspace.omni.yaml` and one builtin plugin enabled (the two builtins
cannot both be enabled: both declare the singleton `on-workspace` hook). Source:
`LIMITS-*` and `FILES-*` lines.

| Fixture | Projects | Tasks | Max task name | Claims | Max claims per root | Max claim bytes (JSON) | Max package name | Max version | Diagnostics | Dispatches |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| this repo, `@omni/rust` | 156 | 1,632 | 37 | 2,655 | 141 | 411 | 34 | 6 | 37 | 5 (4 second pass) |
| this repo, `@omni/javascript` | 151 | 1,312 | 37 | 375 | 40 | 309 | 41 | 27 | 64 | 3 (2 second pass) |
| `JS_SMALL` (100), `@omni/javascript` | 100 | 100 | 2 | 0 | 0 | 0 | 0 | 0 | 0 | 5 |
| `JS_MEDIUM` (500), `@omni/javascript` | fails: `input_view.budget_exceeded` on `packages/p-431/bun.lockb` | | | | | | | | | |
| `JS_LARGE` (1,000), `@omni/javascript` | fails: `input_view.budget_exceeded` on `packages/p-0181/bun.lockb` | | | | | | | | | |

The `JS_MEDIUM` and `JS_LARGE` failures come from the input-view command budget, not
a `LimitId`; they show the JavaScript builtin cannot discover 500 projects with the
default input limits. The `LimitId` values observed are lower bounds for that
workload. Observed runs: this repo `@omni/rust` first pass 17.4 s wall, 156.2 M
allocations, peak 42.5 MB above the start; `@omni/javascript` 1.06 s, 6.35 M
allocations, peak 15.7 MB. A second pass hit the inference cache on 8 of 221 lookups
(`@omni/rust`) and 8 of 61 (`@omni/javascript`).

Static quantities of this repository (`FILES-this_repo`): max relative path 129
bytes, max depth 11 components, 143 `package.json`/`Cargo.toml` manifests, largest
16,893 bytes, largest directory 61 tracked entries.

Mapping to `LimitId` (current default in parentheses):

| LimitId | Observed peak | Source |
| --- | --- | --- |
| `MaxPathBytes` (4096) | 129 | tracked paths in this repo |
| `MaxTaskNameBytes` (256) | 37 | project entries of this repo |
| `MaxClaimsPerRoot` (1024) | 141 | `@omni/rust`, this repo |
| `MaxClaimsTotal` (16384) | 2,655 | `@omni/rust`, this repo |
| `MaxClaimBytes` (16384) | 411 | JSON of the largest claim |
| `MaxPackageNameBytes` (256) | 41 | claim `name` field |
| `MaxVersionBytes` (256) | 27 | claim `version` field |
| `MaxManifestBytes` (1 MiB) | 16,893 | largest tracked manifest |
| `MaxObserveProjects` (1024), `MaxObserveTasks` (4096) | 156 projects, 1,632 tasks (`@omni/rust`); 1,000 projects with `JS_LARGE` explicit load | entries |
| `MaxNoticesPerResponse` (64) | 64 diagnostics retained (aggregate across the pass, not per response) | `@omni/javascript`, this repo |
| `MaxHookAttempts` (8) | 5 dispatches (this repo, `@omni/rust`); 16 for 1,000 native roots at batch 64; 1,000 for Wasm at batch 1 | metrics, B3 cold ledger |
| `HookBatchDeadline` (5,000 ms) | largest single native invocation seen: B7 256 roots 3.1 ms; Wasm 93 µs per call | B7 |
| `MaxOutputBytes` (8 MiB) | B8: a 64-root response with a 100-byte notice per root is about 18 KB (it split at 12,000 bytes and fit at 1 MiB) | B8 |
| `MaxPageSize`, `MaxPageBytes`, `MaxIndexEntries`, `MaxIndexDepth`, `MaxQueriesPerCall`, `MaxPriorContributionsPerRoot`, `MaxPriorContributionBytes`, `MaxInspectionEntries`, `MaxInspectionBytes`, `MaxStateBytes`, `MaxNoticeBytes`, `MaxPackageSystemBytes` | not measured | the retained discovery and `Context` expose no per-call counters for these; slice 4 has no data beyond the static repository figures (for `MaxIndexEntries`/`MaxIndexDepth`: 61 entries in the largest directory, depth 11) |
| `MaxReadBytes` (16 MiB) | not measured | `Context` does not expose the input-view budget usage |
| `MaxRuntimeMemoryBytes` (64 MiB) | not measured | the Wasm memory limiter's peak is not exposed; the counting allocator sees host allocations, not guest linear memory |
| `MaxSplitDepth` (8) | 5 (64 roots split to pairs) | B8 |
| `MaxRestartsPerCommand` (0) | not measured | see B8 restart |

## Baseline

`scripts/plugin-bench-baseline.json` (D5 schema) holds B1, B3 native and B6 Wasm. Two
runs each; `median_nanos` is the lower run and `stddev_nanos` the sample standard
deviation of the two run medians. Run medians: B1 254.7 ms / 257.2 ms; B3 native
563.8 ms / 671.2 ms; B6 Wasm 21.73 ms / 21.97 ms. Runner is the local machine above,
not `ubuntu-latest`; tolerance 50%.

## Minimal bench build check

`cargo tree -p omni_bench -e normal --no-default-features | grep -c wasmtime` prints
`0`. With `--features plugin` it prints `27` lines. The check is recorded here; the
script assertion belongs to slice 5.

## Verification

- `cargo bench -p omni_bench --features plugin --bench plugin_discovery`: completed.
- `cargo bench -p omni_bench --features plugin --bench plugin_inference`: passes
  (12.1 µs min per hit, bound 1 ms).
- `cargo clippy -p omni_bench --features plugin --benches -- -D warnings`: clean
  (also without `--benches`).

## Calibration fit (slice 4 rerun)

Rerun after the calibrated defaults (`HookBatchDeadline` 1 s, `MaxOutputBytes`
128 KiB, Wasm `attempt_deadline` 1 s), filtered to B3, B6, B7, B8, same settings
(criterion mean estimates, 2026-12-10). For B3, B6, and B7, `host_config`
overrides only attempts and budgets, so the tightened limits applied and nothing
was rejected. B8 explicitly configures `MaxOutputBytes` to 1 MiB and 700 bytes
for its two split scenarios, so the B8 rerun validates those configured split
scenarios rather than acceptance under the 128 KiB default.

| Row | Rerun | Largest ×2 vs 1 s |
| --- | --- | --- |
| B3 warm native / Wasm | 565.8 ms / 928.9 ms | n/a (a whole pass, 1,000 hits, no dispatch) |
| B6 native / Wasm cold start | 38.1 µs / 24.4 ms | fits |
| B7 native, 256 roots / Wasm, 256 roots | 3.16 ms / 90.7 µs | fits (≈6 ms vs 1,000 ms) |
| B8 whole batch / split to pairs | 778 µs / 1.27 ms | fits |

The per-batch deadline fits on both tiers. The per-command 5 s deadline is not
shown to fit (`@omni/rust` on this repository: 17.4 s) and stays at 30 s; see
`contract/budgets.md`.

### Quiet-machine B1 vs B2 rerun

Rerun on an idle machine (`load average: 0.45–1.36`, 2026-12-10) to separate
unmatched-marker scan cost from shared-machine noise:

| Row | Mean (95% CI) | Delta vs B1 |
| --- | --- | --- |
| B1 (`b1_no_plugins`) | 255.12 ms (253.58–256.98 ms) | baseline |
| B2 (`b2_unmatched_markers`) | 282.97 ms (280.41–286.25 ms) | +10.9% (+27.85 ms) |

The ~10.9% (~28 ms) unmatched-marker scan overhead is real and tracked in
[omni-oss/omni#251](https://github.com/omni-oss/omni/issues/251).

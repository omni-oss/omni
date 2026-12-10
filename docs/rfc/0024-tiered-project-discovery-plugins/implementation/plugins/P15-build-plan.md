# P15 build plan: conformance, behavioral suites, budgets and benchmarks

**Status:** approved; all slices built and reviewed (PASS); two final whole-diff reviews PASS.
**Owner approval:** approved (High risk; the owner approved this plan before the build started).
**Baseline:** `origin/main` at `c0a0bace` (PR #247 merge).
**Branch:** `feat/plugin-p15-conformance`.
**Package brief:** [P15-conformance-and-benchmarks.md](P15-conformance-and-benchmarks.md).

## Assessment

**Kind: Large. Risk: High.**

Why High, by the risk tiers (`docs/guidelines/core/risk-tiers.md`): the calibrated
limits are the resource and security boundary for untrusted guests; a wrong
default changes when real discovery fails; the CI gate affects mergeability of
every later change; committed baselines persist. None of the three repository
overrides in `AGENTS.md` (caching, directory walking, capabilities) is touched:
no cache key or storage change, and the benches only read `DiskInferenceCache`.
Feature-graph and Wasm containment are not changed by P15; the enforcement suites
stay in scope as regression proof.

- **What changes:** a shared conformance driver in `omni_plugin::test_support`
  with a Wasm tier implementation; behavioral tests; a benchmark suite with
  recorded baselines; finite calibrated defaults for every `LimitId` (plus the
  host batch defaults); an advisory CI benchmark job; the docs and status rows.
- **Undo:** revert the PR. No persistent format, task-cache key, remote-cache
  protocol, store layout or lockfile changes. Residual effects of reverting are
  listed under Risks.

**Riskiest part first:** the CI gate design and the limit calibration are
decided here (below) and proven in slices 3–5. The gate starts advisory, so a
flaky runner cannot block merges before its baseline is measured.

## Goal and done

1. **Conformance.** A single tier-parametric driver runs every executable P01
   H case through the native and Wasm tiers and compares the fields listed in
   "Compared fields" below. H15–H17 stay documented-only. JS01–JS12 and CG01–CG10
   are driven through the real native adapters from the same fixture inputs.
2. **Behavioral matrix.** Covers hook ordering/batching invariance, fresh and
   reused instances, host-owned session-state round trips, parallel batches,
   required/optional negotiation, observation immutability, the cache
   invalidation matrix, permission negatives and zero-plugin parity. Green in
   every configuration named in the verification plan.
3. **Benchmarks.** The workloads in D3 are published as a table with median,
   p95 (computed from criterion `new/sample.json`), allocations and peak
   resident memory where the harness can measure them, reads and cache hits.
4. **Budgets.** Every `LimitId` has a finite, positive, host-owned default;
   `max_restarts_per_command` stays `0`. The §8.4 candidates are either met or
   the deviation is recorded in `contract/budgets.md`, as §13.6 allows.
5. **CI.** A plugin benchmark job runs on every PR in advisory mode, then becomes
   required in a follow-up change once its runner variance is measured.

## Scope

**In scope**

- `crates/omni_plugin/src/test_support.rs` and `crates/omni_plugin/src/limits.rs`
  (shared driver types; `LimitId` enumeration).
- `crates/omni_plugin_runtime_wasm/tests/` (the Wasm tier implementation and the
  Wasm-side tests), `crates/omni_plugin/tests/fixtures.rs` (shared loader and
  ownership guard).
- `crates/omni_plugin_host/tests/` (behavioral matrix) and `crates/omni_context/`
  tests and benches.
- `crates/omni_bench/` (plugin benches, dependencies, baseline files).
- `crates/omni_plugin_host/src/host.rs` (`DISCOVERY_LIMITS`) and
  `crates/omni_plugin_host/src/budget.rs` defaults; `crates/omni_plugin_runtime_wasm/src/engine/mod.rs` defaults if slice 3 justifies them.
- `scripts/check-plugin-features.sh`, a new `scripts/check-plugin-bench.sh`, and
  `.github/workflows/ci.yaml`.
- `CONTRIBUTING.md`, `docs/tooling.md`, `implementation/README.md`, and the
  `contract/` budget documents.

**Out of scope**

- P16 (versioning, migration tooling, SDK docs, 1.0 freeze).
- Reimplementing merged P10/P11/P13/P14 behavior or the P12 inspection surfaces.
- A new runtime tier, new hooks, or any wire-schema change.
- Task-cache or inference-cache key or format changes.
- Plugin-controlled limits. Plugins cannot raise any limit (see decision D4 on
  direction).
- Literal guest-output parity for the A-C1a cases. The owner decided that in the
  P13/P14 completion record; this plan keeps that decision.

## Observed inventory (grounding)

| Area | What exists today | Evidence |
| --- | --- | --- |
| Contract fixtures | 47 fixtures: H01–H25 (H15–H17 `executable: false`), JS01–JS12, CG01–CG10; `validate.py` computes mechanical checks but CI does not run it | `contract/fixtures/`, `validate.py`, `CONTRIBUTING.md:23` |
| Native fixture consumers | `omni_plugin/tests/fixtures.rs` runs the native validators; `fixture_ownership_guard` asserts 47 ids with one owner each | `crates/omni_plugin/tests/fixtures.rs:8-20,906` |
| Shared classifier | `classify_h` maps H cases to a `HClassification`; H09–H14, H18–H22, H24–H25 return `HostService` | `crates/omni_plugin/src/test_support.rs:31-151` |
| Wasm parity | Guest policy for H01/H02; host classification for H03/H04/H08/H23; conformance world with five raw wire cases; production loader rejects it | `crates/omni_plugin_runtime_wasm/tests/parity.rs`, `tests/fixtures/conformance-guest/` |
| Discovery benches | `no_plugins`, `unmatched_markers`, `matched_markers` already exist | `crates/omni_context/benches/omni_context_benchmarks.rs:81-106` |
| Plugin bench | Warm inference lookup + validation, 1 ms bound, `required-features = ["plugin"]` | `crates/omni_bench/benches/plugin_inference.rs`, `Cargo.toml:24-28,35` |
| `LimitId` | 31 variants; derives `strum::AsRefStr` only, so there is no iterator or count | `crates/omni_plugin/src/limits.rs:8-21` |
| Limit defaults | All 31 set in `DISCOVERY_LIMITS`; deadlines are 5 s / 30 s versus §8.4's 1 s / 5 s | `crates/omni_plugin_host/src/host.rs:107-139` |
| Host batch and budget defaults | Unit-based, unmeasured | `budget.rs:25-35,68-76` |
| Wasm engine defaults | Fuel 10M, memory 64 MiB, component 8 MiB, retained 64 MiB, epoch tick 10 ms | `crates/omni_plugin_runtime_wasm/src/engine/mod.rs:16-38` |
| Bench crate Wasm deps | `omni_bench` has no direct dependency on `omni_plugin_runtime_wasm` or `wasmtime`; the `plugin` feature enables only `omni_context` and `omni_task_executor` features | `crates/omni_bench/Cargo.toml:35,41-56` |
| Feature matrix tests | `run_tests default` runs `omni_plugin_runtime_wasm`, `omni_context` and `omni_api` only; not `omni_plugin` or `omni_plugin_host` | `scripts/check-plugin-features.sh:88-113` |
| CI | `plugin-feature-matrix` job and its `ci-gatekeeper` wiring (needs list and results map) | `.github/workflows/ci.yaml:430-519` |

## Compared fields and identity rules

`CaseOutcome` has three parts. The driver compares them field by field and never
erases a difference to make tiers match.

- **Compared, must be equal across tiers:** the validated logical result
  (project name, task names and argv, claims, dependency edges, state update,
  notices), the classification (`valid`, `invalid` with a reason, `host-service`,
  or `documented`), and the error kind and limit id on rejection.
- **Compared, must be present and tier-tagged:** provenance (activation id,
  root, the case id that produced the result).
- **Excluded, reported separately:** runtime and artifact identity (Wasm
  component digest and engine fingerprint; native build identity). These may
  differ between tiers. The driver asserts each is present and well formed, but
  does not compare it.

## Approach and decisions

### D1: Shared driver lives in `omni_plugin::test_support`

The case model, `CaseOutcome`, the tier trait and the comparator live in
`crates/omni_plugin/src/test_support.rs`, which is already the shared,
`doc(hidden)` home for fixture classification (`test_support.rs:9`). The Wasm
test crate only implements the tier trait. A future JavaScript runtime implements
the same trait and runs the same cases. The native tier implementation lives in
`omni_plugin/tests/fixtures.rs`, which is the existing native consumer. A
fixture-loader function moves to `test_support` so both consumers read the
fixture files identically.

### D2: Three case kinds, each with a named mechanism

Every executable H case is assigned exactly one kind, recorded in one table in
`test_support`. The table is checked by a test that fails on an unassigned id.

1. **Output-side** (H01, H02, H03, H08, H23): the case input is a candidate.
   The native tier validates the typed candidate with the `omni_plugin`
   validators. The Wasm tier sends the candidate through the conformance guest
   (`run-case` returns the raw JSON candidate) and then through the same byte
   decode and validators. Coverage is split by guest. H01 and H02 run through the
   production fixture `fixtures/rust-guest/plugin.wasm` (`parity.rs:201-225`).
   The test-only `conformance-guest` currently has switches for H03, H08 and H23
   only (`conformance-guest/src/lib.rs:13-30`). Any other output-side candidate
   needs a new switch and a rebuilt component (pinned `wasm-tools 1.263.0`).
2. **Request-side** (H09–H14, H18–H21, H24; H13 and H14 are `check: claim_ownership` host queries): the case is a sequence of
   guest-initiated host calls (reads, queries, observation). The conformance
   world does not get new host imports in P15. These cases compare the host's
   classification of the scripted request sequence on both tiers, with the host
   answering from the same fixture input. The guest-side call sequence is not
   tested in P15; this is the owner-accepted host-classification level.
3. **Host-only arithmetic and grammar** (H04, H05, H06, H07, H22, H25): path,
   coverage, split and package-system validation are host functions with no guest
   payload. They are labeled "host classification, not tier parity" and run once
   per tier with the same inputs. H25 is `check: package_system`, a closed grammar
   check, so it is host-only; no guest switch is added for it.

H15–H17 stay documented-only, asserted by a test that reads the fixture flag.
The kind table must account for all 25 H ids: 5 output-side (H01, H02, H03, H08,
H23) + 11 request-side (H09–H14, H18–H21, H24) + 6 host-only (H04, H05, H06, H07,
H22, H25) + 3 documented (H15–H17) = 25. Slice 1 asserts this count.

### D3: Benchmarks drive the host, with explicit scenarios

New bench `crates/omni_bench/benches/plugin_discovery.rs` (required feature
`plugin`) drives `omni_plugin_host::Host` directly. Scenario rows, each with a
measured or unmeasured status in the results document:

| Row | Scenario | Tier | Measures |
| --- | --- | --- | --- |
| B1 | no plugins (same fixture) | native | discovery time, baseline for §8.4 ≤2% |
| B2 | unmatched markers, plugin enabled | native | host stage cost with no hook dispatch |
| B3 | 1,000 projects, warm unchanged inference | native and Wasm | cache lookup + revalidation vs B4, §8.4 ≤10% |
| B4 | 1,000 projects, equivalent explicit projects | native | baseline for B3 |
| B5 | many plugins (N activations at one root) | native | scheduling and claim cost |
| B6 | cold start. Wasm: engine + component compile + first invocation. Native: handler construction + first invocation (no engine). | native and Wasm | startup, §10.1 pooled vs default |
| B7 | per-invocation cost over batch sizes 1, 8, 64, 256 roots, linker and `InstancePre` built once | native and Wasm | matched async rerun, §10.1 |
| B8 | split attempts (oversized output) and one enabled restart | native | attempts, charged work |
| B9 | cache I/O: publish, lookup, decode bytes | native | cache read cost, `DiskInferenceCache` read path |
| B10 | long-lived invalidation: repeated lookup with unchanged vs changed evidence | native | MCP-style reuse |

Allocation and peak memory: a counting global allocator wraps
`std::alloc::System` in the `plugin_discovery` bench binary and records
allocations and peak live bytes for B3, B4, B8 and B9 (native only; Wasm memory
comes from the engine's limiter). `plugin_discovery` does not use mimalloc, unlike
`task_execution` (`task_execution.rs:20-21`), so its allocation numbers are not
comparable with that bench. Fixtures are generated outside the timed
region (the `BenchWorkspace` pattern). The 1,000-project workspace is generated,
not committed. The committed production Wasm fixture
(`fixtures/rust-guest/plugin.wasm`) is reused, so slice 3 is independent of
slices 1 and 2.

**Dependencies.** `omni_bench` gains **optional normal** dependencies
`omni_plugin_runtime_wasm` (path) and `wasmtime` (workspace, pinned `=50.0.4`,
`default-features = false`), declared with `optional = true`. The `plugin` feature
becomes `plugin = ["omni_context/plugin-wasm-rt", "omni_context/plugin-native-builtins", "omni_task_executor/plugin-host", "dep:omni_plugin_runtime_wasm", "dep:wasmtime"]`.
`omni_plugin` and `omni_plugin_host` stay `[dev-dependencies]`, as today; the
bench targets reach them through dev-dependencies. The Wasm crates are not
dev-dependencies. They
are not dev-dependencies: dev-dependencies compile into every bench target, so
the minimal `task_execution` bench would build Wasmtime. `cargo tree -p omni`
does not cover bench targets, so the check is a separate `cargo tree -p omni_bench
--no-default-features` assertion added to the feature matrix script.

### D4: Calibration rules and direction

- **Headroom exception.** If the headroom rule would raise a current value, keep
  the current value and record the case as an owner decision in
  `contract/budgets.md`. Raising is never automatic.
- **Criterion settings** for every P15 bench: `--sample-size 30`,
  `--measurement-time 5`, fixed in code, so reruns are comparable.
- **Fits**: a workload fits a deadline when its measured p95 times two is below
  the deadline, per tier.
- **Headroom**: a count or byte limit is set to at least four times the largest
  measured consumption across the generated fixtures and the real large
  workspace (this repository, as a fixture), rounded to a power-of-two boundary.
- **Deadlines**: `hook_batch_deadline` moves toward the §8.4 1 s candidate only if
  B6/B7 show it fits; otherwise the 5 s value stays and the deviation is recorded.
  `inference_command_deadline` moves toward 5 s under the same rule.
- **Direction**: `LimitId` values may only **tighten or stay** in P15. Any
  increase needs an explicit owner decision recorded in `contract/budgets.md`.
  `BatchConfig` (`max_roots`, `max_bytes`, `max_concurrency`) and `BudgetConfig`
  host-owned values may move in either direction according to the batch-size
  sweep, because they are not plugin-visible.
- **Completeness test**: `LimitId` gains `strum::EnumIter` and `strum::EnumCount`
  (`omni_plugin` already depends on `strum` with `derive`). The test iterates
  `LimitId::iter()` and asserts each id is present in
  `discovery_host_config().limits`. Every value except `MaxRestartsPerCommand` is
  positive, and `MaxRestartsPerCommand` is exactly `0`; any change needs an owner
  decision under the tighten-only rule (`limits.rs:280-284` enforces the bound). It also asserts
  `DISCOVERY_LIMITS.len() == LimitId::COUNT`, so a duplicate entry fails.

### D5: CI gate, advisory first

- **Scope.** A new `plugin-bench` job runs `scripts/check-plugin-bench.sh` on
  `ubuntu-latest`. It runs a fixed, filtered subset: B1, B3 (native), and B6
  (Wasm), since B6 is the cold-start cost the gate protects.
  All other rows stay local.
- **Tolerance.** Start at the existing `tolerance_percent: 50` from
  `scripts/plugin-feature-bench-baseline.json`. The gate is a coarse tripwire; it
  does not enforce the 2% or 10% §8.4 candidates. Those are measured at
  publication on a quiet machine, with repeated runs, and deviations are recorded.
- **Flake rule.** Take the better of two runs for each row. Record the runner
  class (`ubuntu-latest`), the standard deviation across the two runs, and the
  date in the baseline file. The baseline stores the two run medians and their
  standard deviation.
- **Baseline schema.** `scripts/plugin-bench-baseline.json` is an array of
  `{ "benchmark": string, "benchmark_id": string, "median_nanos": number,
  "stddev_nanos": number, "tolerance_percent": number, "runner": string,
  "recorded": date }`. The existing
  single-object `plugin-feature-bench-baseline.json` is left unchanged.
- **Recording.** A documented command, in `CONTRIBUTING.md`, writes the array
  from a local criterion run. It is never recorded from CI output alone.
- **Mode.** The job uses `continue-on-error: true` and is not added to the
  required status checks in this PR. A follow-up change flips it to required
  after a measured CI baseline exists over at least ten green runs.
- **Gatekeeper wiring.** Add the job to `ci-gatekeeper.needs` (`ci.yaml:471-485`)
  and to the `RESULTS_JSON` map (`ci.yaml:499-515`). With `continue-on-error`,
  its failure does not block the gatekeeper in advisory mode.
- **Build cost.** The job builds `omni_bench` with `--features plugin` in bench
  profile. That target includes `omni_plugin_runtime_wasm` and `wasmtime`, so the
  job pays the full Wasmtime compile on `ubuntu-latest` per PR. It is not the
  minimal target. It does not reuse `target/plugin-feature-matrix/default`. A
  narrower native-only bench feature was considered and rejected, because B6
  (Wasm) and B3 (Wasm) need the Wasm runtime.

### D6: Behavioral matrix placement

`omni_plugin` and `omni_plugin_host` are compiled in three of the four feature
configurations. Evidence from `cargo tree -p omni` (normal dependencies):

| Configuration | `omni_plugin` | `omni_plugin_host` | `omni_plugin_runtime_wasm` |
| --- | --- | --- | --- |
| default | yes | yes | yes |
| no-wasm (`plugin-native-builtins`) | yes | yes | no |
| no-native (`plugin-wasm-rt`) | yes | yes | yes |
| minimal | no | no | no |

Therefore the behavioral tests run in `run_tests` for default, no-wasm and
no-native: `cargo test -p omni_plugin` and `cargo test -p omni_plugin_host` are
added to each of those cases in `scripts/check-plugin-features.sh`. The minimal
configuration does not compile these crates, so it runs no tests from them; this
is asserted by the existing minimal `assert_crate ... absent` checks. A new test
that exposes a merged-behavior bug is fixed in the same PR, the owning package is
named in the PR description, and the test is not skipped.

## Slices

Each slice is reviewed independently and leaves the branch green. Verification
commands follow `CONTRIBUTING.md`: `cargo clippy -p <crate> -- -D warnings` and
`cargo fmt -p <crate> -- --check`, not workspace-wide.

### Slice 1 — Shared driver, case table, fixture ownership

**Files:** `crates/omni_plugin/src/test_support.rs` (driver types, case-kind
table, fixture loader), `crates/omni_plugin/tests/fixtures.rs` (native tier;
`fixture_ownership_guard` updated deliberately to the new ownership table),
`crates/omni_plugin_runtime_wasm/tests/conformance.rs` (new, Wasm tier),
`crates/omni_plugin_runtime_wasm/tests/parity.rs` (existing cases moved into the
driver), `crates/omni_context/tests/` (fixture-driven JS/CG adapter test), and
`tests/fixtures/conformance-guest/` only if an output-side case needs a new switch.

**Work:** D1 and D2. Add the case-kind table and an "every executable id has a
kind" test. Keep the documented-only assertions. Assert the conformance world is
rejected by the production loader by world/export name.

**Depends on:** nothing.

**Verified by:** `cargo test -p omni_plugin`; `cargo test -p omni_plugin_runtime_wasm --features plugin`; `cargo test -p omni_context --no-default-features --features "plugin-native-builtins plugin-wasm-rt"` (adapter test); `python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py`; `cargo clippy -p omni_plugin -- -D warnings`; `cargo fmt -p omni_plugin -- --check`; the same clippy and fmt pair for `omni_plugin_runtime_wasm`. The fixture rebuild with pinned `wasm-tools 1.263.0` runs only if the guest changed.

### Slice 2 — Behavioral matrix

**Files:** `crates/omni_plugin_host/tests/behavioral.rs` (new), targeted additions
to `scheduling.rs`, `budget_observe.rs`, `inference_cache.rs`, `claims.rs`,
`prior.rs`; `crates/omni_context/src/parity_tests.rs` for the zero-plugin row;
`scripts/check-plugin-features.sh` (add `cargo test -p omni_plugin` and
`cargo test -p omni_plugin_host` to the `default`, `no-wasm` and `no-native` cases
of `run_tests`; the `minimal` case gets neither, per D6).

**Work:** add named tests for the gaps the survey found:

- batching invariance across host batch sizes (the existing shuffle test covers
  order, not batch size);
- parallel batches with `max_concurrency > 1` preserve each batch's independent
  state (no existing test exercises concurrency above 1);
- a host-owned session-state round trip: publish, drop the host, restore into a
  fresh host, compare. The Wasm adapter keeps no guest session by design
  (`discovery/mod.rs` creates a fresh store per call), so this is a host contract
  test, not a guest one;
- cache invalidation for content edit, created input, deleted input, membership
  change, option change, host-version/build change, and activation change. The
  host-version case is the one the survey found missing;
- a changed frozen cross-root snapshot invalidates a dependent hook's cached
  result;
- permission negatives: denied read, denied query, output cap.

Existing tests are cited in the matrix document instead of being duplicated.

**Depends on:** nothing.

**Verified by:** `cargo test -p omni_plugin_host`; `cargo test -p omni_plugin`; `cargo test -p omni_context --no-default-features --features "plugin-native-builtins plugin-wasm-rt"`; `cargo test -p omni_context --no-default-features`; `cargo clippy -p omni_plugin_host -- -D warnings`; `cargo fmt -p omni_plugin_host -- --check`.

### Slice 3 — Benchmarks and published table

**Files:** `crates/omni_bench/benches/plugin_discovery.rs` (new),
`crates/omni_bench/Cargo.toml` (`[[bench]]` entry with `required-features =
["plugin"]`; optional normal dependencies on `omni_plugin_runtime_wasm` and
`wasmtime`, enabled by `plugin`), a counting-allocator module under
`crates/omni_bench/src/`, `crates/omni_bench/benches/plugin_inference.rs`
(unchanged behavior), `scripts/plugin-bench-baseline.json` (new, array schema of
D5), and `docs/rfc/0024-tiered-project-discovery-plugins/implementation/plugins/P15-benchmarks.md`
(new; the published table, the only authoritative numbers once merged).

**Work:** implement rows B1–B10 from D3. Record the table, including the matched
async rerun (B7) required by §10.1. Record the `cargo tree` check for the
minimal bench build.

**Depends on:** nothing. It uses the committed production fixture and does not depend on slices 1, 2 or 4.

**Verified by:** `cargo bench -p omni_bench --features plugin --bench plugin_discovery` with the fixed criterion settings; `cargo bench -p omni_bench --features plugin --bench plugin_inference` smoke run; `cargo clippy -p omni_bench --features plugin -- -D warnings`; `cargo tree -p omni_bench -e normal` contains no `wasmtime`; every row B1–B10 has a result or an explicit "not measured" reason.

### Slice 4 — Budget calibration

**Files:** `crates/omni_plugin/src/limits.rs` (`EnumIter` / `EnumCount` or
`ALL`; enum at lines 8-21), `crates/omni_plugin_host/src/host.rs` (`DISCOVERY_LIMITS`),
`crates/omni_plugin_host/src/budget.rs` (`BudgetConfig`, `BatchConfig` defaults),
`crates/omni_plugin_runtime_wasm/src/engine/mod.rs` (fuel, memory, component and
deadline defaults, only where B6/B7 justify), `crates/omni_plugin_host/tests/support/mod.rs`
and `crates/omni_context/src/plugin_discovery.rs` (test configs that assert a
changed default), `crates/omni_plugin_host/tests/budget_calibration.rs` (new,
completeness and finiteness test), `contract/budgets.md`,
`contract/project-discovery-v0.md`.

**Work:** D4. Replace "candidate; P15 calibrates" with the selected values and
the evidence, and record each deviation from §8.4 with its reason.

**Depends on:** slice 3 measurements (B1, B3, B6, B7, B8).

**Verified by:** `cargo test -p omni_plugin_host`; `cargo test -p omni_plugin`; `cargo test -p omni_context --no-default-features --features "plugin-native-builtins plugin-wasm-rt"`; `scripts/check-plugin-features.sh`; a focused bench rerun showing the published workloads fit (D4 "fits" rule); `cargo clippy -p omni_plugin_host -- -D warnings`.

### Slice 5 — CI gate, documentation and status

**Files:** `scripts/check-plugin-bench.sh` (new), `scripts/check-plugin-features.sh`
(bench-only-minimal assertion from slice 3; `omni_plugin` and `omni_plugin_host`
test lines from slice 2 if not already in), `.github/workflows/ci.yaml` (new
`plugin-bench` job, `continue-on-error: true`, and the two gatekeeper edit sites
from D5), `CONTRIBUTING.md` (new command, env switches, baseline recording
command, expected runtime, advisory status), `docs/tooling.md` (script listing),
`docs/rfc/0024-tiered-project-discovery-plugins/implementation/plugins/README.md`
(the P15 status prose and the stale "not merged" wording for P06, P10, P11 and
P12, fixed in passing). The package status is recorded there, not in
`implementation/README.md`, which only has a prose mention of P01-P16 at line 212
and no status table.

**Work:** D5 and D6. `validate.py` stays a local check, documented in
`CONTRIBUTING.md:23` as today. It is not added to CI in this PR. Any fixture
check that makes sense as an end-to-end test is converted into a Rust test in
`omni_plugin` (slice 1), not into a CI step.

**Depends on:** slices 1–4.

**Verified by:** run `scripts/check-plugin-bench.sh` against the committed
baseline (must pass); run it against a copy of the baseline with the median
halved (must fail, proving the comparison); review the `ci.yaml` diff for both
gatekeeper edit sites. The gate's real behavior on shared runners is measured by
the advisory cycle, not by this PR.

**Plan lifecycle.** This plan stays as the implemented record with its PR link,
following the P13/P14 precedent. Once `P15-benchmarks.md` exists, it is the
authority for numbers; this plan states that and does not restate them.

## Verification plan (integrated, after the last slice)

- Per slice commands above, plus one integrated run of:
  - `cargo test -p omni_plugin -p omni_plugin_host`;
  - `cargo test -p omni_plugin_runtime_wasm --features plugin`;
  - `cargo test -p omni_context --no-default-features --features "plugin-native-builtins plugin-wasm-rt"`;
  - `scripts/check-plugin-features.sh` (four configurations, size and bench guards);
  - `python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py`.
- Two independent final whole-diff reviews after the last slice. Each slice gets
  a `swe-review` of its diff since the previous reviewed commit.

## Risks

| Risk | Likelihood / impact | Mitigation |
| --- | --- | --- |
| A calibrated limit is too tight and rejects real discovery | Medium / high | D4 fits and headroom rules; the real large workspace is a fixture; limits only tighten in P15 |
| A changed Wasm engine limit weakens containment | Low / high | Enforcement suites in `omni_plugin_runtime_wasm/tests/` stay green; the plugin cannot raise any limit; the effective deadline is the minimum of host and engine (`discovery/mod.rs:457`) |
| Benchmark gate flakes on shared runners | High / low (advisory) | Advisory first; better-of-two runs; runner class recorded; the 50% tripwire only |
| The gate cannot be made reliable | Medium / low | It stays advisory and is removed from consideration, not forced |
| 1,000-project fixture makes CI slow | Medium / medium | Generated outside the timed region; only B1, B3, B6 run in CI |
| A default change alters `WasmEngineConfig::fingerprint()` | High / low | Keys the in-memory compiled-component cache only (`discovery/cache.rs:52`), so the effect is a process-local recompile. No persistent format changes |
| Tightened limits invalidate previously published inference records | Medium / low | Safe misses (recomputed); a possible warm-path regression is measured by B3 |
| Test duplication hides a real gap | Medium / medium | The matrix document cites existing tests and adds only the gaps named in slice 2 |
| Revert leaves published numbers stale | Low / low | P15-benchmarks.md is removed with the revert; this plan says so |

## Owner approval and open questions

- **Owner approval:** approved. It was required before slice 1 because this
  package is High risk and the plan sets limit values and a CI gate.
- **Still open:** the owner decisions listed in `contract/budgets.md` remain open.
- **Decided:** `validate.py` remains a local check. Its checks that make sense as
  end-to-end tests are converted into Rust tests in slice 1.

## Status

| Slice | Scope | Status |
| --- | --- | --- |
| S1 | Shared driver, case table, fixture ownership | reviewed PASS: `7c3e232b` + `82fabaf1` |
| S2 | Behavioral matrix | reviewed PASS: `19ef49f8` + `d180e32a` |
| S3 | Benchmarks and published table | reviewed PASS: `bdefe37a` |
| S4 | Budget calibration | reviewed PASS: `98b9817e` |
| S5 | CI gate (advisory), docs, status | built `42297479`, reviewed PASS (`42297479`) |

This plan is the record of the build. `P15-benchmarks.md` is authoritative for
all numbers. Owner decisions are resolved and recorded in `contract/budgets.md`
(accepted §8.4 deviations tracked in #250 and #251).

P16 is not part of this plan. It starts after P15 merges, because it depends on
P15 and must not be stacked on an unmerged branch.

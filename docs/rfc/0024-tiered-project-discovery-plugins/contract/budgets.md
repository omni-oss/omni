# Discovery budgets and counters (P01)

Status: accounting design plus **calibrated** values (P15 slice 4). It answers
[§18.3's budget row](../018.00-readiness-and-open-decisions.md#183-implementation-gates-grounded-in-current-code)
and the counter work in [P01.5](../implementation/plugins/P01.5-budget-accounting.md).
[P15](../implementation/plugins/P15-conformance-and-benchmarks.md) measured the
candidates ([evidence](../implementation/plugins/P15-benchmarks.md)); the selected
values, and every deviation from §8.4, are in
[Calibrated values](#calibrated-values-p15). The names, units and scopes the
enforcer needs are fixed in the
[contract limits table](project-discovery-v0.md#limits).

Owners, lifetimes, scheduling and failure rules are the
[P01.5 design](../implementation/plugins/P01.5-budget-accounting.md); this document
adds the counters, units and charging rules that design implies and does not restate
its worked checks.

## Owners and lifetimes

Compact restatement; the [P01.5 table](../implementation/plugins/P01.5-budget-accounting.md#owners-and-lifetimes)
is the design of record.

| Owner and lifetime                          | Limits                                                                    | Release / reset                                                        |
| ------------------------------------------- | ------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| Command (shared across activations and passes) | Absolute host deadline and cancellation; all actual discovery work; aggregate hook allowance, physical attempts and restarts | Never refunded during the command                                      |
| Activation (within the command)             | Its share of hook and host-service work, subordinate to shared ceilings    | Does not reset across batches or passes                                 |
| Host queue, workers and runtime pool        | Simultaneous queued/in-flight requests and resident memory                | Released when the guarded work or retained allocation is gone          |
| Physical hook attempt                       | Per-batch read bytes, transport input/output, runtime memory, fuel/limits, per-batch deadline | Attempt-local capacity only; retained/handed-off allocations keep or transfer reservations |
| Logical result and pass-private staging     | Per-root result sizes and counts; combined accepted project/task/claim counts | Counted once when accepted into staging; discarded on pass rejection without refund |

Reserve before admitting queued work, buffering, decoding or committing accepted
counts; a failed reservation admits no work. Reserve against both the shared and the
narrower limit. When the size is not known in advance, bound the read or decode as it
progresses. Charge cumulative work that actually ran even when the attempt fails, and
release only unused reservations. Hold a resident-memory reservation as long as the
bytes are retained, including across stage boundaries. One operation may be charged
in several dimensions (for example read bytes and decoded memory); the same activity
is never charged twice in one dimension.

## Counters and units

| Counter                     | Unit          | Charged when                                                             | Owner                    |
| --------------------------- | ------------- | ------------------------------------------------------------------------ | ------------------------ |
| `attempts`                  | physical call | Before dispatch, including split children                                 | Command                  |
| `hook_time`                 | duration      | Between dispatch and completion of one attempt                            | Attempt, aggregated to command |
| `read_bytes`                | bytes         | Bytes supplied by host reads, including captured inputs                   | Attempt and command      |
| `transport_in_bytes`        | bytes         | Encoded request/state/input payload to an external adapter                | Attempt                  |
| `transport_out_bytes`       | bytes         | Encoded response before decode                                            | Attempt                  |
| `decoded_bytes`             | bytes         | Decoded maps/records retained in host memory                              | Attempt, retained as memory |
| `resident_bytes`            | bytes         | Runtime-managed memory plus frozen views and decoded results held         | Pool and command         |
| `state_bytes`               | bytes         | Committed workspace/root state per partition                              | Result                   |
| `output_bytes`              | bytes         | Accepted hook output before expansion into graph state                    | Result and command       |
| `claims`                    | count         | Claims supplied before coalescing and published after                      | Root result and command  |
| `claim_bytes`               | bytes         | Decoded claim payloads                                                    | Root result and command  |
| `projects` / `tasks`        | count         | Accepted project/task contributions                                        | Pass staging and command |
| `notices`                   | count         | Accepted notices                                                          | Result                   |
| `query_calls`               | count         | One bulk query call                                                       | Attempt                  |
| `query_items`               | count         | Items returned (and items scanned where the host indexes)                  | Attempt and command      |
| `page_bytes`                | bytes         | Returned page items                                                       | Attempt                  |
| `index_entries`             | count         | Index entries returned plus scanned authorized entries                     | Attempt and command      |
| `observe_projects`/`observe_tasks` | count | Observed final projects/tasks                                             | Attempt                  |
| `splits`                    | count         | A trusted aggregate-transport overflow partition                          | Command                  |
| `restarts`                  | count         | An enabled whole-pass restart                                              | Command                  |

`invocation_id`/attempt ids are tracing only and never counters or cache-key inputs.

## Calibrated values (P15)

Rules (P15 plan D4): a count or byte limit is at least four times the largest
measured consumption, rounded up to a power of two; a limit value only tightens or
stays (a value the rule would raise stays and is listed under
[owner decisions](#owner-decisions-recorded)); a deadline moves toward the §8.4
candidate only when `p95 * 2 < deadline` for the published workloads on both tiers.
Evidence: [P15-benchmarks.md](../implementation/plugins/P15-benchmarks.md) (Intel
i5-8500T, shared machine, indicative).

### §8.4 candidates

| §8.4 candidate | Selected | Evidence and deviation |
| --- | --- | --- |
| No-enabled-plugin regression ≤ 2% | **deviation: +10.9% unmatched-marker scan (accepted, tracked in #251)** | Quiet-machine rerun confirmed B2 vs B1 is +10.9% (282.97 ms vs 255.12 ms, +27.85 ms; earlier noisy run was +10.1%). B1 has no plugins enabled; B2 enables `@omni/rust` with zero matching `Cargo.toml` files, so the ~28 ms is unmatched-marker scanning overhead. Accepted for P15 and tracked in [omni-oss/omni#251](https://github.com/omni-oss/omni/issues/251). The CI gate (slice 5) is a 50% tripwire, not a 2% check |
| Warm unchanged inference ≤ 10% over explicit projects | **deviation: 174% native, 305% Wasm of B4 (accepted, tracked in #250)** | B3 563.8 ms (native) and 990.5 ms (Wasm) against B4 324.7 ms. A warm pass does 1,000 disk lookups and revalidations (1,000 hits, 0 dispatches). The disk-cache lookup (B9, ~335 µs) dominates, and Wasm allocates 3.46 GB on warm hits. Recorded as an accepted §8.4 deviation for P15 and tracked in [omni-oss/omni#250](https://github.com/omni-oss/omni/issues/250) |
| Runtime-managed memory 64 MiB | **64 MiB (unchanged)** | `MaxRuntimeMemoryBytes`. The guest's linear-memory peak is not exposed, so there is no evidence to tighten |
| Read bytes per batch 16 MiB | **16 MiB (unchanged)** | `MaxReadBytes`. Not measured: `Context` does not expose input-view budget use |
| Output bytes per batch 8 MiB | **128 KiB** (tightened) | `MaxOutputBytes`. Largest observed response ~18 KB for 64 roots (B8) → ×4 → 128 KiB. Deviation from §8.4 in the tightening direction |
| Execution deadline per batch 1 s | **1 s** (tightened from 5 s) | `HookBatchDeadline`. Fits: largest p95 is 3.2 ms native (B7, 256 roots) and 95 µs Wasm (B7, 256 roots), and Wasm cold start is 22 ms (B6). The Wasm engine's default per-attempt deadline (`WasmEngineConfig::attempt_deadline`) moves from 5 s to 1 s to match |
| Aggregate inference deadline 5 s per command | **30 s (unchanged); deviation** | `InferenceCommandDeadline`. Does not fit 5 s: this repository's `@omni/rust` first pass takes 17.4 s wall (`@omni/javascript` 1.06 s). It also does not fit the current 30 s by the fits rule (17.4 s × 2 = 34.8 s). The value is not raised (tighten-only); see owner decisions |

### Limits

Defaults in `discovery_host_config()` (`DISCOVERY_LIMITS`). Every `LimitId` has a
value; every value is positive except `max_restarts_per_command`, which is `0`
(restarts off; the validator allows at most `1`). The completeness test is
`crates/omni_plugin_host/tests/budget_calibration.rs`.

| Limit | Old | New | Evidence (largest observed) |
| --- | --- | --- | --- |
| `max_path_bytes` | 4096 | **1024** | 129 (tracked paths of this repo) ×4 → 1024 |
| `max_manifest_bytes` | 1 MiB | **128 KiB** | 16,893 (largest manifest) ×4 → 128 KiB |
| `max_claim_bytes` | 16384 | **2048** | 411 ×4 → 2048 |
| `max_version_bytes` | 256 | **128** | 27 ×4 → 128 |
| `max_output_bytes` | 8 MiB | **128 KiB** | ~18 KB ×4 → 128 KiB |
| `hook_batch_deadline` | 5000 ms | **1000 ms** | see above |
| `max_task_name_bytes` | 256 | 256 | 37 ×4 → 256 (rounded up equals current) |
| `max_package_name_bytes` | 256 | 256 | 41 ×4 → 256 |
| `max_claims_per_root` | 1024 | 1024 | 141 ×4 → 1024 |
| `max_claims_total` | 16384 | 16384 | 2,655 ×4 → 16384 |
| `max_runtime_memory_bytes`, `max_read_bytes` | 64 MiB, 16 MiB | unchanged | not measured |
| `inference_command_deadline` | 30000 ms | 30000 ms | see above |
| `max_state_bytes`, `max_notice_bytes`, `max_notices_per_response`, `max_package_system_bytes`, `max_queries_per_call`, `max_page_size`, `max_page_bytes`, `max_prior_contributions_per_root`, `max_prior_contribution_bytes`, `max_index_entries`, `max_index_depth`, `max_inspection_entries`, `max_inspection_bytes` | unchanged | unchanged | no per-call counters exist; no measurement. `max_notices_per_response` 64 diagnostics were an aggregate across a pass, not per response |
| `max_observe_projects` | 1024 | **4096** | 1,000 projects (`JS_LARGE`) ×4 → 4096 (owner-approved raise) |
| `max_observe_tasks` | 4096 | **8192** | 1,632 tasks ×4 → 8192 (owner-approved raise) |
| `max_hook_attempts` | 8 | **32** | 16 attempts native for 1,000 roots at batch 64 (owner-approved raise; Wasm 1-root guest is separate) |
| `max_split_depth` | 8 | 8 | observed 5; kept at 8 by owner decision |
| `max_restarts_per_command` | 0 | 0 | not measured (the restart loop cannot be enabled from the bench) |

Host-owned, not plugin-visible (may move either way, but the batch-size sweep was
not run in P15 S3): `BudgetConfig` (1,000,000 host units, 100,000 plugin units, 256
attempts, split depth 8, 512 MiB) and `BatchConfig` (64 roots, 1 MiB, concurrency 4)
are **unchanged**. B7 shows host cost linear in roots (about 12 µs per root native;
Wasm per-call cost nearly flat at 57-93 µs for 1-256 roots), so no crossover point
argues for a change. Wasm engine defaults other than the deadline (fuel 10M, memory
64 MiB, component 8 MiB, retained 64 MiB, tick 10 ms) are unchanged: B6/B7 do not
exercise fuel or memory pressure.

### Owner decisions (recorded)

Resolved by owner decision on PR #249:

- **`max_hook_attempts`: raised 8 → 32.** Covers 1,000-root native passes (16 attempts at batch 64). The Wasm 1,000-attempt case is due to the single-root test guest and stays separate.
- **`max_observe_projects` (1024 → 4096) and `max_observe_tasks` (4096 → 8192).** Raised per the 4× headroom rule (`JS_LARGE` 1,000 projects; 1,632 tasks).
- **`max_split_depth`: kept at 8.** Observed depth 5 does not require raising to 32.
- **`inference_command_deadline`: kept at 30 s.** `@omni/rust` first pass on this repo takes 17.4 s; kept at 30 s rather than raising.
- **Input-view defaults (`FsReadLimits::DEFAULT` / `InputLimits::default()`): raised `max_tracked_inputs` 4096 → 16,384 and `max_operations` 10,000 → 32,768** (within existing host ceilings 32,768 and 100,000). `@omni/javascript` probes 7 paths per root (`package.json`, `pnpm-workspace.yaml`, and 5 lockfiles), which previously hit `max_tracked_inputs = 4096` at 500 and 1,000 projects.
- **Tightenings confirmed:** `max_path_bytes` (1024), `max_manifest_bytes` (128 KiB), `max_claim_bytes` (2048), `max_version_bytes` (128), `max_output_bytes` (128 KiB), and `hook_batch_deadline` / Wasm `attempt_deadline` (1 s).
- **§8.4 deviations accepted for P15 and tracked:** warm unchanged inference overhead ([omni-oss/omni#250](https://github.com/omni-oss/omni/issues/250)) and unmatched-marker scan overhead ([omni-oss/omni#251](https://github.com/omni-oss/omni/issues/251)).

## Cache-hit charging

Restated from [P01.5](../implementation/plugins/P01.5-budget-accounting.md#scheduling-and-failure):

- A cache hit uses **host** budgets: charge the actual index lookup, record reads,
  decoding, evidence and query validation, and retained memory.
- An invalid record that becomes a miss still cost that work.
- A hit takes no hook fuel or execution time for a hook that did not run, but stays
  subject to host deadlines and cancellation.
- Host budget exhaustion is fatal, not a cache miss.
- The same logical result limit applies to cached and live roots; cache decoding is
  bounded separately from hook transport.
- Do not invent plugin execution charges for a hit whose canonical records already
  contain coalesced claims.

This is why the "warm unchanged inference" budget is an overhead over
explicit-project loading, not zero work.

## Split-attempt accounting

Only a **trusted host** aggregate transport-size overflow may split.

- After cancelling or finishing the failed attempt and releasing its buffers,
  partition the ordered roots deterministically. Spend an attempt from the same
  command ledger before dispatch; children use the same frozen stage and input view.
- Charge all actual work from every attempt, split or not. Failed attempts accept no
  results and publish nothing.
- A logical-limit violation, denial, trap, cancellation, deadline, malformed result
  or guest-reported `limit_exceeded` is **not** a split signal.
- An oversized singleton or indivisible root fails without splitting.
- With `max_hook_attempts = 3` including the initial dispatch (a fixture-local example
  taken from P01.5's worked check, **not** a default or a recommendation),
  `[A, B] → [A] + [B]` is the last dispatch; with a cap of 2 there is no third
  dispatch and the incomplete stage is rejected. The default `max_hook_attempts` is 32 (see [Calibrated values](#calibrated-values-p15)).

## Restart accounting

- Restarts are separate from splitting and **default off**
  (`max_restarts_per_command = 0`).
- When enabled, only detected concurrent input changes can restart the pass.
- A restart starts a fresh input view and semantic session, uses the **remaining**
  original work and deadline budgets, discards rejected results and notices, and
  revalidates any cache hit in the new view.
- A restart resets private logical counts, not attempts or already-spent work; a
  second mutation cannot start a third pass.
- Cancellation stops the entire command.

## What P15 must still measure

Batch-size and concurrency sweeps with cold/warm/mixed hits; host dispatch, request
construction, encode/decode and transfer separately from hook execution; peak
resident memory per tier and per runtime; skewed root sizes; a split/retry workload
that exposes failed-attempt cost; and native/Wasm separately, including runtime
startup. Publish medians, p95, allocations, reads and cache hits, and the batch-size
crossover points.

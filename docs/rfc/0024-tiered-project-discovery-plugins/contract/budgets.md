# Discovery budgets and counters (P01)

Status: accounting design plus **candidate** values. It answers
[§18.3's budget row](../018.00-readiness-and-open-decisions.md#183-implementation-gates-grounded-in-current-code)
and the counter work in [P01.5](../implementation/plugins/P01.5-budget-accounting.md).
It does not publish calibrated defaults; [P15](../implementation/plugins/P15-conformance-and-benchmarks.md)
measures them.

Every number in the [candidate table](#candidate-values-from-84) is marked
`candidate; P15 calibrates`. The limits named by
[§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0)
have **no candidate value in this RFC** and stay unset until P15; inventing one here
would be a new decision, not a schema completion. Absence is deliberate, not an
oversight: an unset limit is neither `0` nor unlimited, and a host must not run
discovery with one uncalibrated. The names, units and scopes the enforcer needs are
fixed in the [contract limits table](project-discovery-v0.md#limits).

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

## Candidate values from §8.4

All rows are **candidate; P15 calibrates**.

| Candidate                                       | Value                                                       | Applies to                    |
| ----------------------------------------------- | ----------------------------------------------------------- | ----------------------------- |
| No-enabled-plugin discovery regression           | ≤ 2% median vs. baseline on the same fixtures/hardware       | Disabled or empty `plugins`   |
| Warm unchanged inference overhead                | ≤ 10% median over equivalent explicit projects on 1,000 projects | Cache-hit pass            |
| Runtime-managed memory                           | 64 MiB                                                      | Default external plugin envelope |
| Read bytes per batch                             | 16 MiB                                                      | Physical attempt              |
| Output bytes per batch                           | 8 MiB                                                       | Physical attempt              |
| Execution deadline per batch                     | 1 s                                                         | Physical attempt              |
| Aggregate inference execution deadline           | 5 s per command                                             | Whole command                 |

The §8.4 text also requires finite fuel/candidate limits and bounded
batch/queue/memory counts; those numbers are not given and remain unset. A limit with
no row in this table has no candidate value at all — nothing is defaulted.

`max_restarts_per_command` is not a §8.4 number: the design default is `0`
(restarts off) and at most one enabled restart per command (§8.1, P01.5). That is a
scheduling rule, not a calibrated budget.

## Unset limits

These named limits have no value in the RFC. They must be finite, host-owned and
positive before release; P15 publishes the selected values. The identifiers, units
and scopes are those in the [contract limits table](project-discovery-v0.md#limits).

`max_path_bytes`, `max_manifest_bytes`, `max_task_name_bytes`, `max_state_bytes`, `max_notice_bytes`,
`max_notices_per_response`, `max_claims_per_root`, `max_claim_bytes`,
`max_claims_total`, `max_package_name_bytes`, `max_package_system_bytes`, `max_version_bytes`,
`max_queries_per_call`, `max_page_size`, `max_page_bytes`,
`max_prior_contributions_per_root`, `max_prior_contribution_bytes`,
`max_index_entries`,
`max_index_depth`, `max_observe_projects`, `max_observe_tasks`,
`max_inspection_entries`, `max_inspection_bytes`, `max_hook_attempts`,
`max_split_depth`.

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

This is why the candidate "warm unchanged inference" budget is an overhead over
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
  dispatch and the incomplete stage is rejected. The real cap is unset until P15.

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

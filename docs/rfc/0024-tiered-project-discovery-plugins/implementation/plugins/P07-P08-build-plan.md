# RFC 0024 P07 + P08 build plan (final plan, proposed)

**Branch:** `feat/plugin-p07-p08` (rebased onto `feat/plugin-p04` @ `64b02a86`,
PR #237, open; keep the P04 commits until #237 merges, then retarget the PR to `main`)
**Status:** P07 build approved. P08 follows P07.
P08 can start after P07 (the rebased base already has P04.2/P04.5).

## Revision notes (round 2 → 3)

- **Store API is implementable:** `lookup` returns typed `CacheCandidate { header, body }`;
  `publish` takes a typed `CacheHeader` plus body; the store owns header/body bounded
  reads, body-hash verification and record-id construction. The host never handles raw
  cache paths.
- **Artifact identity is not caller-asserted:** fields are private; the only constructor
  hashes captured manifest/module bytes (`from_captured`). No digest-only constructor.
- **Authorized claim view** (assigned roots, narrowed subjects, bindings) is in the key.
- **Containment fails closed:** the digest-only fallback is limited to host-owned
  bootstrap config/layer bytes; plugin hook reads require F10 containment or fail.
- **Global cache bounds:** global byte/scope caps and stale-scope reclamation, not only
  per-scope pruning.
- **Memory and input work are real budget dimensions** shared across restart attempts.
- **P08 wiring** uses an object-safe `Arc<dyn DiscoveryWiring>` with manual
  `Debug`/`PartialEq` for `Context`, not unsatisfiable derives.
- **P08.3** defines `TaskOrigin` in `omni_types`, a new versioned leaf, and a
  collector-only (not remote) input; P04.2/P04.3 qualification remains mandatory.
- **P08.5** retains claims/edges in the loaded result and defines the exact query types.
- Review caveats folded in: public `CacheScope::from_canonical_root`; per-scope prune
  selector and a last-used marker; a `ClaimStage::authorization_digest` that covers
  `view_subjects`/bindings/grants because assigned roots are not retained; shared
  `InputBudget` charged by `revalidate`/`validate_evidence`; shadow build constants;
  memory balance test; `TaskExecutionInfo` in the origin constructor list; P08.1
  goldens move again in P08.3; `from_captured` remains live-only until P09/P10.
- **Rebased onto P04 `64b02a86` (PR #237):** P04.2 lowering and P04.5 composition are now
  concrete (`lower_activation`, `compose_activations`, `compose_project`,
  `apply_activation_defaults`, `apply_files`). P08.1 calls them directly; no custom
  lowering trait object. P08 is no longer blocked once P07 lands.
- **C19 raw-hook reuse** is added to P07/P08.3 tests: changing only activation
  `defaults.tasks.cache.enabled` leaves raw inference-cache records reusable, refreshes
  composition/inspection, and moves effective enablement/eligibility/source only (never
  the task cache key, since F06.3 excludes enablement); plugin-emitted `false` and
  authored `replace` masking are included.

## Implementation status (this branch)

- **P07:** implemented and independently reviewed slice by slice. Reviewed SHAs:
  store/accounting `54206ca9` + fixes `39911faf`/`b63f69e8`/`a490edff`; identity
  `ad7d1fab` + `21141a73`; record/evidence `ac751aac` + `d9c641f2`; hit path
  `0f9d007e` + `b6f2d0ed`; filter/resolution/workspace `e30ccd57`; publication
  `cb2492aa` + `7c7ef7fc`. All six slice reviews returned PASS after fixes.
- **P08.5:** host-side impact relation implemented in `f51d8244`, membership fix
  `19c4412f`; independent review PASS. The planner/affected-selection adapter is
  wired by the P10/P11 consumer (not merged).
- **P08.1:** implemented in the P08 completion PR (Slices 3, 4, 6; uncommitted on
  HEAD `2f9e19bf`). Root-keyed `defaults`/`applied` (exact-root lookup, no
  fallback), `RetainedDiscovery` claims/edges/diagnostics/metrics exposed through
  `LoadedContext`, `<1 ms` warm-hit bench guard, and a production builder
  `with_plugin_discovery` (P08 completion Slice 6). Zero-plugin parity
  and task-cache digest parity are pinned. P10/P11 handler and artifact-identity
  adapters remain consumer work.
- **P08.2:** implemented in the P08 completion PR (Slices 1 to 3). Command-scoped
  `InputBudget` and `BudgetLedger` shared across bounded restarts
  (`max_restarts` default 0), cancellation through a waker-backed handle,
  `input_view.*` and `workspace.*` structured causes (no stringified
  `workspace.plugin_discovery`), bootstrap and apply-file capture through
  `TrackedApplyRead`, and cache-hit/finalization mutation and membership tests.
  Apply-file mutation tests and the full bootstrap-layer matrix are covered at
  the Slice 3 level; see the P08 completion build plan for the accepted skips.
- **P08.4:** implemented in the P08 completion PR (Slice 5). Publication is
  prepared and only committed after `ProjectDataExtractor` and
  `ExtractedDataValidator` succeed (`PreparedDiscovery`/`CommittedDiscovery`);
  rejected, cancelled and read-only passes publish nothing and release provisional
  bytes on drop. Accepted-pass notices and cache warnings are exposed through
  `LoadedContext::discovery_diagnostics()`, deduplicated with counts.
- **P08.3:** implemented. `TaskOrigin`/`TaskOriginRef`, the versioned
  `omni.task-origin` key leaf, origin propagation from finalized task
  provenance through `CacheInfo.origin`, and the `CacheInfoMeta` split.
  `CACHE_KEY_VERSION` stays 1 under the documented pre-release exception; the
  `hash` e2e goldens were re-pinned. There is no release note because version 1
  never shipped without the origin leaf; the exception is recorded at the
  constant and in `docs/patterns/cache-keys.md`.

## Assessment

**Kind: Large. Risk: High for both packages.**

- **P07 is caching.** A wrong hit silently corrupts discovery and the task graph;
  `AGENTS.md` makes cache keys/storage/invalidation High. It adds persistent data, a new
  namespace, concurrency, and an identity contract.
- **P08 is loader and execution identity.** It changes `Context`'s discovery pipeline,
  adds final-pass rejection, and P08.3 adds the task-origin cache-key input. The
  version-1 epoch was still unreleased, so it stays 1 and there is no cold-start note;
  the exception is recorded in the pattern and at the constant.
- **P08.5** changes affected/dependent selection; like F03.6 it can run more or fewer
  tasks, so treat it as High.

Four questions:

1. **What changes:** host cache lookup/validation/publication; a new local namespace;
   `Context` pipeline; input-view capture/revalidation/budget APIs; task identity input;
   planner impact input.
2. **Unknowns:** the artifact content comes from P09/P10; P08.5 has no current call
   site. P04.2/P04.5 are now on the rebased base. Handled by require-or-skip / internal
   API + tests.
3. **Undo:** inference cache is supplied by the composition root, dot-prefixed and
   deletable; zero-plugin behavior is parity-tested. P08.3's key change is a one-way cold
   start, reverted by reverting the binary.
4. **Collaborators/time:** one implementer, independent reviewers; P07 then P08.

**Chosen next step:** two independent High-risk reviews of this revision, then build P07
only after explicit approval. P08 follows P07; the rebased base already has P04.2/P04.5.

## Goal and done

P07: unchanged discovery work is reused from a local inference cache without ever
returning stale, partial, or widened-permission results; task cache formats and remote
protocol untouched.

P08: the host runs inside `Context::load_discovered_project_configs` end to end; a pass
whose captured inputs changed is rejected by default (no tasks, notices, or publication);
inferred tasks have correct execution identity/fallback; affected selection uses retained
package-dependency claims.

**Out of scope:** remote inference caching, P10/P11 adapters, `omni migration`, task-cache
storage/remote format changes, and caching `observe`.

## Observed starting points

- `crates/omni_plugin_host/src/host.rs`: stage engine; `run_inference_stage` computes
  identities for live roots; filter passes `EmptyIndex` and ignores `extra_inputs`;
  inference passes `UnavailableInputs`.
- `crates/omni_plugin_host/src/identity.rs`: grants/claim view/producer identity; no
  artifact, limits, permissions, authorization or host-build identity; JSON fingerprint.
- `crates/omni_cache/src/storage/`: R08 primitives; task-cache prune/stats skip
  dot-prefixed entries.
- `crates/omni_input_view/src/view.rs`: evidence is global to the view; `read` returns
  cached bytes without re-recording; `revalidate` uses a fresh meter.
- `crates/omni_context/src/context.rs::load_discovered_project_configs` is the P08 seam.
- P04.2–P04.5 lowering, apply, defaults and activation composition are implemented in
  `omni_plugin_host` on the rebased base (`64b02a86`).
- `omni_cache` does not depend on `omni_plugin_host`; host → cache is acyclic.

---

# P07 design

## 1. Boundary, store API and layering

- **`omni_cache::inference`** owns `InferenceCache`, the disk implementation, layout,
  bounded reads, atomic publication, indexes, scopes and pruning. It knows nothing about
  hooks/projects. It reuses `omni_cache::storage` (R08).
- **`omni_plugin_host::inference_cache`** owns record schema, identity, evidence
  comparison, validation/restore and provisional publication. It depends on `omni_cache`
  for the store trait/implementation (compile-time only; no task graph is loaded).
- No new crate. The rejected alternative (trait in host, disk store in cache) inverts the
  dependency; a new crate would touch the task cache for no correctness gain.

```rust
// omni_cache::inference
pub struct CacheScope(String);
impl CacheScope {
    /// Hashes the canonical physical workspace root under the scope domain tag.
    pub fn from_canonical_root(root: &std::path::Path) -> Self;
}
pub struct CacheHeader {
    pub format: u32,
    pub host_impl: String,
    pub hook: String,
    pub lookup_hash: String,
    pub identity_hash: String,
    pub body_len: u64,
    pub body_hash: String,
}
pub struct CacheCandidate { pub header: CacheHeader, pub body: Vec<u8> }
pub struct LookupRequest<'a> {
    pub scope: &'a CacheScope,
    pub format: u32,
    pub host_impl: &'a str,
    pub lookup_hash: &'a str,
    pub max_candidates: usize,
    pub max_body_bytes: u64,
    pub max_total_bytes: u64,
}
pub struct PublishRequest<'a> {
    pub scope: &'a CacheScope,
    pub lookup_hash: &'a str,
    pub header: &'a CacheHeader,
    pub body: &'a [u8],
    pub evidence_paths: &'a [String],
}

#[async_trait]
pub trait InferenceCache: Send + Sync {
    async fn lookup(&self, request: LookupRequest<'_>) -> Result<Vec<CacheCandidate>, CacheIoError>;
    async fn publish(&self, request: PublishRequest<'_>) -> Result<(), CacheIoError>;
    async fn prune(&self, scope: Option<&CacheScope>) -> Result<PruneReport, CacheIoError>;
}
```

The store reads `index.json`, then each `header.json` (bounded, checks format/host-impl/
lookup hash), then a body (bounded, verifies length/hash). The host verifies the decoded
record's full identity. `publish` computes the record id from the canonical header plus
the body, so two identities with identical bodies never share a header. The host never
constructs cache paths.

## 2. Physical layout, accounting and pruning

Root: `<cache_dir>/.inference/v1/<workspace-scope>/` (dot-prefixed; task-cache stats/prune
skip it).

```
.inference/v1/<scope>/
  lookup/<aa>/<lookup-hash>/index.json       # bounded candidate ids
  records/<aa>/<record-id>/header.json       # checks identity before body read
  records/<aa>/<record-id>/record.json       # body; sentinel
  refs/<record-id>/<lookup-hash>             # record -> lookup refs for prune
  deps/<path-hash>/<record-id>               # path -> record postings (inspection/prune)
  .locks/prune.lock
  .staging-*                                 # R08 staging
```

- `<scope>` = full 64-hex `blake3(b"omni.inference-scope\0" || encoded(canonical_root))`.
- `<lookup-hash>`, `<record-id>` are full 64-hex hashes; content is re-verified.
- A logical record is one `(activation, module, hook, root)` or the `on-workspace`
  singleton. Batch membership/neighbour ids/transport partitioning never appear.
- `index.json` ≤ `max_candidates` (4) ids, ≤ 4 KiB. `header.json` ≤ 4 KiB. Missing/
  corrupt/oversized is a miss.
- `max_record_bytes` (default 16 MiB) is separate from `MaxOutputBytes`; publication
  refuses a body above it. `max_lookup_bytes` is `max_record_bytes + 64 KiB`, so every
  published record is readable.
- Publication order: record → refs → index → postings. A crash can leave an unreachable
  record, never an incomplete reachable one. Records use `publish_staged_dir` with
  `record.json` as sentinel; other files use `write_atomic`.
- **Pruning, global and per scope:** `max_scope_bytes` 256 MiB, `max_global_bytes`
  512 MiB, `max_scopes` 64, `max_records` 4096, `min_record_age` 24 h. `prune` scans a
  bounded number of entries, removes unreferenced records older than `min_record_age` and
  excess oldest records, their `refs`/`deps`/index refs, and stale scopes unused for 30
  days, under `.locks/prune.lock`. Scope last use is a `.last-used` marker updated on
  publish/lookup (directory mtime as a fallback). It runs at store open, after a bounded
  number of publishes, and on explicit prune (`prune(Some(scope))` for one scope,
  `prune(None)` for global caps). Concurrent readers treat removals as misses. Stale
  `.staging-*` is reclaimed with R08. The risk-table claim is now “bounded by global
  caps”, not “cannot grow”.
- **Accounting:** lookup/validation/decoded bytes and retained memory are charged to
  command host budgets. `BudgetLedger` gains `max_memory_bytes`, `retain_bytes`/
  `release_bytes`, and `charge_host_work` (host-only units; no plugin allowance).
  Exhaustion is fatal; a balance test proves every retained allocation is released
  exactly once. A cache policy cap (`max_command_lookup_bytes`, default 32 MiB)
  stops further lookups (reuse miss), then live work runs under the normal host budget.
  Provisional records ≤ 1024 / 64 MiB; over the cap, stop caching further records, never
  fail the pass.

## 3. Identity

Versioned, canonical. Excluded: registration/loading order, batch membership/neighbour
ids, invocation ids, completion order, timings, transport bytes, notices.

Domain tag: `omni.inference-cache\0\x03` + `INFERENCE_CACHE_FORMAT_VERSION` +
`INFERENCE_HOST_IMPL_VERSION` + the composite build identity from a `build.rs` using
`shadow_rs` (as `omni_context`/`omni_cli_core` already do): `build::PKG_VERSION`,
`build::GIT_COMMIT_HASH`, `build::BUILD_TIME` and the dirty flag. Any decoding/validation/
restore/identity change bumps the manual version and therefore the tag; a new binary
cannot reuse old records.

Fields, fixed order, length-framed:

1. hook and logical target (root or singleton).
2. activation effective id, canonical plugin name, **typed `ArtifactIdentity`**.
3. options, negotiated envelope protocol, module API version, hook/schema version,
   negotiated features.
4. **hook-visible limits:** canonical `Envelope.limits`, the static `BudgetConfig`
   (host/plugin units, attempts, split depth), and canonical `InputLimits` (read bytes,
   operations, dir entries, tracked inputs). Dynamic `Budget::remaining` is explicitly
   **not** identity (it would defeat caching); the contract expects hooks not to branch
   semantically on remaining budget, and P07 tests cover a hook that reports limit
   behavior without branching on the remaining value.
5. **effective permission scopes:** the composition root's canonical capability/read
   profile digest. A reduced permission changes the key.
6. grants plus a `CLAIM_COMPATIBILITY_VERSION`/mapping identity.
7. **authorized claim view:** a canonical `ClaimStage::authorization_digest()` covering
   every authorization input the hook can observe (`view_subjects`,
   `observation_subjects`, self/slot bindings, grants, assigned-root projection). The
   current `ClaimStage` does not retain `assigned_roots`, so P07 adds the digest from the
   fields it does retain and, where assigned roots matter, records the projected subject
   sets explicitly; the same rows with a different authorized view must produce different
   keys. Also the claim-view fingerprint over the frozen rows (including empty/negative
   query results).
8. ordered producer-contribution view `(slot, producer, semantic contribution)`.
9. declared input scopes/markers, sorted.
10. **the exact incoming `StateSnapshot`** the hook receives (workspace + all roots of the
    activation), canonicalized.
11. hook request semantics: filter/inference markers; resolution catalog snapshot;
    filter's **authorized/narrowed index snapshot** (per activation; never the global
    index). `ServiceSnapshots { index, catalog }` absent hashes as a distinct
    `"unavailable"` tag; a real snapshot can never equal it. A hook that uses an absent
    service fails live, so it creates no record.
12. `extra_inputs` are output, stored/restored, not identity.

**Artifact identity** is typed and content-derived:

```rust
pub struct ArtifactIdentity { /* private */ }

impl ArtifactIdentity {
    /// Hashes the exact manifest + module-closure bytes the loader will execute.
    pub fn from_captured(
        manifest: &[u8],
        modules: impl IntoIterator<Item = (String, Vec<u8>)>,
        entry: &str,
    ) -> Self;
}
```

No digest-only constructor. P09/P10 call `from_captured` with the bytes they execute
(RFC 17.6); P07 never re-reads paths. `Activation` carries `Option<ArtifactIdentity>`;
without one the activation is live-only. Until P09/P10 exist, P07 keeps the production
path inert (no artifact identity supplied), and tests construct it only from fixture
bytes; the public constructor is documented as a loader-owned witness, not an assertion
that arbitrary bytes were executed.

**Canonical encoding:** length-framed strings, sorted maps, order-preserving lists,
explicit bool/int/float/null tags; float rules follow F06.2 (`-0.0` normalized, NaN
canonical); no Rust `Hash`, no map-iteration order. Golden vectors pin fields/version.

**Evidence vs lookup identity:** observed reads/missing paths/membership are evidence,
not lookup inputs; they invalidate a record but do not create key cardinality.

## 4. Evidence capture, lookup, validation and restore

**Capture:** host trait `InferenceInputs` with `begin_invocation`,
`evidence_for(activation, hook, root)`, `validate(evidence)` and
`track_validated(evidence)`. The P08 adapter wraps the shared `InputView` and records each
`TrackedInputs::read/exists` and `IndexView::list` result against
`(activation, hook, request.root)`. Reads are served once; attribution is per requesting
root (`@workspace` paths are still attributed to the requesting root). `on-workspace` uses
the singleton bucket.

`omni_input_view` gains:

- `observation(path)` — one path's current observation.
- `validate_evidence(&Evidence, &Cancellation)` — re-observes external evidence through
  the **same** `begin`/`compare` authorization and containment path as `read`/
  `revalidate`, with its own meter; merges validated observations into the live view on
  success; returns `Revalidation`. Never trusts mtime/size.
- `track_loaded_file(path, bytes)` — records kind, length and content digest for bytes
  loaded outside the view (workspace config/bootstrap layers), so final `revalidate()`
  covers them.
- `InputBudget`/`InputViewOptions.budget` — a command-scoped meter shared by every
  attempt. `read`/`exists`/`list`, `revalidate` and `validate_evidence` all charge this
  shared budget (they may additionally keep a per-operation meter for their own limits),
  so restarts cannot multiply input reads.

**Lookup (per eligible activation/root):**

1. Compute identity/lookup hash. Skip lookup (live only) if: no artifact identity, no
   permission profile, no configured store, no `InferenceInputs`, or a required limit is
   missing.
2. `lookup` returns ≤ `max_candidates` candidates after header checks. Verify the body
   hash, decode strictly, verify the decoded identity hash.
3. Revalidate evidence (`validate`, validation meter). Changed/missing/created/
   membership/kind → miss. Denial/containment → miss, then live surfaces the authoritative
   error. Cancellation or command/memory budget exhaustion → fatal, never a miss.
4. Validate restored output through the **same** accumulator as live: state bytes, notice
   count/bytes/dedup, claim ownership/package-system gates, `MaxClaimsPerRoot`/
   `MaxClaimsTotal` aggregate, package-identity conflict across roots, contribution
   validation, prior-view limits, output bytes, logical counts. A record that no longer
   fits current limits is a miss.
5. First valid candidate wins. Restore exactly the live effects: disposition, state,
   claims, contribution or decline, dependencies, notices, `extra_inputs`. Hits and live
   feed the same private stage state, so later consumers see identical views.
6. Misses are batched/dispatched once as today. A hit never forces unrelated roots to
   rerun and never charges plugin fuel/time.

Covered: `on-workspace` (singleton), `filter-candidates`, `infer-projects`,
`resolve-dependencies` (per root). `observe` is never cached.

## 5. Publication, budgets, diagnostics and failure policy

- Stage results are **provisional** in memory, bounded per §2. Nothing is written during a
  stage.
- `Host::accept_pass()` returns a `PublishToken` only after the final consistency check
  (P08.4). `publish_inference_cache(token)` writes; rejection/restart calls
  `discard_inference_cache()`. No provisional record, notice or warning escapes a
  rejected pass.
- `publish` is best-effort: full disk/read-only/permission errors produce at most 16
  sanitized warnings plus an inspection placeholder, then discovery and task execution
  continue. No incomplete record/index entry is exposed; existing valid entries stay.
  Correctness errors (invalid output, denied operations, exhausted budgets, inconsistent
  inputs) stay fatal.
- Corruption/concurrent prune/crash/missing candidate are misses with bounded
  diagnostics. A stale result is never substituted for a failed invocation.
- Diagnostics: `omni_cache::inference` returns typed `CacheIoError`; the **host** owns and
  registers the `plugin_host` prefix (`omni_codes::prefixes!`) and maps store failures to
  `plugin_host.inference_cache_write_failed`, `.record_corrupt`,
  `.pruned_concurrently`. `docs/patterns/diagnostic-prefixes.md` is updated; the
  ownership test covers it.

## 6. P07 steps and checks

1. **Store + accounting.** `omni_cache::inference` over R08; typed header/body API;
   header/index/body layout; atomic publish; refs/deps; global/per-scope prune;
   `BudgetLedger::{charge_host_work,retain_bytes,release_bytes}` and `max_memory_bytes`;
   `plugin_host` prefix in the host. Tests: atomicity, content-hash/record-id verification,
   corrupt/oversized, stale staging, concurrent publish/prune, global caps/stale scopes,
   bounded reads, memory charge, task cache untouched.
2. **Identity encoder.** `ArtifactIdentity::from_captured`; limits/budget/input-limits/
   permissions/host-build/claim-compat/authorized-claim-view/service-snapshot fields;
   canonical encoder + tags; replace P06's JSON fingerprint. Tests: golden vectors; order
   neutrality; artifact/options/limits/permissions/grants/authorization/claim-view/
   producer/state changes move the key; batch/registration/completion/evidence changes do
   not; assigned-root changes move the key.
3. **Record codec + evidence.** Typed record/header/evidence, strict decoding,
   `InferenceInputs`. Tests: round trip, unknown/format/host-impl rejection, missing/
   changed/membership/created/deleted, input-service absence, size/count bounds.
4. **Inference hit path.** Per-root lookup/validate/restore, shared accumulator, identity
   conflict check, provisional records. Tests: mixed hit/live, independent invalidation,
   changed partitions, shared evidence, reduced limits, negative-query invalidation, no
   fuel charge, identical dispositions/claims.
5. **Filter, resolution and singleton hit paths.** Authorized/narrowed index snapshot,
   catalog snapshot, `extra_inputs` restore, dependency/state restore. Tests: stage
   transaction equivalence, narrowed index change, filter disposition, edge restoration.
6. **Publication and failure policy.** Token, publish/discard, bounded warnings, notice
   dedup/aggregate counts, rejected-pass invisibility, corruption/concurrent prune/crash,
   task-cache golden keys and remote protocol unchanged. **C19 raw-hook reuse:** two
   passes with identical plugin/options/observed inputs and only activation
   `defaults.tasks.cache.enabled` changed reuse the raw inference record; composition and
   inspection refresh; an inferred task with no higher-tier opinion changes enablement,
   while a plugin-emitted `false` stays masked; an authored `replace` masking the
   defaults change does not independently invalidate that task's semantic contribution.
   Benchmark lookup+validation overhead against a cold run (measurement, calibration
   deferred to P15).

Acceptance map: mixed hit/live; changed partitions; shared evidence; independent
invalidation; negative-query invalidation; reduced limits per 17.5; corruption,
concurrent prune, crash recovery; task cache/remote untouched.

---

# P08 design

## P08.1 Pipeline wiring into `Context` (base now has P04.2 + P04.5)

- `Context` stores `Option<Arc<dyn DiscoveryWiring>>` where the trait is object-safe,
  `Send + Sync`, and runs the pass against a concrete `DiscoveryRuntime` (registry, host
  config, cache/input services, permission profile). The P04 lowering/composition are
  concrete functions (`lower_activation`, `compose_activations`, `compose_project`,
  `apply_activation_defaults`, `apply_files`), not a trait object. Existing
  `Debug`/`PartialEq` derives are replaced by manual impls that print/compare a
  documented static subset and explicitly ignore runtime wiring (a test pins this).
- Refactor `ProjectConfigLoader` per RFC 13.4 to expose layer loading and closure/path
  resolution without behavior change.
- Pass order: explicit layers → eligibility → filter/inference → freeze → dependency
  resolution → P04.5 composition + apply/defaults + ordered precedence → alias/task
  inheritance → edges/root-reference lowering → validation → observation → final
  revalidation → publish.
- Apply replay (`apply_files`) reads workspace-selected apply layers through the tracked
  input path, not a raw `FsReadAsync`; its bytes are recorded in the pass's captured
  evidence so a mutation during the pass rejects. This is part of P08.2's bootstrap
  capture, not a separate untracked read.
- Eligibility uses `ProjectInferenceConfiguration` and the P05 root index. No marker hit
  and no inference-enabled activation means no dispatch; registered singleton/static
  checks still run.
- Retain `StoredClaim`s and `CommittedGraph.edges` in the loaded result (`RetainedDiscovery`)
  for P08.5 and P10/P11; claims are already bounded by `MaxClaimsTotal`.
- Tests: zero-plugin parity for finalized projects/tasks, diagnostics, **task-cache
  golden keys at P08.1's commit** and host metrics (no graph/negotiation/dispatch);
  shuffled registration/loading with the same activation list is identical; a different
  activation list follows ordered precedence; mock discover → plan → run. P08.3 moves
  those goldens again when it adds the origin leaf; the two commits state that order.
- P04.2 lowering and P04.5 composition are present at `64b02a86`; P08.1 calls them
  directly. P04.2's `ContributionLowering` trait remains a seam but is not required by
  the pass.

## P08.2 Bootstrap capture and final revalidation

- Capture the bytes actually loaded for the workspace config, every explicit project
  layer, every **apply-file layer read during composition**, and every layer supplying
  activation, selection, options or permission ceilings. Do not re-read mutable paths for
  execution.
- Use `InputView::{track_loaded_file, validate_evidence, observation}` and a command-scoped
  `InputBudget` shared across attempts. Bootstrap/config reads that happen before the view
  exists are hashed from the exact bytes and inserted with `track_loaded_file`.
- **Containment fails closed for hook reads:** where `InputView::open` returns
  `ContainmentUnsupported`, plugin discovery that needs reads fails with
  `input_view.containment_unsupported`; no uncontained plugin read path is added. The
  digest-only capture is limited to host-owned bootstrap config/layer bytes, and the
  final bootstrap revalidation on those platforms uses that host-owned digest path
  explicitly (it never falls back for hook evidence).
- After observation, revalidate. Detected change rejects by default (`InputsChanged`,
  `input_view` diagnostics): no tasks, notices or publication. `max_restarts` defaults to
  0; a bounded restart implementation is test-only. Each attempt gets a fresh host/view/
  state but shares one command-scoped `BudgetLedger` **and** `InputBudget`, so attempts/
  work/reads are never refunded. Retry only detected concurrent changes.
- Tests: mutation during reads, cache-hit validation and finalization; creation/deletion
  of previously missing files; marker/membership changes; default rejection; one-mutation
  restart success (test-only); repeated-mutation exhaustion; cancellation; fresh
  per-attempt state but non-refunded budgets/reads.

## P08.3 Inferred-task identity and cache fallback

- `TaskKey` stays `(project, task)`; activation never enters `TaskKey`, selectors or
  labels. P04.2/P04.3 qualification is **mandatory**: two activations' same local name
  must produce distinct canonical task names; a residual `TaskMap` collision is a hard
  planning error (C20), never silently resolved by origin. The P08 package's wording that
  “structured task identity gains the originating activation” is realized as the
  cache-key origin leaf plus activation-qualified canonical names, not as a `TaskKey`
  change (which would break `docs/patterns/task-identity.md`); the PR records this
  reconciliation.
- Add `TaskOrigin::{Explicit, Plugin { activation: String }}` in `omni_types` (so
  `omni_collector` does not depend on `omni_plugin`), plus a borrowed, `Copy`
  `TaskOriginRef<'a> { Explicit, Plugin(&'a str) }` for the digest path. The owned type
  is for APIs/storage; the borrowed type is the cache-key input.
- `ProjectTaskInfo` and `TaskExecutionInfo` are `Copy` today; keep them `Copy` by adding
  `origin: TaskOriginRef<'a>` (not an owned `String`). `HashInput` carries the same
  borrowed origin. Every key constructor receives it non-optionally: `HashInput`,
  `ProjectTaskInfo`, `TaskExecutionInfo` (the struct the hybrid store/prune consumes),
  `CacheInfo` construction sites, `ProjectHasher`, hybrid lookup/prune,
  dry-run/CacheManager. Store/prune reconstruct the origin from the current loaded
  project data, never from cache metadata. `NewCacheInfo`, the Yoke helpers and test
  constructors keep compiling because the added field is `Copy`.
- New versioned key leaf `BLAKE3(b"omni.task-origin\0\x01" || origin)` inserted by the
  collector. `TaskOrigin` is **not** serialized into `CacheInfo`, cache artifacts or
  remote metadata; `TaskExecutionInfo` may carry it in memory but its serialized form and
  the remote protocol are unchanged.
- Lowering preserves origin; inferred tasks without a higher-tier enablement opinion get
  the host fallback `false` (uncached); `cache.enabled: false` disables lookup and
  persistence.
- Bump `CACHE_KEY_VERSION`, move collector/e2e goldens, ship a `feat!`/`fix!` commit and
  release note. Full `cache-keys.md` rehearsal: audit all constructors; batch with other
  unreleased key changes; `cache-cross-version.e2e.spec.ts` with `OMNI_TEST_BASELINE_BIN`/
  `OMNI_TEST_EXPECT_COLD_START`; fake-remote “no request under the old key”;
  `omni cache prune --stale --dry-run`; rollback by binary.
- Tests: same local name from two activations differs; alias resolved to canonical before
  the key; ambiguous alias fails before the key; changed semantics miss; sibling-only
  manifest edit does not move an unrelated task; presentation-only change does not move;
  artifact change with identical semantics keeps the key; `cache.key.defaults: false`
  cannot disable semantic invalidation. **C19:** a defaults-only enablement change moves
  the task's effective enablement/eligibility and deciding source, **not** its task cache
  key (F06.3 excludes enablement from the semantic digest); a previously written entry is
  not restored while disabled, and a task newly enabled may reuse an entry created while
  enabled. A plugin-emitted `false` masks the defaults change (enablement stays false);
  an authored `replace` masking it leaves that task's semantic contribution and key
  unchanged.

## P08.4 Publication gating and rejected-pass invisibility

- The host exposes a pass result with provisional notices, cache records and warnings.
  `Context` consumes it only after final revalidation; on rejection/restart all of it is
  dropped. Stage commits stay private; no notice reaches the user or MCP before
  acceptance.
- `accept_pass()` is the only producer of the publish token; `publish_inference_cache`
  takes the token. Tests: rejected pass writes/leaks nothing; restart discards; write
  failure warns only; accepted pass publishes after revalidation; existing entries stay.

## P08.5 Impact relation over retained claims

- The current base has no project-impact selection (`ScmAffectedFilter` is path-based).
  P08.5 defines the relation and its planner input; P10.7/P11.5 consume it.
- `omni_plugin_host::impact::ImpactRelation` is built from `RetainedDiscovery`
  (`StoredClaim`s + `CommittedGraph.edges`). It uses
  `PackageDependency { resolution: Workspace { project_root } }` claims only when no
  project edge already connects the pair (RFC “no project edge”), plus project edges.
  Transitive, cycle-safe fixed point; never used for scheduling or cycle validation.
- API:
    ```rust
    pub struct ImpactQuery {
        pub changed: BTreeSet<ProjectRootId>,
        pub changed_shared_roots: BTreeSet<WorkspacePath>, // workspace manifests/lockfiles
        pub selected: BTreeSet<ProjectRootId>,
        pub excluded: BTreeSet<ProjectRootId>,
    }
    pub fn impacted(&self, query: &ImpactQuery) -> Result<BTreeSet<ProjectRootId>, ImpactError>;
    ```
    A shared workspace manifest/lockfile change selects every selected member. Conservative
    fallback: if excluded-root evidence cannot be established, include selected projects
    related to any excluded root; if even that cannot be computed, fail with an actionable
    diagnostic.
- Planner input: a plain `BTreeSet<ProjectRootId>` parameter on the affected-selection
  entry point in `omni_execution_plan` (no host dependency); adapters build it from
  `RetainedDiscovery`. The relation lands now; adapter wiring lands with P10.7/P11.5.
- Fixtures: direct, transitive dev chain, cycle, excluded `lib` between selected projects,
  excluded chain, explicit-only target, full workspace with nothing excluded, shared
  manifest/lockfile change.

---

# Risks and guards

| Risk                                               | Guard                                                                                         |
| -------------------------------------------------- | --------------------------------------------------------------------------------------------- |
| Wrong hit after same-size edit/preserved timestamp | content digest/kind/membership evidence; never mtime/size                                     |
| Batch/registration order changes a key             | encoder excludes both; shuffle/golden tests                                                   |
| Cached result bypasses reduced permissions/limits  | permission/limits/input-limits/budget config in identity; restored output revalidated         |
| Hook branches on limits                            | `Envelope.limits` in identity                                                                 |
| Hook branches on claim authorization               | assigned-root/authorized-view digest in identity                                              |
| State of another root changes output               | full `StateSnapshot` in identity                                                              |
| Incomplete record visible                          | record-id includes header+body, hashes verified, record-then-index, sentinel, corruption=miss |
| Rejected pass leaks notices/entries                | provisional state + publish token; P08 tests                                                  |
| Full disk breaks discovery                         | best-effort writes + bounded warnings; graph accepted                                         |
| `.inference` grows unbounded                       | per-scope + global caps, stale-scope reclamation, refs/deps cleanup                           |
| Restart multiplies budgets/reads                   | shared `BudgetLedger` + `InputBudget`; pinned test                                            |
| Task cache/remote accidentally changed             | no task-cache storage edits; separate namespace; origin collector-only; golden/remote tests   |
| P08.3 pre-release key change                       | origin leaf + re-pinned goldens; `CACHE_KEY_VERSION` stays 1                                  |
| Artifact bytes differ under same identity          | private `from_captured`; no digest-only constructor                                           |
| Uncontained plugin reads                           | hook reads fail closed without F10                                                            |
| P08.1 built on an unmoved P04 base                 | rebased to `64b02a86`; P04 commits retained until #237 merges, then retarget to `main`        |

# Verification (foreground, at integration)

- `cargo test -p omni_plugin_host -p omni_cache -p omni_input_view`
- `cargo test -p omni_context -p omni_collector -p omni_task_context -p omni_task_executor`
- `cargo test -p omni_execution_plan` (P08.5 adapter), `omni-tests` (cross-version)
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo fmt --all --check`
- cache-keys rehearsal (`OMNI_TEST_BASELINE_BIN`, `OMNI_TEST_EXPECT_COLD_START=1`,
  cross-version e2e, fake remote, prune dry-run)
- workspace checks from `CONTRIBUTING.md`; generated docs regenerated, never hand-edited.
- `CARGO_TARGET_DIR=/home/rencedm112/.cache/omni-target-p07`.

# Undo

P07: remove the store from the composition root; `.inference` is dot-prefixed and
deletable; task cache untouched. P08: revert wiring commits; zero-plugin behavior is
parity-tested. P08.3: revert the binary; pre-release, `CACHE_KEY_VERSION` did not move.

# Open questions / assumptions

1. **P04 base** — rebased to `64b02a86` (PR #237). Keep the P04 commits until #237
   merges; retarget the P07/P08 PR to `main` afterwards. P08 can start after P07.
2. **Artifact source** — P09/P10 call `ArtifactIdentity::from_captured` with executed
   bytes; until then activations without one are live-only.
3. **Cache enablement** — P07 is opt-in (no store = off); P08.1 supplies a local store by
   default once wired, with an opt-out. Before P10/P11 no handlers exist, so production
   behavior is unchanged.
4. **Containment** — hook reads require F10; bootstrap config/layer capture may use the
   host-owned digest path. If maintainers want a capability-authorized uncontained mode,
   that is a separate design.
5. **P08.5 call site** — relation + planner input land now; adapter conversion and
   selection wiring land with P10.7/P11.5.

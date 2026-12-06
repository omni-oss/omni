# P08 completion build plan (implemented, awaiting final review)

**Baseline:** `origin/main` at `2f9e19bf` (PR #238: P07 inference cache + partial P08).
**Status:** implemented in this checkout, uncommitted; awaiting final review. Slices 1
to 5 passed independent review; Slice 6 and the final reviews are pending. Slice 7 and the blocking
findings of the later review rounds are recorded in the Slice 7 section; the final
review and the verification list are not yet recorded. No commit exists yet.

**Slice map**

| Slice | Scope                                                        | Status      |
| ----- | ------------------------------------------------------------ | ----------- |
| 1     | P08.2 input-view budget, cancellation waker, `input_view.*`  | implemented |
| 2     | P08.2 restart loop, command ledger, cancellation in the pass | implemented |
| 3     | P08.2 bootstrap/apply/defaults, structured causes            | implemented |
| 4     | P08.1 retained discovery and metrics                         | implemented |
| 5     | P08.4 prepare/commit publication                             | implemented |
| 6     | P08.1 production builder, e2e and parity                     | implemented |
| 7     | Docs, status, cache-key audit, final review fixes            | implemented |

## Goal

Close every remaining P08 deferral in one pull request without redoing P07, P08.3 or
P08.5. The end state is:

- the pass is composed per root, with root-keyed defaults/applied layers;
- retained claims/edges are exposed from the accepted pass for affected selection;
- the inference overhead and cold/warm task-cache behavior are pinned by tests and a
  benchmark guard;
- a production composition root exists outside tests and is proven with a mock plugin;
- bootstrap capture covers the workspace config and every layer that supplies
  activation, selection, options or permission ceilings;
- a command-scoped `InputBudget` and a real cancellation handle are threaded through
  reads, cache-hit validation and finalization;
- a bounded, default-off restart loop shares one command-scoped `BudgetLedger` and
  `InputBudget` across attempts;
- `input_view.*` failures and accepted cache warnings/notices are structured;
- publication happens only after later Context validation (prepare/commit);
- the P07-P08 build plan and P08 acceptance notes record the closed items.

**Not in scope:** remote inference caching, task-cache storage/remote protocol changes,
`omni migration`, caching `observe`, P10/P11 ecosystem adapters, P12 CLI/MCP
presentation. P10/P11/P12 consumers are named at the end.

## What is already done and must not be redone

- P07 store/identity/hit path/publication token.
- P08.1 partial: inferred-only/fileless and explicit `Extend` roots run through one host
  pass; explicit names/tasks survive; virtual roots survive `reload`; empty registry
  matches the no-plugin path.
- P08.2 partial: F10 observation/track/evidence APIs, `InputViewEvidence`, bootstrap
  bytes from the loader, declared input scopes, per-pass fresh views and final rejection.
- P08.3 task-origin cache leaf (`omni.task-origin\0\x01`) and propagation.
- P08.4 partial: publication after final revalidation, discarding on rejection.
- P08.5 `ImpactRelation`, `ImpactQuery`, planner input shape.

## Current gaps this plan closes

| Area                  | Gap                                                                                                                                                                    |
| --------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| P08.1 composition     | `defaults`/`applied` are keyed by activation only and cloned into every root; no overlap test; apply files are not wired from workspace config through a tracked read. |
| P08.1 retained data   | `RetainedDiscovery` does not exist; `StoredClaim`s and `CommittedGraph.edges` die with `Host`.                                                                         |
| P08.1 metrics/parity  | no warm/cold dispatch or cache-hit counters; no deterministic overhead/task-cache guard; no production e2e.                                                            |
| P08.1 production root | only a low-level public `with_plugin_discovery`; no callable production builder for workspace-configured registry + disk inference store + discovery + loader.         |
| P08.2 restart         | restart loop removed; no command-scoped `InputBudget`; no shared `BudgetLedger`; no exhaustion/fresh-state tests.                                                      |
| P08.2 cancellation    | pass uses `NeverCancelled`; `InputViewEvidence` invents a fresh `Cancellation` per read/validation; no notification waker.                                             |
| P08.2 diagnostics     | `input_view.*` errors are stringified into `workspace.plugin_discovery`; composition/apply/defaults errors are also strings.                                           |
| P08.2 bootstrap       | apply-file bytes and workspace plugin activation/selection/options/defaults are not captured as pass inputs; permission/input limits are not wired.                    |
| P08.2 membership      | directory membership is never observed, so create/delete membership tests cannot pass.                                                                                 |
| P08.2 mutation tests  | no cache-hit-validation/finalization create-delete-membership matrix.                                                                                                  |
| P08.4 publication     | `accept_pass`/publish happens before `ProjectDataExtractor` + `ExtractedDataValidator`; later alias/edge/task validation can fail after publication.                   |
| P08.4 notices         | accepted cache warnings/notices are not exposed; no dedup/count; no structured keys.                                                                                   |

## Design decisions

### 1. Root-keyed composition

Introduce a per-pass, per-root composition input:

```rust
pub struct RootComposition {
    pub defaults: BTreeMap<String, ActivationDefaults>,
    pub applied: BTreeMap<String, Vec<LoadedLayer>>,
}
pub type RootCompositionMap = BTreeMap<omni_plugin::ProjectRootId, RootComposition>;
```

`compose_project` still receives only the entry for its own root. A root never
falls back to another root's entry. The long-lived runtime stores only the unfiltered
adapter registrations and command-scoped state (inference store, budgets, cancellation,
canonical root). The configured `HostRegistry`, the `HostConfig` (including its identity
inputs) and the per-root compositions are rebuilt per load from the live
`self.workspace.plugins` and `self.workspace_source.0` (design 7), so `Context::reload()`
observes edits to enabled entries, `id` aliases, `options`, `dependency_bindings`,
permission ceilings and input limits. `Context::reload` clones the runtime
(`crates/omni_context/src/context.rs:292`), so anything workspace-derived must not be
stored on it.

Workspace `defaults` are global per activation; `apply` selections are one list per
activation. Root variation comes from aliases/allowlists, root-local task eligibility,
and `@project` resolution inside the same applied file. The test therefore uses a
test-only `RootCompositionMap` fixture for distinct per-root maps **and** a production
path where one applied file patches parent and child roots with different eligible task
sets; neither root may see the other's normalized layer. A root with no composition
entry gets no defaults/applied and must not fall back.

Applied files are loaded through the pass `InputView` (a `BaseFsReadAsync` adapter over
`InputViewEvidence::read_workspace_file`), not a raw `FsReadAsync`, so their bytes are
view evidence and final revalidation covers them. Apply reads are host-owned: they are
recorded in the global view evidence, not attributed to whatever plugin invocation was
current.

Order preserved exactly as the existing P04.5/P07 pipeline:

1. lower each activation's contribution;
2. insert that activation's `defaults` into its tier position;
3. replay that activation's `apply` layers in declared order over it;
4. compose activations in activation-list order (whole-value, last present);
5. replay explicit base/concrete layers above the composed layer;
6. finalize tasks, aliases, extensions, edges and validation.

### 2. Command-scoped input budget

Add `omni_input_view::InputBudget` with explicit limits and cumulative counters:

```rust
pub struct InputBudget { /* limits + used + charged bootstrap files */ }
impl InputBudget {
    pub fn new(limits: InputLimits) -> Self;
    pub fn usage(&self) -> InputBudgetUsage;
}
```

`InputViewOptions` gains `budget: Option<Arc<InputBudget>>`. Every `read`/`exists`/`list`,
`revalidate`, `validate_evidence`, `track_loaded_file`, `track_observation` and
`track_evidence` charges the shared budget in addition to its per-operation meter. A
repeated `track_loaded_file` of the same path and digest is charged once, so replaying
the immutable bootstrap capture into a fresh attempt does not multiply its bytes.

The command budget has a distinct `InputError::CommandBudget(BudgetKind)` with stable
code `input_view.command_budget_exhausted`; per-view limits keep
`input_view.budget_exceeded`. `InputViewEvidence` maps the former to
`InputValidationError::Budget` and the host turns it into `StageError::BudgetExhausted`,
never a cache miss. Tests cover a shared budget across two views/attempts, bootstrap and
evidence tracking, and revalidation exhaustion after reads fit.

### 3. Command-scoped host budget and bounded restart

Add `Host::start_with_budget(registry, config, cancellation, Arc<Mutex<BudgetLedger>>)`;
`Host::start` keeps its current signature and creates its own ledger.

Extract the limit resolution in `Host::start` (`crates/omni_plugin_host/src/host.rs:184-191`)
into one shared resolver, `resolve_budget_config(&HostConfig) -> BudgetConfig`, where
`config.limits` (`MaxHookAttempts`, `MaxSplitDepth`) overrides `config.budgets`. Both
`Host::start` and the runtime's ledger construction call it, so the shared
`BudgetLedger` never sees the raw fallback values. A test asserts that a configured
contract limit caps the shared ledger the same way it caps a fresh `Host::start`.

`PluginDiscoveryRuntime` owns one `Arc<Mutex<BudgetLedger>>` and one
`Arc<InputBudget>` for the command (created from the resolved `BudgetConfig` and the
resolved `InputLimits`). `Context::reload()` keeps the runtime, so multiple loads in one command
share both budgets. `max_restarts: u32` defaults to `0`; only a `#[cfg(test)]
pub(crate)` builder sets it above zero.

Each attempt gets a fresh `InputViewEvidence` (replaying the immutable bootstrap
capture), fresh `Host` sharing the command ledger, fresh dispositions/notices/provisional
records. Only `InputsChanged` retries. Plugin errors, denials, malformed output, budget
exhaustion and cancellation stay fatal.

**Restart scope:** the attempt loop runs around the host pass, not around workspace
config parsing or root discovery. A workspace-config/explicit-layer mutation is detected
and exhausts the current load; recovery for those is `Context::reload()`, which re-reads
the workspace and reruns discovery. Pass-time reads (markers, apply files, membership)
can recover on a retry because the fresh view reads the new bytes. Both cases are tested:
one-mutation marker/apply success, and one-mutation bootstrap exhaustion followed by a
successful `reload()`.

Exhaustion reuses the existing `ContextErrorInner::InputsChanged` variant with an added
`attempts: u32` field; no duplicate `workspace.inputs_changed` code is registered.

### 4. Cancellation

Extend `omni_input_view::Cancellation` with an `AtomicWaker` (or equivalent) so it can
provide `async fn cancelled()`. Add `omni_context::plugin_discovery::DiscoveryCancellation`,
which wraps that handle and implements `omni_plugin::Cancellation`:

- `cancel()` stores the flag and wakes the waker;
- `is_cancelled()` is cheap;
- `cancelled()` resolves promptly when cancelled and never busy-polls.

`PluginDiscoveryRuntime` creates one handle per command and exposes `cancellation()`;
`ProductionDiscoveryOptions` can accept an external handle. The pass passes it to
`Host::start` and `InputViewEvidence`; reads, marker/apply capture, cache-hit validation
and finalization observe the same handle. `InputError::Cancelled` maps to
`ProjectDiscoveryError { kind: ErrorKind::Cancelled }`; the host also classifies a
handler-returned `ErrorKind::Cancelled` as `StageError::Cancelled` even if it loses the
`cancellable` race. Context maps cancellation to a typed
`workspace.plugin_discovery_cancelled` error (stable code).

Tests cancel during a chunked read, during cache-hit validation (a test
`InferenceInputs` wrapper cancels after `validate_evidence`), and at finalization.

### 5. Directory membership and marker capture

`InputViewEvidence` gains `observe_membership(dir)` using `InputView::list`, charged to
the shared budget. The pass calls it for every candidate root directory and every
marker's parent directory, recording `Observation::Dir` in the view evidence (and in the
current activation/hook/root evidence when one is active). Final revalidation then
detects created/deleted entries and membership changes. Cached records that carry a
`Dir` observation are validated the same way; a changed membership makes the record a
miss rather than a hit.

This is host-owned membership capture. A full plugin `IndexView` over `InputView` is
not required by P08.2 and remains with the adapter/index work; filter-stage index use is
unchanged.

### 6. Prepare/commit publication

Split the pass result from publication:

```rust
pub struct PreparedDiscovery {
    projects: Vec<FinalizedProject>,
    retained: RetainedDiscovery,
    publication: Option<DiscoveryPublication>, // Host + PublishToken
}
impl PreparedDiscovery {
    pub async fn commit(mut self) -> Result<CommittedDiscovery, ContextError>;
}
pub struct CommittedDiscovery { pub retained: RetainedDiscovery }
```

`inferred_projects` returns `PreparedDiscovery` and never publishes. `commit()` consumes
it, calls `publish_inference_cache(token)` (async), merges publication warnings into
`RetainedDiscovery`, and returns it. `Drop` for a not-committed value calls the host's
`discard_inference_cache`, which releases `provisional_bytes` and clears notices; a
budget-balance test covers the rejected-after-`accept_pass` path.

Commit points:

- `into_loaded_impl` with `LoadEnvironment::Normal`: only after
  `ProjectDataExtractor::extract_all` and `ExtractedDataValidator::validate` succeed;
- `load_project_config_entries`: at the end of the entry pipeline, which has no later
  Context validation; its caller `load_project_configurations` inherits that boundary;
- `finalized_projects_for_parity`: at the end of the test helper.

`into_loaded_for_cache_prune` and `into_loaded_definitions_only` use a `PublicationMode::ReadOnly`
passed through `into_loaded_impl`: they never publish, and drop the prepared value. A
test asserts `cache prune` writes no `.inference` records.

This keeps the rejected-pass guarantee: no tasks, no publication, no leaked notices, no
stale fallback. Existing valid cache entries are untouched.

### 7. Production composition root

Add a public, non-test API:

```rust
pub struct ProductionDiscoveryOptions {
    pub enable_inference_cache: bool,
    pub input_limits: Option<InputLimits>,
    pub cancellation: Option<Arc<DiscoveryCancellation>>,
}

impl<TSys: ContextSys> Context<TSys> {
    pub fn with_production_plugin_discovery(
        self,
        registrations: impl IntoIterator<Item = ActivationRegistration>,
        config: HostConfig,
        options: ProductionDiscoveryOptions,
    ) -> Result<Self, ContextError>;
}
```

Because `Context::reload` clones `plugin_discovery`
(`crates/omni_context/src/context.rs:292`) and the pass reads `&self.registry` /
`self.config` (`crates/omni_context/src/plugin_discovery.rs:435-438`), the builder must
not bake any workspace-derived value into the runtime. The runtime keeps the unfiltered
adapter `registrations`, the already-open inference store/`InferenceRuntime`, the
canonical root, the command budgets and the cancellation handle. Everything else is
built per load:

```rust
pub struct WorkspaceLoadInputs {
    pub registry: HostRegistry,                 // configured from live workspace.plugins
    pub config: HostConfig,                     // identity + input limits from live workspace
    pub defaults: BTreeMap<String, ActivationDefaults>,
    pub applied: BTreeMap<String, Vec<LoadedLayer>>,
    pub compositions: RootCompositionMap,
    pub scopes: BTreeMap<String, Vec<omni_plugin::InputScope>>,
}
```

`Context::workspace_load_inputs(&runtime)` runs on every load (including after
`reload()`), from the freshly parsed `self.workspace` and `self.workspace_source.0`:

- configures the `HostRegistry` from `workspace.plugins`: enabled effective ids, explicit
  `id` aliases, `modules.project_discovery.options`, `dependency_bindings`; disabled
  entries omit their registration; an entry without a matching registration is skipped
  with a structured warning (P10/P11 absence), never silently run; malformed entries are
  typed `workspace.plugin_composition` errors. Rebuilding clones each stored
  registration and re-applies id/options/bindings/enabled through
  `ActivationRegistration` builders; add an effective-id setter in `activation.rs` so a
  workspace `id` alias is re-applied without re-registering the adapter.
- recomputes `HostConfig.identity` from the live canonical workspace inputs: the
  permission profile (containment/capabilities) and the resolved `InputLimits` are
  encoded into the inference fingerprint
  (`crates/omni_plugin_host/src/identity.rs:390-395,467-470`), so tightening a permission
  ceiling after `reload()` moves identity and no old-scope record is reused. `support`,
  `limits`, `budgets` and `batches` still come from the caller's `HostConfig`. An
  explicit `ProductionDiscoveryOptions::input_limits` pins the value; otherwise it is
  resolved from the live workspace containment config on every load. Task cache keys are
  unaffected.
- recomputes derived `InputScope`s from each configured registration's declared
  `module.discovery.inputs`.

The builder then:

- accepts the adapter registrations and stores them unfiltered on the runtime; it does
  not configure or filter them with the workspace once.
- canonicalizes `self.root_dir` once with `self.sys.fs_canonicalize`; uses that for the
  view root and `CacheScope::from_canonical_root` (the scope constructor does not
  canonicalize). The canonical root is path-stable across `reload`, so the open store
  and scope stay valid.
- opens `DiskInferenceCache` at `self.cache_dir` (`<cache_dir>/.inference/v1`,
  dot-prefixed, deletable) using `DiskInferenceCache::new` so building stays sync, and
  builds the `InferenceRuntime` with the caller's limits.
- opens the pass view at load time, preserving the existing `ContainmentUnsupported`
  live-only fallback (macOS); the builder never opens a view.

Tests: an empty registry and a reload after editing `workspace.plugins` must reflect the
edit on the next load (disable a plugin, add an `id` alias, change an `option`, change a
`dependency_binding`), and a reload that tightens containment/capabilities must move
inference identity and miss old-scope records.

`with_plugin_discovery` remains for tests/adapters but is documented as low-level; the
production builder is the supported entry point.

### 8. Retained data and structured diagnostics

`RetainedDiscovery` is built from the accepted pass and publication:

```rust
pub struct RetainedDiscovery {
    pub claims: Vec<StoredClaim>,
    pub edges: BTreeMap<ProjectRootId, BTreeSet<ProjectRootId>>,
    pub diagnostics: DiscoveryDiagnostics,
    pub metrics: HostMetrics,
}
impl RetainedDiscovery {
    pub fn impact_relation(&self, roots: &BTreeSet<ProjectRootId>) -> ImpactRelation;
}

pub struct DiscoveryDiagnostics {
    pub items: Vec<DiscoveryDiagnostic>,
    pub omitted: u64, // bounded overflow
}

pub struct DiscoveryDiagnostic {
    pub code: String,                 // stable key, e.g. "input_view.denied"
    pub severity: omni_plugin::NoticeSeverity,
    pub message: String,
    pub activation: Option<String>,
    pub hook: Option<String>,
    pub root: Option<ProjectRootId>,
    pub path: Option<omni_plugin::WorkspacePath>,
    pub count: u32,                   // exact-duplicate aggregation
}
```

Cache warnings gain optional `activation`, `hook`, `root` attribution; host notices map
with their activation/stage. Exact duplicates (same code/severity/message/attribution)
increment `count`; different codes/paths stay distinct. Overflow is bounded and counted.

`LoadedContext` exposes `retained_discovery() -> Option<&RetainedDiscovery>` and
`discovery_diagnostics() -> Option<&DiscoveryDiagnostics>`. P10.7/P11.5 build the
planner's `BTreeSet<ProjectRootId>` from it; P12 renders diagnostics.

**Structured error paths:**

- Direct host-owned view failures (bootstrap replay, marker/apply observation, final
  revalidation, view open) use `ContextErrorInner::InputView(#[from] InputError)` with
  `#[diagnostic(delegate)]`, preserving `input_view.*`.
- Plugin-facing reads still cross the frozen P01 `ProjectDiscoveryError` DTO. The DTO
  has `kind`/`path` but no code field, so `InputViewEvidence` records a bounded,
  per-invocation side channel of typed `InputFailure { activation, hook, root, code,
  path, message }`. When the pass fails, `plugin_discovery` attaches these as
  `DiscoveryDiagnostic`s to a typed `PluginDiscovery` error. The outer code stays
  `workspace.plugin_discovery`; the cause list carries `input_view.denied` etc. with
  paths, not a single stringified message.
- `PluginDiscovery` becomes a typed payload with `stage`, `activation`, `hook`, `root`,
  `path`, `message` and `causes: Vec<DiscoveryDiagnostic>`.
- `parse_defaults`, `ApplyError` and composition failures get typed Context variants
  (`workspace.invalid_plugin_defaults`, `workspace.plugin_apply`,
  `workspace.plugin_composition`) carrying activation/root/path instead of a bare
  `String`.
- `InputError` inside `ApplyError::Load` is preserved as the typed source where the
  error shape allows it; otherwise its code/path flows through the apply diagnostic.

No duplicate diagnostic codes are registered; positive catalog tests cover each new
`workspace.*`/`input_view.*` code.

### 9. Metrics and parity guard

Add `HostMetrics` cache counters (`inference_lookups`, `inference_hits`,
`inference_misses`) and expose them through `RetainedDiscovery`. Use `dispatches == 0`
plus the host budget snapshot for "no plugin fuel/time charged" (a dispatch is the only
way plugin work starts). Deterministic guards:

- cold mock pass: `inference_hits == 0`, `inference_misses > 0`, `dispatches > 0`;
- warm rerun with the same captured inputs and cache: `inference_hits > 0`,
  `dispatches == 0`, no plugin work/attempt consumed;
- zero-plugin production runtime: no view/pass/revalidation at all (short-circuit on
  `registry.is_empty()`), `graph_builds == 0`, `negotiations == 0`, `dispatches == 0`,
  and both static and mutated-input behavior equal the no-runtime baseline;
- cold and warm task digests are equal; a cache-enabled mock task runs once across cold
  and warm, while a default-uncached inferred task runs again with the same digest.

The `<1 ms` target is a **benchmark guard**, not a measurement-only result:
`omni_bench/benches/plugin_inference.rs` runs the warm hit path against
`MemoryInferenceCache` with a fixed encoded `InferenceRecord`, measures a min-of-N warm
lookup, record decode, target check and evidence validation,
and the bench target (`harness = false`) exits non-zero via an explicit assertion if the calibrated bound exceeds 1 ms. The deterministic counters
above pin the work bound; the bench pins the latency. The bench is listed in the
verification commands.

## Slices (each independently reviewed before the next)

### Slice 1: Input-view budget, cancellation and tracked apply reads

**Files**

- `crates/omni_input_view/src/budget.rs` (new), `view.rs`, `view/revalidate.rs`,
  `cancel.rs`, `lib.rs`, `error.rs`, `Cargo.toml` (futures for the waker)
- `crates/omni_context/src/input_view_service.rs`
- `crates/omni_context/src/context.rs` (typed `InputView`/cancellation variants)
- every `InputViewOptions` construction site:
  `crates/omni_contained_read/src/reader.rs`, `crates/omni_bench/benches/input_view.rs`,
  `crates/omni_input_view/src/view/tests.rs`,
  `crates/omni_input_view/tests/allocation.rs`

**Changes**

- `InputBudget`, `InputViewOptions.budget`, all charges, command-budget error.
- Waker-backed `Cancellation::cancelled()`.
- `InputViewEvidence` shared cancellation and budget; `read_workspace_file`;
  `TrackedApplyRead` over `BaseFsReadAsync`; membership observation.
- Typed direct `InputError` Context variant; per-invocation input failure side channel.

**Tests**

- One budget shared by two view instances; the second attempt exhausts it; counters
  include reads, lists, revalidation, bootstrap/evidence tracking; identical bootstrap
  replay is charged once.
- Cancellation during a chunked read, during `revalidate`, and host dispatch aborts.
- Applying an `extends` closure through `TrackedApplyRead` records every file and a later
  revalidation sees a changed apply file.
- Apply reads do not add evidence to an unrelated activation/root bucket.
- `input_view.denied`/`symlink`/`containment_unsupported` survive to
  `omni_diagnostic::find(&ContextError)`; command budget maps to a fatal host budget
  error, not a miss.

**Acceptance:** existing view behavior is unchanged when no budget/cancellation is
supplied; all F10 and `omni_contained_read` tests pass.

### Slice 2: P08.2 restart, budgets and cancellation

**Files**

- `crates/omni_context/src/plugin_discovery.rs`
- `crates/omni_context/src/context.rs` (exhaustion `attempts`, cancellation error)
- `crates/omni_plugin_host/src/host.rs` (`start_with_budget`, metrics, handler
  cancellation/budget classification)

**Changes**

- Command-scoped host ledger + input budget on the runtime.
- Name the two cancellation sites to replace: the fresh `omni_input_view::Cancellation::new()`
  for final revalidation (`crates/omni_context/src/plugin_discovery.rs:508`) and
  `Arc::new(omni_plugin::NeverCancelled)` passed to `Host::start`
  (`crates/omni_context/src/plugin_discovery.rs:437`); both take the command handle.
- `max_restarts`, attempt loop, fresh per-attempt state, typed exhaustion.
- Cancellation checks around cache lookup, validation, composition/finalization and
  publication; no publication before commit.
- Restart scope documented: pass-time reads retry; bootstrap mutations exhaust and
  require `reload`.

**Tests**

- Default (`0` restarts) rejects on change.
- `max_restarts = 1` and a mutation-once marker/apply succeeds on attempt 2; the final
  project reflects the new bytes; notice count is one.
- `max_restarts = 2` and a mutate-every-attempt handler exhausts; the existing
  `workspace.inputs_changed` kind carries `attempts`; no publication.
- A one-time workspace-config mutation exhausts with retries; a subsequent `reload()`
  succeeds.
- Fresh per-attempt state: attempt 1's notice/claim/state is absent from attempt 2.
- Shared host ledger: attempt 1 spends most of the work/fuel and attempt 2 has only the
  remainder; no refund.
- Shared input budget: both attempts' reads are charged; no refund.
- Cancellation during read, cache-hit validation, and finalization returns
  `Cancelled`; no publication.

### Slice 3: P08.2 bootstrap, apply/defaults and structured diagnostics

**Files**

- `crates/omni_context/src/plugin_discovery.rs`
- `crates/omni_context/src/context.rs`
- `crates/omni_context/src/input_view_service.rs`
- `crates/omni_plugin_host/src/apply.rs` (only if the tracked adapter needs a seam)
- `crates/omni_plugin_host/src/lowering.rs` (helper for inferred keys, if needed)
- `crates/omni_plugin_host/src/defaults.rs` (only if typed errors are needed)

**Changes**

- Per-load `WorkspaceLoadInputs` (design 7): configured registry (enabled effective id,
  `id` alias, options, dependency bindings), `HostConfig`, input scopes, parsed defaults
  and apply selections with the declaring workspace config path, and the resulting
  `RootCompositionMap`; external entries without a determinable id are skipped (P09) or
  require an explicit `id` when defaults/apply is used.
- Per-root apply preparation: lower contributions to inferred task keys, run
  `apply_files` through the tracked reader, capture bytes, attach to `RootComposition`.
- Root-keyed `RootCompositionMap`; no cross-root fallback.
- Host-owned membership observation for candidate roots and marker parents.
- Typed `DiscoveryDiagnostic` / `PluginDiscovery` / apply/defaults/composition errors.

**Tests**

- Test-only `RootCompositionMap` with distinct per-root defaults/applied: no leak.
- Production path: one applied file patches parent and child roots with different
  eligible task sets; each normalized layer stays at its root; a root with no entry gets
  no defaults/applied.
- Order test: activation value -> defaults baseline -> apply override -> explicit
  override; authored `replace`/`append` operations survive.
- Mutating the workspace config or an explicit project/extends layer rejects with
  `workspace.inputs_changed` and exhausts any retries: both are read and frozen into the
  bootstrap/explicit-layer inputs before `inferred_projects`
  (`crates/omni_context/src/context.rs:636-707`), so a retry would replay the same stale
  bytes. Only a marker/apply-file/membership read performed inside the pass can recover
  on a retry; that distinction is asserted by the two tests above. Recovery for
  workspace/explicit-layer edits is `Context::reload()`.
- Finalization mutations: create a previously missing file, delete a previously present
  file, and change directory/marker membership each reject.
- Cache-hit validation mutations: a test `InferenceInputs` mutates after
  `validate_evidence` returns `Unchanged` (create/delete/membership/marker); the pass
  rejects before publication. A pre-validation stale record is a miss and reruns live.
- Diagnostics: direct view failure keeps its `input_view.*` code; plugin handler failure
  has typed fields and a cause list with `input_view.denied`; defaults/apply failures
  have typed activation/root/path.

**Acceptance:** every layer that supplies activation, selection, options, defaults or
permission ceilings is covered by final revalidation.

### Slice 4: P08.1 retained discovery and metrics

**Files**

- `crates/omni_plugin_host/src/host.rs` (metrics, cache warning attribution)
- `crates/omni_context/src/plugin_discovery.rs`
- `crates/omni_context/src/context.rs`
- `crates/omni_context/src/loaded_context.rs`

**Changes**

- `RetainedDiscovery`, `DiscoveryDiagnostics`, cache counters, attribution.
- `LoadedContext::retained_discovery()` / `discovery_diagnostics()`.
- `RetainedDiscovery::impact_relation`.

**Tests**

- Mock plugin emits a workspace package-dependency claim and a project edge; retained
  data matches the accepted pass and `ImpactRelation` includes expected dependents.
- Zero-plugin metrics are all zero and the production runtime short-circuits to the
  no-runtime baseline (static and mutated-input behavior).
- Cold/warm counter test; duplicate diagnostics aggregate counts, distinct codes stay
  distinct.

### Slice 5: P08.4 prepare/commit

**Files**

- `crates/omni_context/src/plugin_discovery.rs`
- `crates/omni_context/src/context.rs`
- `crates/omni_context/src/loaded_context.rs`

**Changes**

- `PreparedDiscovery`/`DiscoveryPublication`, async `commit`, `Drop` discard/release.
- `PublicationMode` through `into_loaded_impl`; read-only prune/definitions.
- Publication warnings merged after publish; accepted diagnostics structured.

**Tests**

- A mock inferred task with a dangling own dependency passes composition but fails
  `ExtractedDataValidator`; assert no `.inference` records, no notices, and provisional
  budget balance.
- Alias/edge/task validation failure after the pass publishes nothing; a later reload
  can still use existing entries.
- Accepted pass publishes after validation; a simulated write failure exposes one
  structured warning, deduped, with no incomplete record.
- Restart exhaustion publishes nothing and leaks no notice.
- `into_loaded_for_cache_prune` writes no `.inference` records.

### Slice 6: P08.1 production composition root, e2e and parity

**Files**

- `crates/omni_context/src/plugin_discovery.rs` (`ProductionDiscoveryOptions` + builder)
- `crates/omni_context/src/context.rs` (`with_production_plugin_discovery`)
- `crates/omni_plugin_host/src/registry.rs` (workspace-configured registry helper)
- `crates/omni_plugin_host/src/activation.rs` (alias/options/binding configuration)
- `crates/omni_task_executor/Cargo.toml` (test-only deps)
- `crates/omni_task_executor/tests/plugin_discovery_production.rs` (new)
- `crates/omni_bench/Cargo.toml`, `crates/omni_bench/benches/plugin_inference.rs` (new)

**Changes**

- Production builder as design 7: runtime holds unfiltered registrations, the open store,
  canonical root, command budgets and cancellation; `WorkspaceLoadInputs` rebuilds the
  configured registry, scopes and `HostConfig` (identity + input limits) on every load,
  with deferred view open.
- Cache-key audit test: defaults/apply reach `CacheInfo`/task digests; no constructor or
  encoding change, so no `CACHE_KEY_VERSION` bump. Record the value change in the PR.

**Tests**

- Production runtime with an empty registry matches the no-runtime baseline for
  finalized configs, task names, cache info, and mutated-input behavior; no inference
  records and zero host metrics.
- Workspace `options`/`id`/`dependency_bindings`/disabled entries configure/filter the
  registry; a changed option moves inference identity.
- Reload parity: building the production runtime, then editing `workspace.plugins` and
  calling `Context::reload()` applies the new enabled set, `id` alias, options and
  dependency bindings on the next load (old registrations are not reused), and the
  command `BudgetLedger`/`InputBudget`/cancellation are still the same handles.
- Reload identity: tightening containment/capabilities between loads changes
  `HostConfig.identity` input limits/permission profile, so the next inference lookup
  misses the old scope instead of reusing its record.
- Reload defaults/apply: editing a workspace `defaults` or `apply` entry between loads
  is used by the next `reload()` (the runtime does not clone the old
  `defaults`/`applied` maps, `crates/omni_context/src/plugin_discovery.rs:477-478`).
- Symlinked root uses one canonical scope; containment-unsupported is live-only, not a
  builder failure.
- Mock plugin with `ArtifactIdentity::from_captured` and cache-enabled inferred task:
  cold discovery dispatches, plan/run executes a counting shell task once; warm rerun
  reuses inference (`dispatches == 0`, `inference_hits > 0`) and task cache (counter
  still one), with equal task digests. `host_build_identity_available()` is asserted so
  the test cannot silently bypass inference.
- Default-uncached inferred task runs again with equal digest.
- `plugin_inference` bench guard fails above 1 ms.

### Slice 7: docs, status and final reviews

- Update `P07-P08-build-plan.md` Implementation status and reviewed SHAs.
- Update `P08-pass-integration-and-semantic-identity.md` acceptance notes.
- Update `plugins/README.md` / `implementation/README.md` status tables if they track P08.
- Update `docs/patterns/diagnostic-prefixes.md` for the new stable codes; keep
  `workspace`, `input_view`, `plugin_host` ownership.
- `cache-keys.md`: record the defaults/apply value-change audit. Bump only if the audit
  finds an encoding/key-construction change; otherwise state no version bump.
- Run the full verification list, then two independent final reviews of the complete
  diff. Write the PR description only after both PASS.

## Risk and guards

| Risk                                                                    | Guard                                                                                                                                  |
| ----------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| Root-keyed map misses an entry and silences defaults/applied for a root | exact-root lookup + parent/child overlap tests; no fallback                                                                            |
| Apply files read raw, then change outside evidence                      | `TrackedApplyRead` records every apply byte; mutation tests                                                                            |
| Restart multiplies reads or plugin work                                 | command-scoped `BudgetLedger` + `InputBudget`; `max_restarts` default 0; non-refund tests                                              |
| Cancellation ignored in one path                                        | waker-backed shared handle; read/validation/finalization tests; host race classification                                               |
| Prepare/commit keeps provisional bytes                                  | `Drop` calls `discard_inference_cache`; balance test                                                                                   |
| Later validation fails after publication                                | commit only after extractor/validator; dangling-dependency test asserts empty cache                                                    |
| Structured diagnostics break existing code matching                     | keep `workspace.*`/`input_view.*` codes; positive catalog tests; no duplicate codes                                                    |
| Production builder changes zero-plugin behavior                         | exact static + mutated parity; empty-registry short-circuit                                                                            |
| Registry/identity captured at build time and reused after `reload`      | runtime keeps only registrations/store/budgets/cancellation; registry, `HostConfig.identity` and scopes rebuilt per load; reload tests |
| Warm cache hides a stale task result                                    | cold/warm digest equality + counting shell task; default-uncached control                                                              |
| Task cache/remote accidentally changes                                  | no cache-key edits; key audit tests; `omni_collector`/`omni_task_context` tests                                                        |
| Wall-clock guard flakes                                                 | benchmark guard uses fixed in-memory record + min-of-N, not debug unit timing                                                          |
| Read-only command publishes                                             | `PublicationMode::ReadOnly` for cache prune/definitions; no-`.inference` test                                                          |

## Verification

Foreground, scoped to touched crates:

```bash
cargo test -p omni_input_view -p omni_context -p omni_plugin_host -p omni_contained_read
cargo test -p omni_plugin -p omni_plugin_configurations -p omni_cache -p omni_codes -p omni_diagnostic
cargo test -p omni_task_executor -p omni_execution_plan -p omni_collector -p omni_task_context
cargo clippy -p omni_bench -p omni_input_view -p omni_context -p omni_plugin_host -p omni_contained_read \
  -p omni_plugin -p omni_plugin_configurations -p omni_cache -p omni_codes \
  -p omni_task_executor -p omni_execution_plan -p omni_collector -p omni_task_context \
  --all-targets -- -D warnings
cargo fmt --all --check
cargo check -p omni_bench --all-targets
cargo test -p omni_bench --no-run
cargo bench -p omni_bench --bench plugin_inference
bun x oxfmt --check docs/rfc/0024-tiered-project-discovery-plugins/implementation/plugins
```

No cache-keys rehearsal unless the audit finds a key input/encoding change. Known CI
flakes stay reruns: `omni_remote_cache_client` local-server tests on macOS x86_64 and
Windows `omni_generator` AppContainer.

## Rollback

- The P08 range `2f9e19bf..f2a5646e` is one commit (`f2a5646e`) containing all slices;
  roll back that commit as a whole. Reverting a single slice is not a supported rollback
  and needs a validated patch.
- The production builder is opt-in; reverting it restores the low-level
  `with_plugin_discovery` path without changing zero-plugin discovery.
- `.inference` is dot-prefixed and deletable; task-cache storage, remote protocol and
  cache keys are untouched.
- Prepare/commit is internal; reverting restores publishing inside the pass without a
  persisted format change.
- No migration and no stale-fallback path is introduced.

## Consumer-only residuals (named, not silently deferred)

- **P10/P11** supply `ActivationRegistration`s with handlers and
  `ArtifactIdentity::from_captured`. The production builder now applies workspace
  `id`/`options`/`dependency_bindings`/`enabled`; only handler construction and artifact
  identity are adapter work. Until then, activations without an artifact identity are
  live-only and do not read/publish inference records.
- **P10.7/P11.5** convert `RetainedDiscovery`/`ImpactRelation` into the planner's
  `BTreeSet<ProjectRootId>` argument. The relation and planner input shape already exist;
  only adapter conversion is open.
- **P12** renders `LoadedContext::discovery_diagnostics()` and notice/cache-warning
  diagnostics. No CLI/MCP surface is added here.
- **Remote inference caching** and task-cache storage/remote protocol remain out of scope.

## Open questions / assumptions for review

1. Restart is deliberately load-scoped: bootstrap/root mutations are detected and
   exhaust; `Context::reload()` is the recovery that re-runs workspace parsing and
   discovery. This is the only way to avoid mixing a changed workspace config with the
   already-parsed `Context` used by extraction. The plan tests both the pass-time retry
   and the bootstrap-exhaust/reload path.
2. The `<1 ms` requirement is a benchmark guard over the warm in-memory hit path plus
   deterministic work counters, not a debug-mode wall-clock unit test.
3. Apply files are loaded per root through the pass view; the existing `apply_files`
   public wrapper stays for direct callers.
4. `load_project_config_entries` commits at the end because it has no later Context
   validation; `into_loaded_impl` commits after the validator. A read-only caller must
   pass `PublicationMode::ReadOnly`.

## Slice 1 implementation

Status: implemented, awaiting independent review. Not committed.

Slice 1 reviewed PASS by an independent haiku reviewer; reviewed scope = uncommitted diff on HEAD 2f9e19bf7403758be488db7ee5e774a1eeef6462.

**Files changed**

- `crates/omni_input_view/src/budget.rs` (new): `InputBudget` and `InputBudgetUsage`. Command-scoped operation, total-byte and dir-entry charges; `charge_loaded` charges a bootstrap file once per path and digest.
- `crates/omni_input_view/src/cancel.rs`: `Cancellation` gains `async fn cancelled()`, backed by a waker list (std only, no new dependency; the plan's `futures` note was not needed).
- `crates/omni_input_view/src/view.rs`: `InputViewOptions.budget`; every read, exists, list, revalidation path begin, byte and dir-entry charge also charges the shared budget; `track_loaded_file`, `track_observation`, `track_evidence` charge through it.
- `crates/omni_input_view/src/error.rs`: `InputError::CommandBudget(BudgetKind)` with code `input_view.command_budget_exhausted`.
- `crates/omni_input_view/src/{lib.rs,view/tests.rs,tests/allocation.rs}`: exports and `budget: None` at every literal.
- `crates/omni_contained_read/src/{error.rs,reader.rs}`, `crates/omni_bench/benches/input_view.rs`: `budget: None`; `CommandBudget` maps to `InvalidInput` like `Budget`.
- `crates/omni_context/src/input_view_service.rs`: `InputViewEvidence::open_with(root, budget, cancellation)`; plugin reads and validation use the shared handle; `read_workspace_file`, `observe_membership`, `take_input_failures` (bounded at 64, overflow counted); `TrackedApplyRead` (a `BaseFsReadAsync` over the pass view, host-owned, not attributed to an invocation); command budget maps to `InputValidationError::Budget`; `InputError::Cancelled` maps to `ErrorKind::Cancelled`.
- `crates/omni_context/src/context.rs`: `ContextErrorInner::InputView(#[from] InputError)` with `#[diagnostic(delegate)]`.
- `crates/omni_context/src/plugin_discovery.rs`: the view-open failure now uses `ContextErrorInner::InputView` instead of a stringified `workspace.plugin_discovery` (one line, outside the Slice 1 file list).
- `crates/omni_context/src/diagnostic_tests.rs`: `input_view.*` codes survive through `ContextError`.

**Tests added**

- View: shared budget across two views (second attempt exhausts); command byte budget separate from the per-view limit; identical bootstrap replay charged once; tracked observations/evidence charged as operations; revalidation exhausts the command budget after reads fit; cancellation during revalidate.
- Cancel: pending until cancelled then wakes once; pre-cancelled is ready; clones share the flag.
- Service: exhausted command budget in cache-hit validation is `Budget`, not a miss; cancellation during validation; plugin read observes the shared cancellation (`ErrorKind::Cancelled`); input failures keep code, path, attribution and are bounded; membership observation detects a created entry; apply-closure reads through `TrackedApplyRead` are tracked and a later edit is detected; apply reads add no evidence to the current invocation.
- Diagnostics: `input_view.denied`, `containment_unsupported`, `symlink`, `command_budget_exhausted` found through `omni_diagnostic::find(&ContextError)`.

**Commands and results**

- `cargo test -p omni_input_view`: 103 unit + 1 allocation test passed.
- `cargo test -p omni_contained_read -p omni_context`: contained_read 21 passed; omni_context 223 passed.
- `cargo fmt -p omni_input_view -p omni_context -p omni_contained_read -p omni_bench`: applied; only touched files changed.
- `cargo clippy -p omni_input_view -p omni_context -p omni_contained_read -p omni_bench --all-targets -- -D warnings`: clean (only the upstream `proc-macro-error2` future-compat notice).

**Deviations and open items**

- `docs/guidelines` and `.agents/skills/swe-author` are not present in this checkout (not projected), so the swe-docs rules were not read; the Slice 1 work followed the plan and existing code patterns instead.
- The plan's "host dispatch aborts on cancellation" test is deferred to Slice 2, where the host receives the command handle (`Host::start` still uses `NeverCancelled` here).
- `InputFailure` is recorded and tested here; attaching it to `PluginDiscovery` causes is Slice 3.
- `InputViewEvidence::open` keeps its old behavior (fresh cancellation, no budget); the pass wiring to `open_with` is Slice 2.
- `view/revalidate.rs` was not changed in Slice 1: revalidation already checks the shared handle at every step, and its budget charges come from the shared `begin` path, so no edit was needed there.

## Slice 2 implementation

Status: implemented, awaiting independent review. Not committed.

Slice 2 reviewed PASS by an independent haiku reviewer; same scope as Slice 1 (uncommitted on HEAD 2f9e19bf).

**Files changed**

- `crates/omni_plugin_host/src/host.rs`: `Host::start` delegates to `Host::start_with_budget(registry, config, cancellation, Arc<Mutex<BudgetLedger>>)`; `resolve_budget_config(&HostConfig) -> BudgetConfig` (contract limits override `BudgetConfig`) is used by both. Exported from `lib.rs`.
- `crates/omni_context/src/plugin_discovery.rs`: `DiscoveryCancellation` (wraps the input-view `Cancellation`, implements `omni_plugin::Cancellation`). The runtime owns the command ledger, the command `InputBudget` (`InputLimits::default()`), the cancellation handle (`with_cancellation`, `cancellation()`) and `max_restarts` (default 0; `#[cfg(test)] with_max_restarts_for_test`). `inferred_projects` runs an attempt loop: each attempt opens a fresh view with `open_with(root, input budget, cancellation)`, replays bootstrap and runs a fresh host on the shared ledger. Only `InputsChanged` retries. Cancellation is checked after the stages, before `accept_pass`; host stage `Cancelled` and `InputError::Cancelled` map to the cancelled error. Test-only seams: `PassProbe` per attempt (input operations, committed graph) and `with_finalize_checkpoint_for_test` (runs after composition, before revalidation).
- `crates/omni_context/src/context.rs`: `InputsChanged` gains `attempts: u32` (message "after N attempt(s)"); new `PluginDiscoveryCancelled` with code `workspace.plugin_discovery_cancelled`.
- `crates/omni_context/src/diagnostic_tests.rs`: code and attempts message test.

**Tests and results**

omni_plugin_host:

- `contract_limits_cap_the_shared_ledger_like_a_fresh_start`: pass.

omni_context (plugin_discovery):

- Restart: `restart_applies_the_new_bytes_with_one_notice_and_fresh_state` (pass). `max_restarts = 1`, mutate-once marker: attempt 2 succeeds; the final task is `echo call-1`; the committed notice count is exactly one (`attempt-1`); the claim is `attempt-1` only; no `attempt-0` state survives; both attempts charge input operations and the count grows across attempts (shared budget, no refund).
- `pass_time_change_recovers_with_one_restart` (pass): 2 handler calls, 2 ledger attempts.
- `restarts_exhaust_when_every_attempt_mutates` (pass): 2 restarts, "after 3 attempt(s)", 3 calls, `InputsChanged`.
- `zero_restarts_reject_a_change_on_the_first_attempt` (pass): default 0 rejects, "after 1 attempt(s)".
- `command_ledger_and_input_budget_are_shared_across_passes` (pass): two passes on one runtime; ledger attempts 1 then 2; input operations grow.
- Cache-hit validation: `cancellation_during_cache_hit_validation_publishes_nothing` (pass). A counting `InferenceCache` records hits; a test-only `InferenceInputs` wrapper (`CancelOnValidation`, via `with_inference_inputs_wrapper_for_test`) cancels the command on the first `validate_evidence` call and then delegates. The second pass returns `PluginDiscoveryCancelled` from validation, hits increase, publishes do not.
- Finalization: `cancellation_during_finalization_publishes_nothing` (pass). The checkpoint cancels after composition; `PluginDiscoveryCancelled`; zero publishes.
- Fresh per-attempt state: covered in the restart test above (notice, claim, and state from attempt 1 are absent in attempt 2).
- Workspace config: `workspace_edit_exhausts_retries_and_reload_succeeds` (pass). A one-time workspace edit with `max_restarts = 1` yields `InputsChanged` "after 2 attempt(s)"; `Context::reload()` then succeeds.
- `cancellation_before_the_pass_publishes_nothing`, `cancellation_during_inference_rejects_the_pass`, `pass_time_change_recovers_with_one_restart`, plus existing P07/F10 tests (all pass).
- Diagnostics: `plugin_discovery_cancellation_and_restart_exhaustion_have_codes` (pass).

Totals: `cargo test -p omni_plugin_host -p omni_context` passes with no failures (plugin_discovery 26 passed).
`cargo clippy -p omni_plugin_host -p omni_context --all-targets -- -D warnings`: clean (only the upstream `proc-macro-error2` notice).
`cargo fmt -p omni_plugin_host -p omni_context -- --check`: clean. `bun x oxfmt --check` on this doc: run after this edit.

**Review fixes (round 2)**

- `PassProbe` records the shared host ledger's `host_used()` as well as input operations. `restart_applies_the_new_bytes_with_one_notice_and_fresh_state` asserts attempt 2's host units are strictly greater than attempt 1's.
- `restart_attempt_two_has_only_the_remaining_host_work` (pass): attempt 1 is measured with an unlimited host budget; with a host budget of attempt 1 plus half of attempt 2's spend, attempt 2 is rejected by the ledger before its probe, the ledger stays at attempt 1's spend (the rejected charge is atomic), and the error is not `InputsChanged`.
- The cache-hit cancellation now fires from `validate_evidence` (a test-only `InferenceInputs` wrapper), not from the cache lookup.

**Deviations and open items**

- Cache-hit and finalization cancellation are tested through seams (a wrapper cache that cancels on lookup; a test-only checkpoint before revalidation), not an `InferenceInputs` wrapper. Cache tests need an artifact identity on the registration (`cached_javascript_registry`); without it the cache is never consulted.
- The restart test covers apply-free marker mutation only. Apply-file mutation is Slice 3 (apply reads are not wired yet).
- The restart test checks the committed graph (notices, claims, state) through a test-only probe; there is no production accessor until `RetainedDiscovery` (Slice 4).
- No separate host dispatch-abort test: the cancellation tests drive the host dispatch path through the pass.
- Bootstrap-mutation exhaustion then `reload()` is tested here at the workspace-config level; Slice 3's full matrix (explicit layers, finalization create/delete matrix) is not.
- `ProductionDiscoveryOptions` and the production builder are Slice 3/7 work; `with_cancellation` is the Slice 2 entry point.
- `docs/guidelines` exists in this checkout, but its swe-author rules were not read for this slice; the changes follow the plan and existing code patterns.

## Slice 3 implementation

Status: implemented, awaiting independent review. Not committed. Scope is the uncommitted diff on HEAD 2f9e19bf7403758be488db7ee5e774a1eeef6462 (Slices 1 and 2 retained).

Slice 3 reviewed PASS by an independent haiku reviewer; same scope as Slice 1 (uncommitted on HEAD 2f9e19bf). Open for Slice 6: command-level InputBudget must be sized from resolved limits on first load.

**Files changed**

- `crates/omni_context/src/plugin_discovery.rs`: `RootComposition`, `RootCompositionMap` (exact-root lookup, no fallback), `WorkspaceLoadInputs` (`registry`, `config`, `scopes`, `defaults`, `selections`, workspace root and declaring file). `workspace_load_inputs(runtime, workspace, root, declaring)` rebuilds them on every load from the live `WorkspaceConfiguration`: an enabled entry naming a builtin registration gets its effective `id` alias, options and dependency bindings; a disabled entry omits its registration; `HostConfig.identity` is recomputed from the containment and capabilities (`permission_profile`) and the resolved fs read limits (`input_limits`). The runtime keeps the unfiltered `registry` and base `config` only; `with_defaults`/`with_applied` and the stored scopes are removed. `prepare_root_apply` loads each root's apply files through `TrackedApplyRead` (live `RealSys` on the containment-unsupported path), limited to activations that contributed to that root. `DiscoveryCause` from `InputFailure`; `host_stage_error` attaches recorded failures to `PluginDiscovery`.
- `crates/omni_plugin_host/src/activation.rs`: `ActivationRegistration::with_effective_id` (the id-alias seam).
- `crates/omni_input_view`-side behavior in `crates/omni_context/src/input_view_service.rs`: a scope denial now records an `input_view.denied` failure with the path (`deny`/`push_failure`); previously it returned a bare error with no cause.
- `crates/omni_context/src/context.rs`: `PluginDiscovery { message, causes }`; `PluginApply`, `InvalidPluginDefaults`, `PluginComposition` variants; the load calls `workspace_load_inputs(runtime, Some(&self.workspace), ...)` only when a runtime exists.
- `crates/omni_context/src/diagnostic_tests.rs`: catalog test for the new codes.
- Plan doc: Slice 2 reviewed-PASS line.

**Tests (all in `omni_context`, `plugin_discovery` unless noted; all pass)**

- Item 1 (rebuild): `workspace_inputs_carry_defaults_and_apply_by_effective_id` (id alias, defaults and selection by effective id), `disabled_entries_contribute_no_defaults_or_apply` (disabled entry omits its registration), `malformed_defaults_are_typed_with_their_activation`, `apply_on_an_external_entry_without_an_id_is_a_composition_error`, `tightening_containment_moves_the_host_identity` (unit: tighter fs limit changes `identity`).
- Item 2 (parent/child): `per_root_tasks_and_apply_stay_at_their_own_root`: the child root gets its own task and apply patch; the parent never gets the child's task; both roots have their own composition entries.
- Item 3 (order): `composition_order_is_inferred_then_apply_then_explicit`: apply overrides inferred; explicit overrides apply. Authored `replace`/`append` and the defaults layer are not asserted (see deviations).
- Item 4 (explicit layer): `explicit_layer_mutation_exhausts_retries_and_reload_recovers`: an extended base file changed in every attempt gives `workspace.inputs_changed` "after 2 attempt(s)"; after `reload()` with the mutation off, the load succeeds.
- Item 5 (cache-hit validation): `marker_deleted_after_cache_validation_rejects_the_pass`, `membership_created_after_cache_validation_rejects_the_pass`, `membership_deleted_after_cache_validation_rejects_the_pass` (each: the second pass rejects with `InputsChanged`, publishes nothing); `a_stale_cached_record_misses_and_reruns_the_handler` (a marker read by the plugin changes between passes; the handler reruns, no stale hit).
- Item 6 (real cause): `a_denied_plugin_read_is_a_structured_cause`: `PluginDiscovery.causes` carries `input_view.denied` with `@workspace/solo/package.json` and the activation id.
- Item 7 (reload): `disabling_a_plugin_in_the_workspace_takes_effect_on_reload`, `an_apply_selection_edit_takes_effect_on_reload`, `a_dependency_binding_edit_takes_effect_on_reload` (the reloaded binding reaches graph construction as `undeclared dependency slot`).
- Regression: the earlier Slice 1-3 tests, all `omni_input_view`, `omni_context`, and `omni_plugin_host` tests. `cargo test -p omni_input_view -p omni_context -p omni_plugin_host`: all pass. `cargo clippy -p omni_input_view -p omni_context -p omni_plugin_host --all-targets -- -D warnings`: clean (upstream `proc-macro-error2` note only). `cargo fmt` applied to the three crates.

**Findings**

- An explicit file overrides an inferred task only under its qualified key (`"@omni/javascript::build"`). A bare `build` in an explicit file does not replace the inferred task. This is pre-existing composition behavior; this slice did not change it, and the order test uses the qualified key.

**Deviations and remaining gaps**

- Id alias and options are not observable through a reload test: the fixtures' handlers see no activation id or options. The alias and options are applied in `workspace_load_inputs`, and the identity change from containment is only unit-tested, not through a reload with a cache miss.
- Order test does not cover authored `replace`/`append` or the defaults layer.
- Cache-hit mutation tests cover marker and directory membership; a non-marker file delete after validation is not added (membership delete covers the same final-revalidation path).
- Registrations that no workspace entry names are not registered: `workspace_load_inputs`
  builds the registry only from named entries, so `plugins: []` (or no `plugins` key) leaves
  no active registration, takes the zero-plugin short-circuit and runs no inference. This
  follows rule 3 of `plugins/README.md` (explicit activation only). Workspace entries with no matching registration (and external sources, which are P09 work) emit one `workspace.plugin_unmatched` warning per load and are skipped; the load succeeds. The earlier "skipped without a structured warning" text is superseded.
- `HostConfig.identity` uses `Debug` formatting of the containment, capabilities and resolved fs limits (not a versioned canonical encoding). A format change alters identity, which is safe (misses only).
- ~~The pass's input view still uses `InputLimits::default()`; the identity records the containment-resolved limits but does not yet drive the view's limits.~~ Superseded: the view takes live containment limits per load (Slice 3 round 3).
- Membership observation is host-owned and not attributed to a per-record evidence entry; only the final revalidation gates it.
- Not done: the `RootCompositionMap` is built inside the pass (apply depends on the root's inferred tasks), not in `WorkspaceLoadInputs`; its leak test uses the live pass path only.
- ~~`workspace.plugin_composition` for a builtin entry with an unmatched canonical name is skipped silently.~~ Superseded: an unmatched builtin emits `workspace.plugin_unmatched` once per load (design 7: never silent); `workspace.plugin_composition` is a failure code and is not used for it.

**Blockers**

- None.

**Round 3 closures** (supersede the matching deviations above)

- Reload observes id and options: `reload_observes_an_edited_id_alias_and_options` (pass). A test-only probe (`configured_for_test`) records each load's effective ids and options; an edited `id` (`frontend` to `web`) and `options` (`strict` to `lax`) are observed after `reload()`.
- Order test covers defaults, apply and authored operations: `composition_order_covers_defaults_apply_and_authored_operations` (pass; replaces the earlier order test). Inferred `build` plus apply `dependencies: append: [lint]` survives on `solo` (qualified to `@omni/javascript::lint`); the defaults `tasks.cache.enabled: true` reaches `solo`; on `app`, explicit `description` beats apply, explicit `dependencies: replace: []` removes the apply append, and explicit `cache.enabled: false` beats the defaults baseline.
- View uses resolved limits: `InputViewEvidence::open_with` takes `InputLimits`; `WorkspaceLoadInputs.input_limits` is the live containment limits per load (or the runtime pin from `with_input_limits`). `containment_limits_reach_the_input_view` (a one-byte containment file limit rejects the marker read) and `a_pinned_input_limit_overrides_the_containment_limits` (pass).
- Identity without Debug: `permission_profile` is `containment=<serde JSON>;capabilities=<serde JSON>`; `input_limits` is an explicit `name=value` list of all eleven fields. `identity_is_deterministic_and_limit_sensitive` (pass): equal inputs give equal identity; a changed `max_file_bytes` changes it; the encoding starts with the explicit fields.
- Cache-key audit: the inference fingerprint encoder is unchanged; only the identity input string values changed format. Old records with the Debug-formatted identity miss (safe). No `CACHE_KEY_VERSION` bump.
- Still open: the command `InputBudget` keeps default limits (only the per-pass view uses resolved limits); identity compares strings, not a hash (the fingerprint hashes them).

Verification: `cargo test -p omni_input_view -p omni_context -p omni_plugin_host` passes (18 test binaries, 0 failures); `cargo clippy ... --all-targets -- -D warnings` clean; `cargo fmt` applied to the three crates.

## Slice 4 implementation

Status: implemented, awaiting independent review. Not committed. Scope is the uncommitted diff on HEAD 2f9e19bf7403758be488db7ee5e774a1eeef6462 (Slices 1 to 3 retained).

Slice 4 reviewed PASS by an independent haiku reviewer; same scope as Slice 1. Correction: plugin_discovery has 55 passing tests, not 56 (per cargo test -p omni_context plugin_discovery::).

**Files changed**

- `crates/omni_plugin_host/src/host.rs`: `HostMetrics` gains `inference_lookups`, `inference_hits`, `inference_misses`. `cached_records` counts a lookup and a miss when it yields no record; `validate_candidate` counts a hit on `Unchanged` and a miss on `Changed` or a validation error. Cache warnings from lookup sites carry `activation`, `hook` and `root` (`cache_warn_at`).
- `crates/omni_plugin_host/src/inference_cache.rs`: `CacheWarning` gains optional `activation`, `hook`, `root`.
- `crates/omni_context/src/plugin_discovery.rs`: `RetainedDiscovery` (claims, edges, diagnostics, metrics) with `impact_relation`; `DiscoveryDiagnostics` and `DiscoveryDiagnostic` (exact-duplicate `count`, `MAX_DISCOVERY_DIAGNOSTICS` = 64 distinct items, overflow in `omitted`); `InferredDiscovery`. `inferred_projects` returns it. A zero-plugin registry returns empty data with zero metrics before any view, pass or revalidation. The retained data is built after `publish_inference_cache`, so publication warnings are merged in. The restart test reads notices and claims through the retained API; its state check stays on the probe.
- `crates/omni_context/src/context.rs`: `LoadedProjectConfigs.retained`; passed to `LoadedContext`.
- `crates/omni_context/src/loaded_context.rs`: `retained_discovery()`, `discovery_diagnostics()`.

**Tests and results**

omni_context `plugin_discovery` (all pass):

- `retained_claims_and_edges_match_the_accepted_pass_and_drive_impact`: a mock plugin emits a workspace package-dependency claim and an `app -> lib` edge; retained claims and edges equal the committed probe; `impacted({lib})` includes `app`.
- `zero_plugin_runtime_retains_zero_metrics_and_matches_the_baseline`: zero metrics and empty data; no pass ran (no probes); project names equal the no-runtime baseline before and after a mutation (new marker).
- `cold_and_warm_passes_count_inference_lookups_and_dispatches`: cold has `hits == 0`, `misses > 0`, `dispatches > 0`; warm has `lookups > 0`, `hits > 0`, `dispatches == 0`.
- `duplicate_diagnostics_aggregate_and_distinct_codes_stay_distinct`: exact duplicates fold to `count 2`; a different path or code stays distinct; cache warnings aggregate; 67 distinct items keep 64 and `omitted == 3`.
- `restart_applies_the_new_bytes_with_one_notice_and_fresh_state` (switched to the retained API): one claim and one diagnostic, `attempt-1`.
- `publish_failure_warning_carries_activation_hook_and_root` (review fix): a test cache refuses publication; the load still succeeds, and the retained `plugin_host.inference_cache_write_failed` warning carries activation `@omni/javascript`, hook `infer-projects` and root `solo`, with `Warning` severity.

Totals: `cargo test -p omni_input_view -p omni_context -p omni_plugin_host`: all pass (plugin_discovery 55 passed; corrected, see Slice 4 note). `cargo clippy -p omni_input_view -p omni_context -p omni_plugin_host --all-targets -- -D warnings`: clean (upstream `proc-macro-error2` note only). `cargo fmt --check` on the three crates: clean.

**Deviations**

- The zero-plugin short-circuit runs after the input-root binding check, not before. `a_view_for_another_workspace_is_rejected` requires a mismatched view to reject even with no plugins. The check opens no view.
- Counter definition (review fix): `inference_lookups` counts `cached_records` calls. `inference_hits` and `inference_misses` count per candidate: a validated candidate is a hit, a failed candidate is a miss, and a lookup with no usable candidate is one miss. So hits + misses can exceed lookups; the doc comment on `HostMetrics` says so. Per-lookup partitioning would need the hit decided inside `cached_records`, which the stages do not allow.
- Binding check before the short-circuit (review fix): `inferred_projects` checks the captured view's root against the context root before the zero-plugin short-circuit. `a_view_for_another_workspace_is_rejected` must still reject a mismatched view with no plugins, so the check cannot be skipped. The check opens no view, so the no-view/no-pass/no-revalidation guarantee holds.
- Notices carry `activation` and `hook` (the stage) but no root: `Notice` has no root field.
- Publish-path warnings (`inference_cache_write_failed`, encode failure) and `inference_cache_staging_skipped` are attributed with `activation`, `hook` and `root` from their record (review fix; previously unattributed).
- `RetainedDiscovery` exposes no state; state checks stay on the test probe.
- The `<1 ms` bench, cold/warm task digest equality and the default-uncached control are later slices (Slice 6/7), not listed in Slice 4.

**Review fixes (round 1)**

- Publish-path cache warnings attributed (see the new test above).
- Counter definition pinned in the doc and this note.
- Binding-before-short-circuit order recorded.

**Blockers**

- None.

## Slice 5 implementation

Status: implemented, awaiting independent review. Not committed. Scope is the uncommitted diff on HEAD 2f9e19bf7403758be488db7ee5e774a1eeef6462 (Slices 1 to 4 retained).

Slice 5 reviewed PASS by an independent haiku reviewer (after doc fixes); same scope as Slice 1.

**Files changed**

- `crates/omni_context/src/plugin_discovery.rs`: `InferredDiscovery` is replaced by `PreparedDiscovery` (projects, retained data, and the host plus `PublishToken` held until commit) and `CommittedDiscovery { retained }`. `inferred_projects` calls `accept_pass` and returns the prepared value without publishing. `commit()` (async, `result_large_err` allowed as elsewhere in the file) calls `publish_inference_cache`, then builds the diagnostics from the committed notices and cache warnings. `Drop` on an uncommitted value calls `discard_inference_cache`, which releases `provisional_bytes`. The existing rejection paths are unchanged.
- `crates/omni_context/src/context.rs`: `PublicationMode { Publish, ReadOnly }` is passed through `into_loaded_impl`. `into_loaded` commits only after `ExtractedDataValidator::validate` succeeds. `into_loaded_for_cache_prune` and `into_loaded_definitions_only` use `ReadOnly`, so the prepared value is dropped and `retained` is `None`. `load_project_config_entries` and `finalized_projects_for_parity` commit at the end of their pipelines. `LoadedProjectConfigs.retained` becomes `prepared`.
- `crates/omni_context/src/plugin_discovery.rs` tests: 10 new tests (5 in the first pass, 3 in the second, 2 in the third; listed below). The 55 existing tests are unchanged in behavior; the direct `inferred_projects` callers that now get a `PreparedDiscovery` commit it or use its projects.

**Tests and results**

`cargo test -p omni_input_view -p omni_context -p omni_plugin_host`: all pass (`plugin_discovery::` 65 passed: 55 existing plus 10 new). `cargo clippy -p omni_input_view -p omni_context -p omni_plugin_host --all-targets -- -D warnings`: clean (upstream `proc-macro-error2` note only). `cargo fmt` applied to the three crates.

- `duplicate_names_reject_after_the_pass_without_publishing`: a pass names both roots `dup`, composes, then fails `ExtractedDataValidator` on `into_loaded`. Asserts the error, zero `publishes` on the cache, and `retained_bytes() == 0` (provisional bytes released after `accept_pass`). A valid reload then publishes and carries no `pass_notice`.
- `rejected_validation_publishes_nothing_and_later_reload_hits`: an accepted pass publishes; a rejected pass (different artifact identity, so a miss) publishes nothing; a later reload with the original identity hits the earlier entries and carries no notice from the rejected pass.
- `restart_exhaustion_publishes_nothing_and_leaks_no_notice`: the real restart path with `max_restarts = 1` and a handler that mutates on every call. `InputsChanged`, zero publishes, zero provisional bytes; a later load on the same cache has no diagnostics.
- `publish_failures_stay_one_warning_per_root`: two roots, each publish refused. Two `inference_cache_write_failed` warnings, each attributed to its own root (count 1 each). A later load gets zero cache hits, so no incomplete record was stored.
- Second pass (gap closure):
    - `dangling_task_edge_fails_after_the_pass_and_publishes_nothing`: a task `project_root` edge to `ghost` (`TaskRef::ProjectRoot`) fails in `ProjectDataExtractor` (`InvalidTaskRootReference`) after `accept_pass` and before validation. Asserts `publishes == 0`, zero provisional bytes, and that a valid reload publishes.
    - `dangling_alias_fails_the_load_and_publishes_nothing`: an authored `compile: { alias: gone }` in an inferred root's `project.omni.yaml` fails with `MissingTarget` in the config loader. Asserts `publishes == 0`. This failure is before the pass (see deviations).
    - `repeated_accepted_warnings_fold_into_one_item_with_count_two`: one root emits the same `warning` notice twice in one accepted pass; retained diagnostics hold one `repeat_warning` item with `count == 2`, activation `@omni/javascript`.
    - `publish_failures_stay_one_warning_per_root` asserts the one-warning-per-root case (two items, count 1, distinct roots). The folding case is the `repeat_warning` test above.
- Third pass (blocking findings):
    - `dangling_plugin_own_dependency_fails_validation_and_publishes_nothing`: the real pass (`into_loaded`) on a mock inferred task with a plugin own dependency on `missing`. It composes, then fails `ExtractedDataValidator` (`DanglingTaskDependency`, `@omni/javascript::missing`). Asserts zero `.inference` publishes, zero provisional bytes, and that a valid reload carries no `pass_notice` from the rejected pass. The notice is emitted in the same pass, so the "zero notices" check is on the follow-up reload, because an errored load returns no diagnostics.
    - `prepared_drop_releases_provisional_bytes_after_accept`: `inferred_projects` returns an accepted, unpublished `PreparedDiscovery`; retained bytes are non-zero before release; dropping it releases them to zero with no publish.
- `read_only_loads_write_no_inference_records`: `into_loaded_for_cache_prune(false)` and `(true)` write zero `.inference` records and leave zero provisional bytes; a normal load then publishes.

**Deviations**

- The plan's "dangling own dependency" test is replaced by duplicate project names. A plugin `own` dependency becomes `ScopedOwn`, which `ExtractedDataValidator` does not check (it only checks `TaskDependency::Own`), so a plugin cannot produce a dangling own dependency that reaches that check. Duplicate names is the reachable Context validation failure after composition.
- Plan wording (Slice 5 Tests), dangling own dependency: `ScopedOwn` lowers to `TaskDependency::Own` (`task_dependency_configuration.rs` `lower`), so `ExtractedDataValidator` already rejects it on the real pass. The earlier "not reachable" note was a probe on `load_project_configurations`, which skips validation. No validator change was needed; the third-pass test covers it. The duplicate-name case and the task `project_root` edge (`ProjectDataExtractor`, `InvalidTaskRootReference`) are kept as additional post-pass failures.
- Plan wording: "Alias/edge/task validation failure after the pass publishes nothing". The dangling edge is tested after the pass. No post-pass alias case is reachable: plugin contributions have no alias field, automatic aliases are generated from the plugin's own tasks and so always resolve, and an authored alias is rejected by the config loader before any pass. `dangling_alias_fails_the_load_and_publishes_nothing` therefore covers a pre-pass failure only. Blocker for the user: whether to accept that, or add an alias input to plugin contributions.
- Dedupe: the write-failure test keeps two roots as two items (attribution differs). Folding of identical accepted-pass warnings for one root is covered by the real-pass `repeated_accepted_warnings_fold_into_one_item_with_count_two` test.
- Alias failure after the pass is unreachable (plugin contributions have no alias field; authored aliases fail in the config loader). User accepted the pre-pass alias test, 2026-12-06.
- Notices carry no root (Slice 4 deviation), so the fold test asserts the activation.
- `CommittedDiscovery` holds only `retained` (as the plan says). Projects are taken out of `PreparedDiscovery` with `take_projects` before merge, so validation still sees them.
- `load_project_configurations` runs no `ExtractedDataValidator` (only `into_loaded` does), so the rejection tests use `into_loaded`.
- `Drop` releases bytes only when the value was never committed. The zero-balance assertions depend on the discard path (a missing release would leave bytes reserved).
- `PublicationMode` is a new enum, parallel to `LoadEnvironment`, and not a field of it.
- The two read-only loads no longer produce `retained_discovery()` (it is `None`). That matches the plan's "drop the prepared value".

**Blockers**

- None.

## Slice 6 implementation

Status: implemented, awaiting independent review (review-fix round 1 applied, see the last section). Not committed. Scope is the uncommitted diff on HEAD 2f9e19bf7403758be488db7ee5e774a1eeef6462 (Slices 1 to 5 retained).

**Files changed**

- `crates/omni_context/src/plugin_discovery.rs`: `ProductionDiscoveryOptions` (`enable_inference_cache`, `input_limits`, `cancellation`); `production_inference` builds the disk store at `<cache_dir>/.inference/v1` scoped to the canonical root (bounds in `PRODUCTION_INFERENCE_LIMITS`); `with_production_root` sets the canonical view root so the pass opens its view on each load (the builder never opens a view). The command `InputBudget` is now created on the first load from the resolved `InputLimits` (`OnceLock`; `input_budget()` returns `Option`). Previously it used `InputLimits::default()`.
- `crates/omni_context/src/context.rs`: `with_production_plugin_discovery(registrations, config, options) -> Result<Self, ContextError>` (canonical root via `fs_canonicalize` with fallback; unfiltered registrations on the runtime; per-load configuration unchanged from Slice 3). `plugin_discovery_for_test()` accessor.
- `crates/omni_input_view/src/budget.rs`: `InputBudget::limits()` accessor.
- `crates/omni_bench/Cargo.toml`, `crates/omni_bench/benches/plugin_inference.rs` (new, `harness = false`): warm lookup against `MemoryInferenceCache` with one fixed 4 KiB record; asserts one candidate and attempted bytes per lookup; min-of-30 x 200 latency; panics above 1 ms before the criterion run (criterion `warm_lookup_validate` timing follows). Dev-deps added: `omni_cache`, `blake3` (the record hash must match `MemoryInferenceCache`'s digest).
- `crates/omni_task_executor/Cargo.toml`: test-only deps `omni_plugin`, `omni_plugin_host`, `omni_plugin_configurations`, `semver`.
- `crates/omni_task_executor/tests/plugin_discovery_production.rs` (new).

**Tests and results**

`cargo test -p omni_context plugin_discovery` (74 passed), new tests:

- `production_zero_plugin_runtime_matches_the_baseline`: finalized configs equal the no-runtime baseline before and after a mutation (new project); zero `HostMetrics`; no `.inference` directory is written.
- `production_reload_applies_workspace_edits_and_keeps_the_runtime`: id alias and options edit reach the next reload; a disabled entry omits its registration; the runtime `Arc` is the same after reload.
- `production_defaults_edit_reaches_the_next_reload`: a `defaults` edit (cache on to off) is used by the next reload.
- `production_tightened_containment_misses_the_old_scope`: cold dispatches, warm hits with zero dispatches, then a tighter `max_file_bytes` misses the old record and reruns.
- `symlinked_root_shares_one_canonical_inference_scope` (unix): a record written through a symlink is hit through the real root.
- `input_budget_is_sized_from_the_pinned_limits_on_first_load`: the command budget takes the resolved `max_operations` (7), not the default.
- `command_budget_caps_the_total_operations`: `max_operations = 2` rejects the pass and the command total stays at or below 2.

`cargo test -p omni_task_executor --test plugin_discovery_production` (4 passed):

- `cache_enabled_inferred_task_runs_once_across_cold_and_warm`: cold dispatches; warm `inference_hits > 0`, `dispatches == 0`; the counting shell task runs once across cold and warm (task-cache hit); equal digests. `host_build_identity_available()` is asserted.
- `default_uncached_inferred_task_runs_again_with_the_same_digest`: the counter goes to 2; digests equal.
- `defaults_reach_the_task_cache_without_changing_the_key` (cache-key audit): defaults reach `CacheInfo.meta.cache_enabled`; `key_env_keys`, `key_input_files` and `key_defaults` are equal with and without the defaults.

Other runs: `cargo test -p omni_input_view -p omni_context -p omni_plugin_host -p omni_task_executor -p omni_bench` all pass. `cargo clippy -p omni_bench -p omni_input_view -p omni_context -p omni_plugin_host -p omni_task_executor --all-targets -- -D warnings` is clean (upstream `proc-macro-error2` note only). `cargo bench -p omni_bench --bench plugin_inference`: min 368 ns per warm hit, within the 1 ms bound.

**Cache-key audit**

`CACHE_KEY_VERSION` stays at `1` (`crates/omni_collector/src/collector.rs:45`). No encoding or key construction changed. Value change recorded: a workspace `defaults` cache setting now changes `CacheInfo.meta.cache_enabled` (and the uncached task has a zero result digest). The key fields are unchanged.

**Deviations and skips (each with a reason)**

- Parity compares finalized configs, mutated input and zero metrics. `CacheInfo` parity is covered in the e2e test, not the zero-plugin test, because a zero-plugin run has no inferred tasks to compare.
- Containment-unsupported under the production builder is not re-tested. The builder never opens a view, and the live-only fallback is already covered by `containment_unsupported_runs_live_without_inference`.
- Reload with a `dependency_bindings` edit is not repeated at the production level. It is covered by the Slice 3 test `a_dependency_binding_edit_takes_effect_on_reload`.
- The reload identity test tightens only `max_file_bytes`. A capability-only change is not tested here; it is covered by the Slice 3 identity unit test.
- `ProductionDiscoveryOptions::cancellation` is wired but has no production-level test. The cancellation paths are tested through the Slice 2 handle.
- The bench times the in-memory lookup, not host validation, and the bound is fixed at 1 ms with no calibration run.
- `with_production_plugin_discovery` returns `Ok` in every current path. The `Result` is kept as the plan specifies.

**Blockers**

- None.

**Review fixes (round 1)**

1. Bench covers warm lookup plus validation. `crates/omni_bench/benches/plugin_inference.rs` publishes one fixed record, then the timed closure runs `MemoryInferenceCache::lookup` and `InferenceInputs::validate_evidence` on a real `omni_context::input_view_service::InputViewEvidence` (public API, no new exports). The evidence is one file observation (`solo/package.json`, blake3 digest). Counters assert one candidate, the record's bytes attempted once, and an `Unchanged` validation. Result: min 9.7 µs per hit (was 368 ns lookup-only). Dev-deps added to `omni_bench`: `omni_plugin`, `omni_plugin_host`.
2. Production dependency-binding reload: `production_dependency_binding_edit_reaches_graph_on_reload`. Edit `dependency_bindings`, `reload()`, the error contains `undeclared dependency slot` (pass).
3. Production capability tightening: `production_capability_tightening_misses_the_old_scope`. Cold `dispatches == 1`; warm `inference_hits > 0`; a `capabilities` deny rule then `reload()` gives `inference_hits == 0` and `dispatches == 1` (pass).
4. Containment-unsupported builder: `production_builds_and_runs_live_when_containment_is_unsupported`. `with_production_plugin_discovery` returns Ok; the load runs live (`dispatches > 0`), `inference_lookups == 0`, no `.inference` directory (pass).
5. `production_reload_applies_workspace_edits_and_keeps_the_runtime` now asserts the cancellation handle: budget and input budget are `Arc::ptr_eq` after reload, and `cancel()` on the original runtime is observed by the reloaded runtime (pass).
6. Bench exit code: `cargo bench -p omni_bench --bench plugin_inference; echo $?` printed the result line and `0`.
7. Cache-key audit: `CACHE_KEY_VERSION` is still `1` (`crates/omni_collector/src/collector.rs:45`). The audit test `defaults_reach_the_task_cache_without_changing_the_key` compares every `CacheInfo.meta` field with defaults on and off. The differing fields are exactly `cache_enabled` and `cache_enabled_source` (the provenance of the enablement decision, which the plan's "only meta.cache_enabled" did not anticipate). The key fields are unchanged.

**Results (round 1)**

- `cargo test -p omni_input_view -p omni_context -p omni_plugin_host -p omni_task_executor`: 663 passed, 0 failed. `plugin_discovery` 77 passed; `plugin_discovery_production` 3 passed.
- `cargo clippy -p omni_input_view -p omni_context -p omni_plugin_host -p omni_task_executor -p omni_bench --all-targets -- -D warnings`: clean (upstream `proc-macro-error2` note only).
- `cargo fmt --check` on touched crates: clean.
- `cargo bench -p omni_bench --bench plugin_inference`: exit 0, 9.7 µs per hit.
- The `oxfmt` check is run on this doc after the edit.

**Blockers**

- None.

**Review fixes (round 2)**

- `production_apply_edit_reaches_the_next_reload` (`omni_context`, pass): an apply file's `build` description goes `first` to `second`; `Context::reload()` makes the next load use `second`.
- Cache-key audit (`defaults_reach_the_task_cache_without_changing_the_key`, `omni_task_executor`): asserts the task digest differs between defaults on and off (`assert_ne!`). The difference comes from uncached tasks reporting a zero digest, not from a key change. The `CacheInfo` field diff and the key-field equality assertions remain.
- Results: `cargo test -p omni_context -p omni_task_executor` passes (omni_context 286, `plugin_discovery_production` 3). Clippy `-D warnings` is clean on both. `cargo fmt --check` on touched crates is clean; `oxfmt` is run on the plan doc.

## Slice 7 (docs and status)

Status: implemented, awaiting final independent reviews. Not committed. Scope is the uncommitted diff on HEAD 2f9e19bf7403758be488db7ee5e774a1eeef6462 (Slices 1 to 6 retained).

**Files changed**

- `docs/rfc/0024-tiered-project-discovery-plugins/implementation/plugins/P07-P08-build-plan.md`: P08.1, P08.2 and P08.4 implementation status moved from partial to implemented (with the slice map). P08.3 and P08.5 are unchanged.
- `docs/rfc/0024-tiered-project-discovery-plugins/implementation/plugins/P08-pass-integration-and-semantic-identity.md`: completion notes after the acceptance list, pointing at the slices.
- `crates/omni_task_executor/tests/plugin_discovery_production.rs`: comment on the `assert_ne!` of task digests. It only shows the zero-digest branch for uncached tasks (`crates/omni_task_executor/src/batch_executor.rs:618-623`); the `key_*` equality assertions are the key evidence.
- This section.

**CACHE_KEY_VERSION value-change record (for the PR)**

- `CACHE_KEY_VERSION` stays `1` (`crates/omni_collector/src/collector.rs:45`). No key encoding or key construction changed.
- Value changes: a workspace `defaults` cache setting now reaches `CacheInfo.meta.cache_enabled`, and `CacheInfo.meta.cache_enabled_source` changes with it. Uncached tasks report a zero result digest (`batch_executor.rs:618-623`).
- Key fields (`key_env_keys`, `key_input_files`, `key_defaults`) are equal with and without defaults (test `defaults_reach_the_task_cache_without_changing_the_key`).
- Inference identity: the identity input string format changed (explicit `name=value` limits, JSON containment and capabilities). Old records miss, which is safe.

**Skips and deviations (accepted or recorded)**

- Review A2: revalidation `InputView` routing has no Context-level failure fixture. Its
  view-level reason coverage exists (`revalidation_exhausts_the_command_budget_after_the_reads_fit`,
  `crates/omni_input_view/src/view/tests.rs`), and the mapping is the same one-line
  constructor as the tested observation site; a Context-level fixture needs a
  revalidation-only failure that no current reachable path produces.
- Review B4: the distinct-map test checks the probed map (roots, defaults, apply keys),
  not task output; the composed task output is covered by the Slice 3 order tests.
- Review B4 (zero-plugin): the short-circuit fixture is added
  (`zero_plugin_pass_records_no_attempt_or_probe`: no attempt and no probe is recorded; the view is opened only inside an attempt, so no attempt means no view was opened).
- Review B1: `workspace.plugin_unmatched` is a retained warning code (like the existing
  `plugin_host.*` warnings), not a `ContextError` variant, so it is not in the
  `ContextErrorInner` catalog test. No existing code fits: `workspace.plugin_composition`
  is a failure, not a skipped entry.
- Slice 5: alias failure after the pass is unreachable; the pre-pass alias test is kept. User accepted, 2026-12-06.
- Slice 5: the plan's dangling own-dependency test is replaced by the real-pass `DanglingTaskDependency` test (no validator change needed).
- Slice 6: containment-unsupported under the production builder is covered by the live-only test, not repeated.
- Slice 6: dependency-binding reload and capability-only identity are covered at the Slice 3 level, not repeated at production level.
- Slice 6: `ProductionDiscoveryOptions::cancellation` has no production-level test; the handle is tested at Slice 2.
- Slice 6: the bench times the warm lookup plus validation (9.7 µs), bound fixed at 1 ms, no calibration.
- Slice 6: `with_production_plugin_discovery` returns `Ok` on every path; the `Result` is kept as the plan specifies.

**Not changed in this slice**

- Done in the follow-up pass: `implementation/plugins/README.md` and `implementation/README.md` status (the requested `plugins/README.md` path does not exist; the plan's README is `implementation/plugins/README.md`); `docs/patterns/diagnostic-prefixes.md` (codes `workspace.plugin_discovery_cancelled`, `workspace.plugin_apply`, `workspace.invalid_plugin_defaults`, `workspace.plugin_composition`, `input_view.command_budget_exhausted`, each grep-verified); `docs/patterns/cache-keys.md` audit note.
- User docs under `apps/site/content`: none needed (no user-facing surface added in this PR).
- `CONTRIBUTING.md`, `docs/tooling.md`, `docs/patterns/README.md`: unchanged; check commands, tooling, patterns and git workflow did not change.

**Final review rounds (closed here)**

- Review B (blocking): B1 plan header (this section); B2 mid-read cancellation
  `cancellation_mid_chunked_marker_read_publishes_nothing`; B3 rename to
  `publish_failures_stay_one_warning_per_root`; B4 root-keyed composition
  `injected_per_root_compositions_stay_with_their_root` and
  `root_without_a_composition_entry_gets_no_layers`. The B2 apply-file route is not
  used: bootstrap-captured apply bytes never take a chunked read in the pass, so the
  hook is on the marker read.
- Review A (blocking): A1 `Host` drops and releases staged bytes
  (`dropping_a_staged_host_releases_its_provisional_bytes`; `publish_inference_cache`
  takes the count first, so no double release); A2 marker observation and final
  revalidation route `InputError` through `ContextErrorInner::InputView`
  (`input_view_code_survives_marker_observation` covers the observation site only;
  the revalidation site has no reachable failure fixture); A3 pre-pass marker
  disappearance is `InputsChanged` and restarts (`marker_missing_before_observation_restarts_the_pass`).

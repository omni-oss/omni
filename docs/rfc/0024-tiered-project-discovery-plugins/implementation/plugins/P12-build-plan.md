# P12 build plan: plugin inspection, notices and CLI/MCP surfaces

**Baseline:** `origin/main` at `e595b68f` (PR #243 merge).
**Spec:** [P12-plugin-inspection-cli-mcp.md](P12-plugin-inspection-cli-mcp.md).
**Status:** revision 18, build complete in PR #246 (draft). The owner approved the
High-risk build and accepted the F07 provenance narrowing on 2026-12-08.
Delivery is one PR into `main`; do not merge, force-push or watch it.

## Goal

Make the accepted plugin discovery pass observable from the CLI, MCP and the shared
API without adding a notice channel or changing discovery, task-cache keys/storage or
inference-cache behavior. The `plugin inspect` report renders the F09 `task_cache`
view from `inspect_cache_eligibility` and the F07 override records in
`inspection.roots[].field_provenance`; today's builtins emit no `cache.enabled`
override, so `omni cache eligibility` itself does not visibly change (synthetic
fixtures cover the populated path). The user can list enabled activations, inspect negotiated
versions/features, dependency read grants, package-system declarations, per-root
dispositions and inference-cache outcomes, F07 field/merge provenance, declared
scopes and effective limits, skipped optional modules, skipped apply patches and
bounded claim summaries. Rejected passes expose no notices or inspection.
Documentation covers plugin configuration and inspection.

## Assessment

**Kind: Medium.** The change spans six library crates plus the `omni` CLI and docs, but every part is additive and
read-only with respect to discovery. It is reviewable in six slices, each ending in a
buildable library or user-visible outcome. It would move to Large only if generic
per-leaf provenance needed new loader/replay infrastructure; this plan uses the
existing F07 override records instead.

**Risk: High.** The plan adds public `OmniApi` methods, a CLI command group, two MCP
tools, an optional `project_config` field and two stable diagnostic codes, and it
reclassifies some host-start failures from `workspace.plugin_discovery` to more
specific codes. `docs/guidelines/core/risk-tiers.md` treats public API and stable
contract changes as High, so this plan takes the High gate: explicit approval before
code, independent review of every slice, two independent final reviews, a rollback
rehearsal and a recorded rollback. No cache-key, inference-record, task-cache
storage/invalidation/execution, remote-cache or security-boundary change is made.
The only existing-output change is the pre-v1 diagnostic remap. The production
`attach_cache_enabled_overrides` call is wiring only: today's builtins create no
`cache.enabled` `FieldOverride`, so F09 `cache eligibility` does not visibly change;
synthetic fixtures cover the populated path. That distinction is in the release note
and rollback.

Four questions:

- **How much changes?** Additive inspection data, one host outcome map and accessors,
  two typed diagnostic mappings, new API/CLI/MCP views, docs.
- **How much is unknown?** Low. Data exists in `Host`, `ActivationGraph`,
  `Composed.overrides`/`override_locations`, `WorkspaceLoadInputs` and
  `RetainedDiscovery`. New state is the retained inspection value, a per-`(activation,
  root)` inference cache counter map recorded at existing lookup sites, and
  `WorkspaceLoadInputs.scope_errors`.
- **How hard is it to undo?** Easy. Remove the additive surfaces and the counter map;
  no persisted format or migration is introduced.
- **How many collaborators/time?** One author plus independent reviewers, about 3-5
  days, matching the package size.

**Next step:** independent plan review. If both PASS, proceed to Slice 1; the owner
approved the High-risk build on 2026-12-08 (see Decisions).

## Scope

In scope:

- A bounded, serializable plugin inspection view built from an accepted pass.
- `plugin list`/`plugin inspect` CLI commands and MCP tools.
- `--plugins` on `project print-config` and `include_plugins` on MCP
  `project_config`, sharing the same report.
- `omni_diagnostic` codes and hints for the plugin failure classes named by P12.
- Notices/diagnostics deduplicated and visible only after the pass is accepted and
  committed, including `workspace.plugin_unmatched`, with workspace-policy and
  selected option-value redaction applied at the API boundary.
- F07 override records (winner, overridden contributors, masked-by-explicit and the
  available overridden `cache.enabled` files) for every root where an override
  record exists.
- Per-`(activation, root)` inference-cache hit/miss counters.
- A bounded F09 task cache-eligibility view (status, deciding tier/source,
  contradictions, unevaluated conditions, `cache.enabled` provenance).
- Declared input scopes and effective contract/input limits.
- User docs pages for plugin configuration and inspection.
- Tests: unit, snapshot-shaped JSON, e2e CLI/MCP, bounds, redaction and rejected-pass
  invisibility.

Out of scope:

- Any Wasm/runtime work, new Cargo feature, P13/P14 files, the sibling thread's work.
- New notice channels or publishing plugin notices outside the existing diagnostics
  and retained data.
- Task-cache formats, remote-cache protocol, `CACHE_KEY_VERSION`, inference-cache
  record encoding or identity inputs.
- New per-leaf provenance infrastructure. P12 renders the closed set of tracked
  fields where F07 records an actual override; a field declared once or declared
  identically by several contributors has no record and is not listed. The winner's
  declaring file and all non-`cache.enabled` files are unavailable by design.
- Capability views. `omni_capabilities` changes are always High and are not needed.
- A new `config` subcommand. `project print-config --plugins` is the required
  existing-inspection flag; `plugin list`/`inspect` cover configuration visibility.

## Existing behavior to preserve

- `Context::with_plugin_discovery` remains the production composition root;
  `with_plugin_discovery_runtime` stays the low-level test/adaptor entry point.
- A rejected pass still publishes no inference records, no notices and no retained
  inspection data.
- `workspace.plugin_discovery`, `workspace.plugin_unmatched`,
  `workspace.plugin_discovery_cancelled` and `workspace.inputs_changed` keep their
  spelling for the cases that stay on those paths.
- Zero-plugin discovery keeps empty discovery data, and its inspection is an
  `Available` empty report.
- Task cache keys, inference identity and publication behavior are untouched.
- Without `--plugins`/`include_plugins`, existing `project print-config` and MCP
  `project_config` stdout/config payload is byte-identical; stderr warnings still
  print as today.

## Design

### 1. One bounded inspection value on retained discovery

Add `crates/omni_context/src/plugin_inspection.rs` with serde-only internal types
plus `Debug`/`Clone`/`Default` as `RetainedDiscovery` requires (no `schemars` in the
core crate). `RetainedDiscovery` gains
`pub inspection: PluginInspection` (defaulted to an empty report so zero-plugin stays
valid). `LoadedContext` gains `plugin_inspection()` and `has_plugin_discovery()`.
`has_plugin_discovery()` means a plugin discovery runtime is configured on the
context, not that retained data exists. The report is built from the accepted pass;
the API synthesizes availability: `NoRuntime` when `has_plugin_discovery()` is false,
`NotPublished` when the runtime exists but `retained_discovery()` is `None`
(read-only/definitions-only), and `Available` otherwise.
`PluginInspection::default()` is the empty report for the zero-plugin short-circuit.
Add `Context::into_loaded_definitions_only_publishing()`: the existing
`LoadEnvironment::DefinitionsOnly` plus `PublicationMode::Publish`. Inspection
commands use it so no environment value or command substitution is evaluated and the
accepted pass still retains/publishes exactly like a normal load. Inspection API
methods do not memoize this mode: they use an existing `Loaded`
context, otherwise load a local definitions-only publishing context and leave
`MaybeLoaded` unchanged, so a later `task_run`/`exec` still gets the normal full load.

```text
PluginInspection
  negotiation: Option<PluginNegotiation>
    envelope, api, features (bounded), skipped optional modules (bounded)
  activations: Vec<PluginActivation>            (bounded at build time)
    effective_id, canonical_name, version, runtime, artifact, negotiated_api
    declared_scopes: Vec<InputScopeInfo>         (bounded; patterns bounded)
    declared_scopes_error: Option<String>        parse failure, if any
    declared: ModuleDeclarationInfo              claims + package systems
    effective: ModuleDeclarationInfo             same source in v0, separate field
    dependencies: Vec<DependencySlotInfo>        (bounded; omitted count)
    assigned_root_count: u64                     exact, before root truncation
    inference_cache: { eligible, reason }
  roots: Vec<PluginRoot>                        (bounded)
    root, project_name: Option<String>          accepted project name, for F09 joins
    dispositions: Vec<ActivationDisposition>    (bounded per root)
      activation, filter kept/declined/not-assigned,
      inference accepted/declined/not-run/not-assigned, cache: { hits, misses }
    field_provenance: Vec<FieldProvenance>      (bounded; overridden bounded per record,
                                                 overridden_omitted per record)
    apply_skips: Vec<ApplySkip>                 (bounded)
  claims: ClaimSummary                          groups {activation, kind, count,
                                                 sample roots} + omitted
  limits: { effective: LimitsInfo, input: InputLimitsInfo }
  omitted: { activations, skipped_modules, features, artifact_modules, dependencies,
             scopes, scope_patterns, package_systems, roots,
             dispositions, provenance, provenance_paths, overridden, claim_groups,
             claim_samples, apply_skips, apply_skip_paths }
```

The P12 acceptance fields are explicit:

- each dependency slot has `declared: {claims, contributions}` and
  `effective: {claims, contributions}` (equal in v0), from the manifest
  `DependencyRead::grants()` and the resolved `ProducerBinding`;
- each activation has `declared` and `effective` `package_systems.publishes` and
  `consumes` (32 per direction) and `claims.publishes`/`consumes` deduplicated to the
  closed 3-kind enum (no overflow is possible); in v0 the declared and
  effective values come from the single module declaration and are kept as separate
  fields so a future per-activation deny has a place;
- each enabled activation has its effective id, canonical name, version, runtime,
  artifact identity (manifest/module digests and entry, `None` when absent) and the
  negotiated `project_discovery` API version;
- negotiation carries the envelope, API and accepted features; skipped optional
  modules carry activation, module, requested range and a stable reason string;
- declared input scopes come from `WorkspaceLoadInputs.scopes`; effective limits
  come from `HostConfig.limits` and the resolved `InputLimits` view.

The inspection builder receives the pass's `Assignments` as well as the host
dispositions. An activation/root pair that was never assigned is `not-assigned` (not
“filter kept”). `PluginActivation.assigned_root_count` is the exact pre-truncation
number of assigned roots whose filter disposition is not `declined`; the API reads
`PluginListEntry.root_count` directly from it. A two-activation, one-root test asserts that the unassigned
activation is not counted and reports `not-assigned`; an all-filter-declined
activation reports `root_count: 0`; a more-than-256-root test asserts the exact count
plus `omitted.roots`.

`PluginInspection.roots` contains only roots with at least one plugin row: a root in
`Assignments`, a host disposition map, claims, `field_provenance`, `apply_skips`, the
inference-outcome map or an index root whose `eligible_activations` is non-empty. An
index root with an empty `eligible_activations` and no other plugin row contributes no
rows and is not included; if it has another row (for example a claim), it is included
with only that row. A non-empty eligibility set is used exactly, never “every enabled
activation”.
Plugin-involved roots are retained before index-only roots under the 256 cap. For a
reported root the row set is the union of `Assignments`, host dispositions, the root's
`eligible_activations` (when non-empty) and activations attributed by claims, field
provenance, apply skips or cache outcomes.
`filter` is `declined`, `kept` or `not-assigned`; `inference` is `accepted`,
`declined`, `not-run` for any assigned pair with no inference outcome (including a
filter-declined pair), or `not-assigned` only when the pair is absent from
`Assignments`. A no-infer or resolution-only activation that is eligible at a root
reports `not-assigned`, not `not-run`. Tests cover an unassigned eligible activation,
a filter-declined assigned pair, a resolution-only activation, a replace/explicit-only
root with empty eligibility, an in-index root with empty eligibility but a claim, and a
mixed more-than-256-root workspace.

**Field provenance.** P12's “field provenance (F07)” is the F07 override record for
every tracked `FieldPath` where an override exists. `Composed.overrides` contains,
per root, `field`, `tier`, `winner`, `overridden` and `masked_by_explicit`;
`Composed.override_locations` adds the declaring origin for overridden
`cache.enabled` declarations. The pass captures these before
`finalize_composed` consumes the layer. A field set once, or set identically by
several contributors, produces no record and is not listed; non-`cache.enabled`
fields have no file location. Every file exposed by field provenance is converted
through `WorkspacePath::from_os_path(root_dir, path)` and rendered with `.as_str()`,
which is workspace-relative and `/`-separated; a path outside the root is omitted with
an omitted counter, so the report never leaks the workspace root. This covers RFC 009's “skipped/replaced contributors and merge
decisions” for the tracked set without touching the loader or extractor.

F09 parity: inferred finalized projects are passed through
`attach_cache_enabled_overrides` with the captured overrides/locations before they
enter the extractor. The API response includes a bounded F09 `task_cache` view
computed by `handle_plugin_inspect` with the existing `inspect_cache_eligibility`; it
is not stored on `RetainedDiscovery`, so `omni_context` does not depend on
`omni_task_executor`. Status, tier, contradictions and
`cache.enabled` provenance are the same data F09 already exposes. For the plugin
field-provenance block, an F09 task-scope entry maps to the plugin
`tasks.<display_task_key>.cache.enabled` record for that task, and an F09 project-scope
entry maps to the root-level `cache.enabled` record. `PluginRootView.project_name`
carries the accepted project name, so the F09 `project#task` label joins by name and
`display_task_key` even when the name differs from the root path; a fixture covers
that difference. In the synthetic fixture, every F09 `overridden` entry appears in the
mapped record when that record and its overridden list fit the caps; otherwise the
record's `overridden_omitted` and the F09 task's
`task_cache.tasks[].cache_enabled_provenance.overridden_omitted` counter identify
truncation and `omni cache eligibility` remains authoritative. The report may
additionally contain masked and non-`cache.enabled` records that F09 does not expose.
Today's builtins produce no production `cache.enabled` override, so this remains
synthetic coverage; the CLI/MCP e2e fixtures assert the field-provenance arrays/keys
(and a non-cache override such as a mixed JS+Rust project name), while the unit/API
fixture covers the populated override caps. They do not claim a production plugin
emits a `cache.enabled` override.

**Inference-cache status.** `Host` gains a map of
`(activation, root) -> { hits, misses }`, updated wherever `inference_hits`/
`inference_misses` are incremented plus the empty-lookup miss, for filter, inference
and resolution. `misses` counts a lookup with no usable candidate and each candidate
validation failure; `hits` counts an accepted candidate. `OnWorkspace` has no root; it
updates only the aggregate metrics and never inserts a root key. The host map follows
the actual pass pairs (`O(activations × assigned roots)`, two integers per pair); only
the serialized report is truncated to the caps below, and the overflow is counted.
Cold and warm passes assert each pair, including two activations on one root.

The retained inspection caps activations at 128 at build time and reports
`omitted.activations`; the request filter runs over that retained, already-capped
report, so a row dropped by the retained cap is not recoverable. The remaining bounds
are constants in the module: 64 skipped modules, 64 features,
32 artifact module digests per activation, 32 dependencies per activation, 32 package
systems per declaration direction with one combined `omitted.package_systems`
counter, 3 claim-kind entries per direction (the closed enum, no overflow), 8 scopes
per activation,
32 include/exclude patterns per scope, 256 roots,
128 dispositions per root, 64 provenance records per root, 16 overridden contributors
per record, 64 claim groups with 8 sample roots each, 64 apply skips per root. Every
overflow is counted in `omitted` (apply-skip overflow is summed across roots), never
silently dropped. The global `omitted.overridden` is the sum of each
`FieldProvenance.overridden_omitted`; the two are computed from the same counter. When a root or activation is itself dropped by a parent cap, the
parent's omission counter subsumes its nested lists; the builder does not double-count
them. The ordering is by effective id,
root, activation and field so JSON is deterministic. Building the inspection adds no
I/O.

### 2. Host accessors and pass wiring

Add read-only accessors to `omni_plugin_host` without changing identity encoding:

- `ArtifactIdentity::manifest_digest_hex()` and `module_digests_hex()` (hex strings
  derived from the already-stored digests; no byte encoding changes).
- `Host::negotiated()` returning the negotiated session.
- `Host::inference_outcomes()` returning the per-`(activation, root)` hit/miss map.
- A composition-root helper
  `inference_cache_eligibility(host, activation, allow_inference, inference_runtime,
  scope_result, config)` (in `plugin_discovery`, not a `Host` method) requires: a
  published pass (`allow_inference`), the runtime the host actually used with the
  pass's input view (a `None` store is `inference-cache-disabled`), available
  inputs, a real host build identity, `HostConfig.identity.cache_enabled()`, the
  activation's artifact identity, a cached hook (on-workspace/filter/inference/
  resolution) and a successfully parsed `activation_input_scopes`. `allow_inference`
  is passed explicitly from the pass to the builder, not read from host state. Each
  false case has a distinct
  stable `inference_cache.reason` string; a scope parse failure is ineligible, never
  a panic. The checks are evaluated in this precedence order, and the first false
  condition wins: `inference-not-allowed`, `module-not-scheduled`,
  `missing-cached-hook`, `no-artifact-identity`, `inference-cache-disabled`,
  `inference-inputs-unavailable`, `host-identity-unavailable`,
  `invalid-input-scopes`. A test covers multiple simultaneous false conditions.

In `plugin_discovery.rs`, after `accept_pass`, build `PluginInspection` from the host
graph, negotiation, dispositions, assignments, committed claims, inference outcomes,
the root index, the finalized project set (root → `FinalizedProject.config.name` for
`project_name`, `None` when no accepted project exists) and the live
`WorkspaceLoadInputs`. `WorkspaceLoadInputs` gains
`scope_errors: BTreeMap<String, String>` filled by `declared_scopes()` when a manifest
input scope fails to parse, so the report can show `declared_scopes_error` without
re-parsing. The value is `"<include|exclude>[<index>]: <parser message>"` with a
0-based index, joined with `"; "` when both directions fail; only the first failing
pattern per direction is reported, and the format is pinned in the API snapshot. `prepare_root_apply` returns the apply
report's skipped patches as well as the loaded layers; collect them with their root
and make `file` workspace-relative before it reaches the wire. A failed conversion
omits the file and increments `omitted.apply_skip_paths`. In the composition
loop, capture `Composed.overrides`/`override_locations` before `finalize_composed`,
attach the bounded provenance records to that root, and call
`attach_cache_enabled_overrides` on the finalized project.

The notice path stays transactional. `PreparedDiscovery::commit` continues to merge
host notices and cache warnings into `retained.diagnostics`, where
`workspace.plugin_unmatched` already lives. The API reads that single collection
after commit; no second notice list is created. `Drop` on a rejected prepared pass
exposes no inspection. `inspection` is only present on `RetainedDiscovery`, so the
read-only absence is represented by the API's `NotPublished`, not by a fake report.

### 3. Diagnostics for the named failure classes

Map host startup failures by variant group instead of flattening all of them into
`workspace.plugin_discovery`:

| Failure class                            | Code                                                                           | Hint                                                                                           |
| ---------------------------------------- | ------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------- |
| Unsupported built feature                | `plugin_configuration.unsupported_feature` (existing)                          | rebuild with the named feature or disable the activation                                       |
| Incompatible module/API/feature/envelope | `workspace.plugin_incompatible_module`                                         | check manifest `protocol`, module `api`, `requires_features` and the host feature sets         |
| Binding/identity/slot/producer/ownership | `workspace.plugin_binding`                                                     | check enabled ids, `dependency_bindings`, declared slot producers and package-system ownership |
| Dependency cycle                         | `workspace.plugin_binding`                                                     | names the activations in the cycle and asks the user to remove or rebind one edge              |
| Declared/registered hook mismatch        | `workspace.plugin_incompatible_module`                                         | check the module's declared hooks against the registered handlers                              |
| Other stage/query failure                | `workspace.plugin_discovery` (existing)                                        | inspect the activation, hook output and captured inputs                                        |
| Rejected pass                            | `workspace.inputs_changed` / `workspace.plugin_discovery_cancelled` (existing) | retry, or inspect the reported cancellation; nothing was published                             |

`NegotiationError` is split: `DuplicateActivation`, `UnknownActivation`,
`UnknownSlot`, `UnknownProducer`, `IncompatibleBinding`, `SkippedProducerStillBound`
and `BindingProducerHasNoDiscovery` map to `workspace.plugin_binding`;
`DuplicateModuleName`, `InvalidProtocolRange`, `InvalidApiRange`,
`NoCompatibleEnvelope`, `RequiredModuleUnsupported`,
`RequiredFeatureUnsupported` and `RequiredFeatureCombinationUnsupported` map to
`workspace.plugin_incompatible_module`. `ActivationError` maps to
`workspace.plugin_binding`; `DependencyCycle` carries its activation list in the
message/hint. `HookSetError` maps to `workspace.plugin_incompatible_module` with a
hook-specific hint.

Add the two typed `ContextErrorInner` variants at the
`Host::start_with_budget` call. Existing codes and hints are untouched. Because the
remap changes which code some existing failures report, a CLI e2e test runs
`omni project list` in a workspace that enables the builtin JavaScript plugin with a
`dependency_bindings` entry for a slot the module does not declare. Workspace
validation accepts the shape, the host graph returns `UnknownSlot`, and the test
asserts `error[workspace.plugin_binding]`, the binding hint and exit status 2.
`DuplicateEffectiveId` is not reachable in the current builtin-only wiring; workspace
validation rejects it before the host starts, and the variant remains mapped for later
external activations. The plugin inspection guide and release-note
paragraph record the pre-v1 change. Update
`docs/patterns/diagnostic-prefixes.md` and add `omni_codes::get` assertions for both
codes.

### 4. Shared API operation, redaction and project-config flag

Add `crates/omni_api/src/operations/plugin.rs`. Keep the internal context types
serde-only and define a full schema'd wire mirror here, with explicit conversions:
`PluginInspectionView`, `PluginNegotiationView`, `PluginActivationView`,
`DependencySlotView`, `ModuleDeclarationView`, `InputScopeView`, `PluginRootView`,
`ActivationDispositionView`, `FieldProvenanceView`, `ApplySkipView`, `ClaimSummaryView`,
`LimitsView`, `InputLimitsView`, `PluginInspectionOmittedView`, `PluginMetricsView`,
`PluginNoticeView` and `CacheInspectionView`. `PluginInspectionView.omitted` carries
every internal counter; `PluginListResponse.omitted` is the internal activation
overflow. The internal
`omni_context::PluginInspection` is never used as a schema type.

- `PluginListResponse { availability, plugins: Vec<PluginListEntry>, omitted: u64 }`
  with effective id, canonical name, version, runtime, artifact digest/entry,
  negotiated API, inference-cache eligibility and root count. `omitted` carries the capped
  activation overflow from `PluginInspection.omitted.activations`; the human list
  prints `<omitted> more activation(s)` and the API snapshot asserts it. A bare
  vector is not used.
- `PluginInspectRequest { activation: Option<String> }` and
  `PluginInspectionResponse { availability, inspection: Option<PluginInspectionView>,
  task_cache: Option<CacheInspectionView>, metrics: PluginMetricsView,
  notices: Vec<PluginNoticeView>, notices_omitted: u64 }`. `handle_plugin_inspect`
  computes `task_cache` with `omni_task_executor::inspect_cache_eligibility` on the
  loaded context with an `ExecutionConfig` built from `Call::all_tasks()`, and
  converts it to a bounded
  `CacheInspectionView` (256 tasks, 64 contradictions, 64 unevaluated conditions and
  16 overridden contributors per task provenance). Its explicit
  `omitted { tasks, contradictions, unevaluated_conditions, paths }` counts each
  list's overflow and files that cannot be made workspace-relative; each task
  provenance also has `overridden_omitted`. A dropped parent task/contradiction
  subsumes its nested counts.
  Every `PathBuf` file field in the view (task provenance, overridden files and both
  contradiction files) is converted through `WorkspacePath::from_os_path` to a
  workspace-relative `/` string; a path that fails conversion is `None` and increments
  `task_cache.omitted.paths`. A planning/meta/graph error from
  `inspect_cache_eligibility` propagates as the
  command error; it is never silently converted to `task_cache: None`.
  `project-config --plugins` has only entries and retained discovery, so it sets
  `task_cache: None`; `plugin inspect` is the full F09 surface. With
  `include_plugins: true` and no plugin runtime, `plugins` is present with
  `availability: no-runtime` and no data; an unknown activation, or one omitted by the
  retained cap, is an error naming the requested id and, when activations were
  omitted, the `omitted.activations` count. `task_cache` is not narrowed by
  the `activation` filter. `activation` filters
  activations, root dispositions, claim groups, `apply_skips`, skipped optional
  modules and notices by their activation attribution. The filter runs over the
  retained, already-capped report; rows dropped by the retained caps are not
  recoverable, and `omitted` counters are unchanged. A root disposition whose
  activation was dropped by the activation cap is likewise omitted. A >128-activation
  test pins that capped behavior and the omitted disposition. A field-provenance record is
  included when the requested activation equals its `winner` or appears in
  `overridden`; it does not change the pass. Diagnostics without an activation (such as
  `workspace.plugin_unmatched`) are included for every filter. The filter sees only
  the retained notices; the 64-item cap and `notices_omitted` remain global, so a
  filtered activation may have no notice while omitted counts stay non-zero. `metrics` converts
  `RetainedDiscovery.metrics` and `notices` converts
  `RetainedDiscovery.diagnostics`; the existing `MAX_DISCOVERY_DIAGNOSTICS = 64` cap
  and `diagnostics.omitted` are preserved. `PluginNoticeView` carries code, severity,
  message, activation, hook, root, path and the dedup `count`.
- `OmniApi::plugin_list`/`plugin_inspect` use an existing `Loaded` context or a local
  `into_loaded_definitions_only_publishing()` reference; they never memoize the
  definitions-only context into `MaybeLoaded` and never use the environment-evaluating
  normal load. A test calls `plugin_inspect` then `task_run` on one API and asserts
  the task still sees the project environment.
- `handle_plugin_list`/`handle_plugin_inspect` read `LoadedContext` only.
  `handle_plugin_inspect` requires `TSys: TaskExecutorSys` for
  `inspect_cache_eligibility`; `handle_plugin_list` does not. `NoRuntime`
  and `NotPublished` return matching availability with `inspection: None`,
  `task_cache: None`, an all-zero `PluginMetricsView` and empty `notices`; a zero-plugin
  runtime is `Available` with empty data. `NotPublished` is synthesized from
  `has_plugin_discovery()` plus `retained_discovery().is_none()`. `Available` always
  carries `inspection: Some(...)`, including `Some(empty)` for a zero-plugin runtime;
  consumers can distinguish empty from absent.

**Redaction.** Define one helper over `&WorkspaceConfiguration` that resolves
`RedactPolicy::resolve(&[&workspace.redact])` and passes the raw plugin options to
`RedactPolicy::redactor_for_json(RedactCategory::Inputs, ...)`. Its existing
`flatten_json_leaves` implements RFC 0022's ancestor-key selection (`inputs: [token]`
also covers `token.secret`). `only` matches dotted leaf names and redacts each
selected value unconditionally, whatever its length; `all` uses `bulk_value` with the
documented minimum length. Booleans and numbers are handled by that same
flattener: `only` redacts a matched name unconditionally, while `all` applies the bulk
minimum (4 characters: `1`/`abc` are skipped, `true`/`abcd` are redacted). There is no
name-based secret allowlist: RFC 0022 says what is redacted is declared by policy,
never guessed from names. Plugin options therefore use the
`inputs` category, and `redact.mode: none` disables this helper.

The projection is field-level, not whole-response: only user-derived text is
redacted — `notices[].message`, `notices[].path`,
`inspection.roots[].apply_skips[].file`/`.reference`,
`inspection.roots[].field_provenance[].overridden[].file`,
`inspection.activations[].artifact.entry`, `plugins[].artifact.entry`,
`inspection.activations[].declared_scopes_error`,
`task_cache.tasks[].cache_enabled_provenance.file`,
`task_cache.tasks[].cache_enabled_provenance.overridden[].file`,
`task_cache.contradictions[].dependent_file`/`.dependency_file`/`.message` and
the artifact entries already listed. Root paths and enum source labels are
identifiers. Enum/status/code/field-name/contributor
identifiers, package-system ids, declared scope patterns, `apply_skips[].task`,
claim sample roots, artifact digests and stable schema keys are treated as identifiers
and never value-redacted; their file/reference companions are handled above. `redact_url_userinfo` is applied to the same
message/locator/entry fields. Apply the helper only to `PluginListResponse`,
`PluginInspectionResponse` and the `plugins` value of the flagged project-config
branch. `ProjectConfigResponse.config` and `ProjectConfigResponse.warnings` are never
redacted by this helper, so unflagged output is byte-identical. `redact_url_userinfo`
covers URL/`ssh://`/`https://` userinfo; plugin git sources use `Url`, and a test pins
both accepted URL forms without adding scp parsing.

- Provide `project_config_with_plugins(selector, include_plugins)` and keep
  `project_config(selector)`. A new
  `Context::load_project_config_entries_with_discovery()` returns entries plus
  retained discovery so the flag does not load the workspace twice; the existing
  `load_project_config_entries()` delegates and discards the retained value.
- Every optional response field uses `#[serde(skip_serializing_if = "Option::is_none")]`
  so TOML output with absent artifacts/negotiation is valid.

### 5. CLI and MCP surfaces

CLI (`omni_cli_core`, plus the dispatch arm in `cli/omni/src/lib.rs`):

- `omni plugin list [--json] [--raw]` and
  `omni plugin inspect [ACTIVATION] [--json] [--raw]`.
  Human output is pinned: list lines are
  `<effective_id>  <canonical_name>@<version>  <runtime>  <negotiated_api>  <inference_cache>`
  where `inference_cache` is `ready` or `reason:<spelling>`; when the activation
  overflow is non-zero the last line is `<omitted> more activation(s)`;
  inspect prints one block per activation (`activation <id> (<name> <version>,
  <runtime>)`, `negotiated api`, `cache`, `slots`, `scopes`) then one block per root
  (`root`, `project_name` or `-`, dispositions, field provenance, apply skips) and a final bounded `notices`
  block with the omitted count, then a bounded `task cache` block that mirrors the
  existing `cache eligibility` `task_line` format on the mirrored view via a single
  shared `pub(crate)` formatter factored into `commands/cache.rs`, and shows the
  contradiction count. Absent
  values print `-`. Claim summaries, limits, package systems, artifact identity and
  metrics are JSON/MCP-only; the human output is a compact summary. `--json` prints the
  schema'd API value and follows the existing `omni cache eligibility --json`
  inspection convention; `--raw` suppresses the load log. Both commands use the
  definitions-only publishing load, so no environment value or command substitution
  runs; inspection is `Available` and the accepted inference records may be
  published like any other load.
- `omni project print-config --plugins` prints exactly the existing config
  serialization when the flag is absent. With the flag, every format serializes a
  typed `ProjectConfigPluginsOutput { config: ProjectConfiguration, plugins:
  PluginInspectionResponse }` wrapper. It intentionally drops `warnings` from stdout;
  warnings still print only to stderr as today.
  There is no human-mode change to this command.
  Add e2e snapshots for JSON, YAML and TOML, plus the unflagged shape, and include a
  TOML case with absent artifact/negotiation.
- Parsing tests for the new flags and subcommands.

MCP (`omni_mcp_core`):

- New `plugin_list` and `plugin_inspect` tools whose model types reuse the API
  response shapes. They use the same definitions-only publishing load as
  `OmniApi::plugin_list`/`plugin_inspect` (no environment evaluation or command
  substitution). They are non-mutating for workspace/user files, so the MCP read-only
  hint is kept, but accepted inference records may be published; the tool description
  and guide say so.
- `project_config` params gain optional `include_plugins` (default false) and the
  result gains optional `plugins`, omitted when absent. Add the field to the manual
  `Deserialize` `Raw` struct and read the bool into a local before
  `ProjectConfigParams::into_selector(self, ...)`, which consumes `self`.
- Register in `tool_list`, `dispatch_bound` and `shared_working_dir`; add schema,
  dispatch, project-config and shared-mode tests for both new tools and the flag.
  Update the exact MCP tool-name list and the read-only tool list in
  `tests/omni-tests/src/mcp.e2e.spec.ts` before adding the new cases, including the
  test title that literally says “all 26 expected tools” (there is no separate count
  constant).

### 6. Docs and verification

- `apps/site/content/docs/guides/plugin-configuration.mdx`: the workspace `plugins`
  list, builtin vs local/git sources (noting that external activation is not wired
  yet and currently reports `workspace.plugin_unmatched`), `enabled`, `id`, options,
  dependency bindings, defaults/apply and the build-feature requirement.
- `apps/site/content/docs/guides/plugin-inspection.mdx`: `omni plugin list/inspect`,
  `--plugins`, the MCP tools, each field and its exact spelling, the bounds,
  redaction, the diagnostic codes and the pre-v1 remap, the `task_cache` F09 view and
  the relationship to the standalone `cache eligibility` command, and that only F07
  override records are shown (no single-declaration winner and no
  non-`cache.enabled` file).
- Update `docs/patterns/diagnostic-prefixes.md`, the plugin implementation status
  table, this plan's slice/reviewed-SHA table and the “Release note” section of
  `plugin-inspection.mdx` for the diagnostic remap and the attach call as wiring-only
  (today's builtins produce no visible F09 change).

## Wire spellings

Pinned in the API snapshot and shared by CLI/MCP:

- `FieldPath`: `name`, `description`, `env`, `meta.<dotted.path>`, `dependencies`,
  `cache.enabled`, `tasks.<display_task_key>.cache.enabled`,
  `tasks.<display_task_key>.dependencies`, `tasks.<display_task_key>.with`,
  `cache.key`, `cache.key.defaults`, `cache.output`, `output_logs`.
  Task components use `omni_configurations::display_task_key`.
- `SkipReason`: `no-supported-api`, `unsupported-module-name`,
  `unsupported-required-feature`.
- `ApplySkipReason`: `task-not-inferred`, `dependency-target-not-inferred` (the
  existing `as_str`).
- `FieldProvenance.tier`: `emitted` or `applied` (F07 `OverrideTier`);
  `FieldProvenance.overridden_omitted` counts overridden contributors beyond the cap.
- `task_cache.omitted`: `{ tasks, contradictions, unevaluated_conditions, paths }`.
- `task_cache.tasks[].cache_enabled_provenance.overridden_omitted` counts F09
  overridden contributors beyond the per-task cap; there is no global F09 overridden
  counter.
- `PluginRootView.project_name` is the accepted project name and is omitted when the
  root has no accepted project (the human output prints `-`); it is the join key for
  F09 `project#task` labels and follows the optional-field skip rule.
- `InferenceCacheReason`: `inference-cache-disabled`, `no-artifact-identity`,
  `host-identity-unavailable`, `inference-inputs-unavailable`,
  `inference-not-allowed`, `module-not-scheduled`, `missing-cached-hook`,
  `invalid-input-scopes`. These
  describe inference-record reuse, not F09 task-cache eligibility.
- `ClaimKind`: `package-identity`, `workspace-membership`, `package-dependency`
  (the contract spelling).
- `Availability`: `no-runtime`, `not-published`, `available`.
- Dispositions: filter `kept`/`declined`/`not-assigned`; inference
  `accepted`/`declined`/`not-run`/`not-assigned`.
- All file fields (`field_provenance.overridden[].file`, `apply_skips[].file`,
  `task_cache.tasks[].cache_enabled_provenance.file`, `task_cache.tasks[].cache_enabled_provenance.overridden[].file`,
  `task_cache.contradictions[].dependent_file` and `.dependency_file`) are
  workspace-relative `/`-separated paths. The standalone F09 command keeps platform
  separators today, so parity assertions normalize both sides to `/`; the report
  itself is always `/`.
- `runtime`: `native` or `wasm` (the manifest spelling).
- Artifact digests are lowercase hex; `entry` is the manifest entry string.

## Acceptance mapping

| P12 acceptance                                                                          | Where satisfied                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| --------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Snapshot tests per surface                                                              | API JSON tests for `plugin_list` and `plugin_inspect` with a fixture activation that has a dependency slot and a synthetic override record; CLI e2e `plugin list --json`, `plugin inspect --json` and `project print-config --plugins` in three formats; MCP e2e `plugin_list`, `plugin_inspect` and `project_config` with `include_plugins`                                                                                                                             |
| Dependency slot declared/effective `read.claims`/`read.contributions`                   | `PluginActivation.dependencies[].declared` and `.effective`, asserted with a non-empty slot in the API/unit fixture; CLI/MCP e2e assert the empty builtin array shape                                                                                                                                                                                                                                                                                                    |
| Module declared/effective `package_systems.publishes`/`consumes`                        | `PluginActivation.declared/effective.package_systems`, asserted in all snapshots                                                                                                                                                                                                                                                                                                                                                                                         |
| Redaction of paths/values                                                               | API/unit test with a policy-selected short option secret and an absolute apply input (populated redaction); CLI/MCP e2e assert the relativized apply path, no option dump and unchanged stable field names; unselected numeric/boolean/one-character options stay unchanged                                                                                                                                                                                              |
| Bounded output on large workspaces                                                      | Unit test exceeds every cap (activations, skipped modules, features, artifact modules, dependencies, package systems, scopes, patterns, roots, dispositions, provenance, overridden, claim groups, claim samples, apply skips, notices) and every F09 `task_cache` cap (tasks, contradictions, unevaluated, overridden, paths), asserting every omitted counter; a separate outside-root fixture increments `provenance_paths`; `PluginListResponse.omitted` is asserted |
| Notices absent for rejected passes                                                      | Existing rejected-pass tests extended to assert no retained inspection, diagnostics or notices through the error path; `NotPublished` and `NoRuntime` are covered separately; unmatched-entry test asserts `workspace.plugin_unmatched` appears only after commit                                                                                                                                                                                                        |
| Diagnostics for unsupported feature, incompatible module, binding errors, rejected pass | Unit tests map each variant group to its code/hint; CLI e2e undeclared-slot binding case pins code, hint and exit 2; unsupported feature and rejected pass keep existing coverage                                                                                                                                                                                                                                                                                        |
| Field provenance and merge decisions                                                    | The API/unit snapshot shows populated F07 records: winner, overridden, masked-by-explicit and overridden `cache.enabled` files; CLI/MCP e2e assert the field keys/empty shapes plus a non-cache `name` override, not populated `cache.enabled` records; a test asserts a single-declaration field has no record; overflow counters identify truncation beyond the caps                                                                                                   |
| F09 cache eligibility                                                                   | `plugin inspect` includes the bounded `task_cache` view from `inspect_cache_eligibility` (status, tier, contradictions, unevaluated conditions, provenance); `project_config --plugins` omits it; the parity test covers the cache.enabled records that fit the caps                                                                                                                                                                                                     |
| Inference-cache hit/miss                                                                | Cold/warm pass test asserts per-`(activation, root)` hits/misses, two activations on one root, and `OnWorkspace` only in aggregate metrics                                                                                                                                                                                                                                                                                                                               |
| Docs pages for plugin configuration and inspection                                      | Two new `apps/site/content` pages                                                                                                                                                                                                                                                                                                                                                                                                                                        |

## Slices

Each slice is committed, checked and independently reviewed against its acceptance
before the next slice. The reviewed SHA is recorded in the table below. Dependencies:
Slice 2 needs Slice 1; Slice 3 needs Slices 1-2; Slice 4 needs Slices 2-3; Slice 5
needs Slices 2-4; Slice 6 needs all slices.

### Slice 1: internal inspection data, host state and pass wiring

**Files**

- `crates/omni_context/src/plugin_inspection.rs` (new), `lib.rs`,
  `plugin_discovery.rs`, `loaded_context.rs`, `context.rs`
  (`Context::has_plugin_discovery()` runtime-presence accessor)
- `crates/omni_plugin_host/src/identity.rs`, `host.rs`
- `crates/omni_configurations/src/layer.rs` only if the attach call needs a public
  re-export (it is already public)

**Work**

- Internal inspection types, every bound and omitted counter, stable spellings that
  do not need the API.
- Host digest/negotiation/outcome accessors; per-`(activation, root)` cache counters;
  `inference_cache.eligible`/reason with all conditions.
- Pass wiring for provenance, apply skips, field provenance, scopes, limits,
  `attach_cache_enabled_overrides`, zero-plugin empty report, read-only absence.
- Update the stale `LoadedContext::retained_discovery` doc: `None` also covers
  read-only/definitions-only loads, not only a missing runtime.
- `WorkspaceLoadInputs.scope_errors` from `declared_scopes()`.

**Tests**

- Context fixture with a dependency slot: effective/canonical id, artifact digests,
  negotiated API, envelope/features, declared/effective read grants,
  declared/effective package systems, dispositions, per-root cache counts, field
  provenance (override, masked, non-overridden, workspace-relative files), unmatched
  apply reasons, bounded claim groups, declared scopes and limits, and the
  `declared_scopes_error` representation when scopes fail to parse. A synthetic
  `Composed` override location outside `root_dir` asserts no file is emitted and
  `omitted.provenance_paths == 1`. An outside-root `SkippedApply.file` asserts the
  file is omitted and `omitted.apply_skip_paths == 1`. The scope-error
  fixture omits `OnWorkspace`, because that hook rejects an invalid scope before a
  report exists; filter/inference/resolution degrade with the error recorded.
- Large-workspace bound test for every cap. Collection caps are enforced by
  `plugin_inspection::apply_caps` at the end of `build_plugin_inspection`; the
  `every_collection_cap_truncates_and_counts` test exercises that authoritative guard
  directly, including the per-record `overridden_omitted` and global sum invariant.
- Cold/warm cache test with two activations on one root and an `OnWorkspace`-only
  pass.
- Rejected pass keeps inspection absent and publishes no records; zero-plugin is an
  empty report; inferred finalized projects carry `task_cache_enabled_overridden`
  from the production attach call.

**Checks**

`cargo fmt -p omni_context -p omni_plugin_host -p omni_configurations -- --check`,
`cargo clippy -p omni_context -p omni_plugin_host -p omni_configurations --all-targets -- -D warnings`,
`cargo test -p omni_context -p omni_plugin_host -p omni_configurations`,
`cargo test -p omni_task_executor --test key_parity`,
`cargo test -p omni_task_executor --test plugin_discovery_e2e`,
`cargo test -p omni_collector`.
Record that no key golden was edited and `CACHE_KEY_VERSION` is unchanged.

### Slice 2: API list/inspect, notices, redaction and project-config flag

**Files**

- `crates/omni_api/src/operations/plugin.rs` (new), `operations/mod.rs`, `api.rs`,
  `lib.rs` (re-exports), `operations/project.rs`, `tests/integration.rs`
- `crates/omni_mcp_core/src/tools/project.rs` (update the `ProjectConfigResponse`
  test literal for the new optional field; no MCP behavior yet)
- `crates/omni_context/src/context.rs` (`load_project_config_entries_with_discovery`,
  `into_loaded_definitions_only_publishing`)

**Work**

- Schema'd list/inspect responses, availability synthesis, metrics/notices from
  retained discovery.
- Shared redaction helper and only-report application.
- `project_config_with_plugins` and the optional `plugins` field.
- `Context::into_loaded_definitions_only_publishing` and the non-memoizing inspection
  API load path.

**Tests**

- API JSON snapshot, including dependency slot and field provenance.
- Redaction: a policy-selected parent key redacts nested string leaves; `only`
  redacts short selected values unconditionally, `all` uses the 4-character
  `bulk_value` boundary (`1`/`abc` skipped, `true`/`abcd` redacted); a selected
  numeric/boolean leaf under `only` is redacted and an unselected one is unchanged;
  unselected values equal to stable field names (`available`, `kept`) are unchanged;
  an absolute apply input is relativized before output; `https://` and `ssh://`
  userinfo is redacted; task-cache provenance/contradiction text is covered.
- No-runtime, read-only (`NotPublished`) and zero-plugin (`Available`) list/inspect.
- Unmatched plugin notice appears after commit and not on rejection; notices fit the
  64-item cap and overflow increments `notices_omitted`; `PluginListResponse.omitted`
  reports activation overflow.
- `plugin_inspect` includes the bounded `task_cache` F09 view and its
  `cache_enabled_provenance` maps to the plugin report for records that fit the caps;
  a fixture exceeds 256 tasks, 64 contradictions, 64 unevaluated conditions and 16
  overridden contributors and asserts every `CacheInspectionView` omitted counter.
  A `#[cfg(windows)]` fixture (or a shared `from_windows_path` test helper) asserts
  every F09 view file field is `/`-separated and no `\` remains; an outside-root path
  triggers `task_cache.omitted.paths`.
  `project_config --plugins` sets `task_cache: None`.
- Project config includes/omits `plugins`; unflagged config/warnings unchanged.

**Checks**

`cargo fmt -p omni_api -p omni_context -p omni_mcp_core -- --check`,
`cargo clippy -p omni_api -p omni_context -p omni_mcp_core --all-targets -- -D warnings`,
`cargo test -p omni_api -p omni_context -p omni_mcp_core`.

### Slice 3: diagnostics codes and hints, including the CLI boundary

**Files**

- `crates/omni_context/src/context.rs`, `plugin_discovery.rs`, `diagnostic_tests.rs`
- `cli/omni/tests/diagnostics.rs`
- `tests/omni-tests/src/plugin.e2e.spec.ts` (new; diagnostic case only)
- `docs/patterns/diagnostic-prefixes.md`

**Work**

- `workspace.plugin_incompatible_module` and `workspace.plugin_binding` variants.
- Variant-group mapping, cycle-specific hint and hook-specific hint; stage/query
  failures keep `workspace.plugin_discovery`.
- CLI e2e binding case (undeclared slot) for the remapped code, hint and exit 2.

**Tests**

- One case per variant group asserts the code and an actionable hint.
- `omni_codes::get` finds both codes; the CLI registry test validates ownership.
- Update `a_dependency_binding_edit_takes_effect_on_reload` and
  `discovery_dependency_binding_edit_reaches_graph_on_reload` to expect the new
  `PluginBinding` kind while keeping the undeclared-slot message assertion.
- Existing codes and cancellation/restart tests stay green.

**Checks**

`cargo fmt -p omni_context -p omni -- --check`,
`omni run build -p @omni-oss/bridge-service`,
`cargo clippy -p omni_context -p omni --all-targets -- -D warnings`,
`cargo test -p omni_context -p omni_codes -p omni_diagnostic`,
`cargo test -p omni_cli_core --test code_registry`,
`cargo test -p omni --test diagnostics`,
`cargo test -p omni`,
`bun x oxfmt --check tests/omni-tests/src`,
`bun x oxlint tests/omni-tests`,
`cd tests/omni-tests && bun x tsc --noEmit -p tsconfig.json`,
`cd tests/omni-tests && bun x vitest --config ./vitest.config.e2e.ts run src/plugin.e2e.spec.ts` (diagnostic case).

### Slice 4: CLI plugin commands

**Files**

- `crates/omni_cli_core/src/commands/plugin.rs` (new), `commands/mod.rs`,
  `commands/cache.rs` (share a `pub(crate)` task-cache line formatter)
- `cli/omni/src/lib.rs` (dispatch arm)
- `tests/omni-tests/src/plugin.e2e.spec.ts` (extend the diagnostic case from Slice 3)
- `apps/site/content/docs/references/commands/**` regenerated for `plugin`

**Work**

- `plugin list`/`plugin inspect` with `--json`, `--raw` and the pinned human format.
- Parsing and human-format unit tests; e2e snapshots.

**Checks**

`cargo fmt -p omni_cli_core -p omni -- --check`,
`omni run build -p @omni-oss/bridge-service`,
`cargo clippy -p omni_cli_core -p omni --all-targets -- -D warnings`,
`cargo test -p omni_cli_core -p omni`,
`cargo build -p omni`,
`bun x oxfmt --check tests/omni-tests/src`,
`bun x oxlint tests/omni-tests`,
`cd tests/omni-tests && bun x tsc --noEmit -p tsconfig.json`,
`cd tests/omni-tests && bun x vitest --config ./vitest.config.e2e.ts run src/plugin.e2e.spec.ts`,
`omni run gen:declspec -p @omni-oss/site`,
`omni run gen:refdocs -p @omni-oss/site`,
`bun x oxfmt --check apps/site/content/docs/references`.

### Slice 5: project-config flag and MCP tools

**Files**

- `crates/omni_cli_core/src/commands/project.rs`
- `crates/omni_mcp_core/src/tools/plugin.rs` (new), `tools/mod.rs`,
  `model/plugin.rs` (new), `model/mod.rs`, `model/project.rs`, `tools/project.rs`,
  `server.rs`
- `tests/omni-tests/src/project.e2e.spec.ts`, `mcp.e2e.spec.ts`,
  `mcp-shared.e2e.spec.ts`
- `apps/site/content/docs/references/commands/**` regenerated for
  `project print-config --plugins`

**Work**

- `project print-config --plugins` wrapper in all formats; unflagged output pinned.
- MCP `plugin_list`/`plugin_inspect`, shared working-dir support and
  `project_config.include_plugins` (manual `Raw` deserializer; destructure before
  `into_selector`).
- Schema, dispatch, project-config and shared-mode tests.

**Checks**

`cargo fmt -p omni_cli_core -p omni_mcp_core -p omni -- --check`,
`omni run build -p @omni-oss/bridge-service`,
`cargo clippy -p omni_cli_core -p omni_mcp_core -p omni --all-targets -- -D warnings`,
`cargo test -p omni_cli_core -p omni_mcp_core -p omni`,
`cargo build -p omni`,
`bun x oxfmt --check tests/omni-tests/src`,
`bun x oxlint tests/omni-tests`,
`cd tests/omni-tests && bun x tsc --noEmit -p tsconfig.json`,
`cd tests/omni-tests && bun x vitest --config ./vitest.config.e2e.ts run src/project.e2e.spec.ts src/mcp.e2e.spec.ts src/mcp-shared.e2e.spec.ts`,
`omni run gen:declspec -p @omni-oss/site`,
`omni run gen:refdocs -p @omni-oss/site`,
`bun x oxfmt --check apps/site/content/docs/references`.

### Slice 6: docs, status, rollback rehearsal and final reviews

**Files**

- `apps/site/content/docs/guides/plugin-configuration.mdx`,
  `apps/site/content/docs/guides/plugin-inspection.mdx`,
  `apps/site/content/docs/guides/effective-task-cache-keys.mdx` (correct the “nothing
  composes plugins yet” sentence)
- `docs/rfc/0024-tiered-project-discovery-plugins/implementation/plugins/README.md`
  (P12 status + P12.1 follow-up row),
  `implementation/README.md` (F09/P12 status),
  `implementation/features/F09-eligibility-inspection.md`,
  `implementation/features/F07.5-winning-provenance-plan.md` (record the P12
  narrowing), this plan

**Work**

- User docs, release-note paragraph, status/reviewed SHAs.
- Rollback rehearsal on a scratch copy of the branch: revert the P12 slice range,
  run the affected context/API/CLI checks, record the result and restore the copy.
- Full check run, two independent final High-risk reviews, then the PR.
- Release watch: the diagnostic remap is the only user-visible failure-code change;
  the author watches reported `workspace.plugin_*` codes and F09 `cache eligibility`
  parity for one release cycle (or seven days after merge, whichever is longer).
  “Do not watch the PR” means no PR/CI polling; it does not remove this post-merge
  signal check. Staged exposure does not apply pre-v1; rollback is the slice-range
  revert above.

**Checks**

`bun x oxfmt --check apps/site/content/docs/guides`,
`bun x oxlint apps/site/src` (the site has no MDX linter; oxfmt checks the MDX),
the full verification list below.

## Risks and mitigations

| Risk                                                          | Mitigation                                                                                                                                                                                                               |
| ------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Inspection data duplicates or diverges from the accepted pass | Build it from the same `Host`/`Composed`/committed graph at the accept point; snapshot tests assert pass-derived values                                                                                                  |
| Large workspaces produce unbounded JSON                       | Hard caps and omitted counters for every repeated list, including the F09 `task_cache` view; unit test exceeds every cap                                                                                                 |
| Redaction misses plugin text or option values                 | Policy-only `redactor_for_json` over all leaves (no name allowlist); only/all semantics from RFC 0022; one helper only on the plugin report; tests for ancestor keys, selected numeric/bool, short and unselected values |
| Redaction changes unflagged output                            | Helper never touches `config`/`warnings`; unflagged e2e output pinned                                                                                                                                                    |
| New `project_config` field breaks existing clients            | Optional field omitted when absent; CLI/MCP default the flag false; struct literals updated in Slice 2/5                                                                                                                 |
| Diagnostic remap breaks stable codes                          | Only host-start activation/negotiation/hook-set failures move; all other codes stay; catalog and CLI-boundary tests; prerelease note                                                                                     |
| `project print-config --plugins` changes output shape         | Only when the flag is passed; exact wrapper and all three formats snapshotted; unflagged output unchanged                                                                                                                |
| Per-root cache map grows                                      | Map follows actual pass pairs (`O(activations × roots)`, two integers each); only the serialized report is capped; OnWorkspace only aggregate                                                                            |
| Provenance duplicates extractor logic                         | Use `Composed.overrides`/`override_locations` directly and call the existing attach function; no new derivation path                                                                                                     |
| F09 and plugin inspect disagree                               | Production `attach_cache_enabled_overrides` call, the `task_cache` view from `inspect_cache_eligibility`, and a parity test with overflow counters                                                                       |
| Building inspection on every load costs time                  | Bounded arrays, no new tracked reads; path conversion uses the already-resolved root (lexical `strip_prefix`/`WorkspacePath`, not a new walk); stated as eager for plugin-enabled passes                                 |
| Sibling P13/P14 thread touches shared files                   | No Wasm/runtime/Cargo feature or new core schema dependency; rebase before PR                                                                                                                                            |

## Verification

Foreground, scoped to touched crates:

```bash
cargo fmt -p omni_context -p omni_plugin_host -p omni_configurations -p omni_api -p omni_cli_core -p omni_mcp_core -p omni -- --check
omni run build -p @omni-oss/bridge-service
cargo clippy -p omni_context -p omni_plugin_host -p omni_configurations -p omni_api -p omni_cli_core -p omni_mcp_core -p omni --all-targets -- -D warnings
cargo test -p omni_context -p omni_plugin_host -p omni_configurations -p omni_api -p omni_cli_core -p omni_mcp_core -p omni
cargo test -p omni_codes -p omni_diagnostic
cargo test -p omni --test diagnostics
cargo test -p omni_task_executor --test key_parity
cargo test -p omni_task_executor --test plugin_discovery_e2e
cargo test -p omni_collector
omni run gen:declspec -p @omni-oss/site
omni run gen:refdocs -p @omni-oss/site
bun x oxfmt --check apps/site/content/docs/guides apps/site/content/docs/references tests/omni-tests/src
bun x oxlint apps/site/src tests/omni-tests
cd tests/omni-tests && bun x tsc --noEmit -p tsconfig.json
omni run test:e2e -p @omni-oss/omni-tests
```

Direct targeted e2e when the full task is too slow:

```bash
cd tests/omni-tests && bun x vitest --config ./vitest.config.e2e.ts run \
  src/plugin.e2e.spec.ts src/project.e2e.spec.ts src/mcp.e2e.spec.ts src/mcp-shared.e2e.spec.ts
```

No cache-key rehearsal is needed: no cache identity, record encoding or
`CACHE_KEY_VERSION` changes. The final High-risk review is two independent reviews of
the full diff by different reviewer models with different angles: one correctness and
data-flow review, one contract/redaction/rollback review.

## Rollback

- Each slice is a conventional commit; revert the slice range as a whole. The
  inspection data is additive and unreferenced outside the new surfaces.
- Removing the API/CLI/MCP commands restores the previous behavior. Inspection loads
  may populate the existing inference cache exactly as a normal load does; no new
  format, key, migration or record encoding is introduced, and those cache entries are
  disposable.
- The host accessors and per-root counters are additive; reverting them does not
  touch inference identity or record encoding.
- The two new diagnostic codes disappear with their variants; existing codes and
  hints are untouched. Revert the guide/release-note paragraph with them.
- Reverting the production `attach_cache_enabled_overrides` call removes wiring that is
  currently inert for builtins; F09 output is unchanged either way, and no key is
  affected.
- Reverting the API slice removes the optional `plugins` field; reverting the CLI/MCP
  slices removes the new commands and tools; reverting Slice 1 removes the inspection
  data, so no surface is left with a partial report.
- Rehearsal: on a scratch copy of the branch, revert the P12 slice range, run the
  affected context/API/CLI checks, record the result, then discard the copy. No
  worktree or branch is deleted.

## Decisions and open questions

Decided in this revision:

1. **Field provenance.** Surface the F07 override records that exist. Do not claim a
   winner for single-declaration fields or files for non-`cache.enabled` fields; that
   would need new loader/replay infrastructure and a Large re-assessment.
2. **Notices.** Read the single committed `RetainedDiscovery.diagnostics` collection
   (including `workspace.plugin_unmatched`); do not create a second list.
3. **Inference-cache status.** Record per-`(activation, root)` hit/miss counts; keep
   aggregate metrics for the pass.
4. **Diagnostic remap.** Split by variant group, add the CLI-boundary test and
   document the pre-v1 change. The owner approved the remap on 2026-12-08.
5. **Project-config output.** Flagged output is exactly
   `{ "config": ..., "plugins": ... }`; unflagged output is unchanged.
6. **Claim summaries.** Group by `(activation, claim kind)` with bounded sample roots
   and an omitted counter.

Owner decisions recorded 2026-12-08:

1. **High-risk build approved.** The pre-v1 diagnostic remap and the new public
   API/CLI/MCP surfaces are approved.
2. **F07 provenance narrowing accepted.** P12 exposes the existing F07 override
   records and overridden `cache.enabled` files, but not winner files or file
   locations for non-`cache.enabled` fields. Those need new per-leaf origin storage in
   `LoadedLayer` (today it stores one source per layer); they are deferred to the
   follow-up Large package `P12.1` (full per-field file provenance) rather than
   silently promised by this plan. Slice 6 updates
   F07.5/F09/implementation README to record the narrowing.

No open questions block the first slice.

## Slice status and reviewed SHAs

| Slice | Status | Reviewed SHA |
| ----- | ------ | ------------ |
| 1     | PASS   | `ec013621`   |
| 2     | PASS   | `50575cf4`   |
| 3     | PASS   | `e21cc720`   |
| 4     | PASS   | `4a44f3db`   |
| 5     | PASS   | `a43835db`   |
| 6     | PASS   | `ac868594`   |

## Review record

| Reviewer         | Scope           | Verdict | Findings/resolution                                                                                                                       |
| ---------------- | --------------- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------- |
| plan reviewer A  | full plan rev 1 | FAIL    | fixed: provenance, notices, per-root cache, redaction, bounds, output contract                                                            |
| plan reviewer B  | full plan rev 1 | FAIL    | fixed as above plus check commands                                                                                                        |
| plan reviewer C  | rev 3 delta     | FAIL    | fixed: cargo targets, slice e2e, MCP literal, package-system caps                                                                         |
| plan reviewer D  | rev 3 delta     | FAIL    | fixed: CLI reachability, list omitted, scope source, root count                                                                           |
| plan reviewer E  | rev 4 delta     | FAIL    | fixed: acceptance row, list omitted                                                                                                       |
| plan reviewer F  | rev 4 delta     | FAIL    | fixed: F09 view, RFC 0022 redaction, parity caps, remap tests                                                                             |
| plan reviewer G  | rev 5 delta     | FAIL    | fixed: not-run/not-assigned, omitted views, scope fixture                                                                                 |
| plan reviewer H  | rev 5 delta     | FAIL    | fixed: F09 view, redaction, parity, path spelling, key goldens                                                                            |
| plan reviewer I  | rev 6 delta     | FAIL    | fixed: disposition rows, parity mapping, F09 caps, path conversion                                                                        |
| plan reviewer J  | rev 6 delta     | FAIL    | fixed: definitions-only load, task-cache redaction, cache naming, F09 output note                                                         |
| plan reviewer K  | rev 7 delta     | FAIL    | fixed: disposition eligibility rows, F09 paths, project join, module caps                                                                 |
| plan reviewer L  | rev 8 delta     | FAIL    | fixed: numeric/bool redaction, MCP load, F07 narrowing decision, generated docs, bounds                                                   |
| plan reviewer M  | rev 9 delta     | FAIL    | fixed: claim-kind cap, provenance-path fixture, F09 overridden counter name                                                               |
| plan reviewer N2 | rev 10 delta    | FAIL    | fixed: root row set, F09 omitted object, maybe_loaded slice, refdocs boundary, builder inputs, root_count, claim counts, metrics defaults |
| plan reviewer O  | rev 11 delta    | FAIL    | fixed: bulk-minimum example, project_name omission, root_count exactness, owner-approval next step                                        |
| plan reviewer P  | rev 12 delta    | FAIL    | fixed: root inclusion, project_name TOML, assigned_root_count, next step, apply-skip paths, claim-kind counter                            |
| plan reviewer Q  | rev 13 delta    | FAIL    | fixed: capped-filter behavior documented, list artifact entry redaction, in-index claim-only root                                         |
| plan reviewer R  | rev 13 delta    | FAIL    | fixed: capped filter, inert F09 attach wiring, F09 e2e removed, non-memoizing inspection load, review record                              |
| plan reviewer S  | rev 15 final    | PASS    | correctness/data-flow angle; no blockers                                                                                                  |
| plan reviewer T  | rev 15 final    | FAIL    | fixed: review-record coverage, Goal F09 wording, e2e/unit coverage, task_line sharing, inspection-load wording                            |
| plan reviewer U  | rev 17 delta    | FAIL    | fixed: Goal F07 location, mandatory shared task_line helper, response-only F09 view, e2e/API coverage split, redaction fixture split      |
| final reviewer A | `a43835db` build | FAIL | fixed: typed `PluginInspectionView`/`CacheInspectionView`, `WorkspacePath` conversion, test-target compile, TOML/YAML e2e, MCP e2e, generated refs, `Cargo.lock` |
| final reviewer B | `a43835db` build | FAIL | fixed: same typed view and TOML failure; per-load input budget test; diagnostic/status docs; task-cache caps and path test |
| final reviewer C | `18dce8cc` delta | FAIL | fixed: project-config TOML, typed wire contract, F09 path privacy, High-risk coverage, generated references |
| final reviewer D | `4dbea404` final | FAIL | fixed: pure view tests ungated on macOS, Windows path fixture, slot/override JSON and redaction coverage, per-root cache counts, shared MCP calls, F07.5 wording, availability errors, `--raw` subscriber |

## Rollback rehearsal

At `4dbea404` and again at `ef56a59b`, `git diff e595b68f..<sha>` (code only,
excluding generated references and docs) applies in reverse with
`git apply -R --check`, so the slice can be reverted without conflicts. The
generated reference pages and docs revert independently. After `4dbea404` only
tests, docs, CLI help/error text, `--raw` subscriber selection, scope rendering and
list-entry redaction changed. No cache format, remote-cache
protocol or `CACHE_KEY_VERSION` change is part of the range.

Slice and final review entries are appended with reviewer identity, reviewed SHA,
verdict and the resolution before the next slice starts.

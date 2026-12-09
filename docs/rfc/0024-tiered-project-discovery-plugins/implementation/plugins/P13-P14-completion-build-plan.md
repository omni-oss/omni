# P13 + P14 completion build plan: residual acceptance

**Baseline:** `origin/main` at `8a84ce30` (PR #245 merge).
**Branch:** `feat/plugin-p13-p14-completion`.
**Status:** implemented; final whole-diff review in progress. All slices are committed.
**Owner approval:** the task owner asked this thread to complete the batch and
treats that as build approval for this scoped residual work.

**Scope:** close the residual acceptance gaps PR #245 recorded as "implemented,
partial acceptance" for P13.4, P13.5, P13.7 and P14.2: the real `plugin-host`
compile-out in `omni_context`, import-set conformance with the
`plugin_runtime.invalid_imports` diagnostic, the D8 H01-H25 driver with a
test-only conformance guest, blocking-read offload and a whole-pass command
deadline, the production-root no-native fixture tests, and the pre-feature size
baseline plus doc updates. It also adds the P13.2/P13.4 adversarial enforcement
tests that PR #245 did not ship.

**Not in scope:** reimplementing merged P13.1/P13.3/P13.6 work, P12 inspection
surfaces, P15 calibration (provisional limits stay provisional), P16,
generator/tool consumers, JavaScript runtime work, any task-cache format/key
change, remote-cache protocol change, `CACHE_KEY_VERSION` change or store-layout
change. P13.2 only gains the acceptance tests #245 omitted; its implementation is
not redone. The compiled component cache stays in memory only.

**Unrelated local state:** `.gitignore`, `.ignore` and `.omniignore` are already
modified in this worktree. They are not part of this batch and are neither
committed nor reverted.

## Assessment

**Kind: Large. Risk: High.**

- **What changes:** `omni_context` gets a real internal `plugin-host` feature;
  contract, host and builtin crates become optional and every plugin module,
  field, accessor and error is compiled out without it. The P12 inspection
  surface stays in every build and reports `no-runtime` in minimal builds. The
  Wasm loader gains eager import/export validation before registration completes
  and surfaces `plugin_runtime.invalid_imports`. Input reads are offloaded with a
  per-pass cancellation token, the command deadline wraps the loader and the
  walk, and the untrusted-runtime enforcement suite is added. New
  untrusted-artifact fixtures and a conformance guest enter the tree.
- **Why High:** the feature graph is a security boundary and every production
  composition root; import validation runs on untrusted component bytes; the
  deadline/token/offload work governs whether a bad guest can hold a thread or
  the event loop.
- **Unknowns:** the exact size of the cfg cascade inside `omni_context`; the
  Wasmtime 50 component-type export detail (verified: interface name at the
  top level, function names on the nested `ComponentInstance`); the pre-feature
  binary size (measured: 73,262,352 bytes, see A-C3).
- **Undo:** revert the PR. No persistent format, task-cache key, remote-cache
  protocol, store layout or lockfile format changes. Feature-off builds keep the
  P14.1 rejection and never execute plugin code. Committed fixtures are new
  files; deleting them changes no runtime behavior.

**Riskiest part first:** the feature compile-out and the import validator.
Slice 1 is the feature graph, slice 2 imports; both land before the test-only
parity work. Slices are serialized because they share `Cargo.toml` feature
tables and `scripts/check-plugin-features.sh`.

## Goal and done

Every previously partial acceptance row has a named passing test. The minimal
configuration links none of `omni_plugin`, `omni_plugin_host`,
`omni_plugin_builtins`, `omni_plugin_runtime_wasm` or `wasmtime`, and the matrix
script asserts that. The size baseline records the pre-feature `e595b68f`
default binary (73,262,352 bytes) and the post-feature default/minimal thresholds,
and the script compares the minimal binary against the pre-feature default. The
plan status table reads `implemented` for every slice; the only residual
deferrals are P15 calibration, P16 stabilization, and the A-C1a follow-up
(literal guest parity for H04/H09-H14/H18/H21/H25, owner: task owner).

## Worked example

A Wasm-only build (`--no-default-features --features plugin-wasm-rt`) opens a
workspace that enables local plugin `@acme/company`. `with_builtin_plugin_discovery`
validates the enabled entry against the real build support, attaches an empty
builtin registry, and the production loader resolves the captured artifact. The
loader compiles and validates each component before registration completes:
`omni:project-discovery/host@0.1.0` with a subset of the six authorized
functions and the `hooks` export are accepted; a component importing
`wasi:io/streams@0.2.0`, an unknown omni function, or exporting the conformance
world is rejected with `plugin_runtime.invalid_imports` and a sanitized list. A
blocking input read is offloaded and its per-pass token fires when the host-call
future is dropped. The whole loader + walk is bounded by
`InferenceCommandDeadline`; a timeout cancels the per-pass token, publishes
nothing, and a later load on the same `Context` gets a fresh token and succeeds.

## Design decisions

### D-C1: The feature graph is enforced at crate level; P12 stays visible

`omni_context` gains a private `plugin-host` feature. `plugin-native-builtins`
and `plugin-wasm-rt` both enable it; only `plugin-native-builtins` enables
`dep:omni_plugin_builtins`. `omni_plugin`, `omni_plugin_host` and
`omni_plugin_builtins` become optional. `omni_plugin_configurations` stays
normal because the `plugins` schema entry and P14.1 diagnostic exist everywhere.

Gated with `plugin-host`: the `plugin_discovery` module, the
`input_view_service` module, `Context::plugin_discovery`, `external_markers`,
`with_plugin_discovery`, `with_plugin_discovery_runtime`,
`with_external_plugin_registration_source`, `LoadedContext::retained`,
`retained_discovery`, `discovery_diagnostics`, `impacted_projects`,
`plugin_inspection`, the `LoadedContext` `omni_execution_plan` trait override of
`impacted_projects`, and the plugin-only `ContextErrorInner` variants
(`PluginDiscovery`, `PluginDiscoveryCancelled`, `PluginBinding`,
`PluginIncompatibleModule`, `PluginApply`, `InvalidPluginDefaults`,
`PluginRuntimeUnavailable`, `PluginComposition`). `UnsupportedPluginFeature`,
`InferencePluginNotEnabled` and the core variants stay in every build;
`InputView` and `InputsChanged` are produced only by gated code and are gated
too. `UnsupportedPluginFeature` stays because P14.1 must diagnose in minimal.
The minimal clippy run is the backstop for any remaining unconstructed variant.

`Context::has_plugin_discovery` stays in every build and returns `false` without
the feature; `LoadedContext::has_plugin_discovery` does the same. This keeps the
P12 inspection surface meaningful: `plugin_inspection` is a data-only module in
every build (it loses its `omni_plugin::InputScope` dependency by storing a local
`InspectedInputScope { include: Vec<String>, exclude: Vec<String> }`;
`plugin_discovery` converts `PathPattern` to `String` at construction, and
`operations/plugin.rs`'s `InputScopeView` conversion reads those strings). The
wire `InputScopeView` is unchanged. `LoadedContext::plugin_inspection` itself is
gated (it reads `retained`). `omni_api` gains an internal `plugin-host = ["omni_context/plugin-host"]`
feature, enabled by both `plugin-native-builtins` and `plugin-wasm-rt`, so its
handler cfg uses `#[cfg(feature = "plugin-host")]` and is on in every default
build. The feature is never enabled alone. The
cfg-duplicated handlers are:
- `handle_plugin_inspect` / `handle_plugin_list`: the `plugin-host` body is the
  existing logic; the no-feature body returns a `NoRuntime` response without
  naming `retained`/`plugin_inspection`.
- `handle_plugin_inspect_retained`: `#[cfg(feature = "plugin-host")]` only (its
  signature names `RetainedDiscovery`); without the feature
  `operations/project.rs` calls `PluginInspectionResponse::no_runtime()` directly.
`omni_api`, `omni_cli_core`, `omni_mcp_core` and `cli/omni` need no plugin
feature cascade beyond that internal edge and P12's `omni plugin`, `--plugins`,
`plugin_list` and `plugin_inspect` keep working with `no-runtime` in minimal
builds. This is a deliberate correction from revision 1, which would have removed
a merged P12 surface. Plugin-dependent `omni_api::operations::plugin` unit tests
that construct builtins are gated on `feature = "plugin-native-builtins"`; tests
that only need an attached runtime are gated on `plugin-host`; the `NotPublished`
case is only asserted in a build that can attach a runtime.

`with_builtin_plugin_discovery` stays in every build: it validates **all**
enabled entries with the executing build's `PluginFeatureSupport`, then, only
when `plugin-host` is on, attaches a registry. Native-only attaches builtins with
no Wasm runtime; Wasm-only attaches an empty builtin registry plus external
registrations; minimal returns the P14.1 diagnostic for any enabled entry and
attaches nothing (`Ok(self)` for an empty or disabled list).

Minimal core-load signatures use cfg aliases so the shared walk still compiles:
`MarkerReselectArg` is `crate::plugin_discovery::MarkerReselect` with the feature
and `()` without it; `RetainedDiscoveryResult` is `Option<RetainedDiscovery>`
with the feature and `()` without it. The cfg sites are explicit:
- `Context::new`/`reload`: the `plugin_discovery` field and its `None`/clone
  initialisers are cfg-gated.
- `Context::has_plugin_discovery`, `with_builtin_plugin_discovery`,
  `plugin_discovery_for_test`, `with_plugin_discovery`,
  `with_plugin_discovery_runtime`, `with_external_plugin_registration_source`,
  `external_plugin_registrations`, `set_external_markers`/`external_markers`,
  `reject_authored_root_prefix`, `resolve_plugin_root_dependencies` and the
  `finalized_projects_for_parity` test path are gated with the fields/variants
  they use.
- `load_discovered_project_configs` shares its core body with `#[cfg]` blocks for
  `plugin_discovery`, `external_markers`/declared markers, bootstrap capture,
  external registrations, host inference, `prepared` and publication.
  `LoadedProjectConfigs.prepared` is gated.
- `discover_project_paths_with` cfg-gates the `plugin_discovery`/
  `external_markers` branch; its marker list comes from the cfg helper and is
  empty in minimal.
- `default_marker_reselect`, `marker_reselect_inner` and every caller
  (`load_project_config_entries_with_discovery_inner`, `into_loaded`,
  `into_loaded_with_walker`, `into_loaded_for_cache_prune`,
  `into_loaded_definitions_only`, `into_loaded_definitions_only_publishing`,
  `finalized_projects_for_parity`) use `MarkerReselectArg`; the non-plugin
  helper returns `()`.
- `diagnostic_tests` cases that construct `InputView`, `InputsChanged`,
  `PluginDiscovery`, `PluginDiscoveryCancelled`, `PluginApply`,
  `InvalidPluginDefaults`, `PluginComposition`, `PluginBinding` or
  `PluginIncompatibleModule` are `#[cfg(feature = "plugin-host")]` (gate the
  whole plugin block).
- `into_loaded_impl` gates its `prepared` destructure and pre-commit/commit split;
  the wrapper returns `(env_loader, extractions, prepared, root_index, …)` and
  `LoadedContext::new` runs after commit. `LoadedContext::new`'s gated `retained`
  parameter/call is cfg'd too.
- The `*_with_discovery*` methods are gated; `load_project_config_entries` calls
  the shared inner function directly in minimal builds.
Plugin-only error variants that become unused are gated so `-D warnings` holds.
`cargo check -p omni_context --no-default-features` is the first check after the
cfg pass.

### D-C2: Neutral host config; marker derivation is neutralized, not moved off-host

`omni_plugin_host::discovery_host_config()` owns the provisional `HostConfig`
and limits table; `omni_plugin_builtins::host_config()` delegates. The builtin
marker table stays in `omni_plugin_builtins` (its data describes the builtins).
`omni_context` adds a private `builtin_marker_declarations(entries)` helper:
under `plugin-native-builtins` it calls `omni_plugin_builtins::marker_declarations`,
otherwise it returns an empty list. External markers still come from resolved
manifests. A Wasm-only build therefore has external marker declarations without
`omni_plugin_builtins`; a minimal build walks with no plugin-declared markers
(the plugin module is absent). A consistency test asserts the helper and the
builtins table agree in native builds.

### D-C3: Import conformance is exact interface + authorized-function subset

The merged WIT (PR #245) is one `host` interface carrying the five capability
groups (`read`/`exists`, `list-index`, `claims`, `catalog`, `final-projects`).
The older plan wording says "five host interfaces"; the shipped shape is one
interface with six functions. This batch validates the shipped shape exactly
rather than re-cutting the WIT (which would redo a merged slice, invalidate the
committed guest and move stage authorization into the type system). The
deviation and its consequence are recorded in A-C1 and the PR description:
stage capability is enforced at runtime by the `Host` handlers, not by the import
set. This is the only acceptable reading of "five authorized host interfaces"
without redoing P13.1.

`validate_imports` runs before `InstancePre`:
- every import name must be exactly `omni:project-discovery/host@0.1.0`;
- for that instance, every exported function name must be one of the six
  authorized names (a **subset** is valid; the committed production guest imports
  only `read`). Wasmtime exposes this through
  `ComponentItem::ComponentInstance` -> `ComponentInstance::exports`; no string
  parsing.
- every export must be exactly `omni:project-discovery/hooks@0.1.0`, and that
  instance must export all five hook functions (`on-workspace`,
  `filter-candidates`, `infer-projects`, `resolve-dependencies`, `observe`). The
  conformance world's `omni:conformance/case-runner@0.1.0` is rejected here, by
  export name, not only by imports. A manifest declaring three hooks registers
  three handlers for the same five-function guest; the manifest subset is a
  registry concern, not an ABI concern.
- the error carries a sanitized bounded list (count/length limited, control
  characters escaped).

`RuntimeError::InvalidImport` is split into `InvalidImports { detail }` (the new
code) while other compile traps stay `Trap`. The loader now **eagerly compiles
and validates each external registration** (via the shared `CompiledCache`) so
`plugin_runtime.invalid_imports` is emitted at load time, not only at the first
hook. Compilation is offloaded with `spawn_blocking` and bounded by
`max_component_bytes`; it is not interruptible mid-compile, which is recorded as
residual risk. The loader maps `InvalidImports` to
`plugin_runtime.invalid_imports` and other failures to `plugin_runtime.load`;
the first-hook path keeps its `workspace.plugin_discovery` cause mapping. The
diagnostic-prefix doc is updated.

Fixtures are committed components built by `scripts/build-plugin-fixtures.sh`
with the pinned toolchain: the stripped production guest, a WASI-import guest, an
unknown-import guest and the conformance guest. Tests do not need `wasm-tools`
to reject them. The runtime-parser vs `wasm-tools validate` cross-check fails
when `wasm-tools` is absent under `CI` (and skips locally); the CI Rust test lane
installs pinned `wasm-tools 1.263.0` so the strict path always runs.

### D-C4: Parity uses the native validators plus a test-only conformance guest

A second WIT package under `tests/fixtures/conformance-wit/` exports
`case-runner.run-case: func(case: string) -> string` and imports nothing. A small
Rust guest under `tests/fixtures/conformance-guest/` (own `[workspace]`,
committed lockfile and component) returns raw JSON candidates for H03/H08/H23 and
the host-service cases. The test instantiates it with a test-local `bindgen!` and
an empty linker; the production loader rejects it by export name.

To avoid a second semantic implementation, the per-case H classification lives
in a `#[doc(hidden)] pub mod test_support` module in `omni_plugin` (always
compiled, not part of the stable API). It contains
`classify_h(id, &Value) -> HClassification` and is the same code the native
`omni_plugin/tests/fixtures.rs` calls, so native and Wasm-side candidates meet
one validator. `fixtures.rs` is refactored to call it, and the runtime parity
test uses the normal `omni_plugin` dependency. No Cargo feature is added.
The driver executes **every** H case, not a disposition table:

| H | Executed path |
| --- | --- |
| H01, H02 | production guest output vs a canonical expected response; H01 uses an `EMPTY` request switch and asserts the accepted empty project from the fixture, H02 uses `CLAIMS`/`STATE`/`NOTICES` and asserts the decline plus supporting data. The existing `native_fixture` JSON is a golden, not a native handler; `fixtures/rust-guest/src/lib.rs` and the rebuilt component are in Slice 4 |
| H04 | host root-coverage classification via `validate_root_coverage` inside `classify_h` (the production guest returns one result per root and cannot produce the missing/duplicate/extra cases) |
| H03, H08, H23 | `run-case` raw JSON candidates from the conformance guest, fed to `classify_h` |
| H05, H06, H07 | `WorkspacePath`/`DeclaredRelativePath` constructors inside `classify_h` |
| H09-H14, H18, H21 | fixture-shaped claim/catalog/final-project request through `classify_h`'s claim/query/observation classifiers |
| H19, H20 | production guest `read`/`exists` with a mock `TrackedInputs`, using new `READ_RESULT` and `EXISTS` request switches so the guest surfaces the host value, compared to the native `classify_h` read/exists path |
| H22, H24 | `classify_h` split/paging classifiers |
| H25 | `classify_h` package-system validator (`PackageSystemId::try_from` / `PackageSystem`); semantics stay contract-owned, and a native H25 test is added to `omni_plugin/tests/fixtures.rs` |
| H15-H17 | documented-only (`executable: false`), asserted |

`host_boundary_classification_matches_for_all_h_cases` iterates H01-H25, asserts
each fixture's expected classification through `classify_h`, and fails if a case
is unmapped. `native_and_wasm_match_for_guest_h_cases` covers H01, H02, H19 and
H20 (the guest-representable output cases). Fresh/reused/retry parity stays and
is extended. D8 dispositions for H04, H09-H14, H18, H21 and H25 are
host-classification parity rather than literal guest output; this is recorded as
deviation D-C4a, citing the scope decision and follow-up in A-C1a (the native
contract suite already covers these cases and literal guest parity is a
follow-up). A-C1a records it.

### D-C5: The command deadline uses a per-pass token created before the loader

`PluginDiscoveryRuntime` keeps the external command cancellation handle. A new
`run_plugin_pass` helper creates a `PassToken` (a fresh `omni_input_view::
Cancellation` plus an absolute deadline and fresh command/input budgets)
**before** any pass work and threads it into
`discover_project_paths_with`, `external_plugin_registrations` and
`load_discovered_project_configs`. `BootstrapCapture` is created by
`run_plugin_pass` and stays token-free.

The timed region is the loader/source resolution, the walk, host inference
through `PreparedDiscovery` creation, and the non-plugin extraction/validation
that runs in the same load. Only `PreparedDiscovery::commit` is outside the
deadline. The nesting is explicit:
- `run_plugin_pass` is the outer helper. It creates the `PassToken`, then calls
  `run_with_command_deadline`, which performs `discover_project_paths_with` +
  `load_discovered_project_configs`. `run_plugin_pass` does not sit inside
  `load_discovered_project_configs`.
- `run_with_command_deadline` wraps `discover_project_paths*` +
  `into_loaded_impl` up to the pre-commit point for
  `load_project_config_entries_with_discovery_inner` and a shared
  `load_with_discovery` used by `into_loaded`, `into_loaded_with_walker`,
  `into_loaded_for_cache_prune`, `into_loaded_definitions_only` and
  `into_loaded_definitions_only_publishing`. It returns
  `(env_loader, extractions, prepared, …)` before commit.
`loaded.prepared.commit()` (and `finalized_projects_for_parity`'s commit) runs
after the wrapper returns, so a timeout can never publish a partial inference
set. Publication is the only work outside `InferenceCommandDeadline`; this is
recorded as residual (a slow cache write is not bounded).
`into_loaded_with_walker` uses a walker-aware variant of `load_with_discovery`;
`finalized_projects_for_parity` uses the same wrapper or is explicitly marked
test-only/unbounded with a comment.

`InputViewEvidence` takes `pass.input_handle()` (a concrete
`omni_input_view::Cancellation`). The host `Cancellation` is a
`CompositeCancellation { external, pass }` whose `is_cancelled`/`cancelled` fire
when either token does, so a pass timeout aborts host calls without poisoning the
external token. A later load creates a fresh `PassToken`, so the same `Context`
succeeds after a timeout.

`InferenceCommandDeadline` bounds the loader/source resolution and the discovery
walk up through `PreparedDiscovery` creation, including the awaited
`spawn_blocking` load-time compile join (the join returns at the deadline while
the blocking compile itself may continue; the compiled entry is evictable and the
first hook recompiles if needed). Publication (`PreparedDiscovery::commit`) is
excluded so a timeout can never publish a partial inference set; it runs only
after the bounded work succeeds. This is the definition of "whole pass" and is
recorded as residual: a slow cache write is not bounded by the command deadline.
A timed-out pass gets a fresh command and input budget for the next call (the
`fresh_budgets` mechanism, applied per pass), so a spent ledger cannot break
`clean_call_after_command_failure`. Tests cover a timeout during source
resolution (`slow_loader_is_cancelled`) and during the walk
(`command_deadline_cancels_pass`), assert nothing was published, and assert a
second call on the same `Context` succeeds (`clean_call_after_command_failure`). A timeout after `PreparedDiscovery` creation
but before the commit step asserts the inference cache was not published (a
commit checkpoint probe in `omni_context`).

### D-C6: Blocking reads are offloaded with a drop guard

`InputViewEvidence` keeps `Arc<InputView>` and the per-pass `Cancellation`, and
its mutable evidence/state maps become `Arc<Mutex<...>>` so a blocking closure
can own them. `TrackedInputs::read` and the read path used by
`TrackedApplyRead` run the synchronous `InputView::read` on
`tokio::task::spawn_blocking`. `read_workspace_file` gains an async sibling
(`read_workspace_file_async`) that offloads and keeps the sync method for
host-owned callers; `TrackedApplyRead::base_fs_read_async` and
`plugin_discovery` call the async sibling. A `CancelOnDrop` guard holds the
per-pass token: it is disarmed on success and cancels on drop or on a read error,
so dropping the host-call future makes the blocking reader observe cancellation
at its next chunk. `exists` is metadata-only and stays inline;
`observe_membership` stays a host-owned synchronous directory scan and is
recorded as residual (not deadline-interruptible). The test seam is a blocking
`InputView` read hook in `omni_context` (not the runtime crate), asserting the
call returns near the deadline and the token is set, plus an error-path test.

## Slices

Each slice is committed, checked, independently reviewed against its acceptance,
and recorded below. Dependencies: 1 first; 2 after 1; 3 after 1; 4 after 2+3;
5 after 1+2; 6 after all.

### Slice 1: Feature graph and minimal compile-out (P14.2, D9)

**Acceptance:** all four configurations build and pass; the minimal normal graph
contains none of `omni_plugin`, `omni_plugin_host`, `omni_plugin_builtins`,
`omni_plugin_runtime_wasm` or `wasmtime`; plugin runtime fields/accessors/errors
are absent while `has_plugin_discovery` returns false and P12 inspection reports
`no-runtime`; `with_builtin_plugin_discovery` behaves per D-C1; the
plugin-dependent `omni_api` unit tests are gated so `--no-default-features`
passes; the script asserts absence and drops the residual comment;
task-executor and bench targets stay feature-gated.

**Files:** `crates/omni_context/{Cargo.toml,src/lib.rs,src/context.rs,
src/loaded_context.rs,src/plugin_discovery.rs,src/input_view_service.rs,
src/plugin_inspection.rs,src/project_discovery.rs,src/diagnostic_tests.rs,
src/parity_tests.rs}`; `crates/omni_plugin_host/src/{lib.rs,host.rs}`;
`crates/omni_plugin_builtins/src/{lib.rs,registration.rs}`;
`crates/omni_api/Cargo.toml` (internal `plugin-host` feature),
`crates/omni_api/src/{operations/plugin.rs,operations/project.rs,api.rs}`
(retained branches, cfg-duplicated handlers, and unit-test cfg gates);
`crates/omni_api/tests/integration.rs` (verify; no change is expected while the
`plugins` field stays); `crates/omni_context/tests/plugin_features.rs`;
`scripts/check-plugin-features.sh`.

**Checks:** `cargo check -p omni_context --no-default-features` first, then
`scripts/check-plugin-features.sh`; `cargo test -p omni_context
--no-default-features`; `cargo test -p omni_api --no-default-features`; `cargo
test -p omni_mcp_core --no-default-features`; `cargo test -p omni
--no-default-features`; `cargo test -p omni_cli_core --no-default-features`;
fmt/clippy for touched crates in default and minimal states.

**Undo:** revert the slice; feature tables and cfg gates return to #245.

### Slice 2: Import-set conformance and pinned toolchain (P13.5)

**Acceptance:** before `InstancePre`, imports/exports are exact interface +
authorized-function subset as D-C3; WASI, unknown omni names, the conformance
world and unauthorized exports are rejected with
`plugin_runtime.invalid_imports`; a guest exporting all five hooks but declaring
three registers three; tests cover stripped/WASI/unknown/conformance, authorized
exports vs manifest subset, and the production guest import set; the toolchain
pin test passes and the rebuild script uses `--locked` and prints `wasmtime
50.0.4`, `wit-bindgen 0.63.0`, `wasm-tools 1.263.0`; both the import cross-check
and `tests/wit.rs` fail under `CI` when `wasm-tools` is absent (skip locally).

**Files:** `crates/omni_plugin_runtime_wasm/src/discovery/{mod.rs,loader.rs,
registration.rs,cache.rs}`, `src/engine/mod.rs`; `tests/imports.rs`,
`tests/wit.rs`; committed fixtures under `tests/fixtures/imports/` and
`tests/fixtures/conformance-wit/`; `scripts/build-plugin-fixtures.sh`;
`crates/omni_plugin_runtime_wasm/README.md`; `.github/workflows/run-omni-jobs.yaml`
(pinned wasm-tools step for Rust jobs); `docs/patterns/diagnostic-prefixes.md`.

**Checks:** `cargo test -p omni_plugin_runtime_wasm --features plugin --test
imports`; `--test wit`; fixture rebuild; `wasm-tools validate`; fmt/clippy.

**Undo:** revert the slice; the validator and fixtures disappear.

### Slice 3: Limits, enforcement, offload and command deadline (P13.4)

**Acceptance:** the P13.2/P13.4 enforcement suite exists and passes
(infinite loop, memory growth, output flood, read flood, trap, host usable after
each, traversal/symlink fail-closed); blocking reads are offloaded and their
per-pass token fires on drop; the P09 capture observes the same token; the
command deadline bounds loader + walk with no partial publication; the named
context tests pass and a later call succeeds.

**Files:** `crates/omni_plugin_runtime_wasm/tests/enforcement.rs` (engine-only
cases, `[[test]]` with `required-features = ["wasm-rt"]`);
`tests/enforcement_plugin.rs` (plugin cases, `[[test]]` with
`required-features = ["plugin"]`); `fixtures/rust-guest/src/lib.rs` and the
rebuilt component (`READ_FLOOD`, `READ_RESULT`, `EXISTS` switches, plus a
committed start-loop WAT fixture used by the start-loop case);
`crates/omni_context/src/input_view_service.rs`, `src/context.rs`,
`src/plugin_discovery.rs`; `crates/omni_remote_source_contributors/src/plugin.rs`
(cancellation parameter through `resolve_installed`/`capture_artifact`);
`crates/omni_plugin_runtime_wasm/src/discovery/{loader.rs,registration.rs}`;
`crates/omni_plugin_runtime_wasm/Cargo.toml`; tests in `omni_context` and
`omni_remote_source_contributors`.

Plugin-dependent enforcement cases (`read_flood`, `traversal`/`symlink`,
`blocking_tracked_inputs`) live in `tests/enforcement_plugin.rs` with
`required-features = ["plugin"]`; the engine-only cases keep the `wasm-rt`
target. The acceptance mapping names the target for each.

**Checks:** `cargo test -p omni_plugin_runtime_wasm --features plugin`; `cargo
test -p omni_context` in every feature state; `cargo test -p
omni_remote_source_contributors`; fmt/clippy.

**Undo:** revert the slice; reads return inline, the deadline returns to
loader-only and enforcement tests disappear.

### Slice 4: Native/Wasm parity H-table (P13.7, D8)

**Acceptance:** the conformance guest and driver implement D-C4;
`host_boundary_classification_matches_for_all_h_cases` covers H01-H25;
H15-H17 remain documented-only; H03/H08/H23 raw JSON candidates go through the
same validators; the production guest imports only authorized names and the
conformance guest is rejected by export name; fresh/reused/retry parity stays.

**Files:** `tests/fixtures/conformance-guest/{Cargo.toml,Cargo.lock,src,[workspace]}`
and its committed component; `tests/parity.rs`; `fixtures/rust-guest/src/lib.rs`
(including the `EXISTS` switch) and the rebuilt `fixtures/rust-guest/plugin.wasm`;
`crates/omni_plugin/src/{lib.rs,test_support.rs}` and
`crates/omni_plugin/tests/fixtures.rs` (refactor + native H25 test);
`scripts/build-plugin-fixtures.sh`;
`crates/omni_plugin_runtime_wasm/README.md`.

**Checks:** `cargo test -p omni_plugin_runtime_wasm --features plugin --test
parity`; `cargo test -p omni_plugin`; fixture rebuild; fmt/clippy.

**Undo:** revert the slice; parity returns to the representable cases.

### Slice 5: Production-root no-native end-to-end (P14.2)

**Acceptance:** `cli/omni/tests/wasm_feature.rs`,
`crates/omni_api/tests/wasm_feature.rs` and
`crates/omni_mcp_core/tests/wasm_feature.rs` exist with `required-features =
["plugin-wasm-rt"]` and run the committed Wasm fixture through the real
constructors in the **no-native** configuration; native-only gets
`plugin-wasm-rt` while builtins work; minimal gets both diagnostics.

**Files:** the three test files and their Cargo `[[test]]` entries; small test
fixtures/workspaces; `scripts/check-plugin-features.sh` (`no-native` test list).

**Checks:** `cargo test -p omni_api --no-default-features --features
plugin-wasm-rt --test wasm_feature`; same for `omni_mcp_core` and `omni`;
`--no-default-features` compiles without them; matrix script.

**Undo:** revert the slice; the tests disappear.

### Slice 6: Baselines and docs

**Acceptance:** `scripts/plugin-feature-size-baseline.json` records the
pre-feature `e595b68f` default binary, the post-feature default and the minimal
like-for-like threshold, with the method stated; `check-plugin-features.sh`
prints and compares the minimal binary against `pre_feature_default_bytes`
within the recorded allowance; the build-plan status/residuals, package README,
`CONTRIBUTING`, `docs/tooling` (including the stale `wasmtime 50.0.1` note) and
the diagnostic-prefix doc reflect the commands and codes; P15 budgets stay
provisional.

**Files:** `scripts/plugin-feature-size-baseline.json`,
`scripts/check-plugin-features.sh`, this plan,
`docs/rfc/.../P13-P14-build-plan.md` (status/residuals),
`docs/rfc/.../implementation/plugins/README.md`, `crates/omni_plugin_runtime_wasm/
README.md`, `CONTRIBUTING.md`, `docs/tooling.md`,
`docs/patterns/diagnostic-prefixes.md`.

**Checks:** the size comparison in `scripts/check-plugin-features.sh`; doc link
check; fixture validator.

**Undo:** revert the slice; the old baseline and docs return.

## Acceptance mapping

| Acceptance | Slice | Test / assertion |
| --- | --- | --- |
| Minimal has no plugin/contract/runtime crates or wasmtime | 1 | `scripts/check-plugin-features.sh` minimal `assert_crate ... absent` for `omni_plugin`, `omni_plugin_host`, `omni_plugin_builtins`, `omni_plugin_runtime_wasm`, `wasmtime` |
| Plugin runtime API absent; P12 reports no-runtime | 1 | `omni_context` minimal test asserts `has_plugin_discovery() == false`; `omni_api` minimal test asserts `PluginAvailability::NoRuntime` |
| Each diagnostic works while the other kind works | 1 | `plugin_features.rs` four configurations |
| Builtin discovery validates every entry and uses the neutral config | 1 | `plugin_features.rs`; host-config delegation test |
| Enforcement: loop/memory/read/trap | 3 | `enforcement.rs` (engine target): `::oversized_component_is_rejected_before_compilation`, `::engine_config_fingerprint_changes_with_limits`; `enforcement_plugin.rs`: `::infinite_loop_stops_within_deadline`, `::memory_growth_is_a_typed_limit`, `::read_flood_stops_at_budget`, `::engine_is_usable_after_each_failure`; output cap: `parity.rs::output_cap_rejects_oversized_output_before_decode` |
| Import allowlist and sanitized rejection | 2 | `imports.rs::production_guest_imports_only_authorized_names`, `::wasi_and_unknown_imports_are_rejected`, `::conformance_world_is_rejected`, `::extra_authorized_interface_function_is_rejected` |
| Authorized exports vs manifest subset | 2 | `imports.rs::authorized_exports_are_accepted_and_manifest_subset_registers` |
| Load-time invalid_imports code | 2 | `loader` test asserting `plugin_runtime.invalid_imports` for a bad fixture |
| Toolchain pins and no silent CI skip | 2 | `imports.rs::toolchain_pins_match`; cross-check panics under `CI`; CI installs wasm-tools |
| Blocking read cancelled on drop | 3 | `omni_context::input_view_service::tests::cancel_read_on_drop_cancels_unless_disarmed`; `parity.rs::slow_host_read_is_dropped_near_the_deadline` |
| P09 capture observes the pass token | 3 | `omni_remote_source_contributors::plugin::tests::cancelled_capture_returns_before_reading` |
| Command deadline bounds the pass | 3 | `plugin_discovery::tests::command_deadline_cancels_pass`, `::slow_loader_is_cancelled`, `::clean_call_after_command_failure` |
| H01-H25 parity / documented-only | 4 | `parity.rs::native_and_wasm_match_for_guest_h_cases` (H01/H02/H19/H20), `::host_boundary_classification_matches_for_all_h_cases` (executes `classify_h` for every H case, including H04/H09-H14/H18/H21/H25 per D-C4a), `::h15_h16_h17_remain_documented_only`; native H25 in `omni_plugin/tests/fixtures.rs` |
| Production guest imports only authorized names; conformance rejected | 2/4 | `imports.rs::production_guest_imports_only_authorized_names`, `::conformance_world_is_rejected_by_export_name` |
| Fresh/reused/retry parity | 4 | `parity.rs::fresh_and_reused_instances_and_retry_match` |
| No-native production roots run the fixture | 5 | the three `wasm_feature.rs` tests run with `--no-default-features --features plugin-wasm-rt` |
| Pre-feature size recorded and compared | 6 | baseline JSON + script prints/compares minimal vs `pre_feature_default_bytes` |

## Risks and mitigations

- **Feature cascade breaks a production root:** distinct target dirs; compile
  every crate in default and minimal states; P12 stays compiled with a
  `no-runtime` path; two final whole-diff reviews.
- **Import validator too loose/tight:** exact interface + subset function
  allowlists, production guest positive test, four negative fixtures, sanitized
  output, `wasm-tools` cross-check.
- **Blocking read still holds a thread:** `spawn_blocking` + drop guard; the test
  asserts the call returns near the deadline; P09 capture takes the same token.
- **Command deadline cancels usable work or publishes partially:** per-pass token
  + commit outside the timeout; timeout-before-commit and clean-call tests.
- **Parity driver becomes a second implementation:** the conformance guest only
  emits raw JSON; validation stays in `omni_plugin`; D-C4 states which cases are
  host-service classification rather than guest output.
- **Size baseline drift:** measure with the same profile/commit; print actual vs
  allowed; the pre-feature build is `e595b68f --release --locked`.
- **Merged WIT is one interface:** documented in D-C3/A-C1; do not re-cut P13.1.
- **Eager load-time compile cost:** bounded by `max_component_bytes`, offloaded,
  and recorded as residual (not interruptible mid-compile).

## Rollback

Revert the PR or the slices in reverse order. No persistent format, task-cache
key, remote-cache protocol, store layout or lockfile format changes. Default
features stay on; a bad runtime is disabled with
`--no-default-features --features plugin-native-builtins`, and a minimal build is
available.

## Verification

Per slice, plus before final review:

```bash
cargo fmt -p omni_context -p omni_plugin -p omni_plugin_host \
  -p omni_plugin_configurations -p omni_plugin_builtins \
  -p omni_plugin_runtime_wasm -p omni_api -p omni_cli_core -p omni_mcp_core \
  -p omni_task_executor -p omni_bench -p omni -- --check
cargo clippy -p omni_context -p omni_plugin -p omni_plugin_host \
  -p omni_plugin_configurations -p omni_plugin_builtins -p omni_api \
  -p omni_cli_core -p omni_mcp_core -p omni_plugin_runtime_wasm \
  -p omni_remote_source_contributors -- -D warnings
cargo clippy -p omni_context -p omni_api -p omni_cli_core -p omni_mcp_core \
  --no-default-features -- -D warnings
cargo clippy -p omni --no-default-features -- -D warnings
cargo test -p omni_context --no-default-features
cargo test -p omni_context --no-default-features --features plugin-native-builtins
cargo test -p omni_context --no-default-features --features plugin-wasm-rt
cargo test -p omni_plugin_runtime_wasm --features plugin
cargo test -p omni_plugin_runtime_wasm --no-default-features --features wasm-rt
cargo test -p omni_plugin -p omni_plugin_host -p omni_plugin_configurations
cargo test -p omni_plugin_builtins --features plugin-native-builtins
cargo test -p omni_api --no-default-features
cargo test -p omni_mcp_core --no-default-features
cargo test -p omni --no-default-features
cargo test -p omni_api --no-default-features --features plugin-wasm-rt --test wasm_feature
cargo test -p omni_mcp_core --no-default-features --features plugin-wasm-rt --test wasm_feature
cargo test -p omni --no-default-features --features plugin-wasm-rt --test wasm_feature
cargo test -p omni_task_executor --features plugin-tests
cargo bench -p omni_bench --features plugin --bench plugin_inference --no-run
cargo test -p omni_remote_source_contributors
scripts/build-plugin-fixtures.sh
python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py
scripts/check-plugin-features.sh
```

The matrix uses distinct `CARGO_TARGET_DIR`s. No TypeScript checks are expected;
if a schema or CLI surface changes, run the scoped commands in `CONTRIBUTING.md`
and update the docs in the same change.

## Assumptions and open questions

- **A-C1 (owner decision recorded):** the merged WIT is authoritative; the five
  capability groups on one `host` interface satisfy the "five authorized host
  interfaces" wording. Re-cutting P13.1 is out of scope. Consequence: stage
  authorization is runtime-only, not type-enforced; recorded as residual in the
  PR.
- **A-C1a (D-C4a scope decision):** the fixtures for H04, H09-H14, H18, H21 and
  H25 are executed as host-classification parity through the shared
  `omni_plugin` validators, not as literal guest output. D8 lists them as guest
  cases, but the typed WIT can express those host calls; extending the merged
  production fixture to call every service would be a new fixture semantic and a
  materially larger change than this residual batch. The native contract suite
  already verifies these cases, and the parity driver executes the same
  validators, so no acceptance is lost; literal guest parity for them is a
  follow-up, not P15/P16. This scope decision is stated in the PR description for
  owner visibility. H15-H17 remain documented-only by contract.
- **A-C2:** `omni_plugin_configurations` stays non-optional so the `plugins`
  schema and P14.1 diagnostic exist in minimal builds.
- **A-C3:** pre-feature size measured by a clean `git archive e595b68f` checkout,
  creating the CI bridge placeholder at
  `services/bridge-service/dist/index.mjs` (`export {};`), then
  `CARGO_TARGET_DIR=<separate> cargo build -p omni --release --locked` on
  `nightly-2026-11-13` for `x86_64-unknown-linux-gnu`: 73,262,352 bytes. This is the
  P13/P14 work baseline; it predates P12 (#246), so the pre-feature
  comparison is a conservative cap rather than a strict like-for-like.
- **A-C4:** P15 limits stay provisional; this batch does not calibrate them.
  The benchmark guard remains the post-feature minimal baseline from #245 and is
  recorded as a P15 deferral (RFC §10's pre-feature benchmark comparison is not
  re-measured here because the minimal binary is the guard and the task says not
  to calibrate P15).
- **A-C5:** load-time component compilation is bounded by `max_component_bytes`
  and offloaded; the `spawn_blocking` join is awaited inside `run_plugin_pass`, so
  the pass returns at the deadline while the compile itself may continue. A
  compiled entry can be evicted before the first hook and is recompiled. Recorded
  as residual.

## Review log

| Review | Rev 1 | Rev 2 | Rev 3 | Rev 4 | Rev 5 |
| --- | --- | --- | --- | --- | --- |
| Plan review A | FAIL | FAIL | FAIL | PASS | PASS |
| Plan review B | FAIL | FAIL | FAIL | FAIL | PASS |

## Status

| Slice | Scope | Status | Reviewed SHA |
| --- | --- | --- | --- |
| 1 | Feature graph and minimal compile-out | implemented | 1161aa8a + 74f2c18f |
| 2 | Import-set conformance | implemented | e3940245 |
| 3 | Limits, enforcement, offload and command deadline | implemented | b71f7958 |
| 4 | Native/Wasm parity H-table | implemented (H04/H09-H14/H18/H21/H25 host-classification; literal guest parity deferred per A-C1a) | fe78e2e9 |
| 5 | Production-root no-native tests | implemented | 340d3496 |
| 6 | Baselines and docs | implemented | a20d03db |

Residual deferrals: P15 calibration (including the pre-feature benchmark
comparison), P16 stabilization, the A-C1a literal-guest-parity follow-up (owner:
task owner), and the non-interruptible load-time compile.

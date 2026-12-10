# P13 + P14 build plan: Wasm runtime and plugin feature flags

**Baseline:** `origin/main` at `e595b68f` (PR #243 merge).
**Branch:** `feat/plugin-p13-p14-wasm`.
**Status:** plan review PASS. Revision 7 passed two independent reviews. No
implementation commit exists yet. High-risk build approval is pending an
explicit go-ahead from the task owner.

**Scope:** P13.1-P13.7 (WIT package, reusable engine core, `omni_plugin_runtime_wasm`
adapter, limits, import conformance, captured-artifact loading and native/Wasm
parity) and P14.2 (the real `wasm-rt` / `plugin-wasm-rt` /
`plugin-native-builtins` features, CI matrix, size/dependency assertions and the
minimal-build benchmark guard). P14.1's unsupported-feature diagnostic already
exists in `omni_plugin_configurations/src/support.rs` and is verified, not
redesigned.

**Not in scope:** P12 inspection/CLI/MCP surfaces, P15 calibration beyond the
recorded provisional limits, P16 stabilization, generator/tool Wasm consumers,
JavaScript runtime work, any task-cache format/key change, any remote-cache
protocol change, and any `CACHE_KEY_VERSION` change.

**Unrelated local state:** `.gitignore`, `.ignore` and `.omniignore` are already
modified in this worktree before this plan was written. Those edits are not part
of this batch and must not be committed or reverted here.

## Assessment

**Kind: Large. Risk: High.**

- **What changes:** a new Wasm runtime crate compiles untrusted component bytes,
  builds a default-deny host import boundary, runs synchronous guest hooks under
  async Wasmtime, and enforces fuel, epoch, wall-clock, memory, read and output
  limits. `Context` gains a loader seam and marker discovery for P09-captured
  external descriptors. Cargo features compile the runtime, host, contract and
  builtins out of the minimal binary. CI gains four feature configurations,
  dependency assertions, size thresholds and a benchmark guard.
- **Why High:** a mistake in imports, store limits, cancellation or artifact
  loading executes untrusted code with host authority or lets it exhaust the
  host. The feature matrix also crosses the public composition root and every
  production entrypoint.
- **Unknowns:** Wasmtime 50 component/async APIs around `InstancePre`, store
  limits and typed trap classification; the ownership refactor needed to keep a
  cached `InstancePre` while host services are per-invocation; exact binary-size
  and minimal-build benchmark numbers, measured in P14.2 rather than guessed.
- **Undo:** revert the PR. No persistent format, task cache key, remote-cache
  protocol, store layout or lockfile format changes. External plugins remain
  explicit and opt-in; disabling both plugin features restores the pre-plugin
  dependency surface. The only durable additions are source files, CI
  configuration, recorded thresholds and fixture components.
- **Collaborators/time:** one implementer, sequential slices, independent review
  after each slice, two plan reviews before build, and two final whole-diff
  reviews. P13.5 and P14.2 share the `ci` domain and are serialized.

**Riskiest part first:** the untrusted execution boundary in P13.2/P13.3. Before
paying for a full discovery adapter, prove with a minimal component that a bad
guest cannot loop, allocate, flood output, read outside containment, call a
non-allowlisted import, or block a host call past its deadline, and that the
engine remains usable afterwards.

## Goal and done

P13: enabled external plugins whose artifact was captured by P09 run as Wasm
components under a shared Wasmtime engine. Each hook invocation gets a fresh
store, the linker and `InstancePre` are built once per compiled component, all
host imports are async/cancellable/deadline-and-budget-accounted, and the
normalized output matches the equivalent native plugin. Bad guests fail within
the configured budget and leave the host usable.

P14.2: default builds keep both plugin features on. `--no-default-features
--features plugin-native-builtins` has no Wasmtime or Wasm runtime crate.
`--no-default-features --features plugin-wasm-rt` has no builtin adapter crate.
The minimal build contains no plugin host or contract crates, rejects every
enabled plugin with the P14.1 diagnostic, and stays within recorded binary-size
and benchmark thresholds. Every configuration builds and its relevant tests pass
in CI, and the matrix is part of the `CI Passed` gate.

**Done when** every acceptance item below has a named test, the plan table
records reviewed SHAs, all non-interactive checks pass, two independent final
reviews of the complete diff return PASS, and one PR against `main` is open.

## Worked example

A workspace selects `packages/*`, enables native `@omni/rust`, and adds a local
Wasm plugin `@acme/company` with a captured `dist/plugin.wasm`:

```yaml
plugins:
    - source: local
      path: ./plugins/company
      id: company
      modules:
          project_discovery:
              options: { strict: true }
    - source: builtin
      name: "@omni/rust"
```

**Happy path.** The load resolves external registrations before the discovery
walk, derives marker declarations from both builtin and external manifests,
resolves the external descriptor from P09's installed/captured artifact (never
by fetching), verifies that the component imports only the authorized host
interfaces, compiles it once, and registers its declared hooks with the workspace
entry's id, options and bindings. For `packages/app`, the guest reads
`package.json` through the tracked input import, returns an accepted project with
tasks and a `package-identity` claim, and the host composes the same project
shape as the native equivalent. A second load reuses the process-wide compiled
component and `InstancePre`; a retry creates a new store and produces identical
normalized output.

**Complexities.** Two activations use the same artifact with different ids and
options, so the compiled component is shared but each host call sees its own
options and state partition. A batch spans several roots; each host read is
charged to the batch's transport budget and attributed to the current root. A
source edit after capture does not change the bytes used by that load; the next
load re-resolves and therefore sees the new source (or fails with an install
hint if the source is removed). A warm inference cache hit skips the hook; a miss
runs the guest with the same normalized result.

**Edge cases.** A guest that loops, grows memory, returns a huge string, calls a
WASI import, asks for an unauthorized path, follows a symlink, sends a blocked
host call, or traps fails with a typed error inside the attempt/batch/command
deadline; the next invocation on the same engine still works. A guest that
returns the wrong number of root results is rejected by the existing host output
validation. A component with an unknown import is rejected before
instantiation. A build without `plugin-wasm-rt` rejects the external activation
with `plugin_configuration.unsupported_feature` and still runs the native builtin
in a workspace that enables only that builtin; a build without
`plugin-native-builtins` does the reverse.

## Threat model

The component bytes, manifest and all guest output are untrusted. Workspace
configuration and the plugin source are trusted only to the extent the workspace
owner configured them; a compromised git/local source is still untrusted code.

| Asset / boundary | Adversary action | Control | Required test |
| --- | --- | --- | --- |
| Host CPU and event loop | Infinite loop, long component start, repeated calls | Fuel per attempt, epoch interruption, per-attempt and per-batch deadlines, command deadline around the whole pass, fresh store, no retries for traps/timeouts | `infinite_loop_and_component_start_stop_within_deadline`; `batch_and_command_deadlines_are_enforced`; `engine_is_usable_after_each_failure` |
| Host memory | Grow guest memory, return huge strings, many registrations, cache eviction | `StoreLimits`/`ResourceLimiter`, `MaxRuntimeMemoryBytes`, pooling limits, bounded shared compiled cache, registration-held captured bytes under an aggregate cap | `memory_growth_output_and_read_floods_are_typed_limits`; `many_registrations_evict_within_cache_bound`; `invoke_after_eviction_recompiles` |
| Host I/O | Read outside project/workspace, symlink escape, re-read mutated artifact, read flood, blocking read | No direct filesystem/WASI import; reads go through cancellation-aware `TrackedInputs`; `InputView` with `SymlinkPolicy::Reject`; captured bytes only; `MaxReadBytes` budget | `traversal_and_symlink_materialization_fail`; `post_capture_mutation_delete_and_symlink_swap_are_invisible`; `read_flood_stops_at_budget`; `blocking_tracked_inputs_is_cancelled` |
| Import namespace | Import WASI, `env`, process, network, clock, random or an unknown omni function | Exact component-type import allowlist verified before `InstancePre`; linker registers only the five authorized interfaces; unknown imports rejected | `stripped_component_has_only_the_authorized_imports`; `wasi_and_unknown_imports_are_rejected` |
| Host authority | Query unauthorized claims/catalog/final projects, observe-stage mutation, run a write/process operation | Stage-scoped services; imports map exactly to the native context fields; host re-checks authorization; no raw handles or paths | `denied_host_imports_and_catalog_in_infer_fail_closed`; `observe_final_projects_are_authorized_and_paged` |
| Deadline bypass | Block inside a host import or source capture | Every import is async and cancellation/deadline aware; blocking input reads are offloaded and their cancellation token is set when the call future is dropped; loader takes the same cancellation/deadline | `blocked_host_call_is_dropped_near_deadline`; `blocking_tracked_inputs_is_cancelled`; slow-loader test |
| Cross-invocation leakage | Reuse guest memory or state between activations/roots | Fresh `Store` per invocation; host state is staged and committed by the existing host; no persistent guest instance required | `fresh_and_reused_instances_and_retry_match` |
| Cache poisoning | Substitute compiled bytes or a different engine config | Shared cache is in-memory only, keyed by component digest plus engine fingerprint; never deserialize untrusted bytes | `cache_key_changes_for_digest_engine_version_target_and_wit` |
| Host panic/poison | Guest trap or host error leaves engine/store unusable | Trap is a per-store error; engine is immutable/shared; cache and budgets do not hold guest state | `engine_is_usable_after_each_failure` |
| Source/install boundary | Load fetches, writes the lockfile, or executes an uninstalled source | Installed-only resolution; no network, no lockfile write, lease held through capture; install hint on miss | `installed_only_resolution_does_not_fetch_or_write_lockfile` |

Residual risk: Wasmtime is trusted code. A Wasmtime sandbox escape or a bug in
the host import implementation is not covered by these tests. This is stated in
the PR description, not claimed as an audit.

## Current observed facts and gaps

- `Context::with_plugin_discovery` builds a `HostRegistry` from supplied
  registrations. `with_builtin_plugin_discovery` registers only compiled
  builtins and passes `wasm: false` to the P14.1 feature check. The only
  production `HostConfig` lives in `omni_plugin_builtins::host_config()`, so a
  Wasm-only build has no config unless that moves to a neutral owner.
- `workspace_load_inputs` is synchronous and treats external entries as
  unmatched. It matches builtins by canonical name; external entries have no
  canonical name. P09 returns `activation_index` but no production loader
  consumes it.
- Marker discovery happens in `Context::marker_reselect_inner`,
  `discover_project_paths_with` and `load_discovered_project_configs`. All three
  call `omni_plugin_builtins::marker_declarations`, which only knows builtins and
  is compiled out in the wasm-only build. External manifests declare markers but
  are resolved after the walk.
- `CapturedArtifact::load_entry()` and `module()` return only captured bytes.
  `ArtifactIdentity::from_captured_source` exists for source-aware identity.
  `identity_inputs()` yields borrowed module bytes; the adapter must collect
  owned bytes for the hasher.
- `ModuleRegistry::register_project_discovery` rejects `PluginRuntime::Wasm`
  and `RegisteredProjectDiscovery` has no public constructor. A runtime-aware
  registration path is required.
- `omni_plugin_host` already cancels a handler future by racing a shared
  `Cancellation`, but it does not impose a hook deadline, fuel, memory cap,
  command deadline or import-set check. `InferenceCommandDeadline` is configured
  but unused.
- `InferenceContext`/`ResolutionContext`/`ObservationContext` expose borrowed
  service trait objects (`&dyn ...`); `NarrowedCatalog`/`NarrowedFinalProjects`
  borrow static services; `ClaimStage` is per-invocation and inspected after the
  call. A cached `InstancePre<HostState>` needs an explicit owned-service model.
- `omni_input_view` is synchronous; `InputViewEvidence::read` calls it directly
  from an async method. A dropped Wasm future cannot cancel a blocking read
  unless the host read is offloaded and its cancellation token is set.
- The repo has no `wasmtime` dependency. The D3 prototype pinned
  `wasmtime = 50.0.1`, `wit-bindgen 0.63.0`, `wasm-tools 1.263.0` and the
  toolchain already includes `wasm32-unknown-unknown`. The implementation pins
  `wasmtime 50.0.4` (see A1).
- The existing H fixtures are contract classification cases; H15-H17 are
  documented-only by contract. H09/H18 are host-policy cases; H03/H08/H23
  malformed shapes cannot be produced through the typed production WIT.
- `omni_task_executor` already lists `omni_plugin`, `omni_plugin_host` and
  `omni_plugin_configurations` as dev-dependencies. Its plugin integration test
  still needs a feature gate for the minimal configuration. `omni_bench`'s
  plugin benchmark also needs one.
- `ci-gatekeeper` (`CI Passed`) lists jobs statically. A matrix job outside that
  list cannot block merges.

## Design decisions

### D1: One runtime crate with a reusable `engine` module and a discovery feature

Create `omni_plugin_runtime_wasm` with:

- `engine`: Wasmtime configuration, process-wide shared engine, bounded compiled-
  component cache, store construction, pooling, fuel/epoch/wall-clock invocation,
  cancellation and typed trap classification. It knows nothing about
  `project_discovery`, hook stages or plugin options. It is built by the
  `wasm-rt` feature and depends on no plugin contract crate.
- `discovery`: WIT bindings, host imports, stage authority, request/result
  conversion, `ActivationRegistration` construction and the P09 external loader.
  It is built by the `plugin` feature, which enables `wasm-rt`.

The RFC allows the reusable foundation to begin as a clearly separated module;
a second crate is not justified until a real generator/tool consumer exists.
No empty future-consumer crate is created. The engine-only feature is usable by
tests and future consumers without `omni_plugin`.

### D2: WIT package is versioned with `project_discovery`, plain types only

Author `crates/omni_plugin_runtime_wasm/wit/project-discovery/` with package
`omni:project-discovery@0.1.0` and a `project-discovery` world. It contains:

- records/variants for the envelope, limits, state, roots, notices, claims and
  the five hook requests/results;
- all service request/response and page types: `ReadRequest`/`ReadObservation`,
  `ExistsRequest`, `ListRequest`/`ListObservation`, `IndexEntry`, `IndexKind`,
  `ClaimQueryRequest/Response`, `ClaimPage`, `ClaimRow`, `ClaimQuery`,
  `ClaimPublisher`, `PublisherView`, `ClaimScope`, `PackageIdentitySelector`,
  `WorkspaceMembershipSelector`, `PackageDependencySelector`,
  `DependencyResolutionKind`, `ResolutionSelector`,
  `CatalogQueryRequest/Response`, `CatalogRoot`,
  `FinalProjectQueryRequest/Response`, `FinalProjectPage`, `PageQuery`, `Page`,
  `FinalProject`, `FinalTask`, `FinalTaskDependency`, `FinalTaskKey`, `Command`,
  `Operand`, `TeraExprBoolean`, `TeraExpr`, `RootRef`, `FinalGlobs`,
  `PathPattern`, `FinalEnv`, `FinalCache`, `FinalCacheKey`,
  `FinalCacheOutput`, `FinalOutputLogs`, `LogsDisplay`, `FinalRetry`,
  `RetryStrategy`, `ConfigDuration`, `JitterConfiguration`,
  `WorkspacePath`, `InputPath`, `InputRoot`, `ProjectRootId`, `InferenceMode`,
  `ExplicitProjectKind`, `Cursor` and the remaining query selector/page fields;
- a `json` alias (`string`) only for contract fields whose type is arbitrary JSON
  (`meta`, `args`, dynamic maps); those strings are decoded with the existing
  strict contract decoders on the host side;
- presence variants for tri-state contribution fields, so omitted, null and a
  value remain distinguishable;
- five host interfaces matching the native contexts exactly:
  - `tracked-inputs`: read/exists (`InferenceContext` only);
  - `index`: bounded list (`CandidateContext` only);
  - `claim-queries`: bounded query/page (`InferenceContext`,
    `ResolutionContext`, `ObservationContext`);
  - `catalog-queries`: bounded query/page (`ResolutionContext`,
    `ObservationContext` only; **not** inference);
  - `final-project-queries`: bounded query/page (`ObservationContext` only).

The WIT has no WASI imports, no `async func`, no `stream`/`future` and no
process/network/clock/random interfaces. The host binding uses
`wasmtime::component::bindgen!({ imports: { default: async }, exports: {
default: async } })`, which keeps guest hooks synchronous while making every
host import async. The WIT package version is the module API version `0.1.0`; a
breaking change creates a new package/world and follows RFC 014.

A separate test-only package lives in
`crates/omni_plugin_runtime_wasm/tests/fixtures/conformance-wit/` (its own package
root, never in the production WIT directory). It exports
`run-case: func(case: string) -> string` and imports nothing. It constructs raw
JSON candidates for H wire-shape cases; the test host validates them with the
same `omni_plugin` validators used for native. It is not a second semantic
implementation. The production loader rejects the conformance world by checking
the exported world/interface names, not only imports.

### D3: Wasm registrations, external loading and workspace-entry identity

`omni_plugin` gains a runtime-parameterized registration path:

```rust
impl ModuleRegistry {
    pub fn register_project_discovery_with_runtime(
        &mut self,
        manifest: PluginManifest,
        handlers: ProjectDiscoveryHandlers,
        runtime: PluginRuntime,
    ) -> Result<(), RegistryError>;
}
```

It validates the manifest against `runtime` and the existing hook/participation
rules; `register_project_discovery` calls it with `PluginRuntime::Native`. The
adapter calls it with `Wasm`. `ActivationRegistration::new` then works for both.

The external loader seam lives in `omni_plugin_host`, not `omni_context`:

```rust
#[async_trait]
pub trait ExternalPluginRegistrationSource: Send + Sync {
    async fn registrations(
        &self,
        workspace: &WorkspaceConfiguration,
        workspace_root: &Path,
        cancellation: &dyn omni_plugin::Cancellation,
        deadline: std::time::Instant,
    ) -> Result<Vec<ExternalPluginRegistration>, ExternalPluginLoadError>;
}

pub struct ExternalPluginRegistration {
    pub activation_index: usize,
    pub registration: ActivationRegistration,
}

pub struct ExternalPluginLoadError {
    pub code: String,
    pub message: String,
}
```

`PluginDiscoveryRuntime` stores the optional source; `Context` gets a setter that
delegates to the runtime. `Context` already has a manual `PartialEq`/`Debug`
surface for `PluginDiscoveryRuntime`; the runtime's manual impls ignore the
source, and the source is not part of context identity. `reload` clones the
runtime, so the loader and shared engine/cache survive.

Before the discovery walk, `Context` calls a `prepare_plugin_pass` that resolves
external registrations once and derives marker declarations from **all**
registrations (`ActivationRegistration.manifest()`), not from the builtins crate.
Marker kinds are data at the manifest boundary, but `MarkerKind` stays
host-facing. Add a serializable `DiscoveryMarker` wire type in
`omni_plugin_configurations` with `DiscoveryMarkerKind::Project|Evidence`; the
untagged string shorthand parses as `Project`, and `{ file, kind }` parses the
explicit kind. `PluginManifest`/`DiscoveryDeclaration` uses that wire type,
builtin manifest generation emits explicit kinds, and
`omni_plugin_host::marker_declarations` maps wire kind to host `MarkerKind`.
`omni_plugin_host` therefore never invents a kind. The P09/P03 manifest schema
docs and round-trip tests cover string and object forms, and host-only
`MarkerKind` is not serialized. The resulting `PluginPassInputs` carries the
external registrations, marker declarations and effective ids through every
discovery entry point:
`load_project_config_entries`, `load_project_configurations`, `into_loaded`,
`into_loaded_with_walker`, `into_loaded_for_cache_prune`,
`into_loaded_definitions_only` and `finalized_projects_for_parity`, plus
`default_marker_reselect` and `marker_reselect_inner` (both now take the
prepared markers) and `load_discovered_project_configs`. All five current callers of
`default_marker_reselect` are updated in the same slice so revalidation and
loading use the same marker set as the first walk; an external marker-only root
is tested through `into_loaded` and `finalized_projects_for_parity` as well as
`load_project_configurations`. `omni_plugin_builtins`'s old helper becomes a
compatibility wrapper or is removed from the context path. This makes external
marker-only plugins discoverable and removes the builtins crate from the
wasm-only build.

`workspace_load_inputs` takes `&[ExternalPluginRegistration]` and matches each
external workspace entry by `activation_index`, applying the entry's `id`,
options and dependency bindings to that registration. Builtins keep canonical-
name matching. A failed external load is fatal for the workspace load
(`workspace.plugin_discovery` with the preserved source code); it is never an
unmatched warning. If `plugin-wasm-rt` is enabled and an external entry is
enabled, but no `ExternalPluginRegistrationSource` is attached, the load fails
with a typed `plugin_runtime.loader_unavailable` diagnostic; a custom-system
constructor cannot silently skip an explicitly enabled external plugin.

The CLI, API and MCP production constructors attach
`WasmExternalPluginLoader` after building the context. It owns a clone of the
concrete system and an `Arc` to the process-wide engine/cache. The generic
`from_config_root_dir_and_sys` helpers do not attach it; the concrete production
constructors (`cli/omni/src/lib.rs`, `OmniApiBuilder::build`, the MCP
`RealSys`/Shared path) do. The MCP server's per-`working_dir` context path uses a
concrete loader factory bound to `RealSys` so every request-created context
attaches the same process-wide loader; the generic constructor accepts an
optional factory and keeps no loader when absent. Custom-system constructors
keep no loader and are tested for the typed `plugin_runtime.loader_unavailable`
error, not silent unmatched behavior.

Load-time source access is **installed-only**: P09 gains
`PluginSourceAccess::InstalledOnly` backed by a
`RemoteSourceManager::materialize_existing` fast path that accepts only a locked,
complete tree, takes a lease, and never fetches, resolves or writes the
lockfile. The loader reads `refs/plugin.json` (through a new
`RemoteSourceManager::read_ref_set("plugin")` or equivalent public accessor) and
requires each resolved **git** `RemoteSourceRef` to be a member of that complete
installed set; a stale lockfile pin that is no longer in the set is rejected
with `plugin_source.materialize` and the install hint. A missing reference-set
file is treated as an empty git set; local sources need no reference-set
membership because they are captured from their configured directory. This
preserves P09's reference-set/GC-root semantics rather than trusting the
lockfile alone and keeps local-only workspaces working without an install. The
loader receives the command cancellation and deadline; a slow loader and its
blocking capture are cancelled with the rest of the pass, and the capture
releases its lease when the token fires. Missing/uninstalled git sources fail
with `plugin_source.materialize` and a `omni remote-sources install --plugins`
hint.

### D4: Shared engine, one `InstancePre` per compiled component, fresh store

`WasmEngine` owns one process-wide `Arc<wasmtime::Engine>` (a `OnceLock` in the
runtime crate, with isolated instances in tests) configured with:

- `wasm_component_model(true)`, `wasm_component_model_async(true)`,
  `async_support(true)`, `epoch_interruption(true)`, fuel consumption, and the
  pooling allocator;
- a pooling configuration sized to the host's bounded batch concurrency;
- no WASI, no backtrace details in user output, no host filesystem/network
  access;
- `StoreLimitsBuilder` per store for the runtime memory cap.

Host service handles become owned at the plugin context boundary. The four
contexts carry `Arc<dyn ...>` services and cloned state/limits; `WorkspaceContext`
carries cloned `Arc<Limits>`, `Arc<dyn Cancellation>` and `Arc<StateSnapshot>`.
`NarrowedCatalog`/`NarrowedFinalProjects` own `Arc<StaticCatalog>`/
`Arc<StaticFinalProjects>` plus their allowed set instead of borrowing.
`ClaimStage` is wrapped in `Arc` for the context while the host keeps a clone to
call `first_error()` after the handler returns. `omni_plugin_host/src/services.rs`
is part of this change. Native handlers continue to call the same methods through
`Arc` deref; `omni_plugin_builtins` is updated and tested.

This is a pre-1.0 Rust API change in `omni_plugin` (no wire, cache or persisted
format change). P03/P10/P11 docs and `omni_plugin_builtins` call sites are
updated in the same slice; the PR description records the source-breaking
change. It lets the adapter build an owned `HostState` per store while caching
`InstancePre<HostState>` per compiled component.

`HostState` is one owned struct with optional service handles, built per hook
from the context. A registration handler holds the component digest, an
`Arc<CapturedEntry>` (the captured bytes), and an `Arc<CompiledCache>`, not an
`Arc<CompiledComponent>`, so the cache remains the only owner of compiled
artifacts and can evict. Invocation looks up the key; a miss recompiles from the
retained bytes. The loader enforces an aggregate retained-component-byte cap.

`CompiledComponent` stores the component digest, `Arc<Component>` and the
`InstancePre<HostState>` built once from the adapter's linker. Invocation creates
a fresh `Store<HostState>`, sets fuel and epoch deadline, calls
`instantiate_async`, runs the typed hook, and drops the store. Cancellation is
achieved by dropping the whole future; no guest thread or task is detached.

### D5: Host imports are stage-scoped and default-deny

The five WIT host interfaces are registered explicitly, and their methods fail
closed when the current stage does not own the capability:

- `on-workspace`: no file reads, no index, claims, catalog or final projects.
- `filter-candidates`: `index` only.
- `infer-projects`: tracked reads/exists and claims only. Catalog is **denied**
  because the native inference context has no catalog service.
- `resolve-dependencies`: claims and catalog only.
- `observe`: claims, catalog and final projects only; no file reads and no
  mutation.

Every method checks the negotiated hook, the activation's granted views and the
per-call budgets before touching a host service. A denied request returns a
typed contract error, never an empty successful result. There is no raw path,
handle, environment, clock, random, process or network import. The allowlist
names the exact five interfaces in the `omni:project-discovery/host@0.1.0`
package; the import test asserts the exact set, and the export/world test rejects
the conformance world.

### D6: Limits are finite, owned by the host, and classified

`WasmInvocationLimits` is derived from the envelope's `Limits` plus the runtime
configuration:

| Limit | Source | Enforcement |
| --- | --- | --- |
| Fuel | `WasmRuntimeConfig::fuel_per_attempt` (finite, calibrated later by P15) | `Store::set_fuel`; `Trap::OutOfFuel` -> typed fuel overflow |
| Epoch | shared ticker (10 ms) and the attempt deadline | `Store::set_epoch_deadline`; `Trap::Interrupt` -> deadline |
| Per-attempt wall deadline | `WasmRuntimeConfig::attempt_deadline`, capped by the remaining batch deadline | `tokio::time::timeout_at` around instantiate+call; dropping the future |
| Batch deadline | `LimitId::HookBatchDeadline` (one handler call is one batch) | adapter `timeout_at` over the batch invocation |
| Command deadline | `LimitId::InferenceCommandDeadline` | `Context` wraps loader + discovery pass; timeout cancels the token and returns a typed error |
| Memory | `LimitId::MaxRuntimeMemoryBytes` | `StoreLimitsBuilder`/`ResourceLimiter`; `Trap::OutOfMemory`/limit -> memory overflow |
| Read | `LimitId::MaxReadBytes` | remaining-byte check before/after `TrackedInputs` read |
| Output | `LimitId::MaxOutputBytes` | check the encoded/normalized response before host commit |
| Component bytes | P09 `max_module_bytes` | captured entry length check before compile |
| Aggregated retained bytes | `WasmRuntimeConfig::max_retained_component_bytes` | loader rejects registrations above the cap |
| Attempts/concurrency | existing host ledger and batch config | host-owned; runtime adds no unbounded queue |

Plugin options cannot raise any value. Overflow maps to
`ProjectDiscoveryError` (`Timeout`, `Cancelled`, `LimitExceeded` with complete
`LimitExceededDetail`) or a loader error with `plugin_runtime.*`; traps and
timeouts are terminal, never split-eligible. The host remains usable because the
store is dropped and the engine is immutable.

### D7: Load only P09-captured bytes; bounded compiled cache

The runtime loader accepts `CapturedArtifact` and uses `load_entry()` only. It
never reads `manifest.entry` from disk, never opens the source path and never
resolves imports relative to the workspace. It computes a versioned component
digest from the captured entry bytes, then the compiled-cache key is:

```
BLAKE3("omni.plugin-wasm-cache\0\x01"
       || component_digest
       || engine_fingerprint
       || wasmtime_version
       || target
       || wit_package_version)
```

`engine_fingerprint` is a serialized record of the engine config: target triple,
Wasmtime version, enabled Wasmtime features, component model, component-model
async, fuel/epoch flags, Cranelift settings, pooling caps, memory cap, and WIT
package version. The cache is in-memory only and holds `Arc<CompiledComponent>`
values (`Component` + `InstancePre`), bounded by entries and bytes. It never
deserializes bytes from an untrusted source. Each registration retains
`Arc<CapturedEntry>` bytes for recompilation after eviction; the loader enforces
the aggregate cap. A manifest entry outside the captured module set is denied.
Tests mutate, delete and swap the source after capture and prove the runtime still
uses the captured bytes.

### D8: Native/Wasm parity uses one shared fixture semantic, plus a conformance driver

Create a small Rust guest fixture and a native counterpart that share one
deterministic discovery policy. The fixture reads a manifest through the
tracked-read import, accepts roots with a name, emits one project and task, and
returns a typed decline otherwise. It is compiled with
`wasm32-unknown-unknown`, wrapped with pinned `wasm-tools component new`, stripped,
and committed under the runtime crate's `fixtures/` with its source, a `[workspace]`
marker, a committed lockfile and a documented rebuild script.

The parity suite normalizes host-visible output (project contribution, claims,
dependencies, notices, state request) and error classification, then compares
native and Wasm for every H case in the table below. The owner reviewed the
scope on 2026-12-08 and accepted **host classification parity** for cases that
cannot be expressed as plugin output through the typed WIT; H15-H17 remain
documented-only by the contract. The test-only conformance world constructs raw
JSON candidates for H03/H08/H23 and host-boundary cases; the host validates them
with the same `omni_plugin` validators used for native. The production loader
rejects the conformance world by export/world name, not only imports.

| H | Disposition | Test |
| --- | --- | --- |
| H01 | guest output parity (accepted empty project) | `native_and_wasm_match_for_guest_h_cases` |
| H02 | guest output parity (decline + claims/state/notices) | same |
| H03 | host wire-shape classification (invalid tags/fields) | `host_boundary_classification_matches_for_all_h_cases` |
| H04 | guest output parity (root coverage) | `native_and_wasm_match_for_guest_h_cases` |
| H05 | host path validation, same candidates from both tiers | `host_boundary_classification_matches_for_all_h_cases` |
| H06 | host-only OS path constructor case | same |
| H07 | host declared-relative path validation | same |
| H08 | host closed-record classification | `host_boundary_classification_matches_for_all_h_cases` |
| H09 | guest claim-view isolation | `native_and_wasm_match_for_guest_h_cases` |
| H10-H12 | guest query/cursor classification | `native_and_wasm_match_for_guest_h_cases` |
| H13-H14 | guest claim ownership/duplicates/ordering | same |
| H15-H17 | documented-only (contract) | `h15_h16_h17_remain_documented_only` |
| H18 | guest observation final-project authorization | `observe_final_projects_are_authorized_and_paged` |
| H19-H20 | guest tracked reads | `native_and_wasm_match_for_guest_h_cases` |
| H21 | guest cursor classification | same |
| H22 | host split classification | `host_boundary_classification_matches_for_all_h_cases` |
| H23 | host closed-record classification | same |
| H24 | host paging classification | same |
| H25 | guest package-system grammar | `native_and_wasm_match_for_guest_h_cases` |

### D9: Feature graph, neutral host config and compile-out

Move the protocol-wide `HostConfig`/limits baseline from
`omni_plugin_builtins` to `omni_plugin_host::discovery_host_config()`. The
builtin helper delegates; the Wasm-only build calls the neutral config. This is
required because `plugin-wasm-rt` must not link `omni_plugin_builtins`.

Exact feature edges:

| Crate | Feature | Enables |
| --- | --- | --- |
| `omni_plugin_runtime_wasm` | `default = []` | no engine |
| `omni_plugin_runtime_wasm` | `wasm-rt` | `dep:wasmtime`, tokio/futures/blake3 engine deps |
| `omni_plugin_runtime_wasm` | `plugin` | `wasm-rt`, `dep:omni_plugin`, `dep:omni_plugin_host`, `dep:omni_plugin_configurations`, `dep:omni_remote_source`, `dep:omni_remote_source_contributors`, `dep:omni_configurations`, `dep:omni_diagnostic` |
| `omni_context` | internal `plugin-host` | `dep:omni_plugin`, `dep:omni_plugin_host` |
| `omni_context` | `plugin-native-builtins` | `plugin-host`, `dep:omni_plugin_builtins`, `omni_plugin_builtins/plugin-native-builtins` |
| `omni_context` | `plugin-wasm-rt` | `plugin-host` |
| `omni_cli_core` | `plugin-native-builtins` | `omni_context/plugin-native-builtins`, `omni_api/plugin-native-builtins`, `omni_mcp_core/plugin-native-builtins` |
| `omni_cli_core` | `plugin-wasm-rt` | `omni_context/plugin-wasm-rt`, `omni_api/plugin-wasm-rt`, `omni_mcp_core/plugin-wasm-rt`, `dep:omni_plugin_runtime_wasm` (`features = ["plugin"]`, `default-features = false`) |
| `omni_api` | `plugin-native-builtins` | `omni_context/plugin-native-builtins` |
| `omni_api` | `plugin-wasm-rt` | `omni_context/plugin-wasm-rt`, `dep:omni_plugin_runtime_wasm` |
| `omni_mcp_core` | `plugin-native-builtins` | `omni_api/plugin-native-builtins` |
| `omni_mcp_core` | `plugin-wasm-rt` | `omni_api/plugin-wasm-rt`, `dep:omni_plugin_runtime_wasm` |
| `cli/omni` | `default = ["plugin-native-builtins", "plugin-wasm-rt"]` | forward both to `omni_cli_core` |
| `omni_plugin_builtins` | `default = []`, `plugin-native-builtins` | native handlers only |
| `omni_task_executor` | `plugin-tests` | `omni_context/plugin-native-builtins`; gates its plugin integration test |
| `omni_bench` | `plugin` | `omni_context/plugin-wasm-rt`; gates `plugin_inference` bench; dev-deps stay |

`omni_context`, `omni_cli_core`, `omni_api`, `omni_mcp_core` and
`omni_plugin_builtins` are workspace dependencies with `default-features =
false`. `plugin-wasm-rt` on a top-level crate enables
`omni_plugin_runtime_wasm/plugin`, which enables `wasm-rt`. `omni_task_executor`
keeps plugin crates in dev-dependencies; its test target gets
`#![cfg(feature = "plugin-tests")]` or `[[test]] required-features`.
`omni_bench` gets `[[bench]] required-features = ["plugin"]`.

Every plugin module, field, import and public accessor in
`omni_context`/`LoadedContext` is gated by `feature = "plugin-host"`. Without
it, `with_plugin_discovery`, `with_plugin_discovery_runtime` and
`with_external_plugin_registration_source` are absent (not no-ops, because their
parameter types are absent); `with_builtin_plugin_discovery` remains and
validates all enabled entries. `LoadedContext::retained_discovery` and
`impacted_projects` are absent; the execution-plan trait uses its default
`None`. `DiscoveryCause` and the `ContextErrorInner::PluginDiscovery` variant are
gated with the module; the minimal build has no plugin-discovery diagnostic
because it cannot enter discovery. `cargo test -p omni_context
--no-default-features` compiles the non-plugin diagnostic suite.

`Context::with_builtin_plugin_discovery` validates **all** enabled entries with
the P14.1 support check and uses `discovery_host_config()`. In the wasm-only
build it attaches an empty builtin registry plus external registrations; in the
native-only build it attaches builtins with no Wasm runtime; in the minimal
build it returns the unsupported-feature diagnostic for any enabled entry and
attaches nothing.

### D10: CI matrix, gatekeeper, dependency assertions, size and benchmark guards

Add one `plugin-feature-matrix` job to `.github/workflows/ci.yaml` and add it to
`ci-gatekeeper.needs` and `RESULTS_JSON`, so a matrix failure blocks `CI Passed`.
The job runs `scripts/check-plugin-features.sh` on Ubuntu with Rust setup and
`wasm-tools 1.263.0`.

| Config | Cargo flags | Dependency assertion | Behaviour test |
| --- | --- | --- | --- |
| default | none | Wasmtime and host present | default discovery tests |
| no wasm | `--no-default-features --features plugin-native-builtins` | no `wasmtime*`; host present | native plugin works; external activation gets `plugin-wasm-rt` diagnostic |
| no native | `--no-default-features --features plugin-wasm-rt` | Wasmtime and host present; no builtin adapter | Wasm fixture runs through the CLI/API/MCP composition root; builtin activation gets `plugin-native-builtins` diagnostic |
| minimal | `--no-default-features` | no `wasmtime*`, no `omni_plugin`, `omni_plugin_host`, `omni_plugin_builtins`, `omni_plugin_runtime_wasm` | separate builtin-only and external-only diagnostics; no plugin work; size/benchmark guard |

The script uses a distinct `CARGO_TARGET_DIR` per configuration, builds `omni`
in each, checks `cargo tree -e normal -p omni` and `cargo tree -e features -p
omni`, and runs the relevant tests. Size thresholds live in
`scripts/plugin-feature-size-baseline.json` with baseline commit, target triple,
profile and strip mode. It records both the `origin/main` default binary (the
RFC's pre-feature absolute comparison) and the first post-feature minimal binary
(the like-for-like regression baseline); the minimal threshold uses the
post-feature minimal baseline plus a small allowance and also reports the
pre-feature comparison. Actual and allowed sizes are printed on failure.

The benchmark guard runs `task_execution/load_and_run/exec_layered_120p_3t`
in the minimal configuration and compares its Criterion median with
`scripts/plugin-feature-bench-baseline.json`, measured from the first
post-feature minimal build on the same runner, with a stated tolerance
(currently 50% to absorb GitHub-hosted runner variance). The pre-feature
default result is recorded for context but is not the regression baseline. The fixture rebuild script is owned by P13.7; it installs exactly
`wasm-tools 1.263.0`, rebuilds the guest, prints all three pinned tool versions,
and checks the import set plus a stable semantic hash (not necessarily byte
identity).

The new crate gets `project.omni.yaml` extending `rust-lib` with `test` and
`check:lint` tasks that pass `RUST_TEST_ADDITIONAL_ARGS` / `RUST_CHECK_ADDITIONAL_ARGS`
`--features plugin`; the matrix still covers the other feature states. Existing
multiplatform CLI builds compile the runtime on Windows/macOS; enforcement tests
run on Linux. Unsupported containment is tested on Linux: load succeeds, reads
fail closed with `input_unavailable`, no panic.

Feature-only integration targets are gated at Cargo level, not only by an inner
`cfg`: `crates/omni_plugin_runtime_wasm/Cargo.toml` declares `[[test]]
enforcement` with `required-features = ["wasm-rt"]` and `[[test]] parity`/`imports`/
`artifacts` with `required-features = ["plugin"]`; `omni_api`, `omni_mcp_core` and
`cli/omni` each declare their `wasm_feature` test with `required-features =
["plugin-wasm-rt"]`. `omni_context/tests/plugin_features.rs` has no required
feature and uses a per-test `#[cfg(feature = "...")]` so it compiles in all four
configurations. The same gates are listed in P13.2/P13.5/P13.7/P14.2. The
no-feature checks are `cargo test -p omni_plugin_runtime_wasm
--no-default-features`, `cargo test -p omni_api --no-default-features`,
`cargo test -p omni_mcp_core --no-default-features` and `cargo test -p omni
--no-default-features`; plain `cargo test -p omni` is the default configuration
and does compile/run the `plugin-wasm-rt` CLI test.

### D11: Diagnostics and docs

Add the `plugin_runtime` diagnostic prefix owned by
`omni_plugin_runtime_wasm` for load/import/limit/runtime failures, and reuse
`plugin_source.*` for source resolution through P09. Preserve the source code
end-to-end: `ExternalPluginLoadError.code` carries the P09 code extracted with
`omni_diagnostic::find_in_error(&error)` and `DiscoveryCause.code` becomes an
owned `String`. Record the prefix in `docs/patterns/diagnostic-prefixes.md`,
update the existing `workspace.plugin_unmatched` entry so external sources are no
longer always unmatched, and add a short developer doc
`crates/omni_plugin_runtime_wasm/README.md` with the pinned toolchain, fixture
rebuild command, WIT versioning rule, import allowlist and load-time
installed-only rule. Update `docs/patterns/cache-keys.md` with a P13/P14 audit
note: no task-cache or remote-cache change; the in-memory compiled cache is not a
persistent cache and is not part of task keys. Update `CONTRIBUTING.md` and
`docs/tooling.md` with the feature-matrix and fixture commands.

## Slices

Each slice leaves the tree working and is committed and checked. The batch is
tracked on PR #245; per-slice reviewed SHAs were not recorded separately. A
slice may add code that is not yet attached to production as long as it is
unreachable and tested; production attachment of external execution waits for
P13.4's limits.

### P13.1 — WIT package for `project_discovery` v0

**Depends:** none.
**Acceptance:** production WIT compiles with pinned `wasm-tools`, contains no
WASI/async/stream/future, and every hook request/result and service query/page is
representable; the test-only conformance package is separate.

**Files:** `crates/omni_plugin_runtime_wasm/wit/project-discovery/*.wit`,
`.../tests/fixtures/conformance-wit/*.wit`, `.../Cargo.toml`,
`.../project.omni.yaml`, `.../README.md`.

**Behavior:** define the production world and the separate conformance package;
declare the five host interfaces and all service types from D2; add a WIT
parse/generate fixture using `wasm-tools`; add a generated-bindings compile check
under `--features plugin`; round-trip each service request/response and presence
variant; assert the conformance package is not under `wit/project-discovery`.
Do not run any Wasm yet.

**Checks:** `wasm-tools component wit crates/omni_plugin_runtime_wasm/wit/
project-discovery`; `cargo test -p omni_plugin_runtime_wasm --no-default-features`
for the `wasm-tools`-only parse test; `cargo test -p omni_plugin_runtime_wasm
--features plugin` for generated bindings; fmt/clippy for both.

### P13.2 — Reusable engine core and adversarial proof

**Depends:** P13.1.
**Acceptance:** shared engine/module/pooling, instance ownership, limits and
cancellation exist independently of discovery bindings; the engine survives
fuel, epoch, memory, start-loop and trap probes.

**Files:** `crates/omni_plugin_runtime_wasm/src/engine/{mod,config,limits,store,
cache,invoke}.rs`, `src/lib.rs`, `Cargo.toml` (`wasm-rt`; `[[test]] enforcement`
with `required-features = ["wasm-rt"]`), `project.omni.yaml`,
`tests/enforcement.rs`, a committed WAT/source enforcement fixture with a rebuild
command.

**Behavior:** implement `WasmEngineConfig`, the process-wide engine, pooling,
store limits, epoch ticker, fuel/deadline wrapper, typed `RuntimeOverflow`/
`RuntimeError`, bounded compiled cache keying, and a `CompiledComponent::
instantiate` seam taking a linker-building callback. The engine core has no
`omni_plugin` dependency and builds with `--no-default-features --features
wasm-rt`. Prove infinite loop, component start loop, memory grow, trap and host
health. Keep all Wasmtime API behind this module.

**Checks:** `cargo test -p omni_plugin_runtime_wasm --no-default-features
--features wasm-rt`; `cargo test -p omni_plugin_runtime_wasm --no-default-features`;
fmt/clippy with both feature states.

### P13.3 — Owned services, Wasm registration, adapter and marker discovery

**Depends:** P13.2.
**Acceptance:** a Wasm registration is constructible; external markers participate
in the discovery walk; a captured component compiles once, gets a cached
`InstancePre<HostState>`, a fresh store per call and stage-scoped async imports;
P09 descriptors can be loaded installed-only; no production root attaches
external execution before P13.4.

**Files:** `crates/omni_plugin/src/{registry,services}.rs` and
`omni_plugin_builtins` call sites/tests; `crates/omni_plugin_host/src/
{activation,host,services,external,markers}.rs`; new
`crates/omni_plugin_host/src/external.rs`;
`crates/omni_plugin_configurations/src/{manifest,markers}.rs`;
`crates/omni_plugin_runtime_wasm/src/discovery/{mod,host,convert,loader,
registration}.rs`; P09 `crates/omni_remote_source/src/{refs,manager/
default_impl}.rs`, `crates/omni_remote_source_contributors/src/{materialize,
plugin}.rs`; `crates/omni_context/src/{context,plugin_discovery}.rs` (prepare
pass, marker plumbing, registry merge signature; no production attachment);
tests.

**Behavior:** make the context service fields owned (Arc services, owning
narrowed catalog/final-project wrappers, Arc ClaimStage, owned WorkspaceContext
clones); add the runtime-parameterized registration; extend the discovery marker
schema with kinds and move marker declarations to the host; add
`prepare_plugin_pass` before the walk and thread `PluginPassInputs` through every
discovery entry point; bind the WIT world and all five interfaces with async
imports; implement the five handlers; build the linker and `InstancePre` once per
component; start the epoch ticker; wrap calls with per-attempt and batch
deadlines; implement `WasmExternalPluginLoader` over P09 `InstalledOnly`
resolution, the installed `refs/plugin.json` membership check and
`CapturedArtifact`, building registrations with
`ArtifactIdentity::from_captured_source`; validate manifest runtime, hooks and
module API. Thread the command cancellation/deadline into source capture and
cancel the blocking task's `InputView` token. Add the installed-only manager path
and tests that it never fetches or writes the lockfile and rejects a stale pin
absent from the reference set. Add a compile test that caches one `InstancePre`
and invokes all five hooks. External execution remains test-only until P13.4.

**Checks:** runtime tests with `plugin`; `cargo test -p omni_plugin`; `cargo test
-p omni_plugin_host`; `cargo test -p omni_plugin_configurations`; `cargo test -p
omni_plugin_builtins --features plugin-native-builtins`; `cargo test -p
omni_remote_source`; `cargo test -p omni_remote_source_contributors`; `cargo test
-p omni_context --features plugin-wasm-rt`; fmt/clippy.

### P13.4 — Limits, command deadline and production attachment

**Depends:** P13.3.
**Acceptance:** infinite loop, allocation/output/read floods, blocking reads and
cancellations fail within attempt/batch/command budget with typed errors; host
usable after each; production roots attach the loader only after these pass.

**Files:** engine limits/classification; `omni_context/src/{plugin_discovery,
context,input_view_service}.rs` (command deadline, loader attachment/reload,
blocking read offload), `cli/omni/src/lib.rs`, `omni_api/src/api.rs`,
`omni_mcp_core/src/server.rs`, Cargo files; tests.

**Behavior:** finish fuel/epoch/wall/memory/read/output enforcement; offload
blocking `InputViewEvidence` reads and cancel their token when the host call
future is dropped; thread the same token into P09 source capture; enforce
`InferenceCommandDeadline` around loader + pass; attach the loader in the three
concrete production constructors after all limit tests pass, including the MCP
per-`working_dir` context factory; keep custom-system constructors loader-free
and error on an enabled external plugin. Add tests for attempt/batch/command
deadlines, blocking reads, blocking capture, slow loader and a clean call after
each failure. Localize unsupported containment: load may succeed, reads fail
closed with `input_unavailable`, no panic.

**Checks:** runtime `plugin` tests; `cargo test -p omni_context --features
plugin-wasm-rt`; `cargo test -p omni_cli_core --features plugin-wasm-rt`; `cargo
test -p omni_api --features plugin-wasm-rt`; `cargo test -p omni_mcp_core
--features plugin-wasm-rt`; fmt/clippy.

### P13.5 — Import-set conformance and pinned toolchain

**Depends:** P13.1, P13.3. **Shared CI domain:** serialize with P14.2.
**Acceptance:** stripped components import only authorized omni interfaces;
WASI/unknown imports and the conformance world are rejected; Wasmtime, wasm-tools
and wit-bindgen versions are pinned and cross-tested.

**Files:** import/world validator in `discovery/{loader,imports}.rs`,
`tests/imports.rs` (`required-features = ["plugin"]`), fixtures for
stripped/WASI/unknown/conformance imports, `Cargo.toml` workspace pins (not a
`wasm-tools` Cargo dependency; the CLI pin lives in the script/CI),
`scripts/build-plugin-fixtures.sh`, CI fixture step, README.

**Behavior:** inspect `ComponentType::imports` and exports before building
`InstancePre`; accept only the exact five host interfaces and reject every other
import, including WASI, unknown omni names and the conformance world, with
`plugin_runtime.invalid_imports` and a sanitized list. Reject exports outside the
authorized production world; a guest that exports all five hooks with a manifest
declaring three still registers the three. Add a version check test/tool
asserting `wasmtime 50.0.4`, `wit-bindgen 0.63.0`, `wasm-tools 1.263.0`; the
fixture script uses `--locked` and prints the three versions. Cross-test the
fixture with both the runtime parser and `wasm-tools validate`.

**Checks:** import conformance tests; fixture rebuild/import test; `cargo tree -p
omni_plugin_runtime_wasm --features plugin`; fmt/clippy; fixture validator.

### P13.6 — Captured artifacts and bounded compiled cache

**Depends:** P13.3.
**Acceptance:** runtime loads only captured/hashed bytes; cache keyed by digest
plus full engine fingerprint; registrations retain bounded bytes but not
compiled components; later source edits are invisible within the load; eviction
recompiles.

**Files:** `engine/cache.rs`, `discovery/registration.rs`,
`tests/artifacts.rs` (`required-features = ["plugin"]`), tests and fixture
mutations.

**Behavior:** compute the component digest from `CapturedArtifact::load_entry`;
collect owned bytes from `identity_inputs()` for the hasher; cache
`Arc<CompiledComponent>` by the key in D7; handlers hold the key, an
`Arc<CapturedEntry>` and the cache handle; evict compiled entries by entries/
bytes; enforce the aggregate retained-byte cap; no disk format; reject a manifest
entry outside the captured module set. Test source edit/delete/symlink swap, two
activations sharing one digest, every fingerprint input forcing a miss, an
eviction test with more registrations than the cache can hold,
`invoke_after_eviction_recompiles`, and
`retained_bytes_bounded_and_compiled_not_pinned`. Do not change
`from_captured_source` or
inference identity.

**Checks:** runtime tests, `omni_plugin_host` artifact identity tests, `omni_
remote_source_contributors` tests unchanged, fmt/clippy.

### P13.7 — Native/Wasm parity and Rust guest fixture

**Depends:** P13.3-P13.6.
**Acceptance:** native and Wasm outputs/classifications match across the H table;
fresh vs reused instances and retries preserve normalized results; a Rust test
plugin built with the documented toolchain is in repo fixtures.

**Files:** `crates/omni_plugin_runtime_wasm/fixtures/rust-guest/{Cargo.toml,
Cargo.lock,src,wit,[workspace]}`, committed component,
`tests/fixtures/conformance-guest/`, `tests/parity.rs` (`required-features =
["plugin"]`), normalized goldens, `scripts/build-plugin-fixtures.sh`, README.

**Behavior:** implement one deterministic fixture semantic in shared Rust and
native/Wasm forms, plus a case-selecting driver for H cases. Run every H case per
D8: production guest output for representable cases; raw JSON candidate plus the
same host validators for host-boundary cases. H15-H17 are asserted as documented.
Run the fixture with a fresh store and a reused engine/compiled component,
including a retry after cancellation/trap, and compare. Assert the production
guest imports exactly the five interfaces and the conformance guest is rejected
by the production loader. Assert the fixture manifest has its own `[workspace]`,
a committed lockfile and the documented rebuild command.

**Checks:** `cargo test -p omni_plugin_runtime_wasm --features plugin` (all
parity tests); fixture rebuild with pinned `wasm-tools`; H fixture validator
(`python3 .../validate.py`); fmt/clippy.

### P14.2 — Real features, feature matrix and CI

**Depends:** P13.3; shared CI domain with P13.5; final after P13.7.
**Acceptance:** all four configurations build and pass tests; no Wasmtime without
`plugin-wasm-rt`; no host/contract crates in minimal; size and dependency
thresholds recorded; a disabled feature never invokes a system interpreter; each
unsupported-feature diagnostic fires while the other kind still works; minimal
benchmark shows no regression.

**Files:** root `Cargo.toml`; `cli/omni/Cargo.toml` and `src/lib.rs`; `crates/
omni_context`, `omni_cli_core`, `omni_api`, `omni_mcp_core`,
`omni_plugin_builtins`, `omni_plugin`, `omni_plugin_host`,
`omni_plugin_runtime_wasm`, `omni_task_executor`, `omni_bench` Cargo files and
cfg gates; `.github/workflows/ci.yaml`; `scripts/check-plugin-features.sh`;
`scripts/plugin-feature-size-baseline.json`;
`scripts/plugin-feature-bench-baseline.json`; `CONTRIBUTING.md`,
`docs/tooling.md`, `docs/patterns/...`; `crates/omni_context/tests/plugin_features.rs`
(per-test cfg, no required feature); `crates/omni_api/tests/wasm_feature.rs`,
`crates/omni_mcp_core/tests/wasm_feature.rs`, `cli/omni/tests/wasm_feature.rs`
(each `required-features = ["plugin-wasm-rt"]`); tests for each configuration.

**Behavior:** implement D9/D10. Move the host config and marker derivation to
`omni_plugin_host`; `with_builtin_plugin_discovery` validates all entries and
uses the neutral config. Add tests for no-native (real Wasm fixture through the
CLI, API and MCP production constructors), no-wasm (native), and two separate
minimal diagnostics (builtin-only and external-only). `omni_context` keeps only
config/diagnostic tests with a mock loader. Gate plugin modules/fields/accessors
in `omni_context`/`LoadedContext`; gate `omni_task_executor` plugin tests and the
`omni_bench` plugin benchmark. Record size/bench thresholds; add the matrix job
to `ci-gatekeeper`; update docs. Update
`crates/omni_plugin_builtins/project.omni.yaml` to run `test`/`check:lint` with
`--features plugin-native-builtins`, and `crates/omni_task_executor`'s test task
with `--features plugin-tests`; keep a no-feature compile check for the builtins
crate and the new runtime crate.

**Checks:** `scripts/check-plugin-features.sh` (all four builds/tests, tree,
size, benchmark), `cargo test -p omni_context --no-default-features`, and the
per-config commands in the script; fmt/clippy for all touched crates; TS checks
only if a schema/command surface changes (it should not).

## Acceptance mapping

| Acceptance | Slice(s) | Test / assertion |
| --- | --- | --- |
| Infinite loop, allocation/output/read floods fail within budget, host usable | P13.2/P13.4 | `tests/enforcement.rs::infinite_loop_and_component_start_stop_within_deadline`; `::memory_growth_output_and_read_floods_are_typed_limits`; `::engine_is_usable_after_each_failure` |
| Path traversal and symlink escape fail | P13.3/P13.4 | `tests/enforcement.rs::traversal_and_symlink_materialization_fail`; `tests/enforcement.rs::unsupported_containment_loads_and_reads_fail_closed` |
| Forbidden imports and denied host ops fail | P13.5/P13.3 | `tests/imports.rs::stripped_component_has_only_the_authorized_imports`; `::wasi_and_unknown_imports_are_rejected`; `::conformance_world_is_rejected`; `::denied_host_imports_and_catalog_in_infer_fail_closed` |
| Blocked host call cancels near deadline (~50 ms for 50 ms) | P13.3/P13.4 | `tests/enforcement.rs::blocked_host_call_is_dropped_near_deadline`; `::blocking_tracked_inputs_is_cancelled`; `omni_remote_source_contributors::plugin::tests::blocking_capture_is_cancelled_and_releases_lease` |
| Batch and command deadlines are enforced | P13.4 | `tests/enforcement.rs::batch_and_command_deadlines_are_enforced`; `omni_context::plugin_discovery::tests::command_deadline_cancels_pass`; `::slow_loader_is_cancelled` |
| Native and Wasm outputs/classifications match across H fixtures | P13.7 | `tests/parity.rs::native_and_wasm_match_for_guest_h_cases`; `::host_boundary_classification_matches_for_all_h_cases`; `::h15_h16_h17_remain_documented_only` |
| Rust test plugin with documented toolchain in fixtures | P13.7 | `scripts/build-plugin-fixtures.sh` asserts `wasm-tools --version == 1.263.0`; `tests/parity.rs::rust_guest_fixture_matches_documented_toolchain` |
| Fresh vs reused instances and retries preserve results | P13.7 | `tests/parity.rs::fresh_and_reused_instances_and_retry_match` |
| Captured bytes only; cache keyed by digest/fingerprint; eviction recompiles; retained bytes bounded and compiled components not pinned | P13.6 | `tests/artifacts.rs::post_capture_mutation_delete_and_symlink_swap_are_invisible`; `::cache_key_changes_for_digest_engine_version_target_and_wit`; `::invoke_after_eviction_recompiles`; `::many_registrations_evict_within_cache_bound`; `::retained_bytes_bounded_and_compiled_not_pinned`; `::two_activations_share_one_digest` |
| All four feature configurations build/pass in CI | P14.2 | `scripts/check-plugin-features.sh`; `ci.yaml::plugin-feature-matrix`; gatekeeper lists it |
| No Wasmtime without `plugin-wasm-rt`; no host/contract in minimal | P14.2 | script `cargo tree -e normal -p omni` assertions for each config |
| Size thresholds recorded | P14.2 | `scripts/plugin-feature-size-baseline.json` compared by the script |
| Each unsupported diagnostic works while other kind works | P14.2 | `omni_context/tests/plugin_features.rs::native_only_runs_native_and_rejects_external`; `cli/omni/tests/wasm_feature.rs::wasm_only_runs_external_fixture`; `omni_api/tests/wasm_feature.rs::api_root_runs_external_fixture`; `omni_mcp_core/tests/wasm_feature.rs::working_dir_runs_external_fixture`; `omni_context/tests/plugin_features.rs::wasm_only_rejects_builtin`; `::minimal_rejects_builtin`; `::minimal_rejects_external` |
| Disabled feature never invokes a system interpreter | P14.2 | `omni_context/tests/plugin_features.rs::no_wasm_external_activation_opens_no_source_or_process`; `::no_process_dependency_in_plugin_crates` dependency guard; no-wasm/no-native diagnostics |
| Minimal-build benchmarks show no regression | P14.2 | `scripts/check-plugin-features.sh` benchmark median vs `plugin-feature-bench-baseline.json` |
| P09 installed-only load has no fetch/lockfile write | P13.3 | `omni_remote_source_contributors::plugin::tests::installed_only_resolution_does_not_fetch_or_write_lockfile`; `::stale_lockfile_pin_absent_from_refs_is_rejected`; `::local_only_and_mixed_sources_need_no_ref_membership` |
| Feature-only test targets are gated | P13/P14 | Cargo `[[test]] required-features` for runtime/API/MCP/CLI; `cargo test -p omni_plugin_runtime_wasm --no-default-features`; `cargo test -p omni_api --no-default-features`; `cargo test -p omni_mcp_core --no-default-features`; `cargo test -p omni --no-default-features` |
| External id/options/bindings/reload identity | P13.3/P13.4 | `omni_context::plugin_discovery::tests::external_alias_options_and_bindings_are_applied`; `::reload_preserves_external_registrations`; `::failed_external_load_is_fatal`; `::external_marker_only_root_is_discovered`; `::enabled_external_without_loader_is_an_error` |

## Risks and mitigations

- **Sandbox escape or authority leak:** import allowlist before instantiation,
  no WASI/raw handles, exact stage-to-service mapping, least-privilege tests, two
  independent final reviews. Residual risk explicitly stated.
- **Deadline bypass:** async-only imports, per-attempt/batch/command deadlines,
  drop future, epoch ticker, offloaded blocking reads with cancellation, loader
  deadline; tests for each.
- **Host allocation blow-up:** bounded reads/outputs, store memory cap, pooling,
  bounded shared cache, registration bytes under an aggregate cap; eviction and
  post-eviction recompile tests.
- **Wrong artifact executed:** only `CapturedArtifact::load_entry`, versioned
  digest and in-memory cache; mutation/delete/symlink tests.
- **Load-time source surprise:** installed-only resolution; no fetch/lockfile
  write; missing source has an install hint; offline/slow-loader tests.
- **InstancePre lifetime/ownership:** owned Arc services, owning narrowed
  wrappers, Arc ClaimStage, owned WorkspaceContext; cached `InstancePre`;
  all-five-hooks compile/invoke test. It is a pre-1.0 Rust API change, documented
  in the PR and updated in `omni_plugin_builtins`.
- **Marker timing:** external registrations resolved before the walk; markers
  derived from all registrations; marker-only external test.
- **Feature matrix misses a path:** distinct target dirs, `cargo tree -e normal`
  and `-e features`, gated tests, gatekeeper membership.
- **Binary size thresholds stale:** measured after implementation, recorded with
  baseline/profile/target; actual vs allowed printed; changes are deliberate.
- **Benchmark noise:** same runner, medians, stated tolerance, recorded baseline.
- **Toolchain drift:** exact Wasmtime/wit-bindgen/wasm-tools pins; fixture rebuild
  prints versions; upgrade requires re-running enforcement/parity.
- **H parity scope:** owner approved host classification parity for
  non-representable cases; the D8 table makes every case explicit and the
  conformance world is test-only and rejected by production.

## Rollback

- Revert the PR, or revert the final suffix of slices in reverse order. An
  interior slice alone is not a valid rollback because later slices depend on it.
- No persistent cache key, remote protocol, store layout or lockfile format
  changes. The compiled cache is in-memory and process-wide; process exit
  discards it.
- Default features are on in P14.2. A bad runtime can be disabled with
  `--no-default-features --features plugin-native-builtins`; external
  activations then fail with the P14.1 diagnostic and native adapters keep
  working. A minimal build is also available.
- P09 installed-only resolution changes no fetch/lockfile behavior; install
  remains the only fetching path.

## Verification

Per slice: `cargo fmt -p <touched> -- --check`; `cargo clippy -p <touched> -- -D
warnings`; `cargo test -p <touched>`; feature-specific variants listed above;
the H fixture validator when a fixture/spec changes.

Before final reviews and PR:

```bash
cargo fmt -p omni_plugin_runtime_wasm -p omni_plugin -p omni_plugin_host \
  -p omni_plugin_configurations -p omni_context -p omni_cli_core -p omni_api \
  -p omni_mcp_core -p omni_task_executor -p omni_bench -p omni_plugin_builtins -- --check
cargo clippy -p omni_plugin_runtime_wasm --features plugin -- -D warnings
cargo clippy -p omni_context -p omni_cli_core -p omni_api -p omni_mcp_core -- -D warnings
cargo test -p omni_plugin_runtime_wasm --features plugin
cargo check -p omni_plugin_runtime_wasm --no-default-features
cargo check -p omni_plugin_builtins --no-default-features
cargo test -p omni_plugin -p omni_plugin_host -p omni_plugin_configurations
cargo test -p omni_plugin_builtins --features plugin-native-builtins
cargo test -p omni_context -p omni_cli_core -p omni_api -p omni_mcp_core
cargo test -p omni --features plugin-wasm-rt
cargo test -p omni_api --features plugin-wasm-rt
cargo test -p omni_mcp_core --features plugin-wasm-rt
cargo test -p omni_task_executor --features plugin-tests
cargo bench -p omni_bench --features plugin --bench plugin_inference --no-run
cargo test -p omni_remote_source -p omni_remote_source_contributors
scripts/build-plugin-fixtures.sh
python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py
scripts/check-plugin-features.sh
```

The matrix script must use distinct `CARGO_TARGET_DIR`s so cached dependency
graphs cannot mask an accidental default feature. TS checks are not expected; if
a workspace schema or CLI surface changes, run the scoped commands in
`CONTRIBUTING.md` and update the docs in the same change.

## Assumptions and open questions

- **A1:** Wasmtime 50.0.4 is the pinned baseline. The D3 prototype measured
  50.0.1; the implementation upgraded to 50.0.4 for RUSTSEC-2026-0637 and
  re-ran the enforcement/parity suite. An upgrade requires re-running those
  suites and updating the pin deliberately.
- **A2:** The production WIT is the typed boundary. The test-only conformance
  package is separate and rejected by the production world/export check.
- **A3:** H15-H17 remain documented-only per the contract. For the other cases
  the owner approved host classification parity on 2026-12-08; this is recorded
  in D8 and the PR description.
- **A4:** External plugins are loaded installed-only; `omni remote-sources
  install --plugins` is the only fetch path. No plugin code runs during install.
- **A5:** The compiled cache is in-memory and process-wide; a disk cache is a
  separate performance/lifecycle change.
- **A6:** The `Arc` context refactor is a pre-1.0 Rust API change, not a wire or
  persisted-format change; `omni_plugin_builtins` and its tests are updated in
  the same slice.

## Review log

| Review | Revision 1 | Revision 2 | Revision 3 | Revision 4 | Revision 5 | Revision 6 | Revision 7 |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Plan review A | FAIL | FAIL | FAIL | FAIL | FAIL | FAIL | PASS |
| Plan review B | FAIL | FAIL | FAIL | FAIL | FAIL | PASS | PASS |

Revision 7 changes: add the P13.6 artifact/cache acceptance row and its
retained-byte/compiled-owner tests; correct the no-feature CLI command to
`cargo test -p omni --no-default-features` while keeping plain
`cargo test -p omni` as the default configuration.

Revision 6 changes: add the remaining read/exists/index/path WIT primitives;
correct the CLI package selector to `omni`; add CLI/API/MCP feature-test commands
to final verification; list the artifacts test target in P13.6.

Revision 4 changes: thread prepared markers through `default_marker_reselect`
and all current callers; type marker kinds in the manifest; make installed-only
resolution verify `refs/plugin.json` membership; thread cancellation into P09
capture; attach the MCP per-`working_dir` loader factory; place the real Wasm
tests in the CLI/API/MCP production roots; add the exact task/bench feature
edges and commands; complete the nested WIT service types; gate
`DiscoveryCause`; add `omni_diagnostic` to the runtime feature; reject enabled
externals with no loader; and record the remaining traceability items.

Revision 3 changes: moved marker derivation to the host and resolve external
registrations before the walk; separated the conformance WIT package and made
production reject its world; specified the owned-context model including
narrowed services, `ClaimStage`, `WorkspaceContext` and `omni_plugin_builtins`;
made the Wasm-only/marker/no-native path explicit; added service query/page
types; fixed cache eviction by retaining bounded captured bytes; completed
feature forwarding, test target gates, composition-root placement of the real
Wasm test, separate minimal diagnostics, P09 diagnostic extraction, cfg-gated
absent methods, MCP/API generic bounds, platform coverage and owner-approved H
parity.

## Status

| Slice | Scope | Status | Reference |
| --- | --- | --- | --- |
| P13.1 | WIT package | implemented | #245 |
| P13.2 | Reusable engine core + enforcement proof | implemented | #245 |
| P13.3 | Owned services, markers, registration + adapter | implemented | #245 |
| P13.4 | Limits, command deadline + production attach | implemented | #245, P13-P14-completion-build-plan.md |
| P13.5 | Import conformance + pinned toolchain | implemented | #245, P13-P14-completion-build-plan.md |
| P13.6 | Captured artifacts + compiled cache | implemented | #245 |
| P13.7 | Native/Wasm parity + Rust guest fixture | implemented | #245, P13-P14-completion-build-plan.md |
| P14.2 | Features, CI matrix, size/bench guards | implemented | #245, P13-P14-completion-build-plan.md |

Final whole-diff review: tracked on PR #245; the residual acceptance batch is
P13-P14-completion-build-plan.md. Residual deferrals: P15 calibration (including
the pre-feature benchmark comparison), P16 stabilization and literal guest
parity for H04/H06/H07/H09-H14/H18/H19-H22/H24/H25.

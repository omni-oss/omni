# P10 + P11 build plan: native `@omni/javascript` and `@omni/rust`

**Baseline:** `origin/main` at `8744c157` (RFC 0024 P08 completion, PR #239).
**Worktree:** `feat/plugin-p10-p11`, one worktree.
**Status:** implemented in [PR #242](https://github.com/omni-oss/omni/pull/242)
(not merged), revision 3 after two independent plan reviews. P10 and P11 were
built sequentially with independent slice reviews, followed by two independent
final whole-change reviews. One PR.

**Scope:** P10.1-P10.7 (`@omni/javascript`: npm, Yarn, pnpm, Bun) and P11.1-P11.5
(`@omni/rust`: Cargo), including the shared consumer wiring P08 left open: the
resolution catalog, resolved edges as project dependencies with final-name
resolution, the P08.5 impact relation in affected/dependent selection, the
production composition-root attachment, and the builtin feature gate. No Wasm
runtime, no P12 surfaces, no remote-cache or task-cache format changes, no
full feature-matrix/CI work beyond the feature name and its production call site.

## Status

| Slice | Scope | Status | Reviewed SHA |
| --- | --- | --- | --- |
| P10.0 | Shared edge/catalog/final-name/impact pipeline with a mock plugin | implemented | 97adb8a8 |
| P10.1 | Builtins scaffold, feature gate, manifests, production attachment | implemented | 785e4811 |
| P10.2 | JS ownership, workspace context, naming, membership claims | implemented | 06eaf04a |
| P10.3 | JS manager selection and lockfile evidence | implemented | c252d6ae |
| P10.4 | JS identity and dependency claims | implemented | 33227549 |
| P10.5 | JS project edges (no category-only policy) | implemented | dca0dd6f |
| P10.6 | JS script tasks and manifest cache inputs | implemented | fab48593 |
| P10.7 | JS conformance, impact and no-execution proofs | implemented | ea9c5a96 |
| P11.1 | Rust adapter (`@omni/rust`) package/aggregate classification and naming | implemented | 033238fe |
| P11.2 | Rust identity and dependency claims | implemented | 033238fe |
| P11.3 | Rust project edges and dev-only claims | implemented | 033238fe |
| P11.4 | Rust build/check/test tasks and cache inputs | implemented | 033238fe |
| P11.5 | Rust conformance, impact and no-execution proofs | implemented | 033238fe |

Reviewed SHAs are recorded here as each slice passes its independent review.

## Assessment

**Kind: Large. Risk: High.**

- **What changes:** candidate discovery gains two native handlers; inferred
  project names, tasks, claims and project edges appear in loaded projects;
  resolved edges become real project dependencies after a final-name resolution
  pass; affected/dependent selection gains the shared P08.5 project-impact
  closure; the production composition roots (CLI, API, MCP) attach the builtin
  registry; inferred tasks gain manifest cache inputs.
- **Unknowns:** the shared edge pipeline (catalog, edge retention, final-name
  resolution, impact seeds) is not wired in production; per-manager syntax for
  option-looking script names; which lockfile versions the adapters can accept
  safely; how to classify excludes that the project filter never walks;
  production host limits are uncalibrated.
- **Undo:** built-ins stay opt-in through workspace `plugins`; removing the entry
  removes all output. The new runtime is attached only by the composition roots
  and does no host work when the enabled registry is empty. Resolved-edge
  materialization and impact expansion only run for roots with plugin evidence.
  No persisted format changes. Reverting the commits restores the pre-P10
  behavior; inference-cache records are deletable.
- **Collaborators/time:** one implementer, independent slice reviews, two final
  reviews; P10 then P11 in one worktree. Shared `omni_plugin_builtins` edits are
  serialized by construction.

**Riskiest part first:** the shared edge pipeline is the largest unknown and the
one the adapters depend on. P10.0 proves it end to end with a mock plugin before
any JavaScript detection code exists: catalog population, per-activation edge
retention, union into the contribution, final-name resolution, cycle validation,
explicit override, and the P08.5 impact seed that does not rely on task edges.

## Goal and done

P10: enabling `@omni/javascript` discovers each selected `package.json` root,
selects a manager without executing anything, publishes package identity,
workspace membership and dependency claims, infers one task per valid script with
the raw script name in structured literal argv, contributes the manifest as a real
task-cache input, emits no `cache.enabled`, and turns confirmed workspace-local
dependencies into project edges only when the target is a selected project.

P11: enabling `@omni/rust` accepts Cargo package roots and declines virtual
workspace roots, publishes cargo package/membership/dependency claims, turns
confirmed workspace-local normal/build dependencies into project edges, keeps
dev-only relationships as claims, and infers `build`, `check` and `test` with
literal `--manifest-path Cargo.toml --package <cargo-name>` argv. Discovery never
runs Cargo, rustup or a toolchain probe.

Both adapters produce the same normalized output the later Wasm runtime must
match. The P08.5 impact relation is the only dependent-expansion rule: a change
under an excluded or selected root selects dependents through retained workspace
claims and project edges, with the documented conservative fallback.

**Done when** every acceptance item in the P10 and P11 briefings passes, every
fixture mapping in the tables below has a test, the scoped checks pass, and two
independent final reviews of the complete diff return PASS.

**Not in scope:** P12 CLI/MCP inspection, P13 Wasm, P14 full feature compile-out
and CI matrix, P15 calibration/benchmarks beyond the regression guards named here,
P16 stabilization, user-facing guide pages (P12/P15), remote inference caching,
`observe`, task-cache storage/format changes, remote-cache protocol changes,
`omni migration`, and any change to `dir_walker` or the ignore system.

## Worked example

A workspace selects `packages/*` and `crates/*`, enables both built-ins, and has:

- root `package.json` declaring `workspaces: ["packages/*"]`, `packageManager:
  "pnpm@9.1.0"`, and scripts `build`, `test`, `lint`, `prebuild`,
  `check:translations`, `$weird`, `build::prod`;
- root `pnpm-lock.yaml` with importers for `packages/app` and `packages/lib`,
  recording `@acme/lib` as `version: link:../lib` for `packages/app` (the
  name-to-path evidence a `workspace:` specifier alone does not provide);
- `packages/app/package.json` named `@acme/app` with a `workspace:*` dependency
  on `@acme/lib`, scripts including `build` and `test`, and a dev dependency on an
  external package;
- `packages/lib/package.json` named `@acme/lib`;
- `packages/legacy` selected out of the omni project list but still a declared
  workspace member that `app` references;
- a Cargo virtual workspace `Cargo.toml` with members `crates/core`,
  `crates/api`, `crates/tools/cli`, excluding `crates/legacy`; `core` has a
  normal dependency on `api`, `api` has a dev-dependency on `core`, and one
  member has a Cargo name different from its omni project name.

**Happy path.** `Context::load_project_configurations` returns `@acme/app` and
`@acme/lib` with `@omni/javascript::build` / `@omni/javascript::test` tasks whose
argv are exactly `pnpm run build` / `pnpm run test` as literal operands, plus the
declared Cargo package projects with `cargo build|check|test --manifest-path
Cargo.toml --package <cargo-name>`. `app` has a project edge to `lib` and `core`
has one to `api`; the final `Project.dependencies` carry final project names, not
`@root/...` placeholders. `package.json` is a task-cache input for every JS task;
`cache.enabled` is absent, so inferred tasks are uncached until workspace
configuration opts in. `cargo` is never spawned.

**Complexities.** `app` also references `packages/legacy`, which is excluded: the
relationship stays a `workspace` claim and a bounded notice, no edge. A change
under `packages/legacy` still selects `app` under `--affected
--with-dependents`, even though `legacy` is not a walked root. A change to the
root `package.json` selects every selected JS member of that workspace, even when
the workspace root `.` is not in `projects`. The Cargo dev-only relationship
`api -> core` is a claim, not a project edge, but a change in `core` selects
`api`'s `test` under `--with-dependents` and adds no task ordering. A normal/build
cycle among included Cargo edges is a load error, not an arbitrarily dropped edge.

**Edge cases.** A nested workspace uses its own manager context; an unrelated
ancestor lockfile is ignored; conflicting manager declarations fail with both
locations; an unsupported lockfile version is `unsupported_input`; a malformed
manifest is `malformed_input`; a denied read is the host's error; a script named
`--watch` is accepted for npm, Yarn and Bun with the `run -- <name>` form and
rejected with a bounded diagnostic for pnpm; script names with spaces, `$VAR`,
Tera delimiters or `project#task` pass through unchanged; a package with no name
uses its workspace-relative path and publishes no `package-identity`; a Cargo
virtual manifest declines without becoming a project.

## Current gaps this plan closes

| Area | Gap |
| --- | --- |
| Builtin registration | `omni_plugin_builtins` only declares markers. No manifests, handlers or registrations exist. |
| Production attachment | `Context::with_plugin_discovery(registrations, config, options)` exists but no CLI/API/MCP root calls it. Enabling a builtin has no effect. |
| Resolution catalog | `Host::set_catalog` exists but the production pass never sets it, so `resolve-dependencies` sees an empty catalog and cannot emit eligible edges. |
| Resolved edges | `committed.edges` is retained for impact only; it never reaches `Project.dependencies`. |
| Final names | `surviving_roots_from_composed`/`resolve_root_dependencies` have no production caller. `@root/...` placeholders would reach `Project.dependencies` and fail `ProjectGraph` as unknown projects. |
| Excluded roots | A root excluded by `projects` is not in `RootIndex`, so a changed path under it cannot be classified or trigger the P08.5 fallback. |
| Shared-root markers | `RetainedDiscovery` has no declared marker set, so a changed workspace manifest at an unselected workspace root cannot be recognized. |
| Dependency categories | `Claim::PackageDependency` has no category field, and `ResolutionContext` has no tracked reads. `resolve-dependencies` cannot distinguish Cargo dev-only from normal/build without private state. |
| Impact seeds | `ImpactRelation` has no production consumer; the current `changed_paths` means "select every selected project" and ignores workspace membership. A task-edge-only extra predicate cannot add impacted tasks when no task edge exists. |
| Task cache input | No adapter contributes a manifest as a real per-task `cache.key.files` input. |
| SCM paths | `DefaultTaskScmAffectedFilter` joins repo-relative paths to the workspace root; a workspace below the repo root misclassifies changes. |
| Fixtures | P01 fixtures are mostly documented cases; no native conformance suite maps them to adapter output. |

## Design decisions

### 1. One builtins crate, two typed handlers, serialized edits

Keep both adapters in `omni_plugin_builtins` (as the P10 brief specifies), not in
two new crates. The crate gains:

- `javascript`: manifest/ownership/manager/dependency/task/option modules;
- `cargo`: classification/workspace/dependency/task/option modules;
- `registration`: static manifests, host support/config, artifact identities and
  `registrations() -> Result<Vec<ActivationRegistration>, BuiltinError>`;
- `common`: tracked-read helpers, deterministic sorting, bounded notices,
  claim validation, category-state encoding and path/glob helpers.

Rejected: `omni_plugin_javascript` + `omni_plugin_rust`. They would duplicate the
static marker table, registration and host config and make the shared
`plugin-builtins` conflict domain worse. P14 can still compile out either handler
behind the builtins feature.

### 2. Register all builtins; attach at the production roots; never drop on reload

`registrations()` returns both built-ins with canonical names and no workspace
options. `workspace_load_inputs` already re-applies the enabled entry's `id`,
`options` and `dependency_bindings` on every load, and reload clones the
unfiltered registry. Registering only currently enabled entries would make a
later reload unable to enable a builtin.

Each production composition root (`omni_cli_core`, `omni_api`, `omni_mcp_core`)
calls `Context::with_builtin_plugin_discovery()` after `Context` construction.
That helper is a thin wrapper around the renamed production composition root,
`Context::with_plugin_discovery(registrations, config, options)`; the low-level
`Context::with_plugin_discovery_runtime(runtime)` is test/library-only. When the
feature is enabled, the helper attaches the runtime **even with no enabled
entries**; the empty enabled registry makes `inferred_projects_pass` return
unpublished immediately, so zero-plugin work stays zero. `Context::reload` keeps
cloning the runtime; it never drops it and never loses the command-scoped
budgets. If a later reload enables a builtin, both registrations are already
present.

`plugin-native-builtins` is a feature on `omni_plugin_builtins`, `omni_context`,
`omni_cli_core`, `omni_api`, `omni_mcp_core` and `cli/omni`, default on and
forwarded. `Context::with_builtin_plugin_discovery` calls
`omni_plugin_configurations::validate_enabled_support` on the **builtin entries
only** (`workspace.plugins.iter().filter(|entry| entry.is_builtin())`) with
`native_builtins: cfg!(feature = "plugin-native-builtins")`; an enabled builtin
in a feature-off build returns the existing
`plugin_configuration.unsupported_feature` diagnostic. External entries are not
checked here: they keep the existing `workspace.plugin_unmatched` warning and
load-succeeds behaviour until P09/P13 wire their runtimes. To keep that warning
with the feature off, the helper attaches an **empty** runtime when the workspace
lists any external entry; the empty registry short-circuits host work and
`inferred_projects` still records the unmatched diagnostics. P14 owns the full
compile-out, dependency-size and CI matrix; this plan only makes the builtin gate
real and testable.

### 3. Host support and limits in one place

`omni_plugin_builtins::host_config()` owns:

- `HostSupport`: envelope `0.1.0`, discovery API `0.1.0`, empty feature set,
  module `project_discovery` `0.1.0`;
- a complete finite `Limits` table (path, task name, state, notices, claims,
  package/version, query/page, index, observe, inspection, output, read, memory,
  deadlines, attempts, split depth, restarts);
- default budgets/batches.

`max_state_bytes` is 1 MiB because the dependency-category map is bounded by the
claim count. `MaxRestartsPerCommand` stays `0`; the runtime's `max_restarts` also
stays `0` (restart remains test-only). The values are provisional, documented in
one table, and P15 recalibrates them. A test asserts every limit the built-ins
read is present and that negotiation accepts both manifests. `HostConfig.identity`
stays empty; the per-load `workspace_load_inputs` replaces it with
containment/capability identity, which enables inference caching.

Each registration gets an `ArtifactIdentity::from_captured` over the exact
serialized manifest and a `"native"` empty module set. The host build id already
invalidates across code changes; the artifact identity lets the inference cache
reuse unchanged builtin work across commands.

### 4. Resolution catalog from the selected classification

After the inference stage, before `run_resolution_stage`, `PluginDiscoveryRuntime::
inferred_projects_once` builds `StaticCatalog` from the `RootIndex` and the
accepted inference contributions returned by `run_inference_stage`.
The catalog is a **selected-target view** for `resolve-dependencies`:

- included rows: accepted `InferredOnly`/`Extend` roots and selected `Replace`/
  `ExplicitOnly` roots (explicit-only targets are valid edge targets);
- omitted rows: declined roots, `BaseTemplate`, `EvidenceOnly`, aggregate
  workspace roots and unselected roots. The contract permits the catalog to
  include declined rows "with their actual status"; this host chooses the
  selected-target view because the adapter must not emit an edge to a root that
  will not become a project. Observation has its own final-project view.
- `explicit`, `inference_mode` and `approved_candidate` are filled from the root
  kind. `accepted_by_self` is `false` for every row in this selected-target view;
  it is advisory metadata because the host has one global catalog and the flag is
  not per activation. Adapters gate on catalog **membership**, not on the flag,
  because a target accepted by another activation is still a valid selected
  target.

A test with a declined root and an accepted root proves the declined root is
absent and the accepted root is present. A second test with two activations at
one root proves both see the same selected catalog. `set_catalog` is called
before resolution so the adapter can emit an edge only to a selected target and
the resolution inference identity includes the catalog fingerprint.

### 5. Resolved edges become project dependencies, then final names

`resolve-dependencies` edges are real project edges, not impact-only metadata.
The full pipeline is:

1. `PendingCommit`/`CommittedGraph` retain `edges_by_activation` keyed by
   `(root, activation)`, in addition to the aggregate `edges` used by P08.5.
2. `Host::composed_contribution(root)` unions an activation's resolved edges into
   that activation's contribution dependencies before applied files replay.
   Cross-activation composition keeps the shared §7.3 whole-list rule: a later
   activation with a present `dependencies` list replaces the earlier list,
   including host-derived edges. Applied/explicit layers retain their ordinary
   override authority. The builtins never contribute a project `dependencies`
   list, so in a builtin-only workspace the host edges survive; a two-activation
   test pins the replacement rule rather than pretending it cannot happen.
3. `compose_activations` lowers them to `@root/...` references and
   `finalize_composed` puts them in `FinalizedProject.config.dependencies`.
4. **A new post-composition pass** in `load_discovered_project_configs`, after
   explicit and inferred projects are merged and before `ProjectDataExtractor`,
   builds `root -> final project name` from every **runnable** finalized project
   (`is_runnable_project`; base templates are not targets). It replaces each
   `@root/<path>` dependency with the target's final name. A missing target or a
   root with more than one final runnable project is an actionable composition
   error. `@root/` is reserved for host-generated root references on a
   plugin-enabled pass. The distinction is made **before** the host union: reject
   `@root/` in an authored project name, an explicit project's dependency list,
   or an applied layer's dependency list when a plugin pass is active; host
   edges are produced only by `Host::composed_contribution` after that check, so
   every remaining `@root/` entry in the post-pass is host-generated. A
   zero-plugin config with an authored `@root/x` name keeps its current behavior
   (it is accepted); the reservation check does not run without a plugin pass. A
   zero-plugin test pins that unchanged behavior; P10.0 covers an `Extend` root
   with an authored `@root/x` dependency, a project-name case, and an applied-layer
   case.
5. Ordinary target/cycle validation now sees real names. `committed.edges` stays
   the aggregate root-based relation for P08.5.

Rejected: a synthetic fake activation (misattributes origin and pollutes
provenance) and adapter-level `ProjectContribution.dependencies` (the adapter
does not know the final selected catalog at inference time).

### 6. P08.5 impact closure through a runtime-neutral planning seam

`omni_execution_plan` must not depend on plugin crates. Add one default trait
method to `Context`:

```rust
fn impacted_projects(
    &self,
    changed_workspace_paths: &[std::path::PathBuf],
) -> Result<Option<std::collections::BTreeSet<String>>, Self::Error> {
    Ok(None)
}
```

`LoadedContext` implements it from `retained_discovery()`, `project_roots()` and
`projects()`. The `omni_context` and `omni_task_executor` `Context` wrappers
forward it; the `omni_cache` wrapper and the test `FixtureContext` keep the
default `None` with a comment.

`RetainedDiscovery` gains:

- `declared_markers: BTreeSet<String>` from the enabled registrations' discovery
  declarations, so a shared workspace manifest at an unselected workspace root
  can be recognized;
- its existing claims and edges; membership claims already carry
  `workspace_root`/`member_root`.

`ImpactRelation` gains membership evidence and an explicit shared-input query:

- `membership: BTreeMap<WorkspacePath, BTreeSet<ProjectRootId>>` from
  `workspace-membership` claims;
- `ImpactQuery.changed_shared_roots: BTreeSet<WorkspacePath>` replaces the
  current `changed_paths` "select all" field. `impacted` handles shared roots
  **before** the early return for an empty `changed` set, so a
  shared-workspace-only change still selects members.
- a changed shared workspace input selects the selected members recorded for that
  workspace **and** every selected root under that workspace path (covers
  explicit-only members with no membership claim). If no membership is recorded,
  it selects all selected; then the excluded-root fallback is unioned, never
  replaced.
- `excluded_evidence_complete` is `true` only when the query has no excluded or
  unknown roots. When it is `false`, the fallback selects **selected roots
  related to any excluded root**, never every selected root. Concretely:
  compute the undirected connected set from each excluded root over retained
  claims/edges, intersect it with `selected`, and union that with the normal
  transitive result. A selected project with no retained relationship to any
  excluded root is not selected by the fallback. The relation fails actionably
  only when it cannot compute that related set at all (for example a changed root
  that is neither known nor listed as excluded). A test with an unrelated
  standalone selected project proves the fallback does not select it for a direct
  excluded dependency.

The context adapter classifies changed paths and builds the impact query:

- candidate roots are the `RootIndex` roots, membership claim roots, dependency
  claim roots and selected project dirs; match by longest prefix;
- **`query.excluded` is every candidate root that is not a selected project
  root**, plus synthetic roots for changed paths under no candidate. This is
  deliberately conservative: once an excluded root exists, a selected project
  related to it can be selected for a change under any selected root, per the RFC
  fallback. The unrelated-standalone test guards the obvious over-selection; the
  remaining over-selection is documented, not treated as a bug. This is what lets
  `app -> excluded lib -> excluded core` work when only `core` changed: the
  dependency-claim root `lib` is in `excluded`, so the connected-set fallback
  reaches `app` through `lib` even though `core` has no retained edge.
- a path under no candidate is treated as an excluded synthetic root (its parent
  directory), added to `changed` and `excluded` with
  `excluded_evidence_complete = false`;
- a path whose parent is a workspace membership root and whose file name is in
  `declared_markers` is a shared-root change.

`DefaultTaskScmAffectedFilter` keeps its internal absolute `changed_files` for
`should_include_task` and exposes a separate
`workspace_relative_changed_files()` accessor. Add `repo_root()` to the SCM
trait and use it: join repo-relative paths to the repo root, then strip the
workspace root. Paths outside the workspace (for example a repo-root `README.md`
when the omni workspace is `apps/foo`) are skipped: they are not project inputs.
A workspace below the repo root is tested, including that skip.
`DefaultExecutionPlanProvider` asks the context for impacted project names only
when `with_dependents` and an SCM affected filter are present.

**Extra seeds, not a task-edge filter.** `TaskExecutionGraph::
get_batched_execution_selection_impl` gains an optional `extra_dependents`
predicate applied to **every** node after `direct` is captured and before root
filtering, independent of the task-edge walk. The provider passes a predicate
that matches nodes from impacted projects and the existing unqualified task-name
filter. `direct` stays the affected direct set; the extra nodes are plan-only.
This is what selects `app`'s `test` when no task edge or task input file connects
it to the changed `lib`, including `cache.key.defaults: false`.

### 7. Adapter data model

Both adapters use one pipeline per assigned root:

1. validate options once in `on-workspace` (closed records, unknown keys fail);
2. in `infer-projects`, read the root manifest and bounded workspace/ancestor
   evidence through `TrackedInputs`, decide accept/decline, build a named
   `ProjectContribution`, claims, notices and private category state;
3. in `resolve-dependencies`, read the root's private state, query the
   activation's own `package-dependency` claims, collect the selected catalog,
   and return only eligible `RootRef`s plus bounded notices.

Every accepting slice gives the project a name; there is no intermediate slice
where a root is accepted without one. All reads are tracked; a miss is evidence,
a denial/unavailability/limit is the host's error. The adapters never convert a
host failure into an unresolved claim. All emitted claims are validated against
`envelope.limits`; overflowing the claim budget is `limit_exceeded`, never silent
truncation. Notices are capped **per response** across all assigned roots, with
one slot reserved for an aggregation notice.

**Private dependency categories.** `Claim::PackageDependency` has no category
field. Inference returns a bounded root `StateUpdate::Replace` (schema version 1)
mapping each emitted claim's stable fingerprint to `normal|build|dev|peer|
optional` plus its target-condition/optional flags. Resolution reads
`ctx.state.roots[root]`, recomputes the fingerprint from the queried claim and
uses the category to decide edge eligibility. A workspace-resolution claim with
no recoverable category fails closed with `unsupported_input`; it is never guessed
as normal. State over `max_state_bytes` is `limit_exceeded`.

`ProjectContribution` task cache entries carry the manifest in
`cache.key.files.include` (a real key input), never in `key.defaults` and never
with `cache.enabled`. JS uses `@project/package.json`. Cargo uses
`@project/Cargo.toml`, plus the confirmed workspace `@workspace/<ws>/Cargo.toml`
and `@workspace/<ws>/Cargo.lock` when the package participates in a workspace,
or `@project/Cargo.lock` for a standalone package. These are execution inputs for
Cargo, not merely inference reads. No inferred outputs.

### 8. JavaScript semantics (P10)

**Ownership and manager context.** Read the root `package.json` and every ancestor
`package.json`/`pnpm-workspace.yaml` up to the workspace root. A declaration owns
the root only when its `workspaces` array, `{packages: []}` object, or pnpm
`packages` list matches the root path and the member manifest exists. Ignore
ancestor manifests without a workspace declaration. A root that itself declares
workspaces is a nested workspace context: it uses its own declarations and does
not inherit an outer manager context. Conflicting `packageManager` declarations
inside one verified context fail with both locations unless the activation option
resolves the choice. Membership claims are published for the confirmed owner; an
excluded root publishes no claim of its own.

**Manager precedence.** 1) `package_manager` option; 2) applicable manifest
`packageManager` in `<manager>@<version>` form (same grammar as `validate.py`);
3) exactly one identifying lockfile in the verified context; 4) `npm`. Multiple
identifying lockfiles with no stronger choice are `ambiguous_evidence` naming
both. An invalid declaration, an unknown manager or an unsupported lockfile is
`unsupported_input`, never a fallback to npm.

**Lockfile coverage (candidate, parser tests decide).** `package-lock.json` v1,
v2, v3 (v4 and unknown are `unsupported_input`); `pnpm-lock.yaml` 5.x, 6.0, 9.0
(unknown `unsupported_input`); `yarn.lock` classic v1 and berry with
`__metadata` (unknown `unsupported_input`); `bun.lock` text (manager/selection
evidence only; its name-to-path map is not read in P10; see residual below);
`bun.lockb` declared unsupported. JSON uses `StrictJson` duplicate-key rejection; YAML uses
`noyalib` with `ParserConfig::new().duplicate_key_policy(DuplicateKeyPolicy::Error)`
and `from_str_with_config`; TOML's parser already rejects duplicates.

**Resolution evidence.** `workspace:` must be resolved through a concrete
name-to-path record: a pnpm/npm importer/link entry or a `file:`/`link:` target
confirmed by a tracked target `package.json`. (P10 does not read a Bun map; see
the residual.) A
`workspace:` specifier plus a declared member name alone is not enough to find
the path in `infer-projects`; without lockfile evidence it stays `unresolved` with
a bounded notice. `external` requires registry/integrity evidence; everything
else is `unresolved`. Peers need one of the same concrete evidence forms;
`peerDependenciesMeta` never creates an edge.

**Claims and edges.** `package-identity` (npm, declared name/version only),
`workspace-membership`, `package-dependency` for every declared relationship.
`dependencies`, `devDependencies` and `optionalDependencies` become edges only
when resolution is workspace and the target is selected; otherwise the claim is
retained and, for a local target that cannot be an edge or an unresolved target,
a bounded notice is emitted. External claims get no notice. `peerDependencies`
follow the evidence rule. Deduplicate repeated targets. `infer_project_edges:
false` keeps claims and emits no edges.

**Naming and tasks.** P10.2 installs the name: declared `name` when present and
valid, otherwise the workspace-relative root path (`.` at the root) with no
fabricated `package-identity`. A non-string/empty/NUL name is `malformed_input`,
not a fallback. Every valid `scripts` entry becomes
`@omni/javascript::<raw name>` with argv `[manager, "run", <raw name>]` and
literal operands. All names are inferred, including lifecycle and custom names;
`scripts.include` narrows and `scripts.exclude` removes. Invalid script
declarations (non-string, empty, NUL, over `max_task_name_bytes`) get a bounded
notice and no task. Lifecycle names add no task edges.

**Option-looking script names.** Names beginning with `-` use the runner's
argument separator: npm `npm run -- <name>`, Yarn `yarn run -- <name>` and Bun
`bun run -- <name>` are valid and were confirmed against npm 12.2.3 and Bun 1.4.4
(local experiment) and the JS05 Yarn fixture. pnpm treats `--` as the
script-argument separator and has no unambiguous form for a script name beginning
with `-`; the adapter rejects that name with a bounded `unsupported_script`
notice, as the adapter spec permits for forms that cannot express a name
unambiguously. `$VAR`, Tera-looking text, `::`, `#` and spaces are not options and
pass through as literal operands. P10.2 updates the adapter spec's form table;
JS05's mechanical cases stay unchanged.

**Bun local resolution residual.** `bun.lock` is JSONC. P10 does not add a JSONC
parser; it uses the lockfile as manager/selection evidence only and does not read
its `workspaces` map. A Bun workspace dependency with no `file:`/`link:` evidence
stays `unresolved` with a bounded notice rather than inventing an edge. This is
recorded as a consumer residual; the manager/task fixtures still pass for Bun.

### 9. Rust adapter semantics (P11, Cargo package system)

**Classification and naming.** A `Cargo.toml` with `[package]` is a package
candidate; with both `[package]` and `[workspace]` it is a package and a workspace
owner; with only `[workspace]` it is an aggregate root and is declined with
membership claims. `ProjectContribution.name` is the Cargo `[package] name`.
`members` globs, `exclude` and `default-members` are parsed; a pattern match is
not a member until the member manifest is confirmed by a tracked read.
`default-members` never narrows or enrolls. A member publishes its own membership
claim after confirming the nearest owning workspace; a package that resolves a
path dependency under that workspace publishes a membership claim for the target.

**Identity.** `package-identity` system `cargo`, `[package] name` and version
when known. `workspace = true` version inheritance resolves through the owner
manifest's `[workspace.package]`; unresolved inheritance omits the version rather
than fabricating one. An omni rename never changes the cargo name used in argv or
claims.

**Dependencies and descriptors.** Parse `[dependencies]`, `[build-dependencies]`,
`[dev-dependencies]` and every `[target.'cfg(...)'.…]` table. Claims carry only
the v0 fields; optionality, target conditions, feature flags and dev/normal/build
category live in private state. Descriptor mapping:

| Declaration | `requested.source` |
| --- | --- |
| version only | `{kind: registry}` |
| `registry = "name"` | `{kind: registry, registry: "name"}` |
| `path = "..."` with optional version | `{kind: path, base: <declaring manifest dir>, path: "..."}`; keep `version` |
| `workspace = true` | the inherited declaration's concrete descriptor, with `base` = the workspace manifest dir (CG08) |
| `git = "..."` with one of rev/branch/tag | `{kind: git, url, rev|branch|tag}`; never `subdir` |
| unresolved/invalid inheritance | `resolution: unresolved` with a bounded reason, or `unsupported_input` for an unsupported required form |

The adapter never emits `{kind: workspace}`; Cargo's workspace inheritance is
represented by the concrete inherited descriptor. Normal/build workspace-local
relationships become edges; dev-only relationships stay `workspace` claims with a
bounded notice. A pair with normal/build and dev keeps the edge. Deduplicate
repeated targets. External and unresolved claims never become edges.
`infer_project_edges: false` keeps claims and emits no edges.

**Cargo.lock coverage.** Accept v3 and v4 with parser tests; v4 is Cargo 1.83's
default and the omni repository itself uses it. Unknown versions (for example 99,
CG10) stay `unsupported_input`. Inference reads the owning workspace's
`Cargo.lock` as a tracked input when present, validates its version and uses it as
a task cache input. P11.1 updates the P01 candidate table and adds the v4 case to
CG10; no "fall back if reviewers reject" branch.

**Tasks.** Exactly `build`, `check`, `test` (or the `tasks.append` narrowing),
argv `[cargo, <task>, "--manifest-path", "Cargo.toml", "--package",
<cargo-name>]`, all literal, real project root as cwd. No `--workspace`,
`--all*`, `--all-features` or `--all-targets`. No automatic task dependencies,
no `fmt`/`clippy`/`run`/`bench`/`clean`, no toolchain probing.

### 10. Options

**`@omni/javascript`:** `package_manager` (`npm|yarn|pnpm|bun`, unset);
`scripts.include`/`scripts.exclude` (`{append: [string]}`, narrowing only);
`infer_project_edges` (bool, default true).

**`@omni/rust`:** `tasks` (`{append: [build|check|test]}`, cannot add);
`infer_project_edges` (bool, default true).

Both option records are closed and rejected on unknown keys in `on-workspace`.
Invalid values are `unsupported_input` before any root is inferred.

## P10 slices

P10 slices are sequential; each leaves the tree working and is independently
reviewed before the next starts.

### P10.0 Shared edge pipeline proof with a mock plugin

This is the riskiest part and comes first, before any adapter code.

- Add `PendingCommit`/`CommittedGraph.edges_by_activation`; union resolved edges
  into each activation's contribution in `Host::composed_contribution`.
- Add the post-composition final-name resolution pass and its actionable errors.
- Add the resolution catalog population in `PluginDiscoveryRuntime::
  inferred_projects_once`, between `run_inference_stage` and
  `run_resolution_stage`.
- Add the `omni_execution_plan::Context::impacted_projects` seam, the
  `RetainedDiscovery.declared_markers` field, the membership-aware
  `ImpactRelation` query, the SCM repo-root normalization, and the
  `TaskExecutionGraph` extra-seed predicate.
- Prove all of it with a mock plugin in `omni_context`/`omni_task_executor`:
  catalog hit, declined root absent from the catalog, edge to a selected target,
  renamed final target, selected explicit-only target, explicit
  `dependencies: {replace: []}`, two-activation replacement, included cycle
  error, excluded target claim, impact with a source-file change and no task
  edge, unrelated standalone project not selected by the excluded fallback,
  shared workspace manifest when `.` is not selected, zero-plugin parity, and a
  zero-plugin authored `@root/x` name that remains accepted (plus the
  plugin-enabled rejection test).

**Check:** `omni_plugin_host`, `omni_execution_plan`, `omni_core`,
`omni_context`, `omni_task_executor` tests. No adapter code yet.

### P10.1 Builtins scaffold, feature gate and production attachment

- Add `plugin-native-builtins` (default on) to `omni_plugin_builtins` and the
  composition-root crates; add the dependencies and `project.omni.yaml` entries.
  Plugin-facing module/option names use `rust`; `cargo` remains the package
  system and the Cargo file/command vocabulary.
- Add static manifests, marker lists (shared with the existing marker table),
  host config, artifact identities, registration helper, the `on-workspace`
  option validator and the `validate_enabled_support` call.
- Wire `Context::with_builtin_plugin_discovery()` into CLI, API and MCP.
- JS `infer-projects`/`resolve-dependencies` decline roots for now.

**Check:** manifests validate and negotiate; both registrations present; feature
off + enabled builtin returns the unsupported-feature diagnostic; an enabled
external entry still loads with `workspace.plugin_unmatched` with the builtin
feature both on and off; zero-plugin runtime does no pass; reload keeps the
runtime and picks up a newly enabled entry; every required limit is set.

### P10.2 JS ownership, workspace context and naming

- Write the ownership fixture trees and failing assertions first, then the
  detection code in the same slice.
- Implement tracked ancestor reads, workspace declaration matching
  (array/object/pnpm), nested-workspace boundary, confirmed membership claims and
  the unrelated-ancestor/lockfile cases.
- Install the project name (declared or workspace-relative fallback) so every
  accepted root can finalize. Identity claims are still P10.4.
- Add the option-looking-name clarification to the JS adapter spec.

**Fixtures:** JS02 (ownership/boundary), plus the JS04 membership prerequisite and
a separate name-fallback test (not JS06). **Check:** builtins unit tests and a
`Context` load that retains the membership claims and names the project.

### P10.3 JS manager selection and lockfile evidence

- Implement the four precedence tiers, the Corepack grammar, conflict diagnostics
  with both locations, unsupported declaration/version failures, and the
  read-only detection rule.
- Parse accepted lockfile forms with duplicate-key rejection and the name-to-path
  evidence needed by P10.5.
- Add manager-context tests for npm/Yarn/pnpm/Bun, including the conflicting
  declaration case from JS02.

**Fixtures:** JS01, JS02 conflicts, JS08, JS09, JS10. **Check:** builtins unit
tests plus a `Context` load for each manager.

### P10.4 JS identity and dependency claims

- Publish `package-identity` only for a declared name, `workspace-membership`, and
  `package-dependency` claims with the per-system source kinds.
- Validate claims against the envelope limits and cap notices per response. The
  private dependency-category state is added in P10.5 with the edge stage.
- Declare `package_systems.publishes`/`.consumes` with `npm`.

**Fixtures:** JS03 (claims half), JS07 (no `cache.enabled`), JS09. **Check:**
contribution/claim golden snapshots and an end-to-end load for a named, unnamed
and renamed package.

### P10.5 JS project edges

JS makes every workspace-resolved `dependencies`, `devDependencies`,
`optionalDependencies` and evidenced `peerDependencies` claim an edge, so it
has no category-only edge policy and needs no private category state. The Rust
adapter introduces that state in P11.3 for its dev-only claim policy.

- Implement `resolve-dependencies` self-claim queries, selected-catalog checks,
  edge emission, excluded-target notice and `infer_project_edges: false`.
- Reuse the P10.0 edge pipeline; add JS-specific cycle/target tests: included
  cycle errors; excluded target keeps a claim and no edge; explicit-only target is
  a valid edge; explicit/applied configuration can replace the inferred list.

**Fixtures:** JS03 (edges), JS04, P10 cycle/dedup rules. **Check:** host,
composition and `Context` tests; retained edges equal `committed.edges`.

### P10.6 JS script tasks and manifest cache inputs

- One task per valid script, raw local name, manager-runner argv, literal
  operands, no task edges, no `cache.enabled`.
- `scripts.include`/`exclude`, lifecycle/custom names, invalid-declaration
  notices, the npm/Yarn/Bun separator forms and the pnpm rejection.
- Manifest cache input at task level; no inferred outputs.

**Fixtures:** JS05, JS06, JS07. **Check:** command DTO tests, JSON round trip,
`omni_command_config` literal lowering, `CacheInfo` (`key_defaults` false,
manifest include, `cache_enabled` fallback), and a warm/cold hash test showing a
manifest edit changes the task key while a sibling **project** manifest edit does
not. Add an `Extend`-root test: with `infer_project_edges: false`, the existing
explicit task's `key_input_files` and effective task key are unchanged by
enabling the builtin (the manifest input belongs to the new inferred tasks); a
second test with edges pins that any key movement comes from the dependency-value
change, not from a new collector input.

### P10.7 JS end-to-end conformance and impact

- Add the fixture-to-test matrix for JS01-JS12 as unit-level tests in
  `omni_plugin_builtins`; place the end-to-end `Context`/`LoadedContext` suite
  in `omni_context`/`omni_task_executor` (no dev-dependency cycle from the
  builtins crate back to the context crate).
- Tests: direct, transitive, excluded middle, excluded tail with no `RootCandidate`
  and only the excluded tail changed (the dependency-claim root is in `excluded`),
  explicit-only target, shared workspace manifest when `.` is not selected, cyclic
  retained evidence, no task edges, unchanged execution order, and
  `cache.key.defaults: false` source changes.
- Add the zero-plugin parity test and the "discovery does not execute a script or
  manager" test (script body side effect and no process dependency).
- Add the Bun unresolved-local-dependency notice test.

**Check:** the JS conformance matrix and the shared pipeline tests pass.

## P11 slices

P11 starts only after the P10.7 review returns PASS. It reuses the registration,
catalog, edge, final-name and impact wiring without editing it except for
Cargo-specific needs found by review.

### P11.1 Rust package/aggregate classification and naming

- Parse `Cargo.toml` with the workspace `toml` crate; reject duplicate keys.
- Accept package roots, decline virtual workspace roots with membership claims,
  handle nested workspaces, `members` globs, `exclude` and `default-members`.
- Set `ProjectContribution.name` to the Cargo package name.
- Install the Cargo `on-workspace` option validator (closed record,
  `tasks.append` narrowing, `infer_project_edges`) before any root is accepted.
- Add Cargo.lock v3/v4 parser tests, read/validate the lock in inference, add the
  v4 case to CG10, and update the Rust adapter spec (Cargo package system).
- Publish membership claims for confirmed owners and path-declared members.

**Fixtures:** CG01, CG10. **Check:** classification unit tests and a `Context`
load for virtual, package+workspace, nested and renamed roots.

### P11.2 Rust identity and dependency claims

- Publish `package-identity` (cargo), versions with workspace inheritance, and
  `package-dependency` claims for normal/build/dev/target-specific/optional/
  renamed/inherited/registry/git/path forms.
- Keep the exact descriptor mapping from decision 9; keep optionality/conditions
  in private state, not in claims.
- `package_systems.publishes`/`.consumes` with `cargo`; claim/state limits.

**Fixtures:** CG02 (claims), CG08, CG09. **Check:** claim golden snapshots and
version+path/inheritance tests.

### P11.3 Rust project edges

- `resolve-dependencies` reads private category state and emits normal/build
  workspace-local edges only to selected targets; dev-only stays a claim;
  external/unresolved stay claims; dedupe.
- Reuse decision 5; tests for cycles (included edge cycle error, dev cycle valid),
  optional/target-specific over-inclusion, renames and explicit override.

**Fixtures:** CG02 (edges), CG03, CG06, CG09. **Check:** host/composition/Context
tests.

### P11.4 Rust build/check/test tasks

- Exactly `build`, `check`, `test` with literal argv, `--manifest-path
  Cargo.toml`, `--package <cargo-name>`, no workspace flags, no task edges, no
  `cache.enabled`, no `fmt`/`clippy`.
- Manifest/workspace manifest/lock cache inputs; `tasks.append` narrowing; no
  toolchain probing.

**Fixtures:** CG04, CG05, CG10. **Check:** argv/literal/cache tests and a
`Context` load for a renamed package.

### P11.5 Rust end-to-end conformance and impact

- Add the CG01-CG10 matrix and an end-to-end suite.
- Test impact: dev-dependency change selects the consumer's `test`, transitive dev
  chains, excluded roots, shared `Cargo.toml`/`Cargo.lock` change, cycles.
- Add the Cargo no-execution proof: a `build.rs`/`rust-toolchain.toml` side effect
  must not run during discovery, and a missing component must not change the task
  set.
- Re-run the JS impact suite to prove the shared seam still passes.

**Check:** full scoped test set for both adapters and the planning crates.

## Fixture and acceptance matrix

| Fixture | P10/P11 test |
| --- | --- |
| JS01 | manager precedence: explicit, declaration, unique lock, default npm, ambiguity, explicit resolves ambiguity, invalid declaration |
| JS02 | standalone under unrelated ancestor; confirmed member; nested workspace; conflicting declarations (P10.2 ownership, P10.3 conflict) |
| JS03 | all dependency categories, external same-name, unresolved notice, peer evidence/no evidence, excluded target, dedupe |
| JS04 | excluded local target: no edge, retained claim, notice; selected target edge; explicit-only target edge |
| JS05 | literal argv; raw script names; JSON/cache round trip; npm/Yarn/Bun separator; pnpm rejection diagnostic |
| JS06 | all valid scripts including spaces/lifecycle; invalid declaration notice; include/exclude narrowing (not name fallback) |
| JS07 | manifest is a real key input; no `cache.enabled`; inferred fallback false; defaults false still invalidates |
| JS08 | discovery is read-only: no manager/version probe/install/script execution |
| JS09 | package-lock v4, malformed package.json, denied read, bun.lockb typed outcomes |
| JS10 | accepted/candidate lockfile parser tests, duplicate YAML keys |
| JS11 | direct/transitive/excluded chains with no `RootCandidate`; no task edges; `key.defaults: false` |
| JS12 | shared workspace manifest when `.` is not selected; explicit-only member; cyclic retained evidence terminates |
| CG01 | members/exclude/default-members; virtual root declined with membership; nested workspace; package name |
| CG02 | normal/build edges, dev-only claim+notice, external claim, pair with normal+dev |
| CG03 | excluded member keeps claim, no edge, notice; selected target edge |
| CG04 | literal `--manifest-path`/`--package` argv; no workspace flags |
| CG05 | exactly build/check/test; no fmt/clippy/run/bench/clean; no toolchain probe |
| CG06 | included cycle errors; dev cycle valid; no arbitrary edge dropped |
| CG07 | excluded-member impact, shared workspace manifest/lock, no root candidate |
| CG08 | workspace-inherited declaration base and descriptor |
| CG09 | optional/target-specific/repeated relationships; no platform pruning; version+path |
| CG10 | unsupported manifest/lock forms, Cargo.lock v3/v4, no toolchain effect |

The builtins crate also keeps canonical JSON snapshots of each adapter's
normalized output (project contribution, claims, notices) for the later Wasm
parity baseline. Snapshots are deterministic: sorted claims, sorted dependency
names, sorted notices.

## Verification

Platform note: contained tracked inputs are `Unsupported` on macOS, so the
native adapters do not run there yet. The P10/P11 `omni_context` integration
suites are gated off macOS (0 tests) and the shared discovery tests cover the
live-fallback path; enabling adapter discovery on macOS needs contained reads
verified there first.

Per slice:

- `cargo fmt -p <touched crates> -- --check`
- `cargo clippy -p <touched crates> -- -D warnings`
- `cargo test -p <touched crates>`
- `python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py`
  when a fixture or adapter spec changes.

Integration (before final reviews):

- `cargo test -p omni_plugin_builtins -p omni_plugin_host -p omni_execution_plan
  -p omni_core -p omni_context -p omni_task_executor`
- `cargo test -p omni_api -p omni_cli_core -p omni_mcp_core` (or the smallest
  affected integration target if those suites are slow)
- `cargo test -p omni_plugin_builtins --no-default-features` and an
  `omni_context` feature-off `with_builtin_plugin_discovery` test; the
  unsupported-feature diagnostic; an enabled external entry that still loads with
  `workspace.plugin_unmatched` with the builtin feature both on and off
- The zero-plugin parity, warm-inference/cold-task and edge/impact mock tests
- `cargo tree -p omni_plugin_builtins` shows no process/Cargo/rustup/toolchain
  dependency; the JS and Cargo no-execution tests confirm no side effect
- A subdir-of-git-repo SCM affected test
- No TypeScript changes, so no TS checks are required by this batch; if a
  workspace config schema changes, run the schema regeneration command and the TS
  checks from `CONTRIBUTING.md`.

Failure/rollback tests:

- malformed, unsupported, denied, limit and cancellation paths in discovery;
- rejected pass publishes no inference record or notice;
- explicit/applied override of inferred edges and cache inputs;
- reverting the builtin entry restores zero-plugin behavior.

## Undo and rollback

- Remove the workspace `plugins` entry: no inference, no claims, no edges, no
  tasks from the adapters.
- Revert the commits: this removes the adapters and the shared wiring. Removing
  only the workspace `plugins` entry leaves the built-ins compiled but inactive
  and is the lighter rollback.
- Inference-cache records are under `<cache_dir>/.inference/v1` and are deletable;
  no migration is needed. Task-cache keys for inferred tasks are new identities;
  no old entry is promoted.
- If the resolved-edge or impact wiring causes a regression, it can be disabled by
  reverting those commits without changing adapter discovery output; the
  fallback remains the pre-PR behavior (no ecosystem edges, no impact expansion).

## Risks

| Risk | Mitigation |
| --- | --- |
| Wrong or invented project edges cause load failures or wrong scheduling | Evidence-only resolution; selected-catalog gate; category policy; P10.0 mock pipeline; cycle tests; explicit override tests. |
| Impact expansion selects too much or too little | Shared P08.5 relation only; explicit extra seeds; synthesized excluded roots; membership completeness with prefix union; fallback restricted to selected roots related to excluded roots; fixture matrix. |
| Manifest edits miss the task cache | Per-task `cache.key.files` manifest input; `key.defaults: false` test; warm/cold hash test. |
| Lockfile parser accepts an unsupported shape or rejects a supported one | Candidate version table; parser tests; duplicate-key policy; typed `unsupported_input`/`malformed_input`; fail closed. |
| Large monorepos exceed claim/notice/state limits | Provisional finite limits in one table; per-response notice cap; claim/state overflow typed errors; P15 calibrates. |
| Production attachment changes zero-plugin behavior | Attach in composition roots only; empty-registry short-circuit; parity test; reload keeps the runtime and budgets. |
| Native feature gate is incomplete | Feature propagated through composition-root crates; `validate_enabled_support` call and feature-off test; P14 owns full compile-out/CI. |
| Cargo.lock v4 decision diverges from the merged spec | Decided: accept v3/v4 with parser tests and a CG10 case; update the spec in P11.1. |
| Bun local resolution is incomplete | Recorded residual: `bun.lock` is selection evidence only; missing map evidence stays unresolved with a notice; no invented edge. |
| SCM subdir repos misclassify changes | `repo_root()` added to the SCM trait and used by the affected filter; subdir test. |

## Documentation and status in the PR

- This plan: fill the status table with each slice and reviewed SHA as work lands.
- `P10-native-javascript-adapter.md`, `P11-native-rust-adapter.md`: status,
  implemented slices, residuals.
- `implementation/plugins/README.md` Phase C status and
  `implementation/README.md` status paragraph: mark P10/P11 implemented, link the
  PR, list residuals.
- `contract/adapters/javascript.md`: manager separator clarification, lockfile
  duplicate-key and Bun coverage.
- `contract/adapters/cargo.md`: Cargo.lock v3/v4 candidate update.
- `docs/patterns/cache-keys.md`: P10/P11 audit note. The collector and
  key-construction code are unchanged, so `CACHE_KEY_VERSION` stays 1 and there is
  no cold-start release note. The manifest `cache.key.files` entry is added only
  to **new** inferred task identities; it does not add a collector input to an
  existing explicit task. Enabling a builtin on an `Extend` root can change that
  project's dependency values (like editing its configuration); that is an
  ordinary value change from opting into the plugin, not a key-construction
  change. P10.6 pins both cases: an `Extend` root with
  `infer_project_edges: false` keeps the existing task's key inputs unchanged,
  and an `Extend` root with edges pins the dependency-value change separately.
- `docs/patterns/diagnostic-prefixes.md`: add the `plugin_builtins` notice prefix.
- `crates/omni_plugin_builtins/src/lib.rs`: replace the "data-only" crate doc with
  the native handler + registration description.
- `P04.1/P05` deviation notes and the P08 consumer-residual paragraph: record
  that the catalog, final-name resolution and impact consumer are now wired.
- `CONTRIBUTING.md`/`docs/tooling.md` only if a check command or tool changes.
- No generated files; no user-facing site docs in this batch (P12/P15 own them).

## Review and delivery

1. Two independent plan reviewers (fresh subagents) return PASS or concrete
   findings. Fix and re-review the delta until PASS. Stop for explicit build
   approval.
2. Implement P10.0 first (shared edge pipeline with a mock plugin), then P10.1-
   P10.7 in order. After each slice: commit, run the slice checks, request an
   independent `swe-review` of the diff since the last reviewed commit plus that
   slice's acceptance criteria, fix findings, re-review until PASS, and record the
   reviewed SHA. Do not start P11.1 before P10.7 is PASS.
3. Implement P11.1-P11.5 the same way.
4. Before handback: two independent final reviews of the complete diff (High
   risk). Fix findings and re-run affected checks. No PR description until both
   final reviews pass.
5. Write the PR description with
   `docs/guidelines/authoring/change-description.md` rules: what changed, why,
   risk and rollback, verification, consumer-only residuals, and the plan link.
6. Open one PR against `main` with a conventional-commit title; link it with
   `link_pull_request`; do not merge, do not watch, do not force-push except
   `--force-with-lease` on this unmerged branch. Never change branch protections,
   remotes or git config. Run the non-interactive checks from `CONTRIBUTING.md`.
7. Verify every CodeRabbit finding against the code before changing anything;
   reply on the bot thread with what changed or why the finding is wrong.
8. Do not change task-cache formats, the remote-cache protocol, or
   `CACHE_KEY_VERSION`. It stays 1 because the collector and key-construction code
   are unchanged; the manifest input is attached to new inferred task identities
   only, and an `Extend` root's dependency-value change is an ordinary
   configuration value change. The `omni.task-origin` pre-release exception is not
   reused.
9. Hand back with: `PR <full URL>, head <SHA>, checks and reviews <state>`.

**One PR:** the shared wiring is P10.0/P10.1 and is reviewed first, with a mock
plugin, before any adapter slice. That keeps the high-risk shared change
reviewable and prevents a bad adapter from blocking it. If either plan review
calls a split a hard requirement rather than a mitigation, stop and ask before
opening two PRs.

## Assumptions and open questions

- **Cargo.lock v4:** decided to accept v3/v4 with parser tests and a CG10 case;
  the P01 spec is updated in P11.1. Unknown versions stay unsupported.
- **Option-looking script names:** npm, Yarn and Bun use `run -- <name>`; pnpm
  rejects the name with a bounded diagnostic because its runner cannot express it
  unambiguously. This is the adapter spec's unsupported-form rule, not a guessed
  shell escape.
- **Bun local resolution:** `bun.lock` is manager/selection evidence only; P10
  does not read its name-to-path map, so a local relationship without `file:`/
  `link:` evidence stays unresolved with a notice. This is a recorded residual,
  not a guessed edge.
- **Ownership reads:** scopes are the minimal filename globs
  (`@project/package.json`, `@workspace/**/package.json`, workspace manifests,
  the accepted lockfiles, `Cargo.toml`, `Cargo.lock`), not `@workspace/**`. A
  denied-read test proves an unrelated file is not readable.
- **Production limits:** provisional values are a P15 calibration input, not a
  compatibility promise. `max_state_bytes` is 1 MiB; restarts stay 0.
- **Aggregate-root membership claims:** members publish their own claims after
  confirming an owner; an aggregate root cannot enumerate glob members without an
  index in `infer-projects`. CG01 is exercised with selected members. A reviewer
  requiring claims for excluded members from an aggregate root is a scope
  increase (index service or bounded ancestor reads).
- **Resolution catalog:** the host uses the selected-target view (declined and
  aggregate roots omitted) rather than the contract's optional "include declined
  with status" view; observation keeps its separate final-project view. This is
  what makes the adapter's selected-target gate exact.
- **`@root/` reservation:** the prefix is host-generated root-reference syntax.
  On a plugin-enabled pass, authored project names or dependencies that use it are
  rejected instead of being rewritten by the final-name pass. Zero-plugin configs
  keep their current behavior (the name is accepted); the zero-plugin test pins
  that unchanged behavior, and the plugin-pass rejection is the pre-v1 correction.
- **One PR:** assumed per the briefing, with the shared-wiring commit series
  reviewed first. If a reviewer calls a split a hard requirement, stop and ask.

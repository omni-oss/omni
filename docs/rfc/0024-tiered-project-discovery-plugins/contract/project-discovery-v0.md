# `project_discovery` v0: normative contract (P01)

Status: contract completion for the draft in
[§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0).
It resolves that section's "remaining schema work" except for three items that stay
with their owning packages (see [Deferred](#deferred-and-not-decided-here)). This
document restates the RFC; where it fixes a shape the RFC leaves open it is marked
**(P01 shape)** and cites the constraints the shape must satisfy. It changes no
semantics.

Read this before implementing `omni_plugin` (P03), `omni_plugin_host` (P06), the
native adapters (P10/P11) or the Wasm WIT package (P13.1). The conformance cases are
[H01-H25](fixtures/h/), and are run by
[`fixtures/validate.py`](fixtures/validate.py).

Encoding: this is the logical contract. The Component Model/WIT spelling is
[P13.1](#deferred-and-not-decided-here)'s artifact; native handlers use the same
logical values without serialization.

## Contents

- [Common rules](#common-rules)
- [Envelope and response](#envelope-and-response)
- [Module declarations](#module-declarations)
- [Hook requests and results](#hook-requests-and-results)
- [State, notices and tracked reads](#state-notices-and-tracked-reads)
- [`ProjectContribution`](#projectcontribution)
- [`TaskContribution`](#taskcontribution)
- [Claims](#claims)
- [Claim and catalog queries](#claim-and-catalog-queries)
- [Errors](#errors)
- [Per-root disposition and admission timing](#per-root-disposition-and-admission-timing)
- [Resolution-only participation](#resolution-only-participation)
- [Producer/view negotiation](#producerview-negotiation)
- [Limits](#limits)
- [Paths](#paths)
- [Conformance cases](#conformance-cases)
- [Deferred and not decided here](#deferred-and-not-decided-here)

## Common rules

Restated from [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0):

- Fixed-schema records reject unknown fields. Typed dictionaries (`options`, `meta`,
  argument maps, task names) accept their declared key/value domain, not arbitrary
  record fields.
- All decoded maps reject duplicate keys. Plugin contributions use the canonical
  field names `exec` and `enabled`; user-config aliases (`command`, `if`) are not
  part of the plugin wire and are rejected as unknown fields.
- Every value obeys its bounds at the boundary, before expansion into host
  structures. `StateValue.bytes` is opaque and is never inspected as host records.
- A response is `{ok: <result>}` or `{error: ProjectDiscoveryError}`. Any
  other shape, including a result for a different hook than requested, fails
  validation. Output for roots not assigned to the invocation is rejected, never
  ignored.
- `invocation_id` and attempt ids appear in tracing only. They are never semantic
  inputs, cache-key inputs or normalized output.
- A result for a root must not depend on its batch neighbors or invocation order.

## Envelope and response

Host-built; a plugin never chooses these values.

| Field                 | Type                                                          | Required | Notes                                                                     |
| --------------------- | ------------------------------------------------------------- | -------- | ------------------------------------------------------------------------- |
| `protocol`            | semver string                                                 | yes      | Negotiated envelope version ([§14.2](../014.00-versioning-compatibility-and-migrations.md#142-negotiation)) |
| `module`              | `{name: "project_discovery", api: <semver>}`                  | yes      | `name` is fixed; `api` is negotiated                                      |
| `hook`                | one of `on-workspace`, `filter-candidates`, `infer-projects`, `resolve-dependencies`, `observe` | yes | Validated against the declared hook set |
| `invocation_id`       | opaque string                                                 | yes      | Tracing only                                                              |
| `options`             | map                                                           | yes      | Activation options, schema-validated by the host; `{}` when none          |
| `negotiated_features` | list of strings                                               | yes      | Empty when none negotiated                                                |
| `limits`              | finite limits record ([Limits](#limits))                      | yes      | Effective limits for this invocation                                      |
| `workspace_state`     | `StateValue?`                                                 | no       | Absent initially; read-only after `on-workspace`                          |

Response union:

| Shape                 | Payload                                        |
| --------------------- | ---------------------------------------------- |
| success               | `{ok: <hook result>}`                          |
| error                 | `{error: ProjectDiscoveryError}`                |

### Envelope vocabulary

Three envelope fields carry opaque-to-the-contract vocabulary. None of them is a
permission, and none has a fixed v0 enum:

| Field                 | Who defines the values                                                                 | v0 rule |
| --------------------- | -------------------------------------------------------------------------------------- | ------- |
| `options`             | The plugin. A closed, host-validated map; the native built-ins' schemas are in [adapters](adapters/javascript.md) | No key is fixed by the generic contract; unknown keys are rejected by the plugin's own schema |
| `dependency_bindings[*]` (slot) | The plugin manifest's module `dependencies` ([§5.1](../005.00-activation-identity-and-delivery.md#51-declared-dependencies-and-consumer-bindings)) | A slot is an author-defined map key, not an enum entry; the host never derives a slot from a claim type or a plugin name. Each binding value names an enabled effective activation id from the workspace |
| `negotiated_features` | The negotiated module/API contract (§14.2)                                              | v0 declares no feature strings, so the list is empty for `project_discovery` v0. An unknown *required* feature fails negotiation; an unknown optional feature is simply absent |

`options` is data, never authority: values cannot widen scopes, budgets or
permissions. A dependency binding selects the producer; it is not by itself the
read grant. The slot's resolved `read.claims` decides claim queries and
`read.contributions` decides the prior-contribution view, so a slot that is
declared but not bound, or bound without the relevant grant, reads nothing.

## Module declarations

A plugin declares at most one entry per module type in a closed `modules` struct.
Uniqueness is structural: there is no list, no `type` tag, no open map of module
names and no enum of module entries. The type key is snake_case and matches the
module identifier on the wire.

```yaml
modules:
    project_discovery:
        api: ">=0.1.0, <0.2.0"
        required: true
        requires_features: [incremental-scan]
        hooks: [on-workspace, filter-candidates, infer-projects, resolve-dependencies, observe]
        claims:
            publishes: [package-identity, workspace-membership, package-dependency]
            consumes: [package-identity, workspace-membership]
        package_systems:
            publishes: [npm, cargo, "@acme/python"]
            consumes: [npm, cargo, "@acme/python"]
        discovery:
            markers: [package.json, tsconfig.json]
            inputs:
                include: ["@project/src/**/*.ts"]
                exclude: ["@project/dist/**"]
        dependencies:
            javascript:
                plugin: "@omni/javascript"
                read: all
```

Top-level manifest fields are identity, artifact and the closed `modules` map:
`name`, `version`, `protocol`, `runtime`, `entry`, `modules`. Module settings
(`api`, `required`, `requires_features`, `hooks`, `claims`, `package_systems`,
`participation`, `discovery`, `dependencies`) live inside the module entry. An
unknown module key is a load error.

The activation mirrors the module key; `options`, `apply`, `defaults` and
`dependency_bindings` live inside it:

```yaml
plugins:
    - id: frontend
      source: local
      path: ./plugins/frontend
      enabled: true
      modules:
          project_discovery:
              options: {}
              apply: [./configs/frontend.omni.yaml]
              defaults:
                  tasks:
                      cache:
                          enabled: true
              dependency_bindings:
                  javascript: frontend-a
```

The activation `modules` map is a closed struct too: an unknown module key is a
load error. `defaults` is the module's activation-level cache baseline
(`tasks.cache.enabled`, `key.files`, `key.env`); it is not a top-level activation
field.

`PluginModuleType` is a closed enum used by host support, the envelope `module`,
registry dispatch and negotiation keys. It serializes as `project_discovery`.
"Capability" is reserved for the security subsystem.

### Dependency read grants

A dependency names a producer and what the consumer may read.

```yaml
dependencies:
    javascript:
        plugin: "@omni/javascript"
        read: all
```

```yaml
dependencies:
    javascript:
        plugin: "@omni/javascript"
        read:
            claims: true
            contributions: true
```

| Written | Claims | Contributions | Valid |
| ------- | ------ | ------------- | ----- |
| omitted | yes | no | yes |
| `read: {}` | no | no | no |
| `read: {claims: true}` | yes | no | yes |
| `read: {contributions: true}` | no | yes | yes |
| `read: {claims: true, contributions: true}` | yes | yes | yes |
| `read: all` | yes | yes | yes |

The detailed object defaults both fields to `false`; omitting `read` keeps
claims-only as a field default. `read: null` is rejected; omit the field instead. An explicit all-false object is rejected; an
ordering-only dependency is not a v0 use case. Claims
access is the right to issue slot-scoped `ClaimQuery` views; contributions access
is the right to receive the bound producer's read-only project contribution during
`infer-projects`. `contributions: true` requires the consumer to implement
`infer-projects` and the producer to produce contributions; a `resolution-only`
module cannot request it. The resolved pair is part of the inference cache
identity.

### Package systems

`PackageSystem` identifies the package identity and dependency model a claim
belongs to. It is not a package manager, registry or manifest format: `npm` covers
npm, Yarn, pnpm and Bun; `cargo` covers Cargo packages and workspaces.

Core systems are host-interpreted and closed:

| Core      | Notes                                                              |
| --------- | ------------------------------------------------------------------ |
| `npm`     | npm/Yarn/pnpm/Bun package and workspace semantics                  |
| `cargo`   | Cargo package and workspace semantics                              |

Third-party systems are namespaced extensions owned by their plugin:

```text
@scope/name
@scope/name:system
```

`@scope/name` follows the plugin-name grammar. The optional `:system` suffix is
`[a-z0-9._-]+`. The owner is the full id when there is no `:system` suffix, or
the id up to the single `:` that introduces the suffix. Only that canonical plugin
name may publish the extension; only `publishes` is owner-checked, while
`consumes` may reference another plugin's extension namespace. `::`-composed
names are not valid canonical plugin names and cannot own one. A bare unknown value such as `python` is rejected. Examples use
`@acme/python` as an id owned by a plugin of that canonical name; a plugin named
`@acme/frontend` would publish `@acme/frontend:python`.

The Rust shape is:

```rust
pub enum PackageSystemCore {
    Npm,
    Cargo,
}

pub enum PackageSystem {
    Core(PackageSystemCore),
    Extension(ExtensionPackageSystem),
}
```

`PackageSystemId` is the validated manifest-side string; `ExtensionPackageSystem`
is guaranteed to hold an extension id. The wire value stays one string, and
sorting uses its UTF-8 bytes.

A module declares the systems it may publish and query:

```yaml
package_systems:
    publishes: [npm, cargo, "@acme/python"]
    consumes: [npm, cargo, "@acme/python"]
```

Rules:

- Omitted `package_systems`, or an empty object, means no systems. `publishes`
  and `consumes` are optional and default empty; `package_systems: null` and a null
  `publishes`/`consumes` are rejected; core systems are not implicit; a
  module that publishes or queries package claims must declare them.
- An output claim whose `package_system` is not in `publishes` is
  `invalid_output`. An extension system must be owned by the emitting plugin.
- A view is authorized per `(claim type, package system)` pair. Self is
  authorized for a system in the activation's `publishes`; `consumes` is not
  required for self. A slot is authorized for a system in the consumer's
  `consumes` and the bound producer's `publishes`. A slot whose intersection is
  empty contributes no view. An explicit self or slot selector outside its
  authorized view is `claim_access_denied`.
- `scope: all` is the union of the authorized self view and each bound slot's
  authorized view. It filters rows per view and never exposes a system outside the
  view that owns the row. It is denied only when no authorized `(view, system)`
  pair exists for the requested claim type; a view with zero matching rows is a
  successful empty page.
- A malformed id, or an unknown bare system id is `invalid_query` at the query boundary
  and `invalid_output` at the claim boundary. At the query boundary, a valid but
  undeclared or unauthorized system on an explicit selector is
  `claim_access_denied`; `all` filters rather than denying for systems outside a
  view. At the claim
  boundary, a system outside `publishes` or an extension not owned by the
  emitter is `invalid_output`.
- Ownership compares the plugin's canonical manifest `name` exactly, case-sensitively
  in UTF-8, never its effective activation id or a workspace alias. A manifest that declares an extension in
  `publishes` outside its name is a load error; a claim under an unowned extension
  that reaches output validation is `invalid_output`. Aliasing changes references,
  not ownership. Multiple activations of the same canonical name share the
  namespace and are not distinguished by this rule; a different artifact that
  declares the same canonical name is a pre-existing identity-trust limitation.
  This is a namespace rule, not a cryptographic publisher identity; an unscoped
  plugin name cannot own an `@scope/...` extension.
- The host interprets only `npm` and `cargo`: source-kind tables, name/version
  grammars, renamed-package rules and compatibility mappings. Extension systems
  are opaque: the host validates the closed `Claim` and `SourceDescriptor` shapes,
  but the producing plugin owns semantic validation.
- Extension systems use the existing `registry`, `path`, `workspace` and `git`
  source descriptors. A new descriptor shape is a claim-union change, not a
  package-system extension.
- The extension id is a stable namespace, not a semver. Incompatible semantics
  use a new id; the workspace binds a pinned producer activation, and the host
  does not mediate extension-system semantics. A consumer cannot pin the
  producer version in its own manifest.
- `PackageSystem` loses `Copy`, keeps `Clone`; ordering is by `as_str()` in UTF-8
  bytes. `package_system` values are bounded by `max_package_system_bytes`; an
  over-limit value is `limit_exceeded` with that limit id at the `activation`
  scope at both the claim and query boundaries. The `publishes`/`consumes` list length is bounded by the
  `max_manifest_bytes`; v0 adds no separate count limit.

## Hook requests and results

Per-root requests carry only assigned roots and bounded relevant state, never the
whole workspace. `results` is a list with one entry per `root`, so duplicate keys
cannot be dropped before validation; order is not significant.

| Hook                   | Request (beyond the envelope)                                                    | Result                                                                                          |
| ---------------------- | -------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| `on-workspace`         | `scopes` (static declared input scopes), `markers`                               | `{workspace_state?: StateUpdate, notices?: [Notice]}`                                            |
| `filter-candidates`    | `roots: [{root, markers, state?}]`, bounded authorized index-query handle        | `{results: [{root, disposition, extra_inputs?, state?: StateUpdate, notices?: [Notice]}]}`        |
| `infer-projects`       | `roots: [{root, markers, state?}]`, `dependency_handles: {slot -> handle}` (claim-granted slots only), `producer_contributions` (contribution-granted slots only) | `{results: [{root, outcome, state?: StateUpdate, claims?: [Claim], notices?: [Notice]}]}` |
| `resolve-dependencies` | `roots: [{root, state?}]`, claim/catalog query handles                           | `{results: [{root, dependencies?: [RootRef], state?: StateUpdate, notices?: [Notice]}]}`         |
| `observe`              | bounded final-project and authorized claim/catalog handles                       | `{notices?: [Notice], inspection?: [InspectionEntry]}` — no `state`, projects or edges           |

`state` is always a [`StateUpdate`](#state-notices-and-tracked-reads) and `notices` a
list of [`Notice`](#notice); both default to `keep` and `[]`. `observe` has no state
write, so a `state` field there is `invalid_output`.

Field detail:

| Record                    | Field            | Type                      | Required | Bounds / notes                                                              |
| ------------------------- | ---------------- | ------------------------- | -------- | --------------------------------------------------------------------------- |
| root entry                | `root`           | `ProjectRootId`           | yes      | Assigned to this invocation; normalized `WorkspacePath`                     |
| root entry                | `markers`        | `[WorkspacePath]`         | filter/infer | This activation's own selected marker hits at that root                 |
| root entry                | `state`          | `StateValue?`             | no       | Committed stage-start root state                                            |
| root result               | `state`          | `StateUpdate?`            | no       | Defaults `keep`; only for an assigned root                                  |
| root result               | `notices`        | `[Notice]?`               | no       | Defaults to `[]`; ≤ `max_notices_per_response`                              |
| `on-workspace` result     | `workspace_state`| `StateUpdate?`            | no       | Seed for the workspace partition; later hooks read it only                  |
| `filter-candidates` result| `disposition`    | `kept \| declined`        | yes      | One tagged value; no boolean-plus-fields form                                |
| `filter-candidates` result| `extra_inputs`   | `[InputPath]`             | no       | Narrows/selects declared scopes; never widens them or creates an untracked read |
| `infer-projects` result   | `outcome`        | `InferenceOutcome`        | yes      | Exactly one of `{accepted: {project}}` or `{declined: {}}`                   |
| `infer-projects` result   | `claims`         | `[Claim]`                 | no       | Defaults to empty; never implies acceptance                                 |
| `resolve-dependencies` result | `dependencies` | `[RootRef]`              | no       | Omitted means no new edges, never removal of inferred edges                  |
| `observe` result          | `inspection`     | `[InspectionEntry]`       | no       | Bounded scalar entries; see below                                            |

`InferenceOutcome` rules (identical for native types, wire and cache):

- `{accepted: {project: ProjectContribution}}` — `project` is required and may be
  empty (`{accepted: {project: {}}}` is the explicit accepted-empty case).
- `{declined: {}}` — any declined payload field is a boundary error.
- `outcome: accepted`, `outcome: false`, a sibling top-level `project`, both outcome
  keys and any untagged shape are `invalid_output`.

### Prior contributions (`infer-projects`) — (P01 shape)

`infer-projects` receives the read-only contributions of dependency slots that
granted `read.contributions`:

| Field                     | Type                                    | Required | Notes |
| ------------------------- | --------------------------------------- | -------- | ----- |
| `producer_contributions`  | `{ProjectRootId -> [ProducerContribution]}` | no    | Keyed by assigned root; empty when no slot grants contributions |
| `ProducerContribution.slot` | string                               | yes      | Dependency slot with `read.contributions` |
| `ProducerContribution.activation` | string                          | yes      | Bound producing activation |
| `ProducerContribution.project` | `ProjectContribution`              | yes      | Local task names; read-only |

The view is limited to direct dependencies, the same root and earlier validated
activations. It is inspection, not consumption: the consumer must not modify,
replace, remove or copy a task. Tasks keep the producer's local names until the
host qualifies them after every contribution is settled. The no-copy rule is a
plugin-author rule; the host cannot detect a copied task. Order within a root is
resolved activation order, then slot. The view is bounded by
`max_prior_contributions_per_root` and `max_prior_contribution_bytes`, charged to
the invocation/transport budget, and its content is part of the consumer's
inference cache identity. A contribution-granted producer that declined the root
contributes an empty vector for that root; that means no contribution, not
acceptance of an empty project. An invalid stored producer contribution fails the
consumer's request with host `invalid_prior_contribution`, naming slot, producer
and root.

### Bounded index-query handle (`filter-candidates`) — (P01 shape)

`filter-candidates` receives an authorized, bounded index view of the shared walk.
It exposes no file contents and no producer inference data.

| Field   | Type                  | Required | Bounds                                                       |
| ------- | --------------------- | -------- | ------------------------------------------------------------ |
| `root`  | `ProjectRootId`       | yes      | Within this invocation's assigned roots                       |
| `prefix`| `WorkspacePath?`      | no       | Directory to enumerate; default is `root`                     |
| `kinds` | `file \| dir` list    | yes      | Categories requested; other kinds are never returned          |
| `depth` | u8                    | yes      | `1..=max_index_depth`; depth 1 is one level                    |
| `limit` | u16                   | yes      | `1..=max_index_entries`                                        |
| `cursor`| `Cursor?`             | no       | Bound to this handle's activation, root, query and snapshot   |

Result: `{entries: [{path: WorkspacePath, kind: file|dir}], next?: Cursor}`.
Entries are filtered to the activation's declared marker/input scopes before they
appear, so an unauthorized sibling is omitted and never disclosed — the same rule
[§12.4](../012.00-rust-trait-sketches.md#124-host-services-plugin-side-view) sets
for directory/index queries. `extra_inputs` returned by the hook may only name
addresses inside those declared scopes; declaring a wider scope is a load-time
error, not a runtime widening.

### Bounded final-project query handle (`observe`) — (P01 shape)

`observe` receives a read-only query over the frozen composed projects for this
activation's accepted roots that survive as final runnable projects.

| Field          | Type                              | Required | Bounds                                          |
| -------------- | --------------------------------- | -------- | ----------------------------------------------- |
| `queries`      | `[{root?, page: {limit, cursor?}}]`| yes     | `1..=max_queries_per_call`                       |
| `root`         | `ProjectRootId?`                  | no       | Omitted enumerates the authorized subjects; an explicit unauthorized subject is denied |
| `page.limit`   | u16                               | yes      | `1..=max_page_size`                              |

Result: `{results: [{items: [FinalProject], next?: Cursor}]}` in request order. A
query that omits `root` enumerates the authorized subjects; an explicit subject
outside the view is denied. Resolution-only participants have no accepted inference
roots and therefore an empty view initially.

Both the final-project view and the claim/catalog views handed to `observe` are
narrowed to that same set: a root is visible only if this activation accepted it and
it survives as a runnable project. In a claim the exposed subject field is
`package-identity.project_root`, `workspace-membership.member_root` or
`package-dependency.source_root`; a visible relationship may name another root, but
that root's configuration is not exposed and does not widen the view.
`resolve-dependencies` keeps the broader root catalog described under
[Claim and catalog queries](#claim-and-catalog-queries).

#### `FinalProject`

The read-only effective composed project at one accepted root. The contract owns a
stable DTO in `omni_plugin`; its field inventory is aligned with the effective host
model
([`ProjectConfiguration`](../../../../crates/omni_configurations/src/project_configuration.rs)
and [`TaskConfiguration`](../../../../crates/omni_configurations/src/task_configuration.rs))
without reusing the host configuration types, which still carry `extends`, profiles
and `Merge`. Host-only fields (`redact`, host-managed aliases) are omitted. P03/P06
own the typed payload and P06 owns its exposure; this contract fixes the inventory
and the closure only:

| Field         | Type                                   | Required | Notes                                                              |
| ------------- | -------------------------------------- | -------- | ------------------------------------------------------------------ |
| `name`        | string                                 | yes      | Effective final project name                                        |
| `description` | string?                                | no       | —                                                                  |
| `meta`        | map?                                   | no       | Typed dictionary                                                    |
| `env`         | `{vars?: {NAME: string}}`              | no       | Effective map; loaded dotenv values are never exposed               |
| `cache`       | `FinalCache?`                          | no       | Effective cache, including the host-authored `remote`                |
| `dependencies`| `[RootRef]`                            | no       | Stable root identities; host-resolved names are not exposed         |
| `output_logs` | `FinalOutputLogs?`                     | no       | [Display-only](#outputlogs); both facets concrete                   |
| `tasks`       | `{FinalTaskKey -> FinalTask}`          | yes      | Effective task set at this root (may be empty)                      |

`FinalTaskKey` is the host-effective task key (for example `frontend::build`), not
a plugin-local name. `FinalCache` is the **effective** cache, not a contribution
presence shape: `enabled: bool`, `remote: bool`, `key.defaults: bool`,
`key.files`/`output.files` with both `include` and `exclude` sides present
(possibly empty), `key.env: [string]`, and `output.logs: bool`. It carries the
host-authored `remote`; plugin output uses `CacheContribution`, which never
contains `remote` and may omit fields.

`FinalProject.output_logs`/`FinalTask.output_logs` use `FinalOutputLogs`, whose
`new` and `cached` facets are both concrete (`all | failed | never`); a
host-authored uniform value is projected to that pair before exposure.

`FinalTask` is the effective task, not a configuration layer:
`exec?`, `retry_exec?`, `args?`, `dependencies?`, `with?`, `description?`,
`enabled?`, `interactive?`, `persistent?`, `env.vars?`, `cache?`, `meta?`,
`output_logs?`, `retry?`. Its `cache` is `FinalCache?`. `dependencies` and `with`
are resolved `[FinalTaskDependency]` values: `{kind: own|upstream, task:
FinalTaskKey}`, `{kind: project_root, project_root: WorkspacePath, task:
FinalTaskKey}` or `{kind: explicit_project, project: ProjectName, task:
FinalTaskKey}`. `ProjectName` is the host-resolved project name string. They
never carry a public alias. It has no `base`,
`extends`, `max_retries` or `retry_interval`; those are
declaration/configuration concepts. Commands are
canonical `Command` values and are never rendered; host-managed aliases may be
omitted. The view contains no process environment, loaded dotenv values, rendered
commands, invocation arguments, credentials from host services or another
plugin's private state, and it is read-only: observing a field cannot change it.

#### `InspectionEntry`

| Field   | Type               | Required | Bounds                                                        |
| ------- | ------------------ | -------- | ------------------------------------------------------------- |
| `root`  | `ProjectRootId?`   | no       | When present, must be an authorized observation subject        |
| `key`   | string             | yes      | Non-empty; bounded as a scalar key                             |
| `value` | `InspectionValue`  | yes      | Bounded scalar; no nesting                                     |

`InspectionValue` is exactly `bool | int | float | string | null`. Arrays, objects,
byte strings and nested records are rejected (`invalid_output`). An entry over
`max_inspection_bytes`, or a result over `max_inspection_entries`, is
`limit_exceeded`.

## State, notices and tracked reads

### `StateUpdate`

| Variant                | Meaning                                                       |
| ---------------------- | ------------------------------------------------------------- |
| `{keep: {}}` (default) | Leave the partition unchanged                                 |
| `{replace: StateValue}`| Replace the partition with `{version: u32, bytes}` ≤ `max_state_bytes` |
| `{clear: {}}`          | Remove the partition                                          |

Omission means `keep`; decoding never confuses omitted state with `clear`. Two
partitions exist: workspace state (written only by the singleton `on-workspace`) and
root state (keyed by root, written only for assigned roots). Later hooks read
workspace state read-only.

### `Notice`

| Field      | Type                        | Required | Bounds                              |
| ---------- | --------------------------- | -------- | ----------------------------------- |
| `code`     | snake_case string           | yes      | ≤ 64 bytes                          |
| `severity` | `info \| warning`           | yes      | —                                   |
| `message`  | string                      | yes      | ≤ `max_notice_bytes`                |
| `path`     | `WorkspacePath?`            | no       | Normalized identity                 |

At most `max_notices_per_response`. Notices are sanitized and redacted by the host.
Failures are errors, not notices.

### Tracked reads (`infer-projects` only)

```yaml
inputs.read:
    root: packages/web           # must be assigned to this invocation
    path: "@workspace/pnpm-lock.yaml"
result:
    found: { path: pnpm-lock.yaml, bytes: <captured bytes> }
# OR
    missing: { path: pnpm-lock.yaml }
```

| Condition                                     | Classification              |
| --------------------------------------------- | --------------------------- |
| Authorized address does not exist             | `missing` (tracked success) |
| Policy denial                                 | host `read_denied`          |
| Non-regular kind (FIFO, device, directory)    | host `input_unavailable`    |
| Unreadable / other I/O failure                | host `input_unavailable`    |
| Over a byte or read budget                    | host `limit_exceeded`       |

Authorize the concrete address before reporting existence. Record positive and
negative observations in the owning root's evidence, even when storage is shared.
Creation, deletion or content change invalidates reuse and participates in final
pass revalidation. Only authorized expected absence is `missing`; a guest cannot
downgrade a host failure into an empty or declined successful root. Account for
every attempted read, including misses and failed attempts.

## `ProjectContribution`

A restricted subset of project configuration. Plugin output is canonical: no host
merge syntax (`append`, `prepend`, `replace`, positional `merge`) and no
user-config aliases. Every whole-value field uses presence: omitted keeps the prior
contributed value, `null` clears, a value replaces. `tasks` is the exception: it is
collected per activation, never last-present across activations. Contributions
compose per root in activation order; the host lowers the result once to a
`ProjectLayer` and applies the R09/R10 merge with explicit configuration above it
([R11](../implementation/refactoring/R11-plugin-modules-and-contribution-canonicalization.md)).

| Field          | Type                                  | Required | Notes                                                              |
| -------------- | ------------------------------------- | -------- | ------------------------------------------------------------------ |
| `name`         | `string?`                             | no       | Final composition must supply a name; never filled from a basename  |
| `description`  | `string?`                             | no       | —                                                                  |
| `meta`         | `map?`                                | no       | Typed dictionary                                                    |
| `env.vars`     | `{NAME: string}?`                     | no       | Always literal; never expanded                                      |
| `cache`        | `CacheContribution?`                  | no       | See below                                                           |
| `dependencies` | `[RootRef]?`                          | no       | Project edges; plain list, whole value                              |
| `output_logs`  | `OutputLogs?`                         | no       | Split display object only                                           |
| `tasks`        | `{LocalTaskName -> TaskContribution}?`| no       | Plain map; activation-scoped; host qualifies names later            |

An explicit empty `tasks` map or `null` contributes no tasks for that activation;
neither replaces nor clears another activation's tasks. Tasks are never merged
across plugins and never copied.

`env: null` clears the whole env contribution; `env: {vars: null}` clears only
`vars`. Across plugin contributions, a later plugin's present `env` replaces the
earlier whole env object; an omitted/`null` vars entry targets the lower
host/applied layer. The table's `env.vars` row describes the nested map.

Excluded, and rejected at the output boundary: `file`, `dir`, project `base`,
project-file `extends`, `inference`, `redact`, `cache.remote` (project and task),
module grants, ignore rules and other activation/security policy.
Aliases are host-managed.

### `CacheContribution`

| Field            | Type                  | Required | Notes |
| ---------------- | --------------------- | -------- | ----- |
| `enabled`        | `bool?`               | no       | Presence: `null` clears |
| `key.defaults`   | `bool?`               | no       | — |
| `key.files`      | `Globs?`              | no       | Plain include/exclude object |
| `key.env`        | `[string]?`           | no       | Plain list |
| `output.files`   | `Globs?`              | no       | Plain include/exclude object |
| `output.logs`    | `bool?`               | no       | — |

```yaml
Globs:
    include: [PathPattern]?
    exclude: [PathPattern]?
```

No host list operators and no `remote`. `files` uses the explicit
`include`/`exclude` object so the canonical form has one spelling. Each side is
independently present: an omitted side keeps the lower **host** layer's side, a
present side replaces that side; `exclude` always wins when matching. Across plugin
contributions, a later plugin's present `cache.key`/`cache.output` object
replaces the earlier plugin's whole key/output object; sides are not merged
between plugins. `cache.enabled` is separate: it is the F05 plugin-tier candidate
and is not erased by a later key/output object; a whole `cache: null` clears the
earlier cache contribution, including that candidate, while `cache.enabled: null`
is the narrower clear. The activation `defaults`
`key.files`/`key.env` baseline is host-owned and unioned after plugin composition;
plugin output cannot remove it. `cache.enabled` lowers to
the F05 plugin-tier enablement candidate, not `CacheLayer.enabled`; `null` clears
only the plugin-tier decision. This is distinct from the narrower activation
`defaults` surface (`enabled`, `key.files`, `key.env`). Omitted subfields stay
absent until project/task settings and the origin-aware enablement tiers resolve.

## `TaskContribution`

| Field           | Type                                  | Required | Notes                                                       |
| --------------- | ------------------------------------- | -------- | ----------------------------------------------------------- |
| `base`          | `bool?`                               | no       | Declaration-local task template, not project base            |
| `exec`          | `Command?`                            | no       | Canonical command field; no plugin alias                     |
| `retry_exec`    | `Command?`                            | no       | —                                                            |
| `args`          | `map?`                                | no       | Strict dictionary; values are JSON, never executed here      |
| `dependencies`  | `[TaskRef]?`                          | no       | Plain list, whole value                                      |
| `with`          | `[TaskRef]?`                          | no       | Plain list, whole value                                      |
| `description`   | `string?`                             | no       | —                                                            |
| `enabled`       | `bool \| expression`                  | no       | Typed `TeraExprBoolean`; selected execution only             |
| `interactive`   | `bool?`                               | no       | —                                                            |
| `persistent`    | `bool?`                               | no       | —                                                            |
| `extends`       | `[LocalTaskName]?`                    | no       | Same activation, post-composition resolution                  |
| `env.vars`      | `{NAME: string}?`                     | no       | Literal                                                       |
| `cache`         | `CacheContribution?`                  | no       | Presence preserved                                            |
| `meta`          | `map?`                                | no       | Typed dictionary                                               |
| `output_logs`   | `OutputLogs?`                         | no       | Display-only                                                   |
| `retry`         | `Retry?`                              | no       | Canonical nested retry object                                  |

`env: null` clears the whole task env; `env: {vars: null}` clears only `vars`.

`enabled` is distinct from `cache.enabled` and never runs during discovery.
`base`/`extends` keep the ordinary declaration-local template and same-activation
inheritance rules; templates get neither executable nodes nor automatic aliases.
`extends: []` is rejected as `invalid_output`; an empty template list is not a
meaningful clear and would trip the R10 contributor guard. There is no plugin
`inherit` field, no alias entry and no cross-activation task merge. Task `redact`,
aliases, host/security fields and task `cache.remote` remain excluded.
Plugin-origin `env.vars` and other string data stay literal through
composition and inheritance
([§6.3](../006.03-data-boundary-and-literal-values.md#literal-inferred-values-and-downstream-interpretation)).

The old `max_retries` and `retry_interval` task fields are removed:

```yaml
Retry:
    max_retries: u8?
    strategy: fixed | linear | exponential?
    base: duration?
    max_delay: duration?
    jitter: none | full | equal?
    step: duration?
    factor: number?
```

Every retry field is optional. Omitted fields stay absent until host defaults
apply; a plugin does not bake defaults into its output.

### `OutputLogs`

Plugin output accepts only the split form. `all | failed | never` is a user-config
convenience, not plugin wire:

| Form                                                                 | Meaning                       |
| -------------------------------------------------------------------- | ----------------------------- |
| `{new?: all\|failed\|never\|null, cached?: all\|failed\|never\|null}` | Per-facet display behavior    |

An omitted facet stays absent; an explicit `null` clears only that facet. Across
plugin contributions, a later plugin's present `output_logs` object replaces the
earlier whole object; facets are not merged between plugins, and an omitted/`null`
facet targets the lower host/applied layer.

`failed` is the default. It is ordinary display behavior, not a security grant, and
task/project `output_logs` is not excluded from plugin output merely because it is
display-only ([§6.4](../006.04-hook-and-claim-schemas.md#projectcontribution)).
Lowering produces the host split output-log layer.

### `Command`

A command is tagged, because a shell string and an argv plan are different values:

```yaml
Command:
    - { kind: argv, argv: [Operand] }
    - { kind: shell, shell: string }

Operand:
    - { literal: string }
    - { expr: string }
```

| Operand            | Meaning                                                                 |
| ------------------ | ----------------------------------------------------------------------- |
| `{literal: string}`| Bytes carried unchanged: no Tera validation/rendering, no environment expansion, no shell splitting |
| `{expr: string}`   | An authored-style expression with the ordinary selected-execution semantics |

Ecosystem-derived values (script names, package names, manifest paths) always use
`literal`. Lowering maps `argv` to `CommandConfig::Operands` and `shell` to
`CommandConfig::Shell`. The remaining §6.3 work is the `expr` binding prototype and
golden tests, not the wire spelling. The WIT spelling is
[P13.1](#deferred-and-not-decided-here)'s artifact; P13 must preserve the
per-operand literal/expression distinction through template and environment
processing, cache round trips and hashing.

### `RootRef` and `TaskRef`

```yaml
RootRef: { project_root: WorkspacePath }

TaskRef: # never selects another activation or a public alias
    - { kind: own, task: LocalTaskName }
    - { kind: upstream, task: LocalTaskName }
    - { kind: project_root, project_root: WorkspacePath, task: LocalTaskName }
```

`TaskRef` has no `plugin` field in plugin output; the host binds every reference to
the emitting activation.

## Claims

A claim is a typed, evidence-derived assertion published about a root. The host
records the publisher `(activation, assigned root)` and the tracked inputs it read;
plugins cannot set or forge them. Described roots need not be candidate roots and
are never proof of a runnable project or a valid dependency target. Exact duplicates
from one publisher coalesce; distinct payloads with the same key stay distinct
unless a conflict rule says otherwise. Publishing is bounded by
`max_claims_per_root`, `max_claim_bytes` and the aggregate claim count, before
coalescing and again after.

### `Claim` union

`Claim` is one tagged record whose `type` field is the discriminator. v0 defines
exactly these three variants and no others:

| `type` (discriminator)  | Payload fields                                                                | Detail     |
| ----------------------- | ----------------------------------------------------------------------------- | ---------- |
| `package-identity`      | `package_system`, `name`, `project_root`, `version?`                           | [below](#package-identity) |
| `workspace-membership`  | `package_system`, `workspace_root`, `member_root`                              | [below](#workspace-membership) |
| `package-dependency`    | `package_system`, `source_root`, `dependency_name`, `requested`, `resolution`   | [below](#package-dependency) |

The union is closed. An unknown or missing `type`, a payload field belonging to a
different variant, or a `type` outside the negotiated module's claim vocabulary
is `invalid_output`. An emitted claim type outside the module's declared
`publishes` list is also `invalid_output`; `publishes` is the output allowlist and
the self-view vocabulary. `type` is the only variant selector: there is no `schema`,
`data`, `payload` or opaque `document` field, and no author-registered claim type.
The per-system table for `requested.source`
([Per-system source kinds](#per-system-source-kinds)) governs a nested
descriptor, not a claim variant. `claims: [Claim]` in an `infer-projects` result and
every `items[].claim` in a claim query use exactly this union.

### `package-identity`

| Field            | Type             | Required | Bounds                                    |
| ---------------- | ---------------- | -------- | ----------------------------------------- |
| `package_system` | `PackageSystem`  | yes      | Core `npm`/`cargo` or a namespaced extension; bounded by `max_package_system_bytes` |
| `name`           | string           | yes      | ≤ `max_package_name_bytes`; ecosystem name |
| `project_root`   | `WorkspacePath`  | yes      | Described root                             |
| `version`        | string           | no       | Only if known from tracked inputs; ≤ `max_version_bytes` |

Conflict: one publisher cannot publish two `package-identity` claims with the same
`(package_system, project_root)` and a different `name` or `version`. The same
`(package_system, name)` at different roots is valid and returned as an ambiguous
match. `package_system` may be an extension:

```yaml
type: package-identity
package_system: "@acme/python"
name: "acme-web"
project_root: packages/web
version: "2.4.0"
```

### `workspace-membership`

One relationship per claim, keyed by the full triple
`(package_system, workspace_root, member_root)`; `.` denotes the workspace root;
`member_root` may equal `workspace_root`. Membership never creates a project, edge
or write authority.

### `package-dependency`

| Field             | Type                            | Required | Notes                                        |
| ----------------- | ------------------------------- | -------- | -------------------------------------------- |
| `package_system`  | `PackageSystem`                 | yes      | Core or namespaced extension                  |
| `source_root`     | `WorkspacePath`                 | yes      | Root whose declaration is described          |
| `dependency_name` | string                          | yes      | Declared name, including an alias            |
| `requested`       | `{package_name?, version?, source?}` | yes | `version`, `source` or both; `{}` when neither |
| `resolution`      | tagged, see below               | yes      | Consistency enforced at every boundary        |

```yaml
requested:
    package_name?: string   # actual target package when the declaration uses an alias
    version?: string        # ecosystem requirement text, never parsed by the host
    source?: SourceDescriptor
resolution:
    - { kind: workspace, project_root: WorkspacePath }
    - { kind: external }
    - { kind: unresolved, reason?: string }   # reason ≤ max_notice_bytes
```

`SourceDescriptor` variants: `{kind: registry, registry?: string}`,
`{kind: path, base: WorkspacePath, path: DeclaredRelativePath}`,
`{kind: workspace}`,
`{kind: git, url, rev?, branch?, tag?, subdir?: DeclaredRelativePath}`.

Validity: at most one of `rev`/`branch`/`tag`; `resolution.kind: workspace` requires
`project_root` established from tracked evidence; `external` and `unresolved` carry
none. For `kind: path`, `base` is the workspace-relative directory of the manifest
that declared the path (not necessarily `source_root`). `path: ../shared` stays
relative metadata and is never copied into `resolution.project_root`. A Git
`subdir` is repository-relative metadata, not a local workspace path. No
usage/optional/condition fields exist in v0; adapters keep that classification
privately.

### Per-system source kinds

**(P01 shape).** The host rejects a combination the emitting system does not declare. This table is
the adapter-level answer §6.4 requires; extend it additively when an adapter gains a
form. It covers the core systems only. Extension systems are opaque: the host
validates the closed `SourceDescriptor` shape but not ecosystem-specific
combinations; the producing plugin owns that policy.

| `source.kind` | `npm`                                                     | `cargo`                                                    |
| ------------- | --------------------------------------------------------- | ---------------------------------------------------------- |
| `registry`    | accepted; `registry` optional (named registry)            | accepted                                                   |
| `path`        | accepted for `file:`/`link:` declarations; `base` is the declaring package root | accepted; `version` may coexist with `path` |
| `workspace`   | accepted when lockfile/workspace evidence links the name to a local package | accepted only for `workspace = true` inheritance resolved through tracked workspace evidence |
| `git`         | accepted; `url` plus at most one of `rev`/`branch`/`tag`; `subdir` allowed | accepted; `url` plus at most one of `rev`/`branch`/`tag`; `subdir` is not produced by Cargo declarations |

Rejection of an undeclared combination is `invalid_output`. None of these
descriptors causes a fetch, install, execution or module resolution.

## Claim and catalog queries

Queries are bounded host calls over a frozen snapshot, authorized by the consumer's
bindings, each slot's resolved `read` grant and declared claim types. A bulk call
validates authorization and the whole request before serving pages, so a denied
later query cannot leak earlier partial results.

```yaml
claims.query: # bulk: up to max_queries_per_call
    queries:
        - type: package-identity
          scope: { kind: slot, slot: javascript }   # or {kind: self}, {kind: all}
          where: { name: "@company/shared" }        # exact-match selectors only
          page: { limit: <=max_page_size, cursor?: Cursor }
result:
    results: # same order as queries
        - items:
              - publisher:
                    view: { kind: slot, slot: javascript }  # or {kind: self}
                    root: packages/shared                   # assigned publishing root
                claim: Claim
          next?: Cursor
```

| Claim type             | Allowed `where` selectors (optional, exact, ANDed)                                              |
| ---------------------- | ----------------------------------------------------------------------------------------------- |
| `package-identity`     | `package_system`, `name`, `project_root`                                                         |
| `workspace-membership` | `package_system`, `workspace_root`, `member_root`                                                |
| `package-dependency`   | `package_system`, `source_root`, `dependency_name`, `resolution.kind`, `resolution.project_root` |

Classification of a request, in this order (§6.4):

1. Unsupported type/selector vocabulary, a malformed id, or an unknown bare
   `package_system`, malformed scope, a selector/kind conflict
   or an out-of-range page limit → `invalid_query`.
2. A cursor whose bound activation, stage, API/mapping, snapshot, grant set
   (including each slot's resolved `read` pair and the per-view/self package-system sets (and their union for `all`)), normalized query or page limit
   differs → `invalid_cursor`.
3. A supported but undeclared type, a package system outside the applicable view
   on an explicit selector (self: `publishes`; slot: `consumes` ∩ producer
   `publishes`), an unbound
   slot, a slot whose resolved
   `read.claims` is false, `all` with no authorized `(view, system)` pair, or an explicit subject outside
   the authorized view → `claim_access_denied`. `all` does not fail merely because
   a producer publishes other systems; it filters each row to its own authorized
   self or slot view.
4. Otherwise success; a declared authorized view with zero matching rows is a
   successful empty page.

An omitted `scope` means `{kind: all}`: the union of permitted self and
claim-granted bound-producer views for that type and stage. Self reads require a
type the activation declared in `publishes`. Denial never becomes an empty result.

Ownership and ordering:

- Returned ownership is `(producer activation, assigned publishing root)`.
  `publisher.view` names the producer via `self` or a bound slot, not a host
  identifier.
- Multiple slots bound to one producer do not duplicate a claim in an `all` query:
  render via `self` if applicable, otherwise the smallest slot authorized for the
  row's claim type and package system, in UTF-8 byte order. An explicitly slot-scoped query uses that slot.
- Exact duplicates from the same owner occur once. Conflicting package identities
  from one owner fail inference rather than selecting a winner.
- Order by the type's typed payload tuple, then view (`self` before slots, slots in
  UTF-8 byte order), then publishing root.

Payload sort tuples (lexicographic; strings by UTF-8 bytes; absent optional values
before present ones; no case folding):

| Type                   | Tuple                                                                   |
| ---------------------- | ----------------------------------------------------------------------- |
| `package-identity`     | `(package_system, project_root, name, version?)`                        |
| `workspace-membership` | `(package_system, workspace_root, member_root)`                         |
| `package-dependency`   | `(package_system, source_root, dependency_name, requested, resolution)` |

Nested order: `(package_name?, version?, source?)`; source variants sort
`registry`, `path`, `workspace`, `git`, then their listed field order; resolution
variants sort `workspace`, `external`, `unresolved`, then `project_root`, none, or
`reason?`. These are deterministic ordering rules, not selection precedence.

`catalog.roots`:

```yaml
catalog.roots:
    page: { limit, cursor? }
result:
    items:
        - root: ProjectRootId
          explicit: none | project | base
          inference_mode: extend | replace
          approved_candidate: bool
          accepted_by_self: bool
    next?: Cursor
```

The catalog is a frozen view of selected candidate and explicit roots, including
declined, aggregate, replacement and base roots with their actual status. It carries
no ecosystem claims. `approved_candidate` means at least one selected enabled-plugin
marker at that root — not marker ownership for every activation, and not a
requirement for an explicit-only project. Return roots in normalized UTF-8 byte
order. Neither a catalog row nor another activation's acceptance grants
participation or proves final runnability.

### Paging

- Each page has `1 <= limit <= max_page_size`; zero is `invalid_query`.
- The host may pack fewer than `limit` whole items to fit the page-byte cap, but a
  non-final page must make progress and return `next`.
- One item that cannot fit is a typed size-limit error (`limit_exceeded`), never an
  endless empty page or a partial claim.
- Return `next` iff further authorized results remain — never a silent prefix and
  never a total count over denied data.
- Exhausting aggregate query-work or returned-byte budgets is an error, not
  successful truncation.
- Cursor validation binds activation, stage, negotiated API/mapping, frozen
  snapshot identity, effective grant set, normalized type/scope/selectors, page
  limit and next position. A stale or foreign cursor, changed query or changed limit
  is `invalid_cursor`. A new invocation receives fresh handles even for an
  equivalent snapshot; persistent cache dependencies use the semantic view
  fingerprint, never token bytes.

## Errors

`ProjectDiscoveryError` has `kind`, a bounded `message`, optional typed
`root`/`path` and kind-specific detail. The host maps it into the shared diagnostic
envelope with activation, hook and root provenance.

| Kind                                                     | Origin | Meaning                                                                    |
| -------------------------------------------------------- | ------ | -------------------------------------------------------------------------- |
| `malformed_input`                                        | plugin | A tracked input is syntactically invalid                                   |
| `unsupported_input`                                      | plugin | A relevant input format or version is unsupported                          |
| `contradictory_evidence`                                 | plugin | Supported evidence disagrees about a relevant resolution                   |
| `ambiguous_evidence`                                     | plugin | Evidence needed for correctness is ambiguous with no policy to choose      |
| `internal`                                               | plugin | An unexpected plugin failure                                               |
| `claim_access_denied`, `read_denied`, `invalid_cursor`   | host   | Authorization or paging failures                                          |
| `input_unavailable`                                      | host   | Unreadable/non-regular input or other I/O failure; never an expected miss  |
| `invalid_query`                                          | host   | Malformed type/scope/selectors, unsupported vocabulary or page arguments   |
| `invalid_prior_contribution`                             | host   | A bound producer's stored contribution is invalid for this consumer's view |
| `limit_exceeded`                                         | host   | A finite budget was exhausted (reports which limit)                        |
| `invalid_output`                                         | host   | The response violated this schema, coverage or ownership rules             |
| `timeout`, `cancelled`                                   | host   | Deadline or cancellation                                                   |

A host limit failure carries a machine-readable limit id, scope, unit and
configured/observed values with checked counters; the host owns those facts. Only an
attributable host **aggregate transport-size overflow** may trigger §8.1's
deterministic split. A guest-provided kind or message cannot request a retry, widen
budgets or forge host provenance. Failures abort the attempt/stage and never become
empty success; failed attempts publish nothing.

### Error record and detail

| Field     | Type                                  | Required | Owner  | Notes                                                                                     |
| --------- | ------------------------------------- | -------- | ------ | ----------------------------------------------------------------------------------------- |
| `kind`    | the enum above                        | yes      | both   | A plugin may return only the five plugin-origin kinds; the host emits the rest and rejects a forged host kind |
| `message` | string                                | yes      | both   | Bounded and redacted by the shared diagnostic envelope; a plugin message is informational only |
| `root`    | `ProjectRootId?`                      | no       | plugin | Must be an assigned root when the error is attributable to one                             |
| `path`    | `WorkspacePath?`                      | no       | plugin | Normalized identity; never an absolute or native path                                      |
| `detail`  | kind-specific record                  | no       | host   | Guest-supplied detail is discarded; the host attaches its own facts                        |
| `format`  | string?                               | no       | plugin | Informational only, permitted on a plugin-origin `malformed_input`/`unsupported_input`; never a classification |
| `version` | string?                               | no       | plugin | Informational only, same rule; the host may echo it and never trusts it                    |

`limit_exceeded` detail is host-owned and never guest input:

| Field        | Type                                              | Required | Meaning                                        |
| ------------ | ------------------------------------------------- | -------- | ---------------------------------------------- |
| `limit`      | string                                            | yes      | The named limit id from [Limits](#limits), e.g. `max_read_bytes` |
| `scope`      | `root` \| `transport` \| `activation` \| `command` | yes      | What the limit bounds                          |
| `unit`       | `bytes` \| `count` \| `duration` \| `units`        | yes      | The counter unit                               |
| `configured` | u64                                               | yes      | The effective ceiling                          |
| `observed`   | u64                                               | yes      | The checked value at failure                   |
| `attempt`    | u8?                                               | no       | Physical attempt index when the limit is per-attempt |

Other host-owned kinds carry no guest-settable counters: `invalid_query` and
`invalid_cursor` may name the failing `query_index` or cursor position;
`claim_access_denied` and `read_denied` name the denied subject; `input_unavailable`
names the `path` and the I/O class; `timeout` and `cancelled` name the deadline that
fired. A plugin-origin error may set only the top-level `format`/`version`
informational fields (for `malformed_input`/`unsupported_input`) or nothing at all;
it never populates `detail`. The host validates a plugin's `kind` against its own
observation and never lets a plugin set `limit`, counters, `scope`, provenance or a
split classification.

## Per-root disposition and admission timing

Track participation per activation/module/root, independently of whether another
plugin or an explicit file produces a project at the same root.

| Per-activation/root outcome                              | Effect                                                                    |
| -------------------------------------------------------- | ------------------------------------------------------------------------- |
| Filter declines                                          | No inference or resolution for this activation/root                        |
| Filter omitted                                           | Keep eligible host-approved candidates                                     |
| Inference accepts                                        | Eligible for this activation's registered resolution hook                  |
| Inference declines                                       | No resolution; cannot smuggle project fragments or edges through the decline |
| Inference omitted (hook not declared)                    | No implicit acceptance or resolution eligibility                            |
| All inference participants decline; no explicit project  | No project is created                                                      |
| Explicit project exists                                  | Its runnable status follows explicit composition/base rules independently  |

Every scheduled root-oriented invocation requires **exactly one result per assigned
root**. Missing, duplicate and unassigned-root results fail the stage. An accepted
result may carry an empty project, still subject to final composition. Results are a
list precisely so duplicate roots cannot be collapsed by a map before validation.

## Resolution-only participation

A plugin that only implements `resolve-dependencies` declares it explicitly;
omitting `infer-projects` does not imply it.

```yaml
modules:
    project_discovery:
        api: ">=0.1.0, <0.2.0"
        hooks: [resolve-dependencies]
        participation:
            mode: resolution-only
            roots: all-approved   # or marked; explicit selection, not a read grant
```

Validated at load: `mode: resolution-only` requires `resolve-dependencies` and
forbids `infer-projects`; `roots` is required in that mode and is a closed enum of
`all-approved` and `marked`. Absent `participation` means ordinary inference.
Omitted hooks, static markers or queries are not an alternate participation mode.

Admission and filtering, in order:

1. **Preliminary root set.** Before any inference, form it from selected explicit
   files and selected marker candidates in the shared walk. For `marked`, intersect
   with this activation's selected marker hits (an adjacent ignored/excluded marker
   does not count). For `all-approved`, use the preliminary set without requiring a
   marker from this activation. Neither mode enrolls arbitrary paths.
2. **Root-local exclusions, then this activation's filter.** Apply `base`,
   `replace` and plugin-allowlist exclusions, then invoke the optional filter over
   the remaining preliminary roots with the authorized index and no file-content or
   producer-inference access. A decline is binding for the pass; an omitted filter
   keeps the remaining set. Filter state belongs to that activation/root and creates
   no project.
3. **Existence intersection.** After complete inference, intersect the kept set with
   roots established explicitly or accepted by at least one inference activation. An
   all-declined root without an explicit project drops out even if claims or filter
   state exist. Exclusions and filter dispositions are preserved; no new
   post-inference filter runs and no declined root is revived.
4. **Assignment.** Assign the resulting source roots to resolution batches. The hook
   may update only its own state and emit edges from those sources; it cannot create
   projects, alter another activation's state, read manifests during resolution or
   bypass final runnable-source/target validation.

Claim-query grants still require bound producers and declared types in either mode.
`all-approved` is source selection, not workspace-wide claim authority.

## Producer/view negotiation

Restated from [§14.2](../014.00-versioning-compatibility-and-migrations.md#142-negotiation):

- Resolve requirements from the static manifest before any hook runs.
- Select versions **jointly**, across the session's bound activations, constrained
  by every producer/consumer binding and by the host's claim-compatibility mappings
  before applying the priority rule.
- Enumerating candidates:

```text
candidates = {
    (envelope, api, features, versions_per_activation)
    for envelope in host.supported_envelopes     # every implemented version
    for api in host.supported_discovery_apis
    for features in host.supported_feature_sets
    if envelope satisfies every activation's protocol range
    if api satisfies every activation's module range
    if every required feature of every activation is present
    if every consumed/published claim pair has a host compatibility mapping
    if every bound producer/consumer pair agrees on (api, features)
    if every selected module is compatible with (envelope, api)
}
```

- Priority: highest envelope first; among those, highest discovery API; then
  module versions in manifest declaration order; final tie-break is the
  lexicographically smallest version tuple in stable activation-id order.
- If the highest envelope admits no compatible module set, fall back to the next
  envelope that does (for example envelope 1 when only it supports a required
  module) rather than failing while a valid combination exists.
- A host advertises only versions it implements natively or through tested
  compatibility adapters. No silent downgrade that drops required behavior.
- Return the negotiated versions/features in the invocation context, expose them in
  inspection, bind them to the session and include them in cache identity. Never
  renegotiate halfway through a session.
- A required module without a supported intersection fails with plugin identity,
  requested range/features, host support and an upgrade hint. Optional modules
  may be skipped with a notice.

Within a negotiated version, unknown hooks and invalid payload fields stay strict
errors; new features are negotiated, not smuggled through permissive parsing.

## Limits

Every limit below is host-owned, finite and not raisable by a plugin. P15
calibrated the defaults: the selected values, the evidence and every deviation from
§8.4 are in [Budgets](budgets.md#calibrated-values-p15). The names, units and scopes
are fixed here. A host must not read an unset limit as unlimited or as zero, and every
limit has a calibrated finite value. Some limits keep their pre-calibration value
because the headroom rule would raise them; these are recorded as owner decisions
in [Budgets](budgets.md#owner-decisions-recorded). Restarts stay off unless
enabled: `max_restarts_per_command` defaults to `0` (§8.1, P01.5).

| Limit                           | Unit        | Scope                          | Source                       |
| ------------------------------- | ----------- | ------------------------------ | ---------------------------- |
| `max_path_bytes`                | bytes       | `WorkspacePath` value          | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_manifest_bytes`            | bytes       | one plugin manifest            | P09 shape                    |
| `max_task_name_bytes`           | bytes       | `LocalTaskName`                | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_state_bytes`               | bytes       | one `StateValue`               | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_notice_bytes`              | bytes       | one `Notice.message`           | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_notices_per_response`      | count       | one hook response              | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_claims_per_root`           | count       | published claims per root      | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_claim_bytes`               | bytes       | one claim payload              | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_claims_total`              | count       | aggregate accepted claims      | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) (aggregate claim count) |
| `max_package_name_bytes`        | bytes       | `package-identity.name`        | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_package_system_bytes`      | bytes       | one `package_system` value     | [Package systems](#package-systems) |
| `max_version_bytes`             | bytes       | `package-identity.version`     | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_queries_per_call`          | count       | one bulk query call            | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_page_size`                 | count       | one page                       | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) |
| `max_page_bytes`                | bytes       | one page's returned items      | [§6.4](../006.04-hook-and-claim-schemas.md#64-hook-claim-and-query-schemas-project_discovery-v0) (page-byte cap) |
| `max_prior_contributions_per_root` | count    | one root's prior-contribution view | R11 shape |
| `max_prior_contribution_bytes`  | bytes       | one prior producer contribution | R11 shape |
| `max_index_entries`             | count       | one index page                 | P01 shape                    |
| `max_index_depth`               | segments    | one index query                | P01 shape                    |
| `max_observe_projects`          | count       | one observe query              | P01 shape                    |
| `max_observe_tasks`             | count       | one observed project           | P01 shape                    |
| `max_inspection_entries`        | count       | one observe result             | P01 shape                    |
| `max_inspection_bytes`          | bytes       | one inspection value           | P01 shape                    |
| `max_output_bytes`              | bytes       | one batch's hook output        | [§8.4](../008.03-tier-specific-enforcement.md#84-tier-specific-enforcement) (P01 id) |
| `max_read_bytes`                | bytes       | one batch's host-read bytes    | [§8.4](../008.03-tier-specific-enforcement.md#84-tier-specific-enforcement) (P01 id) |
| `max_runtime_memory_bytes`      | bytes       | resident runtime-managed memory| [§8.4](../008.03-tier-specific-enforcement.md#84-tier-specific-enforcement) (P01 id) |
| `hook_batch_deadline`           | duration    | one physical attempt           | [§8.4](../008.03-tier-specific-enforcement.md#84-tier-specific-enforcement) (P01 id) |
| `inference_command_deadline`    | duration    | one command's inference        | [§8.4](../008.03-tier-specific-enforcement.md#84-tier-specific-enforcement) (P01 id) |
| `max_hook_attempts`             | count       | one command, across batches, splits and restarts | [§8.1](../008.00-performance-and-shared-safeguards.md#81-shared-safeguards) (P01 id) |
| `max_split_depth`               | levels      | one batch's split tree         | [§8.1](../008.00-performance-and-shared-safeguards.md#81-shared-safeguards) (P01 id) |
| `max_restarts_per_command`      | count       | whole pass, only if enabled    | [§8.1](../008.00-performance-and-shared-safeguards.md#81-shared-safeguards), [P01.5](../implementation/plugins/P01.5-budget-accounting.md) |

The host enforces each before admitting work, buffering or decoding data, or
committing accepted counts. Resource exhaustion is fatal, not a cache miss.

## Paths

Three distinct validated types, never interchangeable:

| Type                    | Grammar                                                                                       |
| ----------------------- | --------------------------------------------------------------------------------------------- |
| `WorkspacePath`         | Normalized, `/`-separated, workspace-relative; `.` is the root; no leading `/`, no drive/scheme, no empty/`.`/`..` segment, no trailing `/`, no NUL, no `\`; bounded by `max_path_bytes`; compared byte-for-byte |
| `DeclaredRelativePath`  | Relative metadata against an explicit declaration base; redundant separators and `.` segments removed, `..` retained without cancellation; no drive/prefix, leading `/`, NUL or `\` |
| `PathPattern`           | Rooted include/exclude glob; syntax and escaping preserved; never canonicalized as a path and never expanded during decoding |

`ProjectRootId` is a `WorkspacePath`; eligibility is a separate host-validated
property. `ArtifactRelativePath` is bounded to an acquired artifact directory.
`InputPath` is a rooted `@project/...` or `@workspace/...` address with a normalized
relative suffix; `@project` uses the assigned source root; resolve and authorize it
before access.

Normalization is idempotent. Wire, native and cache boundaries reject
non-normalized concrete identities instead of repairing them. An edge target may be
a well-formed identity before it exists; existence is checked only after
composition. Path parsing and normalization grant no I/O authority; containment is a
separate access-time obligation ([Permissions](permissions.md)).

## Conformance cases

The §6.4 cases H01-H25 are conformance fixtures under [`fixtures/h/`](fixtures/h/).
Each fixture names one `check` kind; the harness computes the mechanical ones and
records the rest as exact classified expectations:

| Mechanically executed (`executable: true`) | Documented only (`executable: false`) |
| ------------------------------------------ | ------------------------------------ |
| H01, H02, H03 (outcome tags); H04 (root coverage); H05, H06 (paths); H07 (declaration-relative); H08, H23 (closed records and duplicates); H09 (self-view isolation); H10, H11, H12, H18, H21 (query/cursor classification); H13, H14 (ownership, duplicates, ordering); H19, H20 (tracked reads); H22 (split classification); H24 (paging arithmetic); H25 (package-system grammar) | H15, H16, H17 (admission/filter timing) |

H15-H17 stay documented because executing them would mean implementing the host's
admission and filter timing; their fixtures state the exact expected classification
and are the audit target for P06. §18.1's "no new open decisions" rule is a reviewer
checklist item, not a validator rule.

## Deferred and not decided here

| Item                                        | Owner | Why it is not closed here                                             |
| ------------------------------------------- | ----- | --------------------------------------------------------------------- |
| WIT package spelling of these shapes        | P13.1 | The external binding is an implementation artifact ([§10](../010.00-implementation-and-rollout.md#10-implementation-and-rollout), [§14.3](../014.00-versioning-compatibility-and-migrations.md#143-external-protocol-versus-rust-sdk)) |
| Owner decisions on limits P15 left unchanged | Owner | Listed in [Budgets](budgets.md#owner-decisions-recorded); calibrated defaults are published there |
| `expr` operand binding prototype and golden tests | §6.3 | The wire spelling is fixed here (`{kind: argv\|shell}`, `{literal}\|{expr}`); the binding implementation is not |

Everything else §6.4 listed as remaining — field tables, limits, error taxonomy,
per-root disposition, resolution-only spelling, producer/view negotiation, claim
ownership/duplicates, bounded paging, per-system source kinds, the index and
final-project payloads, and the canonical plugin shapes — is specified above.

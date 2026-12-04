# R11: plugin modules and canonical contributions

Status: implemented in P02.1 and P03.2 ([#233](https://github.com/omni-oss/omni/pull/233)); the P03.3 observe DTOs are implemented in [#235](https://github.com/omni-oss/omni/pull/235) (open, not merged), and P04.2 lowering/P06 host enforcement remain.

Related: [P02](../plugins/P02-plugin-configuration-crate.md),
[P03](../plugins/P03-plugin-contract-crate.md),
[R09](R09-task-merge-simplification.md), [R10](R10-presence-aware-layer-fields.md).

## Why

P02 and P03 were written before R09/R10 settled host task merging and
presence-aware layers. They still use three shapes that no longer fit:

- plugin "capabilities" share a name with the security capability subsystem;
- module settings are split between the manifest and the activation, with
  top-level `discovery` and `inference_dependencies`;
- plugin contributions carry host merge syntax (`append`, `merge`) and the old
  task retry fields, although plugin composition is whole-value and the host
  merge runs later on a single lowered `ProjectLayer`.

This package fixes the vocabulary and the plugin-side shapes. It does not change
R09/R10 host merge, and it does not add a reconciler.

## Vocabulary

| Old | New |
| --- | --- |
| plugin capability | plugin module |
| `PluginManifest.capabilities` | `PluginManifest.modules` |
| `PluginCapability` | `PluginModule` |
| `CapabilityId` | `ModuleId` |
| `CapabilityRequirement` | `ModuleRequirement` |
| `NegotiatedCapability` | `NegotiatedModule` |
| `HostSupport.capabilities` | `HostSupport.modules` |
| `Envelope.capability` | `Envelope.module` |
| `CapabilityRegistry` | `ModuleRegistry` |
| `ProjectDiscoveryCapabilityError` | `ProjectDiscoveryError` |
| `infer-roots` hook | `infer-projects` hook |
| `inference_dependencies` | `dependencies` |
| `inference_bindings` | `dependency_bindings` |
| `InferenceDependency` | `ModuleDependency` |
| `InferenceDependencyError` | `ModuleDependencyError` |

`omni_capabilities`, `omni_capability_enforcement` and security capability
vocabulary are untouched. "Capability" now means only the security subsystem.
"Module" in this contract means a plugin protocol module; say "Wasm module" or
"runtime module" when referring to the executable unit.

`infer-roots` is renamed to `infer-projects` because it does more than locate roots: it accepts or
declines an assigned root and returns that root's project contribution. Root
selection remains `filter-candidates`.

The module name stays `project_discovery` in prose and on the wire. It is a
closed, snake_case identifier, not a kebab-case tag.

## Module declarations

A plugin has at most one entry per module type. That uniqueness is structural:
`modules` is a closed struct, not a list and not a tagged enum.

```rust
pub struct PluginModules {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_discovery: Option<ProjectDiscoveryModule>,
}
```

```yaml
name: "@acme/frontend"
version: "1.2.0"
protocol: ">=0.1.0, <0.2.0"
runtime: native
entry: "./plugin"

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
      publishes: [npm, cargo, "@acme/frontend:python"]
      consumes: [npm, cargo, "@acme/frontend:python"]
    discovery:
      markers: [package.json, tsconfig.json]
      inputs:
        include: ["@project/src/**/*.ts"]
        exclude: ["@project/dist/**"]
    dependencies:
      javascript:
        plugin: "@omni/javascript"
        read:
          claims: true
          contributions: true
```

The activation mirrors the module key:

```yaml
plugins:
  - id: frontend
    source: local
    path: ./plugins/frontend
    enabled: true
    modules:
      project_discovery:
        options: {}
        apply:
          - ./configs/frontend.omni.yaml
        defaults:
          tasks:
            cache:
              enabled: true
        dependency_bindings:
          javascript: frontend-a
```

Rules:

- Top-level manifest fields are identity, artifact and the closed `modules` map:
  `name`, `version`, `protocol`, `runtime`, `entry`, `modules`.
- `claims`, `package_systems`, `discovery` and module dependencies live inside the
  module entry.
- Top-level activation fields are identity, source and source-specific locator
  fields: `id`, `source`, `path`/`uri`, `name` (builtin locator), `rev`,
  `subdir`, `enabled`, `modules`. §5/P02 own the exact activation schema.
- `options`, `apply`, `defaults`, `dependency_bindings` live inside the
  activation's module entry.
- The activation `modules` map is a closed struct too: an unknown module key is a
  load error. There is no open module registry in the contract.
- `PluginModuleType` remains a closed enum for host support, envelope `module`,
  registry dispatch, negotiation keys and diagnostics. It serializes as
  `project_discovery`, matching the struct key.
- Adding a module is an enum variant plus a struct field, not an untyped map
  entry.

## Dependency read grants

A dependency slot names a producer and what the consumer may read from it.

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

```rust
#[serde(untagged)]
pub enum DependencyRead {
    All(DependencyReadKind),
    Detailed(DependencyReadDetail),
}

#[serde(rename_all = "snake_case")]
pub enum DependencyReadKind {
    All,
}

#[serde(deny_unknown_fields)]
pub struct DependencyReadDetail {
    #[serde(default)]
    pub claims: bool,
    #[serde(default)]
    pub contributions: bool,
}
```

Resolved meaning:

| Written | Claims | Contributions | Valid |
| --- | --- | --- | --- |
| omitted | yes | no | yes |
| `read: {}` | no | no | no |
| `read: { claims: true }` | yes | no | yes |
| `read: { contributions: true }` | no | yes | yes |
| `read: { claims: true, contributions: true }` | yes | yes | yes |
| `read: all` | yes | yes | yes |

- The detailed object defaults both fields to `false`, so it is explicit and
  default-deny.
- Omitting `read` keeps the pre-R11 behaviour: claims only. This is a field
  default, not the object default. `read: null` is rejected; omit the field.
- An explicit all-false object is rejected. An ordering-only dependency is not a
  v0 use case: a dependency exists to grant a read, and a producer that only needs
  to run first is not a plugin-visible read. Remove the dependency or grant one of
  the two.
- `claims` is the right to issue `ClaimQuery` views scoped to this slot.
- `contributions` is the right to receive the bound producer's read-only project
  contribution while inferring (below).
- `contributions: true` requires the consumer module to declare `infer-projects`
  and the producer module to produce contributions. A `resolution-only`
  participation cannot request it.
- The resolved `(claims, contributions)` pair is part of the inference cache
  identity. `read: all` and the equivalent detailed object are the same identity.
- Reads are still bounded per claim kind, slot, subject, page and budget. The
  grant does not expose files, state or arbitrary producer data.

## Package systems

`PackageSystem` identifies the package identity and dependency model, not a
package manager, registry or manifest format. `npm` covers npm/Yarn/pnpm/Bun;
`cargo` covers Cargo packages and workspaces.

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

`PackageSystemCore` is the closed, host-interpreted set. `ExtensionPackageSystem`
is a validated namespaced id:

```text
@scope/name
@scope/name:system
```

The owner is the full id when there is no `:system` suffix, or the id up to the
single `:` that introduces it. So only `@acme/tooling` may publish
`@acme/tooling:python`; `::`-composed names are not valid canonical plugin names
and cannot own an extension. A bare unknown id (`python`) is rejected. `PackageSystemId`
is the validated manifest-side string; `omni_plugin` converts it to the enum.
`PackageSystem` loses `Copy`, keeps `Clone`; `Ord` is by `as_str()` UTF-8 bytes.

A module declares the systems it publishes and consumes:

```yaml
package_systems:
  publishes: [npm, cargo, "@acme/frontend:python"]
  consumes: [npm, cargo, "@acme/frontend:python"]
```

- Omitted `package_systems`, or an empty object, means no systems; `null` and null `publishes`/`consumes` are rejected; core systems are not implicit.
- Output: the system must be in `publishes`; an extension must be owned by the
  emitting plugin's canonical manifest name; otherwise `invalid_output`.
- A view is authorized per `(claim type, package system)` pair. Self uses the
  activation's `publishes` (`consumes` not required); a slot uses the consumer's
  `consumes` ∩ the bound producer's `publishes`, and an empty intersection
  contributes no view. An explicit self or slot selector outside its view is
  `claim_access_denied`. `all` is the union of the authorized self and slot views,
  filtering each row by its own view; it is denied only when no authorized
  `(view, system)` pair exists for the type.
- Ownership compares the canonical manifest name exactly, case-sensitively in
  UTF-8, never the effective activation id or alias. It is a namespace rule, not a publisher identity proof; an
  unscoped name cannot own an `@scope/...` extension.
- Core systems keep host tables for source kinds, name/version grammar,
  renamed-package rules and compatibility mappings. Extension systems are opaque:
  the host validates the closed claim/descriptor shape; the producer owns
  semantics.
- Extension systems use the existing `registry`, `path`, `workspace` and `git`
  descriptors. A new descriptor shape is a claim-union change.
- The id is a stable namespace, not a semver; incompatible semantics use a new
  id. The workspace binds a pinned producer activation; a consumer cannot pin
  the producer version in its own manifest.
- Values are bounded by `max_package_system_bytes`.

## Prior contributions while inferring

`infer-projects` is the only hook that creates a `ProjectContribution`, so it is
the only hook that receives the prior-contribution view.

```rust
pub struct InferProjectsRequest {
    pub envelope: Envelope,
    pub roots: Vec<InferenceRoot>,
    // only slots whose resolved read.claims is true
    pub dependency_handles: BTreeMap<String, DependencyHandle>,
    // keyed by root; only slots whose read.contributions is true
    pub producer_contributions:
        BTreeMap<ProjectRootId, Vec<ProducerContribution>>,
}

pub struct ProducerContribution {
    pub slot: String,
    pub activation: String,
    pub project: ProjectContribution,
}
```

`producer_contributions` is keyed by the assigned root. Each vector contains the
contributions visible for that root, so a batched consumer never has to guess
which root an entry belongs to.

Scope:

- Only direct dependencies whose `read.contributions` is true.
- Only the same root as the key.
- Only activations that already completed validation earlier in the pass.
- Read-only; the consumer must not modify, consume, replace or remove the
  producer's contribution.
- No transitive producer view.
- A contribution-granted producer that declined the root contributes an empty
  vector for that root. That means no contribution, not acceptance of an empty
  project; the consumer must not read it as successful acceptance.

Ordering within a root is deterministic: resolved activation order, then slot name
in UTF-8 byte order. The map is empty when no slot grants contributions.

The view is bounded by host-owned limits:
`max_prior_contributions_per_root` (count) and
`max_prior_contribution_bytes` (bytes per contribution). Both are charged to the
consumer's invocation and transport budget before the view is materialized. A
producer at its own output limit cannot multiply into an unbounded consumer view.

Tasks in the view use the producer's local task names. The host qualifies names
only after every contribution is created and settled. A consumer may inspect
producer tasks to decide its own output, but it **must not** copy them in v0: a
copied task would become the consumer's task, and references inside it would
rebind to the consumer. The host cannot distinguish a copied task from an authored
one, so this is a plugin-author rule backed by review, not an enforced guarantee.
Task copying needs an explicit reference-rebinding design first.

The producer contribution's semantic content is part of the consumer's inference
cache identity. A changed producer contribution invalidates reuse of a consumer
result that read it. If a bound producer's stored contribution is invalid, the
consumer's `infer-projects` request fails with host
`invalid_prior_contribution`, naming the slot, producer activation and root. The
producer's validation is not silently downgraded to an absent view.

The view is inspection, not reconciliation: there is no project consume graph, no
unconsume and no precedence exception.

## Canonical contribution shapes

Plugin output is canonical. It contains no host merge syntax and no user-config
aliases. The host lowers it once, then applies R09/R10.

### Presence

Every field that has an omission-versus-clear distinction uses
[`Presence`](../../../../../crates/config_utils/src/presence.rs):

- absent: omitted from the contribution; prior value, if any, stays;
- `null`: explicitly clear the field;
- value: replace the field with this whole value.

This is the R10 semantics without a plugin-side merge language. A plugin field is
always whole-value: there is no `append`, `prepend`, `replace` or positional
`merge`. Plugin clears are resolved during plugin contribution composition; the
lowered `ProjectLayer` contains only present values and never a
`Presence::Value(None)`, so R10's contributor `no_clears` guard still holds.

### `ProjectContribution`

```yaml
project:
  name: string | null
  description: string | null
  meta: { key: json } | null
  env: { vars: { NAME: string } | null } | null
  cache: CacheContribution | null
  dependencies: [RootRef] | null
  output_logs: OutputLogs | null
  tasks: { LocalTaskName: TaskContribution } | null
```

`env: null` clears the whole env contribution; `env: {vars: null}` clears only
`vars`. The same distinction applies to task `env`. Across plugin contributions,
a later plugin's present `env` replaces the earlier whole env object; an
omitted/`null` vars entry targets the lower host/applied layer.

`tasks` is a plain map. An explicit empty map or `null` contributes no tasks for
this activation; omission also contributes none. Neither affects another
activation's tasks. Tasks remain activation-scoped after composition.

Excluded: `file`, `dir`, project `base`, project-file `extends`, `inference`,
`redact`, `cache.remote`, aliases, activation defaults, grants and ignore rules.

### `TaskContribution`

```yaml
TaskContribution:
  base: bool | null
  exec: Command | null
  retry_exec: Command | null
  args: { key: json } | null
  dependencies: [TaskRef] | null
  with: [TaskRef] | null
  description: string | null
  enabled: bool | expression | null
  interactive: bool | null
  persistent: bool | null
  extends: [LocalTaskName] | null
  env: { vars: { NAME: string } | null } | null
  cache: CacheContribution | null
  meta: { key: json } | null
  output_logs: OutputLogs | null
  retry: Retry | null
```

`enabled` is a typed `TeraExprBoolean` (`bool | expression`), not an arbitrary
JSON value. `args` and `meta` stay strict dynamic maps. `env.vars` stays literal.

`base` and `extends` remain declaration-local composition inside one activation.
`extends: []` is rejected as `invalid_output`; an empty template list is not a
meaningful clear and would trip the R10 contributor guard. There is no `inherit`
field, no alias entry and no cross-activation task merge.

The old task-level `max_retries` and `retry_interval` are removed. Retry is the
nested canonical object.

### `Command`

`Command` is tagged, because the shell and argv forms are different values, not
two spellings of one string.

```yaml
Command:
  - { kind: argv, argv: [Operand] }
  - { kind: shell, shell: string }

Operand:
  - { literal: string }
  - { expr: string }
```

- `literal` is carried unchanged: no Tera validation, rendering or environment
  expansion, and no shell splitting.
- `expr` is an authored-style expression with the ordinary selected-execution
  semantics.
- Ecosystem-derived values use `literal`.
- Lowering: `argv` becomes `CommandConfig::Operands`; `shell` becomes
  `CommandConfig::Shell`.

### `CacheContribution`

```yaml
CacheContribution:
  enabled: bool | null
  key:
    defaults: bool | null
    files: Globs | null
    env: [string] | null
  output:
    files: Globs | null
    logs: bool | null

Globs:
  include: [PathPattern]?
  exclude: [PathPattern]?
```

- Plain fields and plain lists; no host operators and no `remote`.
- `files` uses an explicit `include`/`exclude` object so the canonical form has
  one spelling. Each side is independently present: an omitted side keeps the
  lower **host** layer's side, a present side replaces that side. Across plugin
  contributions, a later plugin's present `cache.key`/`cache.output` object
  replaces the earlier plugin's whole key/output object; sides are not merged
  between plugins. `cache.enabled` is separate: it is the F05 plugin-tier
  candidate and is not erased by a later key/output object. The activation
  `defaults` `key.files`/`key.env` baseline is host-owned and unioned after plugin
  composition; plugin output cannot remove it. `exclude` always wins when matching.
- `env` is a plain list of environment variable names.
- `cache.enabled` lowers to the F05 plugin-tier enablement candidate, not to
  `CacheLayer.enabled`. R10 forbids contributor `CacheLayer.enabled` and resolves
  this value through the tiered state machine. `cache.enabled: null` clears only
  the plugin-tier decision; it does not clear an applied or explicit value. A
  whole `cache: null` clears the earlier cache contribution, including that
  candidate, so the host fallback applies until another activation supplies one.
- `cache.key.defaults`, `key.files`, `key.env`, `output.files` and `output.logs`
  lower to the corresponding `CacheLayer` fields. `remote` stays host-only and is
  not plugin-settable.

### `OutputLogs`

```yaml
OutputLogs:
  new: all | failed | never | null
  cached: all | failed | never | null
```

Only the split object is accepted in plugin output; the scalar shorthand is a
user-config convenience and is not part of the plugin wire. Each facet is optional;
an omitted facet stays absent. Across plugin contributions, a later plugin's
present `output_logs` object replaces the earlier whole object; facets are not
merged between plugins. An omitted or `null` facet targets the lower **host/applied**
layer. Lowering projects the present facets to `OutputLogsLayer::Split`.

### `Retry`

```yaml
Retry:
  max_retries: u8 | null
  strategy: fixed | linear | exponential | null
  base: duration | null
  max_delay: duration | null
  jitter: none | full | equal | null
  step: duration | null
  factor: number | null
```

This is the canonical `RetryConfiguration` shape; every field is optional. Omitted
fields stay absent until host defaults apply; a plugin does not bake defaults into
its output.

## Composition layers

There are three distinct layers. Keep them separate in code and docs.

1. **Plugin code.** The plugin's own logic decides what to emit. No host merge.
2. **Plugin contribution composition.** For one root, contributions compose in
   activation order:
   - every project field except `tasks` is last-present, whole-value;
   - an explicit `null` clears a whole-value field;
   - tasks are keyed by local name and collected under the emitting activation,
     never last-present across activations;
   - `tasks: {}` or `tasks: null` contributes no tasks for that activation;
   - no cross-plugin task merge and no task copying.
3. **Host layer merge.** The host lowers the composed plugin result to one
   `ProjectLayer`, places explicit user configuration above it, and runs the
   R09/R10 merge.

Users resolve plugin task conflicts with a qualified override
(`frontend::build`), an alias (`build: { alias: ... }`) or `extends` at the
user-config layer. The host owns qualification.

Plugin composition records `(root, field, winning activation, overridden
activations)` in a `PluginFieldOverride` log before lowering, including `name`,
project/task `dependencies` and `with`, cache fields and whole-`env` replacement.
This per-field record is distinct from the aggregate `PluginOverride` notice
struct. The host raises the plugin-override notice after lowering; an explicit
layer that masks the field suppresses the notice but keeps provenance. Provenance
exposes the fields available at that phase (the F07.3 tracked set; F07.5 limits
per-field detail to `cache.enabled` until P12). Replacing an earlier
whole list is an override like any other field. F07.3's `FieldPath` is closed
today, so P04.2 must either add the plugin-composed whole-value variants (at least
`Name`, `Dependencies`, `With`, `Cache` and whole `Env`) or feed a parallel
`PluginFieldOverride` record into the notice. Until that lands, no plugin-override
notice is raised for untracked fields; the aggregate remains in inspection and no
override is dropped.

There is no plugin reconciler in v0: no `reconcile-projects` hook, no project
consume graph, no reconciliation graph, no unconsume and no plugin precedence
exception.

## `FinalTask` and `FinalProject`

The observe output stays a contract DTO in `omni_plugin`; it does not reuse host
configuration types, because those still carry `extends`, profiles and `Merge`.
Its field inventory is aligned with the effective host model, with two deliberate
differences: host-only fields (`redact`, host-managed aliases) are omitted, and the
cache uses a separate `FinalCache` that may carry the host-authored `remote` value.

- `FinalTask`: `exec`, `retry_exec`, `args`, `dependencies`, `with`,
  `description`, `enabled`, `interactive`, `persistent`, `env.vars`, `cache`,
  `meta`, `output_logs`, `retry`. `dependencies`/`with` are resolved
  `FinalTaskDependency` values (`own`, `upstream`, `project_root`,
  `explicit_project`) using `FinalTaskKey` and, for `explicit_project`, a
  host-resolved `ProjectName`; never a public alias. No `base`,
  `extends`, `max_retries` or `retry_interval`.
- `FinalProject`: `name`, `description`, `meta`, `env`, `cache`, `dependencies`,
  `output_logs`, `tasks`. `dependencies` are stable `RootRef` identities, not
  host-resolved project names. `tasks` uses host-effective task keys, not
  plugin-local names.
- Commands are canonical `Command` values, never rendered.
- `FinalCache` is the effective cache, not a contribution presence shape:
  `enabled: bool`, `remote: bool`, both glob sides present (possibly empty) and
  concrete masks. Plugin output uses `CacheContribution`, which never contains
  `remote` and may omit fields; only the observe DTO carries the resolved values.
- `FinalProject`/`FinalTask` `output_logs` are always `FinalOutputLogs` with both
  `new` and `cached` concrete; a host-authored uniform value is projected to that
  pair.

## P04.2 lowering

| Canonical plugin value | Host value |
| --- | --- |
| plain map | `DictConfig::value` |
| plain list | `ListConfig::value` |
| `Command::Argv` with operands | `CommandConfig::Operands` |
| `Command::Shell` | `CommandConfig::Shell` |
| `CacheContribution.enabled` | F05 plugin-tier enablement candidate |
| other `CacheContribution` fields | `CacheLayer` fields |
| `OutputLogs` | `OutputLogsLayer::Split` |
| `Retry` | `RetryLayer` |
| presence field | `Presence` layer field |
| task map | `TaskMap` / `TaskLayer::Normal` |
| project dependencies | project layer dependency list |

The host applies explicit user configuration above the lowered plugin layer, so
R09/R10 keep their existing ownership of merge, `inherit`, presence clearing and
finalization. `extends: []` is rejected before lowering; plugin clears resolve
during plugin composition, so the lowered layer contains no `Presence::Value(None)`.

The lowered layer is a **resolved layer**, not a raw contributor. The existing
`compose_ordered` raw-contributor guard still rejects plugin operator envelopes
(`append`/`prepend`/`replace`/`merge`) and contributor clears. P04.2 adds a
resolved-plugin form (or a resolved marker) that accepts canonical plain
lists/dicts with whole-value semantics; it does not reinterpret them as `append`.
The guard tests gain a canonical plugin plain-list case (C02/C04/C17) and keep
rejecting raw operator envelopes.

## Blast radius, rollout and undo

This is a High-risk design change because it rewrites a public contract, even
though this revision is docs-only.

- **Affected:** `omni_plugin_configurations` (manifest and activation modules,
  `read` grants, `dependencies`/`dependency_bindings`), `omni_plugin` (request
  types, package systems, prior-contribution view, canonical DTOs, errors), `omni_plugin_host`
  (P04.2 lowering), the contract fixtures, and the inference cache identity.
- **Not affected by this revision:** no runtime code, build, data, migration or
  deployment artifact changes; only the test-only fixture ownership guard
  changes with H25. No user data moves.
- **Undo:** `git revert <this commit>` restores the previous docs. Because the
  commit is docs-only, the revert is safe and immediate. Once the code lands,
  revert the code first or supersede this record; do not leave code implementing a
  reverted design.
- **Compatibility:** `project_discovery` v0 is experimental and unreleased. The
  old capability/additive shapes are rejected rather than aliased; there is no
  migration promise inside v0. A released host must version any later break.
- **Rollout:** P02.1 and P03.2 are merged ([#233](https://github.com/omni-oss/omni/pull/233));
  P03.3 observe DTOs are implemented in [#235](https://github.com/omni-oss/omni/pull/235)
  (open, not merged); P04.2 lowers the canonical contributions and P06 wires the
  host. The lowering follows P06.0's scaffold.

## Alternatives rejected

- **Keep `capabilities`.** Rejected because it collides with the security
  capability subsystem and makes the contract ambiguous.
- **Keep the additive `append` profile for plugin output.** Rejected because
  plugin composition is whole-value and R09/R10 already own host merge; two merge
  languages at one boundary caused the round-trip and precedence problems.
- **Merge tasks across plugins.** Rejected because local task names and references
  would rebind to the wrong activation; users reconcile with qualified override,
  alias or `extends`.
- **Add a reconciler/consume graph.** Rejected for v0; it adds a second precedence
  system before a concrete need exists.
- **Use an open, unnamespaced package-system string.** Rejected because two
  plugins could mean different things by `python`; extensions are namespaced to the
  owning plugin instead.
- **Let the host interpret extension semantics.** Rejected because the host cannot
  know every ecosystem's version/source grammar; extension systems are opaque and
  producer-owned.
- **Make `all` a single consumer/producer intersection.** Rejected because it
  would drop an authorized self view and deny a legitimate union; `all` filters
  each row by its own authorized view instead.
- **Reuse host configuration types for the wire.** Rejected because they still
  carry `extends`, profiles and `Merge`, which would widen the plugin contract.

## Not doing in v0

- No plugin reconciler, `consumes` graph or unconsume.
- No cross-plugin task merge or task copying.
- No plugin `inherit` or alias entries.
- No host merge syntax in plugin output.
- No `cache.remote` in plugin output.
- No new `project_discovery` API version; these shapes fold into v0 while it is
  still experimental.

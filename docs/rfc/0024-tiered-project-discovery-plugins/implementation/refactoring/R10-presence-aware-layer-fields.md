# R10: Presence-aware layer fields and merge-only layers

**Type:** refactor + intentional pre-v1 schema/loader change · **Size:** Large · **Risk:** High
**Depends on:** R04, R09, R09.1 · **Follows:** R09 task merge simplification

## Assessment

| Point                  | Answer                                                                                                                                                                                                                                                                                                                                                                  |
| ---------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Kind                   | **Large.** It changes the representation of every layered field, adds layer equivalents for shared types, removes merge from finalized types, and touches schema, finalization, extractor call sites and tests across the config crates.                                                                                                                                |
| Risk tier              | **High.** `null` semantics change for fields that can be cleared, explicit `null` becomes an error elsewhere, and finalized types lose `Merge`. These are public configuration and API contracts.                                                                                                                                                                       |
| How much changes       | `config_utils` (`Presence<T>`, schema names, merge helpers), `omni_configurations` layer/eager types, `omni_api` schemas, `omni_context` finalization/extraction, `omni_retry_config`, `omni_task_output_logs`, `omni_glob_config`, tests and docs.                                                                                                                     |
| How much is unknown    | Bounded. The biggest unknown is the inventory of eager `Merge` call sites that happen after finalization; S0 answers it before behavior changes. The redaction/glob shapes, env-vars normalization and schema naming are decided.                                                                                                                                       |
| How hard it is to undo | Code-revertible. No persistent data migration. Existing configs that use `null` as omission will either clear or fail, which is the intended pre-v1 break.                                                                                                                                                                                                              |
| People and time        | One implementer plus an independent reviewer; roughly 2–3 weeks across the slices.                                                                                                                                                                                                                                                                                      |
| Execution shape        | S0 inventory; utility/schema; migrate layered types; remove eager merge with explicit post-finalization helpers; docs/integration. Broad checks once at integration.                                                                                                                                                                                                    |
| Checks                 | `cargo check --workspace --all-targets`; `cargo test -p config_utils -p omni_configurations -p omni_api -p omni_context -p omni_retry_config -p omni_task_output_logs -p omni_glob_config -p omni_config_types -p omni_core -p omni_generator_configurations`; clippy/fmt for those; schema structural assertions; planner/executor tests where finalized tasks change. |
| Next step              | Re-review this revised plan, then `swe-author` / `swe-execute`.                                                                                                                                                                                                                                                                                                         |
| What would move it up  | A persisted-data migration, a cache-key version bump, or a requirement to keep every eager `Merge` as a public API.                                                                                                                                                                                                                                                     |

## Goal

Make absence, explicit null and a value three distinguishable concepts where the field needs
them, and make every type that participates in layering own its own merge.

**Done means**

- `Presence<T>` exists and represents `Absent | Value(T)`.
- Nullable fields use `Presence<Option<T>>`, giving `Absent | Value(None) | Value(Some(T))`.
- Nullability follows the eager field: `Presence<Option<T>>` iff the eager field is `Option<T>`.
- Every layered type has a layer equivalent; layer types own merge.
- Finalized types that are only produced by layers drop `Merge`; shared value types that are
  merged after finalization keep it or get named merge helpers.
- Collections use profiled `DictConfig` / `ListConfig`; eager profiles provide `Default` and
  constructors, so `T: Merge` is no longer required when a profile that does not need it is
  chosen.
- Schema names use `DictConfigOf<Element>` / `ListConfigOf<Element>`; nullability is per field.
- Tests, schema structural assertions, the worked example and docs cover absent, null and value.

## Scope

**In scope**

- `config_utils`: `Presence<T>`, serde/schema/merge helpers, schema names and eager profiles.
- `omni_configurations`: layer/eager type pairs, migration of layer fields, removal of
  layer-only merge implementations, tracked `cache.enabled` presence.
- `omni_api`: schema output and structural assertions.
- `omni_context`: finalization/extraction call sites, including output-log and redaction
  resolution.
- `omni_retry_config`, `omni_task_output_logs`, `omni_glob_config`, `omni_config_types` where
  layer equivalents or merge helpers live.
- RFC 0024 null-policy updates and a release note.

**Out of scope**

- PR #227 and the separate contract work.
- Execution-graph, planner and cache-identity changes beyond the finalized task shape.
- Workspace configuration and `RemoteCacheConfiguration`; they are not part of the R10 layer
  migration.
- A general rewrite of provenance. Explicit clears are recorded where the existing provenance
  model already tracks a declaration; otherwise a clear produces no override record and the plan
  says so. `FieldPath` currently tracks project-level `description`, `output_logs`,
  `cache.key.defaults` and env vars; task-level plain-field clear notices are out of scope in
  R10.
- A new null-clears syntax for collections; they keep `replace: []` / `replace: {}`.

## Observed current behavior

- Layer fields use `Option<T>`. Missing and explicit `null` both deserialize to `None`.
- `layer.rs` has a test named `null_is_absent`; `config_utils::replace_if_some` documents that
  explicit `null` deserializes to `None`.
- RFC C23 says `cache.enabled: null` supplies no replacement; it is not deletion.
- `extends: null` currently inherits; `extends: []` clears.
- `cache.enabled` is not composed only by field merge. It travels as `Option<Declared<bool>>`
  beside the layer and is replayed through `replace_if_present`; `None` means “no change”.
- `overrides.rs` `Masks` and `leaves` also treat `None` as “no contribution”; there is no
  `Cleared` state.
- Post-finalization merges exist outside the layer path:
    - `RedactPolicy::resolve` merges workspace, project and task eager `RedactConfiguration`.
    - `project_data_extractor.rs` merges eager `OutputLogsConfiguration` and eager
      `MergeGlobConfig` for cache-key files.
    - `layer_migration.rs` compares the old eager-merge pipeline with the new layer pipeline.
    - `batch_executor.rs` merges a run-level `RetryConfiguration` over the task’s retry after
      finalization.
- Shared value types are used by both layers and finalized values: `MetaConfiguration`,
  `TaskDependencyConfiguration`, `Replace<T>`, `MergeSingleOrMany<T>`, `MergeGlobConfig<T>`.
- R09.1 delivers profiled collections: `DictConfig<T, P>` and `ListConfig<T, P>`. The default
  profiles still need `T: Merge`; R10 adds eager/immutable profiles for types that drop `Merge`.

## Design

### Presence type

```rust
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Presence<T> {
    #[default]
    Absent,
    Value(T),
}
```

Field usage:

```rust
#[serde(default, skip_serializing_if = "Presence::is_absent")]
#[merge(strategy = presence::replace_present)]
pub name: Presence<String>,

#[serde(default, skip_serializing_if = "Presence::is_absent")]
#[merge(strategy = presence::replace_nullable)]
pub description: Presence<Option<String>>,
```

`merge_present` is only for `T: Merge` values that merge recursively. Scalars and lists with no
recursive merge use `replace_present` / `replace_nullable`.

### Presence impls

- `Deserialize`: delegates to `T`; missing is handled by `#[serde(default)]`. “Null rejects” is
  therefore T-dependent: every non-nullable planned `T` rejects null, and each family gets a
  rejection test. Do not add a universal null guard, because `Presence<Option<T>>` must accept
  null.
- `Serialize`: skips `Absent` at the field; `Value(v)` serializes `v`. `Value(None)` emits `null`.
- `JsonSchema`: delegates to `T`'s schema and forwards `schema_name` / `schema_id` /
  `inline_schema`, so `Presence<T>` cannot collapse multiple `$defs` entries or emit a spurious
  `String` definition. Add a generated-schema assertion.
- `Merge`: no blanket impl for nullable use. Provide helpers:
    - `merge_present<T: Merge>(&mut Presence<T>, Presence<T>)`
    - `merge_nullable<T: Merge>(&mut Presence<Option<T>>, Presence<Option<T>>)`
    - `replace_present`, `replace_nullable`, `replace_declaration`
- `Presence<T>::into_value(self) -> Option<T>`: `Absent -> None`, `Value(v) -> Some(v)`.
- `Presence<Option<T>>::into_option(self) -> Option<Option<T>>`: `Absent -> None`,
  `Value(None) -> Some(None)`, `Value(Some(v)) -> Some(Some(v))`; finalization uses
  `.flatten()` / `into_value()` as appropriate.
- Derives follow `T`: `Copy` where `T: Copy`, `PartialOrd/Ord` where `T` does, `Eq` only where
  `T: Eq`, `Hash` only where `T: Hash`. `RetryLayer` has `f64`, so it must not assume `Eq`.
  State explicitly if no enclosing type needs `Hash`.
- Feature-gate serde/schemars as `DictConfig` does.

### State mapping

| Field type            | Missing  | `null`        | Value            |
| --------------------- | -------- | ------------- | ---------------- |
| `Presence<T>`         | `Absent` | error         | `Value(T)`       |
| `Presence<Option<T>>` | `Absent` | `Value(None)` | `Value(Some(T))` |

### Scope of null clears

`null` clears earlier declarations, but the exact scope depends on how the field is composed:

- **Plain fields in the composed layer chain** (`description`, `output_logs`, `cache.key.defaults`,
  env vars): a higher explicit declaration, including `null`, clears lower file and contributor
  declarations. The clear decides, so it masks the lower contributor’s override notice.
- **Tiered `cache.enabled`:** a clear removes the explicit task/project tier but does not override
  the applied/plugin/host candidates. Only a contributing value (`Value(Some(_))`) masks a lower
  contributor; `Cleared` and `Absent` leave the deciding-tier notice alone.
- **Project→task extraction:** a task `output_logs: null`, `redact.args: null`,
  `cache.remote: null` or `cache.key.defaults: null` clears only the task-layer declaration.
  Project/workspace values still apply (see the cache boundary and output-log/redaction notes
  below).

This keeps C23’s tier rule intact for `cache.enabled`: a clear supplies no replacement at that
tier; it does not disable a higher-priority source.

### Project-to-task cache boundary

Task cache is not a plain field merge over the project cache, and it is not a task-only fold
merged afterwards either. Both extremes lose behavior:

- Seeding from the project and merging task fields directly lets `cache.remote: null` /
  `cache.key.defaults: null` clear the project value, and `cache.enabled: null` trips
  `ProvenanceMismatch`.
- Folding the task alone first loses `replace` barriers: `key.env: { replace: [] }` followed by
  `{ append: [...] }` becomes `Append([...])`, and merging that over the project resurrects the
  project entries. Copying a task `key` or `key.files` whole also drops project `env`, `files`,
  excludes and other nested values.

R10 keeps the project-seeded fold and makes the boundary base-aware:

1. Clone the project cache as the base: `let project_cache = layer.cache.clone(); let mut cache =
   project_cache.clone();`.
2. Fold each task declaration wholesale over `cache` with the normal field merges, so list/dict
   operators (`replace`, `append`, `prepend`, `merge`) apply relative to the inherited project
   value.
3. After the fold, always restore the three nullable leaves (`enabled`, `remote`,
   `key.defaults`) from `project_cache` when the task value is `Absent` or `Value(None)`; write
   `Value(Some(v))` when the task supplied a value. Never copy the whole `key` or `key.files`
   subtree; restore only the nullable leaf.
4. For `cache.enabled`, maintain a task-tier `Tracked<bool>` (not `Option<Declared<bool>>`)
   during the fold:
    - cache absent → no-op;
    - `Presence::Value(None)` → `Tracked::Cleared`;
    - `Presence::Value(Some(r))` → `Tracked::Value(Declared { value: *r, origin })`.
      Then:
    - `task_auth = match task_enabled { Value(d) => Some(d), Absent | Cleared =>
      side.applied_task.cloned() }`;
    - `project_auth = match project_declared { Value(d) => Some(d), Absent | Cleared =>
      side.applied_project.cloned() }`;
    - `replay_decided = task_enabled.declared().or_else(|| project_declared.declared())`, with
      both `Cleared` and `Absent` replaying as “no declaration”;
    - `from_applied` is true for both `Absent` and `Cleared` when the applied declaration supplies
      the value, on the task and project paths.
5. Pass the result to `CacheEnabled::resolve` with the task-explicit/applied-provenance,
   project-explicit/applied-provenance and plugin candidates, and derive/validate the effective
   value from that resolution. Keep the existing `ProvenanceMismatch` invariant: validate the
   pre-derivation merged value against the replayed decision before writing the resolved value.

Fixtures:

- Project sets `cache.enabled: false`, `cache.remote: false`, `cache.key.defaults: false`; a child
  task sets each to `null`; project values survive, no default is substituted, and finalization
  does not report `ProvenanceMismatch`.
- Project `cache.key.env = ["PROJECT"]`; task `cache.key.env: { replace: [] }` then
  `{ append: ["NEW"] }` yields `["NEW"]`, not `["PROJECT", "NEW"]`.
- Project `cache.key.files.exclude = ["generated/**"]`; task adds `include: { append: [...] }`
  and retains the project exclude side. Repeat with a bare `{ append: [...] }`/`Many` form and
  assert it folds into the include side while preserving the project exclude.
- Project `cache.key.env`/`files` set; task `cache.key: { defaults: null }` leaves the project
  env/files intact.
- Base task `cache.enabled: true`, web task `cache.enabled: null`, applied task declaration:
  effective `TaskExplicit`, applied origin. Without the applied declaration: `ProjectExplicit`
  or host fallback.
- Corrupt `Tracked::Cleared` side channel against a layer value → `ProvenanceMismatch`.

`Tracked::Cleared` records the task-tier clear for provenance. The value of `Tracked<bool>` is in
the accumulator transition: an earlier task value is erased by a later `null`. With
`Option<Declared<bool>>`, the earlier value would survive. `task_auth` and `replay_decided` treat
`Cleared` and `Absent` the same for value resolution; the difference is that `Cleared` records
that the explicit task tier was cleared. It has no `Declared` origin of its own:
`task_cache_enabled_origin` / `_file` fall back to the project origin, or have no entry for the
host fallback. The applied task-tier declaration survives a task clear; the project tier applies
only when no applied declaration exists. On the project path,
`from_applied = !matches!(project_declared, Tracked::Value(_))`. This matches the scope rule that
a clear does not override a tiered source.

### Field classification rule

Use the eager field as the source of truth:

> A layer field is `Presence<Option<T>>` **iff** the corresponding eager field is `Option<T>`.
> Otherwise it is `Presence<T>`.

This replaces the hand-maintained hybrid table. Nullability follows the eager field’s
optionality, not a per-field judgement.

### Finalized optionality and `Replace`

`Replace<T>` is a layer and collection merge marker, not a finalized scalar
field type. The finalized types no longer use `Option<Replace<T>>`:

- `ProjectConfiguration.description` is `Option<String>`.
- Task `exec`/`retry_exec` are `Option<CommandConfig>` and `description` is
  `Option<String>`. `enabled` is a concrete `TeraExprBoolean` defaulting to
  true; `interactive`/`persistent` are concrete `bool`s defaulting to false.
- Cache `enabled`/`remote` are `Option<bool>`.
- Every `RetryConfiguration` scalar field is `Option<T>`.

`Replace<T>` remains only as a collection element (`env.vars`, dependencies and
glob patterns), where it marks an entry replacement.

`Option` itself stays only where absence is observably meaningful after
finalization: no description, no command, no redaction policy, no retry block,
or no cache declaration. Fields whose only eager default is applied later keep
their `Option` so layer omission and explicit `null` still map cleanly to
"absent" before lowering; retry scalars apply their defaults in
`into_policy`. Task `enabled`/`interactive`/`persistent` no longer keep an
`Option`: they are concrete fields with defaults, so their layer fields are
`Presence<T>` and `null` is rejected.

### Optional eager fields (R10 scope)

Only these fields become `Presence<Option<T>>` and accept `null`:

| Eager type              | Optional fields                                                                                     |
| ----------------------- | --------------------------------------------------------------------------------------------------- |
| `ProjectConfiguration`  | `description`, `output_logs`                                                                        |
| `TaskConfiguration`     | `exec`, `retry_exec`, `description`, `output_logs`, `retry`                                             |
| `CacheConfiguration`    | `enabled`, `remote`                                                                                 |
| `CacheKeyConfiguration` | `defaults`                                                                                          |
| `RedactConfiguration`   | `mode`, `args`, `inputs`, `env`                                                                     |
| `RedactPolicyDetail`    | `all`                                                                                               |
| `RetryConfiguration`    | `max_retries`, `strategy`, `base`, `max_delay`, `jitter`, `step`, `factor`                          |
| `OutputLogsSplit`       | `new`, `cached`                                                                                     |

`extends` is the explicit exception and is deliberately omitted from that table: it is
`Presence<SingleOrMany<...>>` with `null` rejected and `[]` as the clear.

Everything else is `Presence<T>` with `null` rejected.

### Resulting nullable layer fields

- Project: `description`, `output_logs`
- Task: `exec`, `retry_exec`, `description`, `output_logs`, `retry`
- Cache: `cache.enabled`, `cache.remote`, `cache.key.defaults`
- Redact: `redact.mode`, `redact.args`, `redact.inputs`, `redact.env`, and `all` in a detailed
  policy
- Retry: every retry field, plus the whole `retry` field
- Output logs: the whole `output_logs` field, plus `new` / `cached`

`extends` is optional in the eager type but is the explicit exception below: it stays
non-nullable and uses `[]` to clear.

Everything else is non-nullable: `name`, `dependencies`, `with`, `args`, `meta`, `tasks`, `env`
as a whole, `cache` as a whole, `redact` as a whole, `cache.key`, `cache.output`,
`cache.key.env`, `cache.key.files`, `cache.output.files`, `cache.output.logs`, and both
`ProjectEnvConfiguration.vars` / `TaskEnvConfiguration.vars` after normalization.

### Explicit exceptions

- `base` and `inherit` are structural markers:
    - `#[serde(default, skip_serializing_if = "std::ops::Not::not")] pub base: bool`.
    - `#[serde(default = "default_true", skip_serializing_if = "is_true")] pub inherit: bool`, and
      the layer `Default` returns `true` for `inherit`. Bare `#[serde(default)]` would yield
      `false` and silently change every absent `inherit`.
    - `null` is rejected.
- `extends` stays `Presence<SingleOrMany<...>>` with `null` rejected and `[]` as the clear. It is
  the one optional eager field that does not gain a second `null`-clear syntax.
- `TaskEnvConfiguration.vars` is normalized from `Option<DictConfig<...>>` to
  `DictConfig<Replace<String>>`, matching `ProjectEnvConfiguration.vars`. The layer field is
  `Presence<DictConfig<Replace<String>>>`; `null` rejected; `replace: {}` clears. Use
  `#[serde(default, skip_serializing_if = "dict_config_is_empty")]` (add the helper if it does
  not exist) to keep omitting empty vars. Extraction skips an empty task `vars` map, mirroring
  the project `is_empty` check: an empty map produces no `task_env_var_overrides` entry, not an
  empty override. Update the accessor, `overrides.rs`, `ordered.rs`, `task_extension.rs`,
  `project_data_extractor.rs`, `loaded_context.rs` and tests, including a runtime fixture for
  absent vs empty task env.
- `RedactPolicyConfiguration` mirrors its eager shape:
    ```rust
    enum RedactPolicyLayer {
        Only(Vec<String>),
        Detailed(RedactPolicyDetailLayer),
    }
    struct RedactPolicyDetailLayer {
        all: Presence<Option<bool>>,
        only: Presence<Vec<String>>,
        except: Presence<Vec<String>>,
    }
    ```
    `all: null` clears the task-layer `all` declaration only; project/workspace `all` still wins
    during extraction. `only` / `except` reject `null` and use a named `merge_redact_names` /
    `union_names` strategy because `merge` has no `Vec` blanket impl. `Only(Vec)` merges as
    `Detailed { all: Absent, only: vec, except: empty }`; `only`/`except` union across variants and
    the nearest `all` wins. Add cross-variant and task-clear fixtures. The outer `redact.args` /
    `env` / `inputs` are nullable, so `null` clears the whole policy.

### Merge disposition

| Type                                                                                                                                                                     | Disposition                                                                                                                                                                |
| ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `Presence<T>`                                                                                                                                                            | No blanket `Merge`; use presence helpers.                                                                                                                                  |
| `Replace<T>`                                                                                                                                                             | **Keep** `Merge`; it is a layer-field marker.                                                                                                                              |
| `MetaConfiguration`                                                                                                                                                      | **Keep** `Merge`; shared by layers and finalized values.                                                                                                                   |
| `TaskDependencyConfiguration`                                                                                                                                            | **Keep** `Merge`; list element in both layers and eager tasks.                                                                                                             |
| `MergeSingleOrMany<T>`, `MergeGlobConfig<T>`                                                                                                                             | **Keep** `Merge`; eager glob values are still merged after finalization. Add `MergeGlobLayer` for layers.                                                                  |
| `RedactConfiguration`, `OutputLogsConfiguration`                                                                                                                         | **Keep** `Merge` or use named helpers (`merge_redact_levels`, `merge_output_logs`) for post-finalization resolution.                                                       |
| `ProjectConfiguration`, `TaskConfiguration`, `CacheConfiguration`, `CacheKeyConfiguration`, `TaskOutputConfiguration`, `ProjectEnvConfiguration`, `TaskEnvConfiguration` | **Drop** `Merge`; they are finalized top-level types.                                                                                                                      |
| `RetryConfiguration`                                                                                                                                                     | **Keep** `Merge` or use a named `merge_retry_config`: `batch_executor.rs` merges a run-level retry over the task’s after finalization. Keep a separate `RetryLayer` merge. |
| Workspace config, `RemoteCacheConfiguration`                                                                                                                             | Out of scope; leave untouched.                                                                                                                                             |

Because `TaskDependencyConfiguration` keeps `Merge`, the eager list can keep
`ListConfig<TaskDependencyConfiguration>` with the default profile; do not invent
`ListConfig<TaskDependencyConfiguration, EagerProfile>` for it unless S0 proves a non-mergeable
element.

### Layer type definitions

- `OutputLogsLayer` and `OutputLogsSplitLayer` live in `omni_configurations` to avoid adding
  `config_utils` to `omni_task_output_logs`:
    ```rust
    enum OutputLogsLayer {
        Uniform(LogsDisplay),
        Split(OutputLogsSplitLayer),
    }
    struct OutputLogsSplitLayer {
        new: Presence<Option<LogsDisplay>>,
        cached: Presence<Option<LogsDisplay>>,
    }
    ```
    `Uniform` replaces both facets; `Split` merges per facet; the outer field is
    `Presence<Option<OutputLogsLayer>>`, so `null` clears the whole task/project declaration.
    `OutputLogsLayer` needs the same custom untagged deserializer as
    `OutputLogsConfiguration`, plus tests for `{ new: null }` and outer `null` → `Value(None)`.
    `output_logs: {}` is an empty Split with both facets `Absent`; normalize it to a no-op
    (`Absent`) so it neither contributes nor masks. Match the eager `OutputLogsSplit` unknown-field
    behavior (no `deny_unknown_fields`) and test it; do not tighten it in R10.
- `MergeGlobLayer<T>` lives in `omni_glob_config`:
    ```rust
    enum MergeGlobLayer<T> {
        Single(T),
        Many(MergeSingleOrMany<T>),
        IncludeAndExclude {
            include: Presence<MergeSingleOrMany<T>>,
            exclude: Presence<MergeSingleOrMany<T>>,
        },
    }
    ```
    The layer field is `Presence<MergeGlobLayer<T>>`. `null` is rejected at the side level; absent
    means omitted; `replace: []` / `append` / `prepend` / `merge` clear/extend. A bare `[]` remains
    the include-side clear, matching the current glob form. `Single`/`Many` normalize to the
    include side when merged over `IncludeAndExclude`, preserving the other side’s exclude; mirror
    `MergeGlobConfig::merge` and add a cross-variant fixture.
- `RedactLayer` lives in `omni_configurations`:
    ```rust
    struct RedactLayer {
        mode: Presence<Option<RedactMode>>,
        args: Presence<Option<RedactPolicyLayer>>,
        inputs: Presence<Option<RedactPolicyLayer>>,
        env: Presence<Option<RedactPolicyLayer>>,
    }
    ```
    `mode` and `inputs` are workspace-only in the eager type. They remain in `RedactLayer` only to
    mirror/reject that shape outside workspace. `redact.mode: null` / `inputs: null` are
    absence-equivalent no-ops at project/task level; non-null values are rejected by the existing
    workspace-only validation. Add a test.
- `RedactPolicyLayer` / `RedactPolicyDetailLayer` live in `omni_configurations`.
- `RetryLayer` lives where `RetryConfiguration` lives (`omni_retry_config`) or in
  `omni_configurations` if the dependency direction requires it; S0 decides.
- `MergeGlobLayer<T>` lives in `omni_glob_config`. This requires moving `config_utils` from a
  dev-dependency to a normal dependency with `default-features = false` and forwarding the
  `serde`/`schemars` features, so it does not pull `validator-garde`; do not silently rely on a
  dev-dependency.
- `TaskEnvLayer` lives in `omni_configurations`.
- Each layer type provides an explicit `into_config`/`finalize` conversion:
  `OutputLogsLayer -> OutputLogsConfiguration`, `MergeGlobLayer -> MergeGlobConfig`,
  `RetryLayer -> RetryConfiguration`, `RedactLayer -> RedactConfiguration`,
  `RedactPolicyLayer -> RedactPolicyConfiguration`, `TaskEnvLayer -> TaskEnvConfiguration`.
  These are the only layer→eager paths; do not rely on `From`/`Merge` shortcuts.

### Inherit and null

`inherit: false` with a `null` field is a **fresh task**, because `Value(None)` is a present
field. `{ inherit: false, exec: null }` must produce a fresh commandless task, not a suppression.
Change `has_fields_beyond_inherit` to `base || extends.is_value() || ...` for every other
`Presence` field. `base: true` must still count as a field; `{ inherit: false, base: true }` is a
fresh template. `{ inherit: false, base: false }` is absence-equivalent and suppresses. Add both
fixtures and update RFC 007.01 and R09 fixture 5/C27.

### Task map presence merge

`TaskMap` is special: `merge_task_map_present` must resolve the accumulated base when the
incoming map is `Absent`, preserving the R09.1 re-merge behavior that drops stale suppression
entries. It must not use the generic `merge_present` helper. Keep the R09.1 re-merge acceptance
test in S1/S2.

### Tracked `cache.enabled` and provenance

- The side channel replaces `Option<Declared<T>>` with
  `Tracked<T> = Absent | Cleared | Value(Declared<T>)`.
- `replace_if_present` is replaced by an apply helper that can clear a slot.
- `LoadedLayer::merge` rules: incoming `Value` replaces; incoming `Cleared` clears; incoming
  `Absent` leaves the accumulated slot. `attribute()` maps a layer `Value(None)` to `Cleared` and
  `Absent` to no-op.
- `attribute()` only fills an `Absent` slot; it must not overwrite an existing `Tracked` value.
- `update_layer` and `with_layer` set `Tracked::Absent`, never `Cleared`. If the edited layer
  retains `cache.enabled: Value(None)`, `attribute()` re-derives `Cleared` on the next merge; test
  both “field removed” and “clear retained.” `with_layer` and `update_layer` both drop side
  `EnabledDecl`s for tasks no longer present (or document why not) to avoid `OrphanCacheEnabled`.
  Add tests.
- Masks are field-specific:
    - **Plain fields** (`description`, `cache.key.defaults`, `output_logs` facets, env vars): any
      explicit declaration — value or clear — masks the lower contributor, because the clear
      decides. `Masks` OR/any is correct here because a later clear also masks.
    - **Tiered `cache.enabled`:** fold explicit declarations in order with
      `Value(Some(_)) -> contributing`, `Value(None) -> cleared`, `Absent -> no-op`. Only a final
      contributing value masks the applied/plugin notice; `Absent` must not reset an earlier value.
      Do this at both project and task scope:
        - project: `explicit_project_enabled` = final explicit value; seed
          `authored_project_enabled` from it, then OR in applied project declarations;
        - task: replace `TaskLayer::declares_cache_enabled` with the same per-task state machine;
          `explicit_tasks_enabled` = final explicit value; `authored_tasks_enabled` = final explicit
          value OR applied task declarations.
          Applied declarations are authored-tier values above plugins: when an applied declaration
          decides, it masks the plugin record even after an explicit value-then-clear. The clear only
          unmasks the plugin record when no applied declaration exists.
    - **`output_logs` facets:** a whole-field `null` masks both `new` and `cached`; a
      `Split { new: null }` masks `new` and leaves `cached` unchanged. A facet with
      `Value(Some(_))` masks that facet. `masks()` sets one record-level `masked_by_explicit` only
      when every disputed facet is masked; a `{ new: null }` record remains unmasked if `cached` is
      also disputed and not masked.
    - Use `Presence<Option<T>>::declares_some()` (or a trait) **only** for the tiered
      `cache.enabled` mask. Plain-field and output-log facet masks use `is_value()` so a clear
      masks; non-nullable `Presence<T>` fields cannot clear.
- Drop `Leaf::Cleared`: a clear produces no override record for tiered `cache.enabled`; for plain
  fields the clear is represented as an explicit mask, not a leaf value. Document this split.
- Contributor layers must not contain any `Presence::Value(None)`. Add a generic
  `Guard::no_clears` walk over every layer field, including nested `output_logs`, `retry` and
  task `exec`/`retry_exec`/`retry.*`, and reject as `ForbiddenForm` (additive-only invariant).
  Plugin canonical contributions resolve their own `null` clears during plugin
  composition and lower to a layer with no `Value(None)`, so this guard is unchanged
  ([R11](R11-plugin-modules-and-contribution-canonicalization.md)).
  Plugin `cache.enabled` is not a `CacheLayer.enabled` contributor value either; it
  lowers to the F05 plugin-tier candidate.
  Task `enabled`/`interactive`/`persistent` are non-nullable `Presence<T>` fields and reject
  `null` during deserialization. Also reject contributor `extends: []`, which is a structural
  clear. Add fixtures for `tasks.t.exec: null`,
  `tasks.t.output_logs.new: null`, `tasks.t.retry.max_retries: null`, project `description: null`,
  project `output_logs: null` and `extends: []`.
- Fixtures:
    - explicit `description: null` + plugin override → effective absent, `masked_by_explicit ==
      true` for the plugin; contributor clear is `ForbiddenForm`.
    - base task `cache.enabled: true`, web task `null`, **plugin declaration only** → the plugin
      value decides and is not masked.
    - base task `cache.enabled: true`, web task `null`, **applied task declaration** → the applied
      value decides, the applied record is not masked, and it masks the plugin task record.
    - base task `cache.enabled: true`, web task `null`, no applied/plugin → project/default tier.
    - explicit project `cache.enabled: true`, later explicit project `null`, **no applied project
      declaration** → plugin project records are not masked.
    - explicit project `cache.enabled: true`, later explicit project `null`, **with an applied
      project declaration** → the applied record decides and is not masked, and it masks the plugin
      project record.
    - explicit layer `cache.enabled: true`, later explicit layer omits it → still masked.
    - project-level clear + applied project declaration → `ProjectExplicit`, applied origin.
    - `output_logs.new: null` clears the facet and masks the contributor facet; `cached` is
      unaffected unless cleared.
- Add `dict_config_is_empty` as a local `omni_configurations::utils` predicate (or
  `DictConfig::is_empty`) defined as “Absent or an empty non-`replace` form”; it must not skip
  `replace: {}`. Use it for task/project env vars serialization; add `{}` vs absent vs
  `replace: {}` round-trip tests.

### Merge-only layers and eager profiles

- Finalized top-level types drop `Merge`.
- Post-finalization merges use named helpers or shared value types that keep `Merge`.
- R09.1 profiles stay; R10 adds eager/immutable profiles (replace-only dictionary, no-op list)
  where an element truly lacks `Merge`. The default profile still requires `T: Merge`.
- `ProjectConfiguration.tasks` / `finalize_tasks` use the eager task-map profile.
- `DictConfigOf<Element>` / `ListConfigOf<Element>` schema names are deterministic:
  `format!("DictConfigOf{}", T::schema_name())`; profiles that need a custom name override
  `schema_name`. R09.1 only gives `DictConfigProfile` a schema-name hook; R10 adds the same hook
  to `ListConfigProfile`. Add a profile suffix only through that hook, not by guessing
  collisions.
- Example names use actual type names. `ProjectLayer.tasks` keeps the existing `TaskMap` profile
  override (`TaskMapProfile::schema_name() == "TaskMap"`); do not rename it to
  `DictConfigOfTaskLayer`. Use `DictConfigOfTaskConfiguration` for
  `ProjectConfiguration.tasks` and `ListConfigOfTaskDependencyConfiguration` for the dependency
  list.

## Decided

- `Value(None)` clears earlier declarations. For plain fields it also clears lower contributor
  declarations and therefore masks their notice. For tiered `cache.enabled` it removes only the
  explicit tier; applied/plugin/host candidates still decide. Project→task extraction and
  project/workspace settings are not overridden by a task clear.
- Contributor layers reject `Value(None)` for plain fields; only explicit layers carry clears.
- Nullability follows the eager field; `extends` is the one optional-field exception.
- `base`/`inherit` use the exact serde/default attributes above; `inherit` defaults to `true`.
- `cache: null`, `env: null`, `redact: null` are rejected; no subtree-reset exception.
- Task/project env vars are normalized to non-optional `DictConfig<Replace<String>>`.
- Redaction mirrors `RedactPolicyConfiguration`; glob sides use `Presence`, null rejected.
- Schema names use `DictConfigOf<Element>` / `ListConfigOf<Element>`.
- `{ inherit: false, exec: null }` is a fresh task, not suppression.
- Post-finalization merges keep explicit named helpers/shared `Merge`; S0 inventories them.
- Tracked `cache.enabled` represents `Cleared`; provenance masks only for contributing values,
  not clears.
- The project→task cache boundary keeps the project-seeded fold and restores only the nullable
  leaves (`enabled`, `remote`, `key.defaults`) from the project base when the task value is
  `Absent` or `Value(None)`. Task `Value(None)` never clears a project cache value or nested
  project maps/globs.
- `cache.enabled` is derived from tier resolution after validating the pre-derivation merged
  value; `ProvenanceMismatch` remains an invariant.
- A task `cache.enabled: null` clears the explicit task-tier declaration but the applied
  task-tier declaration still decides; the project tier applies only when no applied declaration
  exists. The task-tier accumulator is `Tracked<bool>`, preserving `Cleared` vs `Absent`.

## Steps

### S0 — Inventory eager `Merge` and finalization flow

- List every eager `Merge` impl and `.merge(...)` call site; classify as layer-only,
  post-finalization, shared leaf, or out-of-scope workspace/remote-cache. Include the
  `batch_executor.rs` run-level retry merge and `RedactPolicy::resolve` level merge.
- Inventory the project→task cache boundary in `finalize_composed`: project-seeded cache,
  task-declaration fold, and the `ProvenanceMismatch` check.
- Inventory the contributor→explicit fold in `compose_ordered`: plain-field clears vs tiered
  `cache.enabled`, and the `Guard`/`leaves`/`decide` behavior. State that contributor clears are
  rejected.
- Confirm post-finalization helpers: `merge_redact_levels`, `merge_output_logs`,
  `merge_glob_config`, `merge_retry_config`; confirm the base-aware task-cache fold and nullable
  leaf restore.
- Decide only the remaining placement: `RetryLayer` location. The other layer types are placed in
  the Design section. The `layer_migration` disposition is recorded here; it is not left as a
  second open design decision.
- Record the `layer_migration.rs` disposition in S0: keep a private old-merge reference or a
  captured snapshot for fixture 15, or rewrite its expectations explicitly. Do not delete the
  characterization silently and do not leave the choice to S3.
- **Check:** the inventory is a doc/comment artifact; verify it covers every
  `rg 'Merge::merge|\.merge\('` call site, every `#[merge(strategy = ...)]` attribute and every
  `Merge` derive, then run `cargo check --workspace --all-targets`.
- **Undo:** revert the inventory commit; no runtime behavior changes.

### S1 — Presence utility, schema names and eager profiles

- Add `Presence<T>` to `config_utils` with serde, schema, merge helpers and the impl details
  above. Add tests for absent/null/value, schema name forwarding, `into_option`, derives and
  feature gates.
- Add eager/immutable collection profiles and deterministic
  `DictConfigOf<Element>` / `ListConfigOf<Element>` schema names. Keep default-profile
  `T: Merge` behavior; ensure eager profiles provide `Default`/constructors. Add a generated
  schema test that the definitions are stable and do not collide across profiles for the same
  element.
- Update `ProjectConfiguration.tasks` / `finalize_tasks` to the eager task-map profile.
- **Check:** `cargo test -p config_utils -p omni_config_types -p omni_glob_config
  -p omni_retry_config -p omni_generator_configurations -p omni_configurations -p omni_api`,
  clippy/fmt, `cargo check --workspace --all-targets`.
- **Undo:** revert; runtime config behavior is unchanged, though schema names/profile selection
  may change.
- **Risk:** schema name collisions and constructor inference; S1 tests them first.

### S2 — Migrate layered types to presence

- Add layer equivalents: `TaskEnvLayer`, `RetryLayer`, `RedactLayer`, `RedactPolicyLayer`,
  `RedactPolicyDetailLayer`, `MergeGlobLayer`, `OutputLogsLayer`, `OutputLogsSplitLayer`.
- Normalize `TaskEnvConfiguration.vars` and update all call sites listed above.
- Migrate `ProjectLayer`, `TaskLongFormLayer`, `CacheLayer`, `CacheKeyLayer`,
  `TaskOutputLayer`, `ProjectEnvLayer` and nested types using the eager-optionality rule.
- Add tri-state tracked `cache.enabled` (`Tracked<bool>` task-tier accumulator) and provenance
  masks; update `attribute`, `LoadedLayer::merge`, the task fold callback, `Masks` and `leaves`.
  Masks use `declares_some()` for tiered `cache.enabled`; plain-field clears are explicit masks;
  contributor clears are rejected.
- Keep the project-seeded cache fold; add base-aware nullable-leaf restore for `enabled`,
  `remote` and `key.defaults`; derive `cache.enabled` from `CacheEnabled::resolve` after
  validating the pre-derivation value. Do not fold task-only or copy whole `key` subtrees.
- Add `merge_task_map_present` and preserve the R09.1 re-merge test.
- Change `has_fields_beyond_inherit` to `base || extends.is_value() || ...`; add
  `{ inherit: false, base: true }` and `{ inherit: false, base: false }` fixtures, plus
  `{ inherit: false, exec: null }`.
- Implement `OutputLogsLayer`/`MergeGlobLayer` serde/schema/merge, including the decided bare
  `[]` include-side clear.
- Add fixtures: absent/null/value per family; null clears within the layer chain; project cache
  values survive task nulls with no `ProvenanceMismatch`; project output logs/redaction survive
  task nulls; `extends`-template values are cleared by task nulls; applied task-tier
  `cache.enabled` survives a task null and the project tier applies only when no applied
  declaration exists; redaction union; glob sides; env vars absent vs `{}`; inherit+null;
  `cache.output.logs` omitted vs explicit task override (non-nullable, uses replace);
  update `layer.rs` `null_is_absent` and `explicit_defaults_are_present` Option-shape assertions;
  contributor `description/output_logs/cache.key.defaults: null` is `ForbiddenForm`; explicit
  plain-field clear + plugin produces the cleared effective value and masks the plugin notice;
  two explicit layers, `description: "x"` then `description: null`: effective description absent
  and the contributor notice remains masked; tiered `cache.enabled` value-then-clear unmasks the
  applied notice, and unmasks the plugin notice only when no applied declaration exists.
- **Check:** `cargo test -p omni_configurations -p omni_api -p omni_context -p omni_core
  -p omni_glob_config -p omni_retry_config -p omni_task_output_logs
  -p omni_generator_configurations`; clippy/fmt; `cargo check --workspace --all-targets`; schema
  structural assertions.
- **Undo:** revert; no persistent data change, but configuration output may change.
- **Risk:** the largest slice; review the eager-optionality rule, `extends` exception,
  redaction/glob shapes, task-map resolve-on-absent and tracked presence.

### S3 — Remove eager merge and add explicit helpers

- Apply the S0 disposition: drop `Merge` from finalized top-level types; keep shared leaf
  `Merge`; add/retain named helpers for post-finalization merges.
- Update `project_data_extractor.rs` output-log/redaction/glob merges.
- Implement the `layer_migration.rs` disposition recorded in S0.
- Exclude workspace config and `RemoteCacheConfiguration`.
- **Check:** `cargo test -p omni_configurations -p omni_context -p omni_execution_plan
  -p omni_task_executor -p omni_retry_config -p omni_task_output_logs -p omni_glob_config`;
  clippy/fmt; `cargo check --workspace --all-targets`.
- **Undo:** revert S3 only; S1/S2 remain.
- **Risk:** public API break; compile-driven migration and the S0 inventory contain it.

### S4 — Docs, migration and integration

- Update RFC 0024 null-behavior text and C23; explicitly amend the “do not invent a generic null
  deletion rule” wording and the `{ inherit: false, exec: null }` suppression sentence in 007.01,
  and cite the R10 scope.
- Update R09 fixture 5/C27 for `{ inherit: false, exec: null }`.
- Add the worked example and release note: null clears within a layer chain, rejects elsewhere;
  env vars serialization; eager merge changes. Update
  `apps/site/content/docs/guides/task-declarations-object-only.mdx` and put release-note text in
  the PR description / `CHANGELOG.md` (the repo’s generated changelog is the canonical release
  note; do not create a new release-notes tree).
- Run broad checks and independent review.
- **Check:** all checks; no PR #227 changes.
- **Undo:** revert docs only.

## Worked example

Inputs:

```yaml
# base/project.omni.yaml
name: web
output_logs: failed
redact: { env: { only: [SECRET] } }
cache: { enabled: false, remote: false, key: { defaults: false } }
tasks:
    build:
        exec: old
        output_logs: { new: all }
        cache: { enabled: true, remote: true, key: { defaults: true } }
        dependencies: ["^build"]
```

```yaml
# web/project.omni.yaml
tasks:
    build:
        exec: new
        output_logs: null # clears the task-layer output_logs only
        cache:
            enabled: null # clears the task-layer enabled only
            remote: null # clears the task-layer remote only
            key: { defaults: null } # clears the task-layer defaults only
        dependencies: { replace: [] }
```

Expected:

- `build.exec = new`.
- Task-layer `output_logs` is cleared, so the project-level `failed` applies.
- Task-layer `cache.enabled` is cleared; project `cache.enabled: false` survives, no
  `ProvenanceMismatch`.
- Task-layer `cache.remote` is cleared; project `remote: false` survives.
- Task-layer `cache.key.defaults` is cleared; project `defaults: false` survives.
- `dependencies` is empty; no implicit `^build` edge.
- Base redaction still applies: project `env.only` contains `SECRET`.
- A task-level `redact.env.only: null` is rejected; `redact.env: null` clears the task policy and
  lets project policy apply.
- `{ inherit: false, exec: null }` on another task yields a fresh commandless task.

Also check the glob side: `cache.key.files: { include: { append: [...] } }` retains the base
exclude side; `include: null` is rejected; `replace: []` clears the include side.

## Verification fixtures

1. `Presence<T>`: missing → `Absent`; value → `Value`; `null` → error.
2. `Presence<Option<T>>`: missing → `Absent`; `null` → `Value(None)`; value → `Value(Some(v))`.
3. Serialization: `Absent` omitted; `Value(None)` emits `null`; values emit normally.
4. Schema: `Presence<T>` optional and non-nullable; `Presence<Option<T>>` optional and nullable;
   `DictConfigOf<Element>` / `ListConfigOf<Element>` names are stable.
5. Merge: `Absent` no-op; `Value(None)` clears; `Value(Some(v))` replaces/recurses; `Value(None)`
   survives composition.
6. Null scope: task `output_logs: null` does not clear project `output_logs`; task
   `redact.args: null` does not clear project policy; task `cache.enabled: null`,
   `cache.remote: null` and `cache.key.defaults: null` leave the project values intact and do
   not cause `ProvenanceMismatch`.
7. Collections reject `null`; `replace: []` / `replace: {}` clear.
8. Structural markers: `base` false/absent equivalent; `inherit` true/absent equivalent; null
   rejected; `{ inherit: false, exec: null }` is a fresh task.
9. Tracked presence: `cache.enabled: null`, `description: null`, `cache.key.defaults: null`,
   `output_logs: null` clear the earlier declaration and update provenance masks.
10. Task map re-merge: absent incoming map resolves stale suppressions.
11. Redaction: `all: null` clears the facet; `only`/`except` null rejected; outer null clears the
    policy.
12. Glob sides: absent side retained; `include: null` rejected; `replace: []` clears the side.
13. Env vars: absent vs `{}` serialization; `env.vars: null` rejected for project and task.
14. Eager types no longer implement `Merge` where S0 says so; shared helpers still merge.
15. A finalized config equals the old effective config except for documented null changes.
16. `null_is_absent` is replaced by explicit absent/null/value tests.
17. `ProvenanceMismatch` still fires for a corrupted side channel; a task
    `cache.enabled: null` does not fire it.
18. Non-nullable structured `Presence<T>` (for example `Presence<DictConfig<...>>`) rejects
    `null`; `Presence<Option<String>>` finalizes to the eager `Option<String>`.
19. `TeraExprBoolean` does not gain `Copy`/`Eq` assumptions through `Presence`; the
    `TaskConfiguration.enabled` derive set stays correct.
20. `ProjectLayer.tasks` remains optional, non-nullable, and uses the
    `oneOf [task object, alias object]` task schema after `Presence<TaskMap>`.

## Migration impact

- Fields using `Presence<Option<T>>`: explicit `null` now clears earlier declarations, with
  scope depending on the field:
    - **Plain fields** (`description`, `output_logs`, `cache.key.defaults`) **within the composed
      chain**: an explicit clear clears lower file and contributor declarations and masks their
      notice. Contributor clears themselves are rejected.
    - **Tiered `cache.enabled`:** a task/project clear removes only that explicit tier; applied,
      plugin and host candidates still decide. Project cache values survive task clears and no
      `ProvenanceMismatch` is raised.
    - **Project→task extraction:** a task `output_logs`/`redact`/`cache.remote` clear does not
      override project/workspace values.
    - Env vars are non-nullable; their clear is `replace: {}`, not `null`.
- Fields using `Presence<T>`: explicit `null` is rejected. `cache: null`, `env: null`,
  `redact: null`, `extends: null`, and task `enabled`/`interactive`/`persistent` are rejected;
  clear their children, use `[]` for `extends`, or use collection operators.
- `{ inherit: false, exec: null }` changes from suppression to a fresh commandless task.
- `{ inherit: false, base: false }` changes from `Fresh` (because `base: Some(false)` counted as
  a field) to suppression, matching “base false is absence-equivalent.” State this in the R09
  §interaction update and the release note.
- `TaskEnvConfiguration.vars` becomes non-optional; `env.vars: null` is rejected for tasks and
  projects. Use `replace: {}`; serialization omits empty vars.
- Redaction: `all: null` clears the facet; `only`/`except: null` rejected; outer null clears the
  policy.
- Glob sides: `include: null` / `exclude: null` rejected; use `replace: []` or the operators.
- Finalized types lose `Merge`; shared value types keep it or use named helpers.
- Schema names change to `DictConfigOf<Element>` / `ListConfigOf<Element>`; nullability changes
  per field.
- No persistent data migration and no cache-key version bump.

## Risks and mitigations

| Risk                                                           | Mitigation                                                                                                                                                                                         |
| -------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Null-clears surprises existing configs                         | Eager-optionality rule, optional-field list, null-scope section, release note, fixtures.                                                                                                           |
| Post-finalization merges break when eager `Merge` is removed   | S0 inventory; keep shared `Merge` or named helpers; `layer_migration` disposition.                                                                                                                 |
| Tracked `cache.enabled`/provenance cannot represent clears     | Tri-state tracked value; update `attribute`, merge, fold, masks/leaves; fixtures.                                                                                                                  |
| Task `cache.*: null` clears project cache values               | Project-seeded fold + base-aware nullable-leaf restore; do not copy nested `key`/`files`; derive `cache.enabled` from tier resolution after validating; project-value and operator-order fixtures. |
| A clear wrongly masks a plugin/applied tier that still decides | Tiered `cache.enabled` uses `declares_some()` plus a per-task state machine; plain-field clears mask only their own field; contributor clears are rejected; fixtures.                              |
| `Tracked::Cleared` collapses to `Absent`                       | Task-tier accumulator is `Tracked<bool>`; `task_auth`, `replay_decided` and `from_applied` keep the distinction.                                                                                   |
| Task map re-merge regresses                                    | Specialized `merge_task_map_present`; keep R09.1 test.                                                                                                                                             |
| `inherit` default flips to false                               | Exact `default_true`/`is_true` attributes; test absent/true/false.                                                                                                                                 |
| `{ inherit: false, exec: null }` semantics change silently     | Document fresh-task behavior; fixture; RFC/R09 updates.                                                                                                                                            |
| Output-log/redaction shapes are underspecified                 | Concrete `OutputLogsLayer`, `MergeGlobLayer`, `RedactPolicyLayer` definitions; schema tests.                                                                                                       |
| Schema name collisions                                         | Deterministic `DictConfigOf<Element>` / `ListConfigOf<Element>`; profile override.                                                                                                                 |
| Env vars output changes                                        | `skip_serializing_if` for empty vars; fixture absent vs `{}`.                                                                                                                                      |

## Open questions

None blocking. S0 resolves the eager-`Merge` disposition and the final location of `RetryLayer`.
All user-facing null, schema, redaction, glob and env-vars decisions are recorded above.

## Status

Revised after seven independent reviews. Field classification follows the eager-field rule;
plain field clears decide within the composed layer chain, tiered `cache.enabled` clears do not
override applied/plugin/host candidates, and project→task extraction is not cleared. The
project→task cache boundary is a base-aware fold with nullable-leaf restore and `Tracked<bool>`
task-tier provenance; masks are field-specific, with applied declarations correctly masking
plugin records; contributor clears are rejected via a generic `no_clears` walk; redaction, glob
sides, env vars and schema names are decided; S0 inventories eager `Merge` and finalization flow.
Pending eighth review. PR #227 is untouched.

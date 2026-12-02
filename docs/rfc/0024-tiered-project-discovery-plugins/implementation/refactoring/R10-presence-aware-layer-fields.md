# R10: Presence-aware layer fields and merge-only layers

**Type:** refactor + intentional pre-v1 schema/loader change · **Size:** Large · **Risk:** High
**Depends on:** R04, R09 · **Follows:** R09 task merge simplification

## Assessment

| Point | Answer |
| --- | --- |
| Kind | **Large.** It changes the representation of every layered field, adds layer equivalents for shared types, removes merge from eager types, and touches schema, finalization and tests across the config crates. |
| Risk tier | **High.** `null` semantics change for fields that can be cleared, explicit `null` becomes an error elsewhere, and eager types lose `Merge`. These are public configuration and API contracts. |
| How much changes | `config_utils` (`Presence<T>`, collection bounds, merge helpers), `omni_configurations` layer/eager types, `omni_api` schemas, `omni_context` finalization, tests and docs. |
| How much is unknown | Bounded. The main unknowns are the exact field-by-field classification, whether `Value(None)` clears or resets to a default, and how much shared code assumes eager `Merge`. |
| How hard it is to undo | Code-revertible. No persistent data migration. Existing configs that use `null` as omission will either clear or fail, which is the intended pre-v1 break. |
| People and time | One implementer plus an independent reviewer; roughly 2–3 weeks across the slices. |
| Execution shape | Utility + collection bounds; migrate layered types; remove eager merge; docs/integration. Broad checks once at integration. |
| Checks | `cargo test -p config_utils`, `-p omni_configurations`, `-p omni_api`, `-p omni_context`; clippy/fmt for each; schema snapshots; planner/executor tests where finalized tasks change. |
| Next step | `swe-execute` / `swe-author` after R09 and this plan are approved. |
| What would move it up | A persisted-data migration, a cache-key version bump, or a requirement to keep eager `Merge` as a public API. |

## Goal

Make absence, explicit null and a value three distinguishable concepts where the field needs
them, and make every type that participates in layering own its own merge.

**Done means**

- `Presence<T>` exists and represents `Absent | Value(T)`.
- Nullable fields use `Presence<Option<T>>`, giving `Absent | Value(None) | Value(Some(T))`.
- Every layered type has a layer equivalent; layer types own merge.
- Eager/finalized types no longer implement `Merge`, and `DictConfig`/`ListConfig` no longer
  require their element type to implement `Merge`.
- The hybrid null policy is explicit: `Value(None)` clears optional scalar/nested fields;
  collections and structural markers reject null and use their existing clear operators.
- Schema output expresses nullability per field: `Presence<T>` is not nullable;
  `Presence<Option<T>>` is nullable.
- Tests, schema snapshots and docs cover absent, null and value for each field family.

## Scope

**In scope**

- `config_utils`: `Presence<T>`, serde/schema/merge helpers, and relaxing collection bounds.
- `omni_configurations`: layer/eager type pairs, migration of layer fields, removal of eager
  merge implementations.
- `omni_api`: schema output and tests.
- `omni_context`: finalization/extraction call sites.
- RFC 0024 null-policy updates and a release note.

**Out of scope**

- PR #227 and the separate contract work.
- Execution-graph, planner and cache-identity changes beyond the finalized task shape.
- A new null-clears syntax for collections; they keep `replace: []` / `replace: {}`.
- A general rewrite of provenance. Retain explicit-null information where the existing
  provenance model already carries a declaration; otherwise finalization maps it to the default.

## Observed current behavior

- Layer fields use `Option<T>`. Missing and explicit `null` both deserialize to `None`.
- `layer.rs` has a test named `null_is_absent`; `config_utils::replace_if_some` documents that
  explicit `null` deserializes to `None`.
- RFC C23 says `cache.enabled: null` supplies no replacement; it is not deletion.
- `extends: null` currently inherits; `extends: []` clears.
- R09.1 delivers profiled collections: `DictConfig<T, P>` and `ListConfig<T, P>`. The default
  profiles still need `T: Merge`; R10 adds eager/immutable profiles for types that drop `Merge`.
- Eager types have their own merge implementations, duplicating the layer rules:
  `TaskConfiguration::merge`, `TaskConfigurationLongForm::merge`,
  `ProjectConfiguration::merge`, `CacheConfiguration::merge`, `TaskOutputConfiguration`, etc.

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
pub description: Presence<Option<Replace<String>>>,

#[serde(default, skip_serializing_if = "Presence::is_absent")]
pub name: Presence<String>,
```

### State mapping

| Field type | Missing | `null` | Value |
| --- | --- | --- | --- |
| `Presence<T>` | `Absent` | error | `Value(T)` |
| `Presence<Option<T>>` | `Absent` | `Value(None)` | `Value(Some(T))` |

There is no `Null` variant. Null is a present value whose inner type is `Option<T>`. This avoids
a four-state type and makes the allowed states explicit in the field type.

### Serde

```rust
impl<'de, T: Deserialize<'de>> Deserialize<'de> for Presence<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Presence::Value)
    }
}
```

- Missing is handled by `#[serde(default)]`, which produces `Absent`.
- `Presence<T>` sees a present `null` as a `T` deserialization error unless `T` itself accepts it.
- `Presence<Option<T>>` sees `null` as `Option::None`, producing `Value(None)`.
- Serialization skips `Absent`; `Value(None)` emits `null`; `Value(Some(v))` and `Value(v)` emit
  the value.

### Schema

- `Presence<T>` delegates to `T`'s schema; with `serde(default)` the property is optional and not
  nullable.
- `Presence<Option<T>>` delegates to `Option<T>`'s schema; the property is optional and nullable.
- JSON Schema cannot express “absent” as a value. It only expresses optionality and nullability;
  the field type is the source of truth for the three-state semantics.

### Merge policy

`Presence<T>`:

- `Absent` over anything: no-op.
- `Value(v)` over `Value(old)`: replace or recurse, by field.

`Presence<Option<T>>`:

- `Absent` over anything: no-op.
- `Value(None)` over anything: clear/reset the inherited value.
- `Value(Some(v))` over `Value(Some(old))`: replace or recurse.
- `Value(Some(v))` over `Value(None)` or `Absent`: set the value.

`Value(None)` stays `Value(None)` through composition so provenance can distinguish an explicit
clear from an omission. Finalization maps it to the field default or `None`.

### Hybrid field taxonomy

| Field family | Type | Clear behavior |
| --- | --- | --- |
| Structural marker (`base`, `inherit`) | plain `bool` with `serde(default)` | Absent and false equivalent; `null` rejected. `inherit` defaults to `true`. |
| Required-at-finalization name | `Presence<String>` | Absent until finalization; `null` rejected. |
| `extends` | `Presence<SingleOrMany<String>>` | `[]` clears; `null` rejected. |
| Optional scalar (`description`, `exec`, `enabled`, `interactive`, `persistent`, `cache.enabled`, `cache.remote`) | `Presence<Option<Replace<T>>>` | `null` clears; omission inherits. |
| Optional nested settings (`cache`, `env`, `redact`, `retry`, `output_logs`) | `Presence<Option<...Layer>>` | `null` resets the subtree; omission inherits. |
| Collections/maps (`dependencies`, `with`, `args`, `env.vars`, `meta`, `cache.key.env`, `cache.key.files`, `cache.output.files`) | `Presence<DictConfig<_>>` / `Presence<ListConfig<_>>` | `null` rejected; clear with `replace: []` / `replace: {}`. |
| `tasks` | `Presence<TaskMap>` | `null` rejected; clear with `{ replace: {} }` or per-task `inherit: false`. |

The exact classification is an open question, but the type choice is the policy: a field is
nullable only when its type says `Option<T>` inside `Presence`.

### Merge-only layers

Once every layered type has a layer equivalent:

- Eager types drop `Merge` derives and manual implementations.
- Only layer types implement merge.
- Finalization is `Layer -> eager` with defaults, not `eager.merge(eager)`.

Enabling change delivered by R09.1: collection types are profiled rather than requiring a
nameless element `Merge`:

```rust
pub type DictConfig<T> = /* profiled collection with DefaultDictConfigProfile */;
pub type ListConfig<T> = /* profiled collection with DefaultListConfigProfile */;
```

R10 adds eager/immutable profiles (for example a replace-only dictionary profile and a
no-op list profile) for types that drop `Merge`. Then `DictConfig<TaskConfiguration, EagerProfile>`
and `ListConfig<TaskDependency, EagerProfile>` work even though the element types are no longer
mergeable. `MergeGlobConfig<T>` follows the same profile approach.

R10 also changes `ProjectConfiguration.tasks` / `finalize_tasks` to the eager task-map profile
instead of the layer `TaskMap` profile.

`Replace<T>` may remain as a layer-field marker for “present value replaces” if it earns its
place; otherwise the layer merge helpers express replace-vs-recurse directly.

## Decided

These were open and are now settled:

- **`Value(None)` clears the inherited declaration.** Composition keeps `Value(None)` so an
  explicit clear is distinguishable from an omission. Finalization maps it to the field default
  or `None`.
- **Hybrid taxonomy.** Null is allowed only for optional scalar and optional nested fields.
  Collections/maps and structural markers reject null and keep `replace: []` / `replace: {}` as
  their clear operations.
- **Eager `Merge` is removed in R10.** Layer types own merge; eager/finalized types become plain
  data; `DictConfig` / `ListConfig` / `MergeGlobConfig` bounds are relaxed.
- **`TaskConfiguration` becomes the plain long-form struct.** The one-variant enum is removed in
  R09; R10 does not reintroduce a wrapper.
- **R10 covers project, task, cache and env layers only.** Workspace configuration stays out
  unless it gets its own layer model later.
- **Structural markers are plain `bool`.** `base` and `inherit` use `serde(default)`; absent and
  false are equivalent, `null` is rejected, and `inherit` defaults to `true`.
- **No `Nullable<T>` alias.** Use `Presence<Option<T>>` directly.

## Steps

### S1 — Presence utility and collection bounds

- Add `Presence<T>` to `config_utils` with `Default = Absent`, serde, schema, `is_absent`,
  `value`, `into_option`, `map`.
- Add merge helpers: `merge_present`, `merge_nullable`, `replace_present`, `replace_nullable`
  and a per-declaration `replace_declaration`.
- Add eager/immutable collection profiles for types that drop `Merge`; keep the default
  profiles' `T: Merge` behavior. Update `ProjectConfiguration.tasks` / `finalize_tasks` to the
  eager task-map profile. `MergeGlobConfig<T>` follows the same profile approach.
- Tests: absent/null/value round-trip, schema nullability, merge clear/replace/recurse, and
  collection usage without `T: Merge`.
- **Check:** `cargo test -p config_utils`, clippy/fmt.
- **Undo:** revert; no behavior change yet.

### S2 — Migrate layered types to presence

- Add layer equivalents for shared types that still mix layer and eager use, such as
  `TaskEnvLayer`, `RetryLayer`, `RedactLayer` and any output-log layer needed.
- Migrate `ProjectLayer`, `TaskLongFormLayer`, `CacheLayer`, `CacheKeyLayer`,
  `TaskOutputLayer`, `ProjectEnvLayer` and their nested types to `Presence<T>` /
  `Presence<Option<T>>` using the hybrid taxonomy.
- Use plain `bool` for `base` and `inherit`; reject `null`.
- Update finalization to map `Absent`/`Value(None)` to defaults and `Value(Some(v))` to values.
- Tests: absent/null/value per field family; null clears for nullable fields; null rejected for
  non-nullable fields; schema snapshots.
- **Check:** `cargo test -p omni_configurations`, `cargo test -p omni_api`, clippy/fmt.
- **Risk:** the largest slice; review the field taxonomy and null-clears semantics carefully.

### S3 — Remove eager merge

- Remove `Merge` from eager/finalized types and delete their manual merge implementations.
- Update `ProjectConfiguration`, `TaskConfiguration`, `CacheConfiguration`,
  `TaskOutputConfiguration`, `ProjectEnvConfiguration`, `TaskEnvConfiguration`,
  `RetryConfiguration`, `RedactConfiguration`, `OutputLogsConfiguration`, and any others found.
- Update the loader, tests and any callers that merged eager configs to compose layers instead.
- **Check:** `cargo test -p omni_configurations -p omni_context -p omni_execution_plan
  -p omni_task_executor`; clippy/fmt.
- **Risk:** public API break; record it in the release note.

### S4 — Docs, migration and integration

- Update RFC 0024 null-behavior text and C23; add absent/null/value fixtures.
- Add a release note: `null` now clears for nullable fields and is rejected for non-nullable
  fields; eager config merge is gone.
- Run the broad checks once and review the combined change independently.
- **Check:** all checks above; no PR #227 changes.

## Verification fixtures

1. `Presence<T>`: missing → `Absent`; value → `Value`; `null` → error.
2. `Presence<Option<T>>`: missing → `Absent`; `null` → `Value(None)`; value → `Value(Some(v))`.
3. Serialization: `Absent` omitted; `Value(None)` emits `null`; values emit normally.
4. Schema: `Presence<T>` optional and non-nullable; `Presence<Option<T>>` optional and nullable.
5. Merge: `Absent` no-op; `Value(None)` clears; `Value(Some(v))` replaces/recurses; `Value(None)`
   survives composition.
6. Collections reject `null`; `replace: []` / `replace: {}` clear.
7. Structural markers use plain bool; `null` rejected; `inherit` defaults true.
8. Eager types no longer implement `Merge`; `DictConfig<T>` works without `T: Merge`.
9. A finalized config equals the old effective config except for documented null changes.
10. `null_is_absent` is replaced by explicit absent/null/value tests.

## Migration impact

- Fields using `Presence<Option<T>>`: explicit `null` now clears/resets instead of being ignored.
  This is the intentional hybrid change.
- Fields using `Presence<T>`: explicit `null` is rejected. Configs that relied on null-as-omission
  must remove the key.
- Eager types are no longer mergeable. Callers must compose layers and finalize.
- Schema changes: nullable only where the layer type is nullable; no defaults on layer fields.
- No persistent data migration and no cache-key version bump.

## Risks and mitigations

| Risk | Mitigation |
| --- | --- |
| Null-clears surprises existing configs | Field taxonomy table, release note, explicit absent/null/value fixtures. |
| A field is given the wrong presence type | Review every layer field; schema tests show nullability. |
| Shared types cannot be split cleanly | Add layer equivalents in S2 before removing eager merge in S3. |
| Eager merge removal breaks callers | Compile-driven migration; keep R10 separate from R09. |
| `Value(None)` provenance is lost | Retain it through composition; finalization only maps at the end. |
| Schema definition names remain noisy | Optional follow-up: rename generic defs or add a schema-only task-map type. |

## Open questions

- **Exact field classification.** The hybrid policy is decided, but each field family still needs
  its final type. Use the taxonomy table above as the starting point and settle each by-family
  type in the PR that touches it.
- **Schema definition naming.** Separate follow-up; do not block R10 on renaming
  `DictConfigN` / `ListConfigN`.

## Status

Planned as the follow-up to R09. Not implemented. PR #227 is untouched.

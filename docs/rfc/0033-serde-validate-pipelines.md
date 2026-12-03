# RFC 0033: `serde_validate` validation pipelines

**Status:** All steps implemented and independently reviewed PASS; PR pending.
This revision replaces the adapter-only draft with a pipeline API built on
`Validate`, a blanket `Adapter` implementation and four named-field macros:
concrete `declare_adapter!` / `declare_pipeline!` for one target, and generic
`declare_generic_adapter!` / `declare_generic_pipeline!` for a reusable
`serde(with)` module.

**Readers:** The implementer and independent reviewer of the `serde_validate`
revamp, and the owners of the crates migrated to it.

**Context:** `crates/serde_validate` currently exposes `StaticValidator`,
`Validator`, `Validated`, `validate`/`validate_static` and the
`declare_*_validator!` macros. `omni_plugin` (on
`feat/plugin-contract-crate` at `dc4103c3`) uses `serde_with` plus a local
`RawJson` parser for strict JSON. This RFC replaces the validator API with a
pipeline API, migrates every consumer, and removes `StaticValidator`. Re-run the
inventory if that branch moves before Step 6/7.

## Assessment

| Question | Assessment |
| --- | --- |
| Kind | **Large.** This replaces the public API of `serde_validate` and migrates its consumers. At plugin-branch `dc4103c3` there are 15 `declare_static_validator!` calls, 15 concrete validator implementations including `UniqueJsonKeys` (17 `impl.*StaticValidator` lines before filtering the two infrastructure impls), and 41 `deserialize_with` occurrences (two are the unrelated `deserialize_output_logs_layer`; `deserialize_tasks` survives only on the stale local `main`, not on this branch head or `origin/main`). Several owners and multiple reviewable slices. |
| Risk tier | **High.** Public API replacement, configuration parsing, and plugin wire-contract parsing. A missed field, changed stage order, or changed duplicate-key behavior can silently change what configurations and plugin payloads are accepted. |
| How much changes? | `serde_validate` gains `Validate`, `Adapter`, a blanket `Adapter` bridge, `OptionAdapter`, `declare_adapter!`, `declare_pipeline!`, `declare_generic_adapter!` and `declare_generic_pipeline!`; `omni_plugin` keeps its own `UniqueMap` and uses `declare_generic_adapter!` for its adapter boilerplate; `StaticValidator`, `Validator`, `Validated`, the old macros and the free validation functions are removed. Consumers implement `Validate` and use `#[serde(with = "...")]`; plugin duplicate-key `BTreeMap` fields keep `deserialize_with` against the new unique-map adapter, while plugin `meta`/`args` keep `strict_value_map_opt` semantics and generator `UnorderedMap` fields use generated adapter modules. `omni_plugin` drops `serde_with`. No field types, wire formats or persisted data change. |
| How much is unknown? | The design decisions are recorded below: fixed macro grammar, generic-adapter constraint, per-field option-map behavior, unique-map contract and self-contained generated code. Step 6 was implemented on this branch based on the unmerged `feat/plugin-contract-crate` branch. |
| How hard is it to undo? | Easy per slice: revert the slice and restore the old call sites and macros; the old API is removed only in the final slice. No data, stored format or wire version is involved. |
| Who and how long? | One integration owner, per-slice implementers and an independent reviewer. Several PRs over days or weeks. |
| Execution shape | Core API first, then shared validators and all their call sites, then independent configuration-crate slices, then `omni_plugin`, then removal. Each slice leaves the workspace working; the old API remains until the final slice. |
| Checks and next step | Per-crate `cargo fmt`, `cargo clippy -- -D warnings` and `cargo test`; `trybuild` UI tests; differential old-vs-new validator tests; config/plugin integration tests; final symbol grep and workspace check. Next step: review this revision, then implement Step 1. |
| What would move the work up? | Changing validation rules, accepted configuration shapes or plugin wire behavior; introducing structured/aggregated errors as a public type; moving strict JSON into `serde_validate`; or a persisted-data change. Those need a new assessment and, for wire changes, contract review. |

## Goal and done

**Goal:** `Validate<T>` is the single validation trait. A validator is also an
`Adapter<T>` through one blanket implementation. A generated `serde(with)`
module serves simple validators, composed pipelines and parse-time adapters.
`StaticValidator` and the old API are gone.

**Done means:**

1. `serde_validate` exposes `Validate<T>`, `Adapter<T>`, the blanket
   `Adapter<T> for V where V: Validate<T>`, `OptionAdapter<A>`,
   `declare_adapter!`, `declare_pipeline!`, `declare_generic_adapter!` and
   `declare_generic_pipeline!`. `omni_plugin` owns `UniqueMap`.
2. `StaticValidator`, `Validator`, `Validated`, `validate`,
   `option_validate`, `validate_static`, `option_validate_static`,
   `declare_validator!`, `declare_static_validator!` and the tuple compound
   impls are removed.
3. Every existing validator implements `Validate<T>` with the same validation
   rules and error strings.
4. Every former `deserialize_with` field either uses `#[serde(with = "...")]`
   / `::option`, or is one of these documented exceptions:
   - a plugin duplicate-key `BTreeMap` field that keeps `deserialize_with`
     against `UniqueMap`;
   - a `JsonSchema`-deriving field that keeps
     `deserialize_with = "<module>::deserialize"` because schemars 1.2.3
     rejects `serde(with = "module")` on that field. Serialization remains the
     field's default, so behavior is unchanged.
   Plugin `meta`/`args` keep their `strict_value_map_opt` `null`-accepting
   semantics; generator `UnorderedMap` fields use generated adapter modules. The
   unrelated `deserialize_output_logs_layer` fields are excluded.
   `deserialize_tasks` is absent from `dc4103c3` and `origin/main`; if a
   different merge target still has it, exclude it too. No field types change.
5. All four macros use fixed-order named fields only; `declare_pipeline!` and
   `declare_generic_pipeline!` support `short_circuits: true` (default) and
   `short_circuits: false` (compound), with tests for both.
6. `omni_plugin` uses the new adapters for strict JSON and unique maps;
   `serde_with` is removed from the plugin and from the workspace.
7. Per-crate tests, `trybuild` UI tests and differential tests pass; a final
   repository search finds no removed symbols outside the documented
   exceptions.

**Out of scope, on purpose:**

- Changing what is valid. Names, Tera expressions, regexes, paths, source
  uniqueness, projection IDs and plugin duplicate-key rules stay as they are.
  The unique-map adapter preserves the current `serde_with` error text and the
  current optional-map `null` rejection.
- Changing configuration or plugin wire formats, field names or schemas.
- Field wrapper types such as `Validated<T, V>`. The primary interface is serde
  attributes.
- A generic parse adapter over the target itself, such as
  `StrictJsonAdapter<T>: Adapter<T>`; it conflicts with the blanket impl. Use a
  concrete adapter or a tied-target generic adapter such as
  `UniqueMap<K, V>: Adapter<BTreeMap<K, V>>`.
- Generic macros with lifetime or const generic parameters. They support type
  parameters only.
- Structured multi-error reporting. Compound mode reports a single string; see
  [Error behavior](#error-behavior).
- Moving `StrictJson`/`RawJson` into `serde_validate`.
- Persisted data, caches or migrations.

## Scope and impact

| Area | Files and consumers |
| --- | --- |
| Core API | `crates/serde_validate/src/{lib.rs,validate.rs,adapter.rs,pipeline.rs}` (new/rewritten), `Cargo.toml` (`serde_json`/`trybuild` dev-dependencies), `tests/`, `tests/ui/`; delete `validator.rs`, `validated.rs`, `macro_helpers.rs`, `impls.rs` |
| Shared validators | `crates/omni_serde_validators/src/{name.rs,tera_expr.rs}` |
| Config value type | `crates/omni_config_types/src/tera_expr.rs` |
| Workspace configs | `crates/omni_configurations/src/{validators.rs,workspace_configuration.rs,owned_projection.rs,pack.rs}` |
| Generator configs | `crates/omni_generator_configurations/src/validators/*.rs`, `action_configuration.rs`, `generator_configuration.rs` |
| Input schema | `crates/omni_input_schema/src/base.rs` |
| Projection configs | `crates/omni_projection_configurations/src/{id_validator.rs,projection.rs}` |
| Plugin configs | `crates/omni_plugin_configurations/src/validation.rs` |
| Plugin contract (branch) | `crates/omni_plugin/src/json.rs` (`UniqueMap`, generated `unique_map_adapter`, `strict_map`), `strict.rs`, and the `serde(with)` fields in `contribution.rs`, `hook.rs`, `services.rs`, `state.rs` |
| Dependency cleanup | `crates/omni_plugin/Cargo.toml`, workspace `Cargo.toml`, `Cargo.lock`, `crates/omni_plugin/tests/dependency_direction.rs`; `omni_input_schema` drops `serde_validate` but keeps `omni_serde_validators`; `omni_input_provider` drops both; update both `project.omni.yaml` lists; add `publish = false` to `serde_validate` and `omni_plugin` |

**Inventory at plugin branch `dc4103c3`:** 15 `declare_static_validator!`
calls, 15 concrete validator implementations (including `UniqueJsonKeys`), 17
`impl.*StaticValidator` lines before filtering the two infrastructure impls
(`macro_helpers`, `validated.rs`), 2 `impl.*Validator<` lines (`NameValidator`
and the tuple helper; the broader grep also catches the inherent
`ExtractedDataValidator`), and 41 `deserialize_with` occurrences. Two are the
unrelated `deserialize_output_logs_layer` fields; five are the plugin
`strict_map` fields. `deserialize_tasks` exists only on the stale local `main`;
it is absent from `dc4103c3` and `origin/main`. The checked list is:

```sh
git grep -n "declare_static_validator!" dc4103c3 -- 'crates/**/*.rs'
git grep -n "impl.*StaticValidator" dc4103c3 -- 'crates/**/*.rs'
git grep -n "impl.*Validator<" dc4103c3 -- 'crates/**/*.rs' | grep -v StaticValidator
git grep -n "deserialize_with" dc4103c3 -- 'crates/**/*.rs'
git grep -n "validate_static" dc4103c3 -- 'crates/**/*.rs'
```

The migration must use the file/type list from these results, not the counts
alone. The `serde_validate` crate is workspace-internal: no 0.3.0 is published
on crates.io, and the crates.io `serde-validate` name belongs to a different
crate and repository. Removal therefore needs no deprecation release; Step 7
adds `publish = false` to keep it internal. `omni_plugin` is the new, unmerged
contract crate; Step 6 also adds `publish = false` there so its `strict_map`
bound narrowing has no external audience.

## Assumptions and decisions

**Assumptions:**

- Validation rules and error messages are preserved exactly, except where this
  RFC explicitly records a change. The unique-map text matches the current
  `serde_with` message; the compound separator is new behavior and opt-in.
- `feat/plugin-contract-crate` is reviewed at `dc4103c3`, owned by the plugin
  branch owner. Step 6 is a PR against that branch, or a rebase after it lands;
  it is not expected to merge before Step 1. Re-run the inventory before Step 6
  and Step 7 if the branch moves.
- `serde_with` is used only in `crates/omni_plugin/src/json.rs` on that branch.
- `omni_plugin` is the new, unmerged contract crate and has no external
  consumers; Step 6 adds `publish = false`, so narrowing `strict_map`'s generic
  bounds has no external audience.
- All **generated-module/pipeline** targets implement both `serde::Serialize`
  and `DeserializeOwned`, because the generated modules serve serialization as
  well as deserialization and `OptionAdapter` requires `Serialize`. Direct-call
  validators such as `UniqueJsonKeys: Validate<RawJson>` are not generated-module
  targets and need only the traits their call sites use.
- Pipeline modules are declared in the same module as the validator types they
  name, so the generated `use super::*;` resolves those names.
- The old API stays in place until every consumer is migrated; each validator's
  old functions are removed only in the slice that migrates all of that
  validator's call sites.
- A validator may temporarily implement both `Validate<T>` and
  `StaticValidator<T>`. Only `Validate` has the blanket `Adapter` impl, so this
  is not a coherence conflict. Keep the `StaticValidator` impl while any direct
  `validate_static` caller remains, then remove it in Step 7. This lets Step 2
  migrate the shared validators without absorbing every internal caller.

**Resolved decisions:**

| Decision | Choice | Reason |
| --- | --- | --- |
| Primary trait | `Validate<T>` | One value-stage trait for all simple validators |
| Low-level trait | `Adapter<T>` | Keeps parse-time and custom serialization available |
| Bridge | `impl<T, V: Validate<T>> Adapter<T> for V` | A validator is an adapter without an extra wrapper |
| Pipeline representation | Generated concrete `Validator` types, not a generic `Pipeline<A, V>` | A generic pipeline implementing `Adapter<T>` conflicts with the blanket impl (E0119); concrete types do not |
| Stage trait | No separate `PipelineStage`; `Validate<T>` is the value stage and `Adapter<T>` is the parse stage | A unified stage trait would mix `&T` and `Deserializer` inputs, duplicate `Validate`, and would not solve the generic-pipeline coherence issue |
| Macros | Concrete `declare_adapter!` / `declare_pipeline!`; generic `declare_generic_adapter!` / `declare_generic_pipeline!`; fixed-order named fields | Single-stage production modules use `declare_adapter!`; `declare_pipeline!` is for composed stages; generic forms are tested API capability; fixed order makes `macro_rules!` implementable without a TT muncher |
| Generic adapter target | Must be tied to the adapter's generics, not the bare target parameter | `A<T>: Adapter<T>` conflicts with the blanket impl; `UniqueMap<K,V>: Adapter<BTreeMap<K,V>>` does not |
| Error behavior | `short_circuits` option; default `true` | Preserves current first-error behavior; compound mode is opt-in |
| Compound errors | Join stage messages with `"; "` | Serde exposes one error string; avoids introducing a public error type |
| Unique map | `UniqueMap<K,V>` lives in `omni_plugin`; `declare_generic_adapter!` generates its serialize/deserialize/option boilerplate; `strict_map` wraps it and hand-writes only `deserialize_opt` | Keeps a plugin-specific adapter out of the shared crate while exercising the generic macro; owned keys and the exact `serde_with` message are preserved |
| Map/optional behavior | Preserve each field's current adapter: duplicate-key `BTreeMap` fields keep `null` rejection; `strict_value_map_opt` fields keep `null -> None`; generator `UnorderedMap` fields use generated adapter modules | The plugin has two different map behaviors today; a single rule would change accepted input |
| Schema-derived fields | Use `deserialize_with = "<module>::deserialize"` where `schemars::JsonSchema` is derived; use `with` elsewhere | Schemars 1.2.3 rejects `serde(with = "module")` on those fields; default serialization preserves behavior |
| Old API | Remove after migration; no deprecation release | The crate is workspace-internal and has no published 0.3.0; add `publish = false` |
| Strict JSON | Stays in `omni_plugin` as an `Adapter` | Keeps `serde_validate` free of `serde_json` |
| Validate name collision | Generated code uses `$crate::Validate`; user impls use `serde_validate::Validate` or an alias | Config modules already import `garde::Validate` |

**Map field matrix (plugin branch):**

| Field | Current adapter | New mechanism | `null` |
| --- | --- | --- | --- |
| `PlaceholderProjectPayload.tasks` (inside `ProjectContribution`) | `strict_map::deserialize_opt` | `strict_map::deserialize_opt` local to `omni_plugin` | rejected |
| `EnvVars.vars` | `strict_map::deserialize_opt` | same | rejected |
| `meta`, `TaskContribution.args` | `strict_value_map_opt` | `strict_value_map::option` (or alias) | `None` |
| `InferRootsRequest.bindings` | `strict_map::deserialize` | `strict_map::deserialize` local to `omni_plugin` | rejected |
| `StateSnapshot.roots`, `FinalProject.tasks` | `strict_map::deserialize` | same | rejected |
| Generator `UnorderedMap` fields | `validate_umap_*` value validators | generated adapter module (`deserialize_with`) | n/a |

No open decisions block Step 1.

**Accepted trade-off:** `declare_generic_adapter!` has a production consumer:
`omni_plugin` uses it for `UniqueMap`'s adapter boilerplate. `declare_generic_pipeline!`
remains a tested API capability without a production consumer; the
`validated_name`/`validated_sources` snippets are illustrative. Production
source pipelines stay per profile with their concrete labels
(`GeneratorLabel`, `ProjectionLabel`, `PackLabel`). The decision is to include
both generic macros in Step 1; dropping them would be a separate scope change.

## API design

### The two traits

```rust
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The simple stage: check a deserialized value.
pub trait Validate<T> {
    fn validate(value: &T) -> Result<(), String>;
}
```

```rust
/// The low-level stage: deserialize a value, optionally checking raw input.
pub trait Adapter<T> {
    fn serialize<S>(value: &T, serializer: S) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
        S: Serializer,
    {
        value.serialize(serializer)
    }

    fn deserialize<'de, D>(deserializer: D) -> Result<T, D::Error>
    where
        D: Deserializer<'de>;
}
```

### The blanket bridge

```rust
impl<T, V> Adapter<T> for V
where
    V: Validate<T>,
    T: for<'de> Deserialize<'de>,
{
    fn deserialize<'de, D>(deserializer: D) -> Result<T, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = T::deserialize(deserializer)?;
        V::validate(&value).map_err(serde::de::Error::custom)?;
        Ok(value)
    }
}
```

A simple validator is therefore an `Adapter` for free. It does not implement
`Adapter` itself.

### Why pipelines are generated, not a generic type

A generic `Pipeline<A, V>` that implements `Adapter<T>` cannot coexist with the
blanket impl above. Rust reports E0119 because downstream code may implement
`Validate` for `Pipeline<_, _>`. Probes and the independent review confirmed the
conflict.

The pipeline is therefore a **concrete generated type**:

- A value-only pipeline generates a unit struct implementing `Validate<T>`.
  The blanket impl supplies `Adapter<T>`.
- A pipeline with an `adapter:` stage generates a unit struct implementing
  `Adapter<T>` directly. It must not also implement `Validate<T>`.
- A generic adapter must have a target tied to its generics. `UniqueMap<K,V>:
  Adapter<BTreeMap<K,V>>` is valid; `StrictJsonAdapter<T>: Adapter<T>` is not.
  The latter conflicts with the blanket impl and is rejected by a UI test.

`OptionAdapter<A>` is safe because it implements `Adapter<Option<T>>`, not
`Adapter<T>`. It also delegates serialization so a custom adapter is not
bypassed:

```rust
pub struct OptionAdapter<A>(PhantomData<A>);

impl<T: Serialize, A: Adapter<T>> Adapter<Option<T>> for OptionAdapter<A> {
    fn serialize<S>(value: &Option<T>, serializer: S)
        -> Result<S::Ok, S::Error>
    where
        T: serde::Serialize,
        S: serde::Serializer,
    {
        match value {
            Some(value) => A::serialize(value, serializer),
            None => serializer.serialize_none(),
        }
    }

    fn deserialize<'de, D>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // A Visitor with `PhantomData<(A, T)>`; `expecting` writes "option";
        // `visit_some` delegates to `A::deserialize`; `visit_none`/`visit_unit`
        // return `None`; invalid non-option input uses serde's standard
        // "invalid type" error.
    }
}
```

### Unique map adapter

`UniqueMap<K, V>` replaces `serde_with::rust::maps_duplicate_key_is_error` for
the plugin's `BTreeMap` fields. It is a parse-time adapter because serde has
already dropped a duplicate key by the time a `Validate<T>` stage runs.

```rust
pub struct UniqueMap<K, V>(PhantomData<(K, V)>);

impl<K, V> Adapter<BTreeMap<K, V>> for UniqueMap<K, V>
where
    K: DeserializeOwned + Ord,
    V: DeserializeOwned,
{
    fn deserialize<'de, D>(deserializer: D)
        -> Result<BTreeMap<K, V>, D::Error>
    where
        D: Deserializer<'de>,
    {
        // Visitor::expecting writes "a map"; deserialize_map drives it.
        // MapAccess::next_entry inserts into BTreeMap; on an existing key
        // return serde::de::Error::custom("invalid entry: found duplicate key").
        // `null`/non-map input uses serde's standard "invalid type" error with
        // expecting "a map"; serialization is the default identity.
    }
}
```

`UniqueMap` supports owned keys. That is sufficient for the plugin's
`String`, `LocalTaskName` and `ProjectRootId` keys. (`ClaimHandle` is a map
value, not a key.) If a future caller needs borrowed keys, add a separate
generic module with `K: Deserialize<'de>`; do not weaken this adapter's
blanket-compatible shape.

`UniqueMap` lives in `omni_plugin`, not `serde_validate`, because it is
plugin-contract-specific. The plugin uses `declare_generic_adapter!` for the
adapter boilerplate:

```rust
declare_generic_adapter!(
    module: unique_map_adapter,
    generics: [K, V],
    target: BTreeMap<K, V>,
    adapter: UniqueMap<K, V>,
    bounds: {
        K: Ord + Serialize + DeserializeOwned,
        V: Serialize + DeserializeOwned,
    },
);
```

That generates `unique_map_adapter::{serialize, deserialize, option}`. The
plugin's `strict_map` module wraps it and hand-writes only the compatibility
`deserialize_opt` entry point, which rejects `null`:

```rust
pub mod strict_map {
    pub use super::unique_map_adapter::{deserialize, option};

    pub fn deserialize_opt<'de, D, K, V>(deserializer: D)
        -> Result<Option<BTreeMap<K, V>>, D::Error>
    where
        K: DeserializeOwned + Ord + Serialize,
        V: DeserializeOwned + Serialize,
    { deserialize(deserializer).map(Some) }
}
```

This is the intended division: the generic macro owns the repetitive
serialize/deserialize/option boilerplate, while the plugin owns its
`UniqueMap` and the `null`-rejecting compatibility wrapper.

### Why there is no separate `PipelineStage` trait

- `Validate<T>` is already the value-stage contract: `stages: [...]` is a
  homogeneous list of `Validate<T>` types.
- `Adapter<T>` is the parse-stage contract. It receives a `Deserializer`, not a
  deserialized `&T`, so it cannot share the `Validate<T>` method shape.
- A unified `PipelineStage<T>` trait would need an associated input or a
  split token/value method, which complicates the simple case and is not used
  by any current stage.
- A stage trait would not allow a generic `Pipeline<A, V>`; the coherence
  conflict with the blanket `Adapter for Validate` remains.

Add a stage trait only when stages need a capability the current model lacks,
such as names for diagnostics, fallible transforms, or structured errors.

### Macro grammar

All four macros use named fields in a **fixed order**. Trailing commas are
accepted. Optional fields are omitted by choosing the matching arm; they are
never positional. This is the grammar Step 1 implements:

```rust
// declare_adapter!
(module: $module:ident, target: $target:ty, adapter: $adapter:ty $(,)?)

// declare_pipeline!
(module: $module:ident, target: $target:ty,
 stages: [$($stage:ty),* $(,)?] $(,)?)
(module: $module:ident, target: $target:ty,
 short_circuits: $short:literal, stages: [$($stage:ty),* $(,)?] $(,)?)
(module: $module:ident, target: $target:ty,
 adapter: $adapter:ty, stages: [$($stage:ty),* $(,)?] $(,)?)
(module: $module:ident, target: $target:ty,
 adapter: $adapter:ty, short_circuits: $short:literal,
 stages: [$($stage:ty),* $(,)?] $(,)?)

// declare_generic_adapter!
(module: $module:ident,
 generics: [$($generic:ident),+ $(,)?],
 target: $target:ty,
 adapter: $adapter:ty,
 bounds: { $($bounds:tt)* } $(,)?)

// declare_generic_pipeline!
(module: $module:ident,
 generics: [$($generic:ident),+ $(,)?],
 target: $target:ty,
 bounds: { $($bounds:tt)* },
 stages: [$($stage:ty),* $(,)?] $(,)?)
(module: $module:ident,
 generics: [$($generic:ident),+ $(,)?],
 target: $target:ty,
 bounds: { $($bounds:tt)* },
 short_circuits: $short:literal,
 stages: [$($stage:ty),* $(,)?] $(,)?)
(module: $module:ident,
 generics: [$($generic:ident),+ $(,)?],
 target: $target:ty,
 adapter: $adapter:ty,
 bounds: { $($bounds:tt)* },
 stages: [$($stage:ty),* $(,)?] $(,)?)
(module: $module:ident,
 generics: [$($generic:ident),+ $(,)?],
 target: $target:ty,
 adapter: $adapter:ty,
 bounds: { $($bounds:tt)* },
 short_circuits: $short:literal,
 stages: [$($stage:ty),* $(,)?] $(,)?)
```

The implementation may use separate `macro_rules!` arms for the optional
combinations; it must not accept arbitrary field reordering. The exact matcher
and expansion are part of Step 1, with tests for every combination. Generated
generic parameter names use `__` prefixes (for example `__S`, `__D`,
`__Visitor`) so user generics named `S`, `D` or `V` do not collide. The
illustrative snippets below keep `S`/`D` for readability; the actual expansion
uses the `__` names.

### Concrete macros

`declare_adapter!` is the low-level form for one `Adapter<T>` with no value
stages:

```rust
declare_adapter! {
    module: strict_value,
    target: Value,
    adapter: StrictJsonAdapter,
}
```

`declare_pipeline!` adds ordered value stages:

```rust
declare_adapter! {
    module: validate_name,
    target: String,
    adapter: NameValidator,
}
```

A single validator stage is already an `Adapter` through the blanket impl, so
single-stage production modules use `declare_adapter!`:

```rust
declare_adapter! {
    module: validate_name,
    target: String,
    adapter: NameValidator,
}
```

An optional `short_circuits` field selects error behavior:

```rust
declare_pipeline! {
    module: validate_display_name,
    target: String,
    short_circuits: false,
    stages: [NameValidator, NotReserved],
}
```

- Omitted `short_circuits` means `true`.
- `true` returns the first stage error immediately.
- `false` runs every stage, collects errors in stage order, and returns one
  error joining them with `"; "`.

A parse stage is added with `adapter:` before `short_circuits`/`stages`:

```rust
declare_pipeline! {
    module: strict_value,
    target: Value,
    adapter: StrictJsonAdapter,
    stages: [NoControlChars],
}
```

The adapter stage always fails immediately on error; there is no value to pass
to later stages. The `short_circuits` option controls the value stages after a
successful adapter stage.

`declare_adapter!` has no `short_circuits` field because it has no value stages.
`declare_pipeline!` with `adapter:` and `stages: []` is equivalent to
`declare_adapter!`; prefer `declare_adapter!` when there is no value stage.
All four macros generate `module` and `module::option`; the concrete forms also
export a `Validator` type, while the generic forms export functions only.

### Generic validators

Generic validator families keep working because `Validate<T>` is generic over
the target. Existing forms migrate directly:

```rust
impl<V: Borrow<String>> Validate<V> for NameValidator { ... }

impl<P, L, T> Validate<T> for SourcesValidator<P, L>
where
    P: SourceConfigProfile,
    T: Borrow<Vec<SourceConfig<P>>>,
    L: SourceKindLabel,
{ ... }
```

The pipeline stage is the concrete instantiation:

```rust
declare_adapter! {
    module: validate_generator_sources,
    target: Vec<SourceConfig<()>>,
    adapter: SourcesValidator<(), GeneratorLabel>,
}
```

`stages: [...]` takes `$stage:ty`, so generic arguments and commas are accepted,
and `target:` is likewise a full type. The generated `Validator` is concrete for
that target, which matches the concrete validator/target pairs used by the
migration.

### Generic macro forms

`declare_generic_adapter!` generates one reusable adapter module:

```rust
declare_generic_adapter! {
    module: unique_map_adapter, // plugin-local adapter
    generics: [K, V],
    target: std::collections::BTreeMap<K, V>,
    adapter: UniqueMap<K, V>,
    bounds: {
        K: Ord + serde::Serialize + serde::de::DeserializeOwned,
        V: serde::Serialize + serde::de::DeserializeOwned,
    },
}
```

`declare_generic_pipeline!` generates one reusable value-stage pipeline:

```rust
declare_generic_pipeline! {
    module: validated_name,
    generics: [T],
    target: T,
    bounds: {
        T: Borrow<String> + serde::Serialize
            + serde::de::DeserializeOwned,
    },
    stages: [NameValidator],
}
```

`adapter:` is available before `bounds:` only when the adapter's implemented
target is tied to the generics, for example
`adapter: UniqueMap<K, V>` with `target: BTreeMap<K, V>`. An adapter generic over
the bare target (`StrictJsonAdapter<T>: Adapter<T>`) is rejected by a UI test;
use a concrete macro or a tied-target adapter. For a generic pipeline with an
adapter, the generated `serialize` delegates to the adapter, `deserialize` calls
the adapter and then the stages, and the `option` module repeats the same
`generics`/`bounds` and calls `super::serialize`/`super::deserialize`.

The `generics` list is the module's type parameters and must contain at least
one entry. It supports type parameters only; lifetimes and const generics are
out of scope. Every generic must appear in `target`, because serde infers it
from the field type at the `serde(with)` call site. Stage-only parameters are not supported: a parameter
that appears only in a stage type is unconstrained at the call site and fails
with E0282. Use a concrete type for stage configuration, such as
`GeneratorLabel` below.

`bounds:` is the explicit where clause used by both generated functions. Bounds
must make `target` implement `Serialize` and `DeserializeOwned`; a bare target
parameter therefore needs both. Bounds are emitted verbatim, so use paths that
resolve at the declaration site, or import them alongside the macro.

Generated shape:

```rust
pub mod unique_map_adapter {
    #[allow(unused_imports)]
    use super::*;

    pub fn serialize<S, K, V>(
        value: &std::collections::BTreeMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
        K: Ord + serde::Serialize + serde::de::DeserializeOwned,
        V: serde::Serialize + serde::de::DeserializeOwned,
    {
        <UniqueMap<K, V> as $crate::Adapter<
            std::collections::BTreeMap<K, V>,
        >>::serialize(value, serializer)
    }

    pub fn deserialize<'de, D, K, V>(
        deserializer: D,
    ) -> Result<std::collections::BTreeMap<K, V>, D::Error>
    where
        D: serde::Deserializer<'de>,
        K: Ord + serde::Serialize + serde::de::DeserializeOwned,
        V: serde::Serialize + serde::de::DeserializeOwned,
    {
        <UniqueMap<K, V> as $crate::Adapter<
            std::collections::BTreeMap<K, V>,
        >>::deserialize(deserializer)
    }

    pub mod option {
        #[allow(unused_imports)]
        use super::*;

        // <$crate::OptionAdapter<UniqueMap<K,V>>
        //  as $crate::Adapter<Option<BTreeMap<K,V>>>>::deserialize(...)
        // (the generated code spells the full BTreeMap path)
    }
}
```

The macro emits the `$adapter` and `$target` tokens verbatim; the example uses
fully qualified paths so the hygiene test can import only the parent module's
stage names. `use super::*` is still emitted for user-provided stage types.

For `declare_generic_pipeline!`, with or without an `adapter:`, the `option`
module repeats the same `generics`/`bounds`, uses a visitor whose `visit_some`
calls `super::deserialize`, and calls `super::serialize` for `Some` and
`serializer.serialize_none()` for `None`. When an adapter is present,
`super::deserialize`/`super::serialize` include it.

Generic modules intentionally export **functions only**, not a `Validator`
type. A generic `Validator<T>` implementing `Adapter<T>` would hit the same
E0119 conflict with the blanket impl as a generic `Pipeline<A, V>`. The
function-only form works with `serde(with)` and `serde(default, with = ...)`,
which is all a reusable field attribute needs. If a pipeline must be used as a
stage in another pipeline, use the concrete macro or name the underlying
validator/adapter type directly.

### Generic stages

A stage is any Rust type that implements `Validate<Target>` under the
declaration's bounds. The macro does not interpret the stage's generic
arguments; it emits them verbatim inside the generated generic functions.

A stage type may itself be generic over the pipeline's parameters:

```rust
pub struct NameValidator<T>(PhantomData<T>);

impl<T: Borrow<String>> Validate<T> for NameValidator<T> {
    fn validate(value: &T) -> Result<(), String> { ... }
}

declare_generic_pipeline! {
    module: validated_name,
    generics: [T],
    target: T,
    bounds: {
        T: Borrow<String> + serde::Serialize
            + serde::de::DeserializeOwned,
    },
    stages: [NameValidator<T>],
}
```

Different stages can consume different pipeline generics:

```rust
declare_generic_pipeline! {
    module: validated_sources,
    generics: [P],
    target: Vec<SourceConfig<P>>,
    bounds: {
        P: SourceConfigProfile,
    },
    stages: [SourcesValidator<P, GeneratorLabel>, NoDuplicateSourceIds<P>],
}
```

`P` appears in the target and is inferred from the field type; `GeneratorLabel`
is concrete, not an unconstrained stage-only parameter. `NoDuplicateSourceIds`
is illustrative; the production source pipelines keep their existing concrete
stage types and labels. `NameValidator<T>` is
only needed when the validator type itself carries a type parameter; a
non-generic unit struct with a generic impl (the current `NameValidator` shape)
remains simpler.

Rules:

- Every generic must appear in `target` and be declared in `generics`; stage
  types may use those generics plus concrete types. Stage-only generic
  parameters are not supported.
- The stage type must implement `Validate<Target>`; the pipeline does not
  adapt or re-map stage types.
- `bounds:` is shared by the whole pipeline. If two stages need incompatible
  bounds on the same target, use separate pipelines or a wrapper stage.
- Concrete macros accept instantiated stage types such as
  `NameValidator<String>`; they cannot accept a free `NameValidator<T>` because
  `T` is not introduced in the generated concrete module.

### Generated shape

For a value-only concrete pipeline:

```rust
pub mod validate_name {
    #[allow(unused_imports)]
    use super::*;

    pub struct Validator;

    impl $crate::Validate<String> for Validator {
        fn validate(value: &String) -> Result<(), String> {
            let mut errors = ::std::vec::Vec::new();
            if let Err(error) =
                <NonEmpty as $crate::Validate<String>>::validate(value)
            {
                if true { return Err(error); }
                errors.push(error);
            }
            // ... next stages ...
            if errors.is_empty() { Ok(()) }
            else { Err(errors.join("; ")) }
        }
    }

    pub fn serialize<S>(value: &String, serializer: S)
        -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serde::Serialize::serialize(value, serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        <Validator as $crate::Adapter<String>>::deserialize(deserializer)
    }

    pub mod option {
        #[allow(unused_imports)]
        use super::*;

        pub fn serialize<S>(value: &::core::option::Option<String>, s: S)
            -> Result<S::Ok, S::Error>
        where
            S: serde::Serializer,
        {
            serde::Serialize::serialize(value, s)
        }

        pub fn deserialize<'de, D>(deserializer: D)
            -> Result<::core::option::Option<String>, D::Error>
        where
            D: serde::Deserializer<'de>,
        {
            <$crate::OptionAdapter<super::Validator> as $crate::Adapter<
                ::core::option::Option<String>,
            >>::deserialize(deserializer)
        }
    }
}
```

The literal `true` above is the macro-substituted `short_circuits` value. With
`false`, the `if` condition is false and the error is pushed. The generated code
uses `$crate::` and `serde::` so it is self-contained in a module that imports
only the target/stage names.

`declare_adapter!` generates the same module and `option` shape with no stages
loop. An adapter pipeline's `option` module uses `OptionAdapter<Validator>` for
both serialize and deserialize, so custom adapter serialization is preserved;
a value-only pipeline may use direct identity serialization. For a concrete
adapter pipeline, the generated `Validator` implements `Adapter<T>` directly and
delegates serialization:

```rust
impl $crate::Adapter<Value> for Validator {
    fn serialize<S>(value: &Value, serializer: S)
        -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        <StrictJsonAdapter as $crate::Adapter<Value>>::serialize(
            value,
            serializer,
        )
    }

    fn deserialize<'de, D>(deserializer: D) -> Result<Value, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = <StrictJsonAdapter as $crate::Adapter<Value>>::deserialize(
            deserializer,
        )?;
        let mut errors = ::std::vec::Vec::new();
        if let Err(error) =
            <NoControlChars as $crate::Validate<Value>>::validate(&value)
        {
            if true {
                return Err(serde::de::Error::custom(error));
            }
            errors.push(error);
        }
        if errors.is_empty() {
            Ok(value)
        } else {
            Err(serde::de::Error::custom(errors.join("; ")))
        }
    }
}
```

A **value-only** generated `Validator` implements `Validate<T>`, so another
pipeline can use it in `stages:`:

```rust
declare_pipeline! {
    module: display_name,
    target: String,
    stages: [validate_display_name::Validator, NotReserved],
}
```

An **adapter** pipeline's `Validator` implements `Adapter<T>`; use it in
`adapter:`, not `stages:`:

```rust
declare_pipeline! {
    module: strict_claim,
    target: Claim,
    adapter: StrictClaimAdapter,
    stages: [ClaimShape],
}
```

`StrictClaimAdapter` implements `Adapter<Claim>` and parses the raw claim
payload; `strict_value::Validator` implements `Adapter<Value>`, so it cannot be
used for a `Claim` target.

### Usage

```rust
use omni_serde_validators::name::validate_name;

#[serde(with = "validate_name")]
pub name: String,

#[serde(default, with = "validate_name::option")]
pub message: Option<String>,

#[serde(with = "crate::json::strict_value")]
pub payload: Value,
```

No field type changes, no `option_validate_*` functions. Fields deriving
`JsonSchema` use `deserialize_with = "<module>::deserialize"` rather than
`serde(with = "module")`, because schemars 1.2.3 rejects the module form;
serialization remains the field default. Plugin duplicate-key `BTreeMap` fields
keep `deserialize_with` against the unique-map adapter to preserve their current
`null` rejection; `meta`/`args` use `strict_value_map::option`, and generator
`UnorderedMap` fields use a generated adapter module.

## Worked example

This example is executable in `crates/serde_validate/tests/pipelines.rs`
(pipeline mechanics) and in `crates/omni_plugin/src/contribution.rs`'s
`strict_map_tests` plus `crates/omni_plugin/tests/fixtures.rs` (wire behavior).
Step 1 creates the first file; Step 6 extends the plugin tests. The Verification
section names the cases.

Take a config with a validated name, an optional template, and an arbitrary
strict JSON payload:

```json
{
  "name": "web",
  "message": "{{ value }}",
  "payload": { "nested": { "key": 1 } }
}
```

**Happy path:** decoding succeeds; `name` is `"web"`, `message` is `Some`,
and `payload` is a JSON object. Re-serializing through the generated modules
produces the same JSON shape.

**Complexities:** `name` uses a value-only pipeline; `message` uses its
`::option` module; `payload` uses the strict-JSON adapter, which validates
duplicate keys at every nesting level before converting `RawJson` to `Value`.
A map field uses `UniqueMap`, which detects duplicates while consuming
`MapAccess`, before the map is built.

**Edge cases and expected results:**

- `name: ""` fails the name pipeline; with the default short-circuit only the
  first stage error is returned.
- `payload.nested` with a duplicate key fails with the existing strict-JSON
  duplicate-key error.
- A map field with `{"a":1,"a":2}` fails with `invalid entry: found duplicate key`.
- An optional map field set to `null` continues to fail through
  `deserialize_opt`, preserving current behavior.
- `message: null` becomes `None` through the generated `::option` module.
- Two failing stages in a `short_circuits: false` pipeline return one string
  joining both messages with `"; "`.

## Error behavior

- **Short-circuit (`short_circuits: true`, default):** first failing stage
  wins; it preserves the current behavior.
- **Compound (`short_circuits: false`):** all value stages run, in declaration
  order, and their messages are joined with `"; "`.
- **Adapter failure:** always immediate. A parse stage cannot produce a value
  for later checks.
- **Option:** `None` skips all stages; `Some` runs the generated pipeline.
- **Unique map:** duplicate keys return `invalid entry: found duplicate key`,
  matching the current `serde_with` text. `strict_map::deserialize_opt` rejects
  `null`.
- **Strict JSON:** duplicate nested keys keep the existing `duplicate key
  \`{key}\`` message.
- **Error type:** `Validate::validate` returns `String`. This RFC does not add a
  public structured error type; doing so later would be a separate API change.

## Migration

Each slice leaves the workspace working. The old API stays until the final
removal slice. A slice migrates one validator (or a coherent group) **and every
call site of that validator's generated functions**; the old function and the
new module never share a name in the same scope during a partial migration. A
validator may keep its `StaticValidator` impl for direct `validate_static`
callers until those callers move; dual impls are temporary and legal. Tests
that call `validate_static` directly migrate in the slice that owns their
validator. If a validator cannot be fully migrated, leave its field on the old
function until the slice that owns it.

| Step | Work | Depends on | Check | Undo |
| --- | --- | --- | --- | --- |
| 0 | Review this revision and the fixed-order macro grammar. Step 6 is a PR against `feat/plugin-contract-crate`, owned by that branch's maintainer; if the branch lands first, rebase the PR. No behavior decision is open. | — | Independent review returns PASS or lists blocking findings. | — |
| 1 | Core: add `Validate`, `Adapter`, the blanket impl, `OptionAdapter`, `declare_adapter!`, `declare_pipeline!`, `declare_generic_adapter!` and `declare_generic_pipeline!`; add `serde_json`/`trybuild` dev-dependencies, integration tests, UI tests and differential fixtures. Keep the old API. | Step 0 | `cargo fmt -p serde_validate -- --check`; `cargo clippy -p serde_validate -- -D warnings`; `cargo test -p serde_validate` | Revert the commit; old API untouched. |
| 2 | Shared validators: migrate `omni_serde_validators::{name,tera_expr}`; migrate **all** call sites of their generated functions in `omni_config_types`, `omni_input_schema`, `omni_generator_configurations` Tera fields, and any other file found by the inventory. Drop `NameValidator`'s old `Validator<V>` impl and update tests that call `validate_static` directly; keep `StaticValidator` impls for differential tests and direct callers until Step 7. Keep the `validate_str` helper permanently: it is a validation helper, not part of the removed trait API, and has callers in `omni_config_types`, `omni_command_config`, `omni_configurations` and `omni_generator_configurations`. | Step 1 | `cargo test -p omni_serde_validators -p omni_config_types -p omni_input_schema -p omni_generator_configurations`; fmt/clippy per crate; differential tests | Revert the commit; old validator impls/functions still exist in the prior commit. |
| 3 | Workspace configs: migrate `omni_configurations`'s own validators and fields: `SourcesValidator`, `ProjectionSourcesValidator`, `PackSourcesValidator`, `SourceNameValidator`, and the `generators`, `tools`, `projections`, `packs`, source-name fields. Keep all four `StaticValidator` impls until Step 7 for differential tests; internal calls may use either trait during the slice. **Leave the `plugins` field on `validate_plugin_sources` for Step 5.** | Step 2 | `cargo test -p omni_configurations`; fmt/clippy; differential tests | Revert the commit. |
| 4 | Generator configs: migrate the remaining regex, target-path and serde_json validators and fields, including the `UnorderedMap` `vars`/`targets`/`data` fields through generated adapter modules (not `UniqueMap`). Tera fields were migrated in Step 2; `TeraExprValidator`'s `StaticValidator` impl stays until Step 7 for its tests and any direct caller. | Step 2 | `cargo test -p omni_generator_configurations`; fmt/clippy; differential tests | Revert the commit. |
| 5 | Projection/plugin configs: migrate `ProjectionIdValidator` (including `id_validator.rs` tests that call `validate_static`), `validate_plugin_sources`, and the `omni_configurations::plugins` field together. Keep both `StaticValidator` impls until Step 7. | Step 2 (and Step 3 for the shared `workspace_configuration.rs`) | `cargo test -p omni_projection_configurations -p omni_plugin_configurations -p omni_configurations`; fmt/clippy; differential tests | Revert the commit. |
| 6 | Plugin contract: migrate `omni_plugin` strict JSON to `Adapter`; migrate `UniqueJsonKeys` to `Validate<RawJson>` (keep its `StaticValidator` impl until Step 7) and rewire `StrictJson::deserialize` to call it directly; keep `tasks`/`vars` on `deserialize_opt`, keep `meta`/`args` on `strict_value_map::option`; update strict-value modules/aliases; remove `serde_with` from `omni_plugin` and from workspace `Cargo.toml`/`Cargo.lock`; add `publish = false` to `omni_plugin`; update the dependency test and `project.omni.yaml` (only if it lists a removed dependency). | Step 1 and the plugin branch | `cargo test -p omni_plugin`; `cargo test -p omni_plugin --test dependency_direction`; fmt/clippy; old-vs-new strict-JSON/`UniqueJsonKeys` fixtures; duplicate-key/optional-map tests | Revert the commit; restore `serde_with` and the old `strict_map` body. |
| 7 | Removal: delete `StaticValidator`, `Validator`, `Validated`, `validate`/`validate_static` and the option variants, `declare_validator!`, `declare_static_validator!` and the tuple compound impls, plus their remaining impls; port behavior tests to `Validate` and delete only tests of the removed API; remove `serde_validate` from `omni_input_provider` and `omni_input_schema` (the latter keeps `omni_serde_validators`; the former drops both unused deps) and update both `project.omni.yaml` lists; add `publish = false`; update exports, docs and changelog; run the final greps. | Steps 2–6, with Step 6 merged to `main` so `omni_plugin` is in the workspace | All crate checks; `cargo check --workspace --all-targets`; final greps | Revert the commit; old API returns. |

All validators in Steps 2–6 keep their `StaticValidator` impls until Step 7 so
the differential fixtures can call `validate_static`; only the old generated
function/module names are removed per validator. Steps 3–5 are independent
except that Step 3 and Step 5 both edit
`omni_configurations/src/workspace_configuration.rs`: Step 5 must be based on
Step 3 (or the two PRs merge in sequence). Step 3 deliberately leaves `plugins`
untouched; Step 5 owns it with its validator. Step 6 is independent of 3–5
except for the core API. Step 7 is one integration slice and must be last.

### Differential tests

While both APIs exist, each migrated validator compares old and new on the same
inputs:

```rust
let old = OldValidator::validate_static(&value);
let new = <NewValidator as Validate<_>>::validate(&value);
assert_eq!(old, new);
```

The table covers valid, invalid, empty, duplicate, optional and boundary inputs.
Keep the fixtures as golden tests after the old path is removed.

### Worked example: `NameValidator`

Before:

```rust
impl<V: Borrow<String>> StaticValidator<V> for NameValidator { ... }

declare_static_validator!(
    NameValidator,
    String,
    validate_name,
    option_validate_name
);
```

After:

```rust
impl<V: Borrow<String>> serde_validate::Validate<V> for NameValidator {
    fn validate(value: &V) -> Result<(), String> {
        // same body as validate_static
    }
}

declare_adapter! {
    module: validate_name,
    target: String,
    adapter: NameValidator,
}
```

A single validator stage is already an `Adapter` through the blanket impl, so
single-stage production modules use `declare_adapter!`:

```rust
declare_adapter! {
    module: validate_name,
    target: String,
    adapter: NameValidator,
}
```

```rust
use omni_serde_validators::name::validate_name;

#[serde(with = "validate_name")]
pub name: String,

#[serde(default, with = "validate_name::option")]
pub alias: Option<String>,
```

The module name can reuse the old function name because the old function is
removed in the same slice after all its call sites move. Use
`serde_validate::Validate` (or `use serde_validate::Validate as
SerdeValidate;`) in modules that already import `garde::Validate`.

### Worked example: plugin strict JSON

```rust
pub struct StrictJsonAdapter;

impl Adapter<Value> for StrictJsonAdapter {
    fn deserialize<'de, D>(deserializer: D) -> Result<Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawJson::deserialize(deserializer)?;
        UniqueJsonKeys::validate(&raw).map_err(serde::de::Error::custom)?;
        Ok(raw.into_value())
    }
}

declare_adapter! {
    module: strict_value,
    target: Value,
    adapter: StrictJsonAdapter,
}

pub struct StrictJsonMapAdapter;

impl Adapter<BTreeMap<String, Value>> for StrictJsonMapAdapter {
    fn deserialize<'de, D>(deserializer: D)
        -> Result<BTreeMap<String, Value>, D::Error>
    where
        D: Deserializer<'de>,
    {
        // Parse with StrictJson, then require a JSON object.
    }
}

declare_adapter! {
    module: strict_value_map,
    target: BTreeMap<String, Value>,
    adapter: StrictJsonMapAdapter,
}
```

The current `strict_value_opt` / `strict_value_map_opt` modules become aliases
to the generated `option` submodules, or their `with` paths change to
`strict_value::option` / `strict_value_map::option`. The plugin's `strict_map`
module wraps the generated `unique_map_adapter` and adds `deserialize_opt`; existing
`deserialize_with` attributes stay valid; `serde_with` is removed.

## Risks and mitigations

| Risk | Likelihood/impact | Mitigation |
| --- | --- | --- |
| Blanket `Adapter` conflicts with a generic pipeline or generic target adapter | High if attempted / compile failure | Generate concrete `Validator` types; reject `A<T>: Adapter<T>` in a UI test; only allow tied-target generic adapters such as `UniqueMap<K,V>: Adapter<BTreeMap<K,V>>`. |
| Generated module is not self-contained or resolves the wrong `Validate` trait | High / compile failure | Emit `$crate::Validate`, `$crate::Adapter`, `$crate::OptionAdapter` and `serde::...`; use `use super::*` only for user types; compile test in a module that defines a local dummy `trait Validate` and imports only target/stage names, proving `$crate::Validate` wins. |
| Old function and new module share a name during a partial migration | Medium / path ambiguity | Migrate one validator and all its call sites per slice; never generate a module with the same name while the old function remains. |
| Step 2 removes Tera/name functions still used by generator configs | High / broken slice | Step 2 includes every call site of those generated functions, including generator Tera fields; Step 4 covers only its own validators. |
| Steps 3 and 5 both need the `plugins` field | High / broken slice | Step 3 leaves `plugins` on the old function; Step 5 migrates `validate_plugin_sources` and `plugins` together. |
| Unique-map behavior or error text changes | Medium / high | Reuse `invalid entry: found duplicate key`; preserve `deserialize_opt` null rejection; tests for duplicate, non-object, optional null, valid map. |
| Optional map `null` accepted/rejected accidentally | Medium / high | `tasks`/`vars` keep `deserialize_opt` (reject); `meta`/`args` keep `strict_value_map::option` (accept); tests cover both. |
| Generic macro bounds are incomplete or over-constrained, or a stage-only parameter is unconstrained | Medium / compile failure or E0282 | Explicit `bounds:`; all generics must appear in `target`; bare target params need `Serialize + DeserializeOwned`; stage config uses concrete types; UI tests. |
| Compound error format changes | Low / medium | Default short-circuit; tests assert stage order and `"; "` output. |
| `trybuild` or differential tests are missing | Medium / unverified | Add `trybuild` dev-dependency and per-validator differential tests in Step 1/2–5. |
| A field is missed or still uses `deserialize_with` | Medium / medium | Compiler and inventory; final targeted greps; integration tests including `omni_input_schema`, `omni_config_types` and `plugins`. Schema-derived fields are documented exceptions using generated `deserialize`. |
| `with` adds serialization where only `deserialize_with` existed | Low / low | Non-map adapter serialization delegates; map fields keep `deserialize_with`; schema/serialization tests. |
| `serde_with` remains in the plugin graph | Low / medium | Remove it from `ALLOWED` in the dependency test and assert `!deps.contains("serde_with")`; inspect `cargo tree -p omni_plugin`. |
| Plugin branch lands or changes underneath the migration | Medium / medium | Step 6 owner is the plugin branch owner; implement against the branch or rebase after it lands. |
| External consumer of `serde_validate` exists | Low / medium | Verified workspace-internal: no published 0.3.0; add `publish = false`; if an external consumer appears, add deprecated aliases before removal. |
| Public API break is surprising | Low / low | Changelog/release note; the crate is pre-1.0 and internal. |
| Wide PR is hard to review | Medium / medium | Slice by validator/ownership; keep mechanical attribute changes separate; old API remains until Step 7. |

## Verification

Per crate:

```sh
cargo fmt -p <crate> -- --check
cargo clippy -p <crate> -- -D warnings
cargo test -p <crate>
```

Core pipeline tests:

- value-only pipeline, one stage and multiple stages;
- `short_circuits: true` stops at the first error;
- `short_circuits: false` runs all stages and joins messages with `"; "`;
- adapter pipeline: parse failure is immediate, value stages run after success;
- serialization delegates to a custom adapter and to `OptionAdapter`;
- optional module: `None` skips, `Some` validates, `null` maps to `None`;
- generated `Validator` composes as a stage in another pipeline; adapter
  `Validator` composes only as an `adapter:`;
- generic validator families (`impl<T: Borrow<...>> Validate<T>`) and generic
  validator types (`SourcesValidator<Profile, Label>`) work through concrete
  stage instantiations;
- `declare_generic_adapter!` works for multiple `K, V` instantiations and for
  `Option<...>` fields;
- `declare_generic_pipeline!` works for a borrowed target family and preserves
  `short_circuits` behavior;
- a generic stage type (`NameValidator<T>`) and a target-parameterized stage
  (`SourcesValidator<P, GeneratorLabel>` with target `Vec<SourceConfig<P>>`)
  resolve using the declared `generics`; a stage-only parameter fails with a
  UI test;
- `trybuild` UI tests: macro hygiene with only target/stage imports; generic
  adapter `A<T>: Adapter<T>` rejection; missing target serde bounds; missing
  stage generic in `generics`;
- a compile test proving a local validator type and `String` resolve inside the
  generated module.

Integration tests:

- `omni_configurations`: workspace source lists, source names, duplicates and
  the `plugins` field;
- `omni_generator_configurations`: regex, target path, serde_json and tera
  fields, including optional fields;
- `omni_input_schema`: `BaseInput` success and serde error paths;
- `omni_config_types`: `TeraExpr` valid/invalid template round-trips;
- `omni_projection_configurations`: projection IDs, required and optional;
- `omni_plugin_configurations`: plugin source validation;
- `omni_plugin`: duplicate dynamic keys, nested strict JSON duplicates, valid
  round-trips, strict map non-object, `tasks`/`vars` `null` rejection,
  `meta`/`args` `null` acceptance, custom adapter serialization;
- `omni_plugin/tests/dependency_direction.rs`: `serde_with` removed from
  `ALLOWED`, asserted absent, and no forbidden engine dependency.

Final removal checks:

```sh
rg "StaticValidator|declare_static_validator|validate_static|option_validate|declare_validator!|serde_validate::Validated|\bValidated<" \
  --glob '!docs/**' --glob '!**/CHANGELOG.md'
rg "deserialize_with" --glob '!docs/**' --glob '!**/tests/**'
cargo check --workspace --all-targets
```

Expected: no removed-symbol hits outside the RFC/history. `deserialize_with`
remains on the intentionally preserved fields:

- `omni_plugin`: five duplicate-key map fields (`tasks`/`vars` on
  `strict_map::deserialize_opt`; `bindings`/`roots`/`tasks` on
  `strict_map::deserialize`);
- `omni_configurations/src/layer.rs`: two `deserialize_output_logs_layer`
  fields (not serde_validate); `deserialize_tasks` appears here only on the
  stale local `main`, not at `dc4103c3` or `origin/main`;
- 34 generated-module fields using `deserialize_with = "<module>::deserialize"`
  or `"<module>::option::deserialize"` because their structs derive `JsonSchema`:
  `omni_config_types` (1), `omni_input_schema` (2), `omni_configurations` (7),
  `omni_generator_configurations` (22), `omni_projection_configurations` (2).

That is 41 production hits and 44 raw-grep hits at this revision; it is 42/45 only if a different merge
target still contains `deserialize_tasks`. Three inline test fixtures in
`omni_plugin/src/json.rs` (`OptionalStrictMapHolder`, `RequiredStrictMapHolder`,
`DeserializeOnlyMapHolder`) also match the raw grep and are not field wiring.
Generator `UnorderedMap` fields use generated module `deserialize`, not
`UniqueMap`. Add a CI grep test for the pinned revision's reviewed list and
re-run it at the merge target.

## Undo

Each slice is a separate commit and can be reverted alone. Steps 1–6 retain the
old API, so reverting a consumer slice restores only that slice's fields and
validator impls. Step 7 is a normal revert: restore `validator.rs`, `validated.rs`,
`impls.rs`, `macro_helpers.rs`, the old macros and exports. No data, cache, schema or wire
format is involved.

## Status

**Steps 1–7 implemented and independently reviewed PASS.** The design is settled around `Validate` as the
single value trait, a blanket `Adapter` implementation, concrete generated
pipelines, hand-written `UniqueMap`, and fixed-order named-field
concrete/generic macros. `StaticValidator` is removed in the final slice.
Optional-map behavior is preserved per field (`deserialize_opt` rejects;
`strict_value_map::option` accepts). Generic pipeline parameters must appear in
`target`; stage-only parameters are unsupported. Step 6 was implemented on
this branch based on `feat/plugin-contract-crate`.

**Review:** the plan returned **PASS** on revision `083e21a6` (2026-12-03),
after six rounds and three blocked revisions. Each implementation step was
committed and independently reviewed; Step 7 returned PASS on `299e0bf1`.

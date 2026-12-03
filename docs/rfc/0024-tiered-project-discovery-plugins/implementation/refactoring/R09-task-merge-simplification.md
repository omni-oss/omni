# R09: Simplify host task merging

**Type:** refactor + intentional pre-v1 breaking change · **Size:** Large · **Risk:** High
**Depends on:** R04, R05 · **Follow-up:** [R10 presence-aware layer fields](R10-presence-aware-layer-fields.md)
**Unblocks:** a smaller, explicit host task contract

## Assessment

| Point | Answer |
| --- | --- |
| Kind | **Large.** The change removes a public task syntax, removes a runtime task variant, changes merge, extension, schema and provenance, and rewrites in-repo configs, tests and docs. Most code is in `omni_configurations`, but the blast radius is workspace-wide. |
| Risk tier | **High.** Task declarations are a public configuration contract and feed execution and cache identity. Removing shorthand also removes the implicit upstream self-dependency. This is a deliberate pre-v1 break, not a compatible addition. |
| How much changes | `crates/omni_configurations` layer/task types, parser, merge, extension and schema; `crates/omni_api` project schema; `crates/omni_context` finalization/tests; in-repo `project.omni.yaml` files; site guides; RFC fixtures. |
| How much is unknown | Bounded. Main unknown: which in-repo shorthand tasks intended the implicit `^self` dependency. It is answerable by search and tests. |
| How hard it is to undo | Code-revertible. No persistent data migration and no migration tool. Existing shorthand will fail to parse after the change; that is the intended break. Reverting restores the syntax. |
| People and time | One implementer plus an independent reviewer for the High-risk slices; roughly 1–2 weeks. |
| Execution shape | Remove shorthand and collapse the task shape in one PR with its test/config migration; add `inherit`; update docs/fixtures; integrate. Broad checks run once at integration. |
| Checks | `cargo test -p omni_configurations`, `cargo clippy -p omni_configurations -- -D warnings`, `cargo fmt -p omni_configurations -- --check`; `cargo test -p omni_api`, `-p omni_context`, `-p omni_execution_plan`, `-p omni_task_executor`; a repo-wide search for remaining shorthand. |
| Next step | `swe-execute` / `swe-author` after this plan is approved. |
| What would move it up | A requirement to keep a compatibility shim or migration tool, a persisted-data migration, or a cache-key version bump. |

## Goal

Make a task declaration **long-form only** and make host task merging understandable as **two
independent axes**:

1. **Layer inheritance** — how a later declaration of the same task key composes with earlier
   declarations in the project and base layer order. Controlled by `inherit`, with field-wise
   merge as the default.
2. **Task-template inheritance** — `extends`, unchanged in purpose: a task copies fields from
   another task.

Aliases stay a separate declaration kind.

**Done means**

- `tasks: { build: "cmd" }` and `tasks: { build: ["cmd", "arg"] }` are rejected as invalid
  shapes. Only object task declarations are accepted.
- `TaskLayer::ShortForm` and `TaskConfiguration::ShortForm` no longer exist. Composition,
  extension and finalization see one normal-task shape.
- The implicit upstream self-dependency is gone. A task that wants `^name` declares it
  explicitly in `dependencies`.
- `inherit` exists on the layer task type, so it appears in the authored project schema. It is
  not part of the finalized `TaskConfiguration`; after layers are finalized it has no runtime
  effect.
- `inherit: false` is implemented, documented and covered by fixtures, including suppression,
  fresh tasks, `extends`, `base` and aliases.
- In-repo shorthand configs, site guides, RFC fixtures and tests are updated.
- The checks above pass, with an independent review of the High-risk slices.

## Scope

**In scope**

- Remove the shorthand parser branch and runtime variants from `omni_configurations`.
- Remove the implicit shorthand `^self` dependency expansion.
- Collapse the eager and layer task types to the long-form shape.
- `inherit` on the layer task type, layer-path semantics, schema and side-declaration cleanup.
- Update in-repo `project.omni.yaml` files, site guides and RFC 0024 fixtures/tests.
- A short release note for the pre-v1 break. **No migration tool and no compatibility shim.**

**Out of scope**

- PR #227 and the separate contract work. Do not modify either.
- Execution-graph, planner and cache-identity changes beyond what the new task declarations
  already produce.
- Redesigning the `cache.enabled` tier model. Tiers stay; only their interaction with `inherit`
  is defined.
- Alias selector/pattern semantics and task identity.
- Removing eager `TaskConfiguration::merge` entirely. R09 keeps a minimal long-form `Merge`
  implementation so `ProjectConfiguration.tasks: DictConfig<TaskConfiguration>` still satisfies
  the current `DictConfig` default-profile bound. R09.1 adds profiled collections; R10 adds eager profiles and removes the eager merge.

## Relationship to R10

R10 introduces `Presence<T>` (`Absent | Value(T)`) and uses `Presence<Option<T>>` for nullable
fields. It also makes layer types the only merge owners and removes `Merge` from eager types.

R09 lands first and deliberately does **not** introduce new `Option`-based layer fields beyond
`inherit`. `inherit` is a plain `bool` on `TaskLongFormLayer`, defaulting to `true`; absence and
`true` are equivalent and `null` is rejected. R10 later applies the same structural-marker rule
to `base` and migrates the remaining optional fields to `Presence` / `Presence<Option<T>>`.

The schema section below describes the pre-R10 `Option`-based output. R10 changes nullability
per field; this plan keeps the current behavior until then.

## Observed current behavior

- `TaskLayer::merge_named` has three branches: short/short replaces the whole task; any alias
  pair replaces the whole entry; every other pair expands to ordered declarations and merges
  field by field.
- A shorthand expands to `{ exec, dependencies: append [^<name>] }` in two places:
  `TaskLayer::into_declarations` and `TaskConfiguration::into_long_form`. The latter also
  applies eager defaults; R05 already says not to reuse it for patches.
- `TaskConfiguration::ShortForm` is referenced outside `omni_configurations` only as a test
  construction convenience, not as a production API. The syntax itself appears in in-repo
  `project.omni.yaml` files and site guides (for example `publish: bun publish` and
  `build-native: make native`).
- `ProjectLayer` produces the authored project schema and includes `TaskLayer`, so authored
  composition directives belong there. `TaskConfiguration` is the finalized runnable task value;
  it should not carry layer-only directives such as `inherit` or `alias`.
- The eager task type is separate from the layer type and has its own `Merge` implementation.
  That duplication is a known risk but is not changed here beyond removing the short variant.
- `LoadedLayer::merge` drops side `cache.enabled` declarations only when the higher task map is
  `tasks: { replace: ... }` or when a task becomes an alias. There is no reset/suppress case.
- Duplicate upstream edges already collapse when the graph is built: `add_references` adds no
  edge when one of the same kind already connects the pair. That dedup remains useful for
  explicit declarations, but shorthand no longer generates them.

## Decision tables

### Which mechanism to keep, simplify or remove

| Mechanism | Current shape | Decision | Reason |
| --- | --- | --- | --- |
| Shorthand syntax | `task: "cmd"` and `task: [argv]` | **Remove.** Object declarations only. | Removes the second representation and the implicit dependency shortcut. The break is intentional and pre-v1. |
| Short vs long form in merge | Representation decides whole replacement for short/short | **Remove with the syntax.** One normal-task shape. | No representation-dependent merge branch remains. |
| Implicit shorthand dependency | Added by expansion in two code paths | **Remove with the syntax.** `^name` must be written explicitly. | It is only meaningful as shorthand sugar. Keeping it as a default for long-form tasks would be a new implicit behavior. |
| Alias transitions | Atomic but spread across `merge_named` and side-declaration cleanup | **Keep semantics, simplify structure.** One explicit entry-kind transition. | Aliases are a feature, not a merge mechanism. Their atomicity is already the simplest correct rule. |
| Field-wise layer merge | Applied to authored layer pairs | **Keep.** | Project and base layers benefit from partial patches. |
| `extends` | Task-template inheritance, with omission-inherits | **Keep.** Document it as the template axis only. | Needed for C06/C07 and for distinct named variants. |
| `base` | Declaration-local marker, replaced | **Keep unchanged.** | It is a template marker, not data. |
| Layer inheritance escape | Only whole-map `tasks: { replace: ... }` or per-entry tricks | **Add layer-only `inherit`.** | Per-task, per-layer escape hatch without overloading `extends` or replacing the whole map. It is not a finalized task field. |
| Cache tiers (`cache.enabled`) | Side declarations plus tier resolution | **Keep.** Define reset/suppress cleanup explicitly. | The tier behavior is deliberate and separate from task field merge. |

### Shorthand removal semantics

| Input | Result |
| --- | --- |
| `tasks: { build: "cargo build" }` | Parse error; no migration hint. |
| `tasks: { build: ["cargo", "build"] }` | Parse error; no migration hint. |
| `tasks: { build: { exec: "cargo build" } }` | Valid. No implicit dependency. |
| `tasks: { build: { command: "cargo build" } }` | Valid; `command` remains the alias for `exec`. |
| `tasks: { build: {} }` | Valid commandless task, as today. |
| `tasks: { build: { dependencies: ["^build"] } }` | Valid explicit upstream same-task dependency. |
| `tasks: { build: { alias: "other" } }` | Valid alias entry, unchanged. |
| `tasks: { merge: { replace: { ... } } }` | Valid operator envelope for a task literally named `replace`; the value must be an object. |

The parser must reject shorthand explicitly rather than silently treating it as `exec`. A silent
conversion would drop the old `^self` edge and change execution without telling the author.

### `inherit` semantics

For a higher-layer declaration of task key `K` over an earlier same-key task `E`:

| Higher declaration | Result |
| --- | --- |
| `{ alias: A }` | Entry becomes alias `A`; `E` is discarded. `inherit` is invalid here. |
| Object task, `inherit` omitted or `true` | Current field-wise merge: `E`'s fields and `extends` survive unless overridden. |
| Object task, `inherit: false`, and **no other field** | `K` is removed entirely. No task, no alias, no entry. Later task-level side declarations for `K` must not resurrect it. |
| Object task, `inherit: false` and **any other field** | Fresh entry consisting only of the higher declaration. `E`'s fields, `extends`, `base`, dependencies, cache and task-level side declarations are not merged. Task extension and project-to-task settings still run normally. |

`true` is accepted as the explicit default and behaves like omission. `null` is rejected because
`inherit` is a structural marker, not a nullable setting.

**Naming:** use `inherit`, singular. It is a boolean directive on the declaration, like
`enabled` or `persistent`. `inherits` reads like a list of parent declarations, which is what
`extends` already is, and would invite confusion between the two axes.

### Where `inherit` lives and when it applies

`inherit` lives on `TaskLongFormLayer` only, as a plain `bool` with `serde(default = "true"`.
Absence and `true` are equivalent; `null` is rejected. It is present in the authored project
schema through `ProjectLayer.tasks -> TaskLayer`. It drives layer composition, is consumed during
layer merge, and is dropped when a single layer is finalized. It is **not** on
`TaskConfiguration` or `TaskConfigurationLongForm`: the finalized type describes a runnable task,
and a composition directive has no meaning there.

**Alias and `inherit` follow the same placement rule.** `alias` is an entry kind in the task map;
`inherit` is a field inside the task-object arm of that entry. Both are authored-layer concepts.
Neither belongs on the finalized `TaskConfiguration`. The task-map entry schema is
`oneOf [task object, alias object]`, where the task object is the `inherit`-bearing layer task
type. A finalized task schema, if exposed separately, is the plain task value and intentionally
omits both. If `TaskConfiguration` later becomes the only schema source, compose it with the
alias entry shape in `TaskMap` rather than merging the two shapes into one type.

### Schema output and nullability

Before R10, `ProjectLayer` is presence-aware but uses `Option<T>`, so its schema is
nullable-heavy. Every `Option<T>` becomes either `type: ["T", "null"]` or
`anyOf: [{...}, {type: "null"}]`, and layer fields do not carry `default` values because defaults
apply only after composition. This reflects the current rule: omitted and explicit `null` both
mean "not declared by this layer." R10 replaces this with `Presence<T>` and
`Presence<Option<T>>`, so only fields that really accept `Value(None)` remain nullable.

Do not switch the published project schema to `ProjectConfiguration` just to remove nullability.
That type is finalized and default-filled, and it cannot express layer operators, `inherit`, or
alias entries. If the schema should be friendlier, use a schema-only presentation wrapper or
custom `schema_with` functions; keep the deserialization types as the source of truth.

Shorthand removal lets the task schema shrink: drop the `CommandConfig` arm from `TaskLayer` and
remove the `merge`/`replace` short-command fallback from `tasks_schema`. Optional follow-up:
rename the generic `DictConfigN`/`ListConfigN` definitions (or add a dedicated `TaskMap` schema)
so the published schema is readable.

### Interaction with the other mechanisms

| Mechanism | Interaction |
| --- | --- |
| `extends` | `inherit: false` discards the earlier declaration's `extends`; the fresh declaration's own `extends` is honored. With `inherit` omitted, `extends` keeps its current omission-inherits behavior. |
| `base: true` | `inherit: false` discards the earlier declaration's `base`. `base: true` counts as a field, so `{ inherit: false, base: true }` is a fresh template, not suppression. |
| Alias | Alias entries reject `inherit` and every other non-`alias` key. A suppressed task makes any surviving alias to it a missing-target error, not a commandless task. |
| Shorthand | No longer exists. Every task declaration is an object. |
| `cache.enabled` tiers | Project-level inheritance still applies to a fresh task. Earlier same-key task-level `cache.enabled` side declarations are dropped; project-level side declarations survive. The fresh task's own task-level value competes by the existing tier rules. `inherit: false` alone means there is no task to decide for. |
| `tasks` map operators | `tasks: { replace: ... }` still discards the whole lower map first. `tasks: { merge: ... }` applies per entry, so `inherit` decides within that entry. A suppression removes the key from the composed merge map. |
| Suppression visibility | A suppression or fresh reset emits a debug/trace log naming the task and its declaring layer. No public inspection record is added. |
| Finalized/eager task | `inherit` is not part of the finalized type. It is consumed during layer composition and dropped at finalization, so a finalized task never carries it. |

## Approach

### Chosen approach

1. **Remove shorthand entirely.** Delete the string/sequence parser branches, `ShortForm`
   variants and `short_form` constructor. Make the task deserializer object-only and return a
   normal invalid-shape error for the old forms.
2. **Collapse the task type.** Composition, extension and finalization operate on the long-form
   shape. `TaskConfiguration` becomes the plain long-form struct; the enum is removed.
3. **Remove the implicit dependency.** Delete the `^<declared name>` expansion and every test
   that asserts it. Add fixtures that explicit `dependencies: ["^name"]` still works and dedupes.
4. **`inherit` on the layer type only.** Add it to `TaskLongFormLayer` so the authored project
   schema includes it. Derive a typed `Inherit` mode (`Merge | Fresh | Suppress`) in the layer
   path, consume it during merge, and drop it at finalization. Do not add it to
   `TaskConfiguration`; the finalized type has no composition directives.
5. **Introduce `TaskMap`.** R09 lands it as a dedicated type; R09.1 collapses it to the
   profiled `DictConfig` alias, with key normalization, duplicate policy, schema and key-aware
   merge owned by `TaskMapProfile`. Remove `Merge for TaskLayer` and the hand-written
   `merge_tasks`/`merge_task_maps`.
6. **One normal entry shape.** After shorthand removal, model a normal task as
   `Normal(TaskDeclarations)` plus `Alias`; a single declaration is a one-element list.
   `finalize` folds once.
7. **One task-map effect.** Compute replace/reset/suppress/alias once and use it for task-level
   `cache.enabled` side-declaration cleanup.

### Rejected options

- **Keep shorthand syntax but normalize it before composition.** This removes the merge branch
  but keeps the syntax and the implicit dependency shortcut. Rejected because the decision is to
  drop the form itself, not just its merge behavior.
- **Auto-convert shorthand to `{ exec, dependencies: ["^name"] }` during parsing.** This is a
  silent compatibility shim and preserves behavior without telling the author. Rejected: no
  migration path is wanted, and a parse error is safer.
- **Keep the implicit `^self` dependency as a default for long-form tasks.** That invents a new
  implicit behavior for every task and makes commandless aggregate tasks surprising. Rejected.
- **Remove `extends` and use `inherit` for both axes.** Loses template reuse, breaks C06/C07 and
  makes a partial override of a templated task repeat the template. Rejected.
- **Remove aliases.** A feature loss and out of scope.
- **Model `inherit: false` as an alias or base template.** Overloads entry kind and cannot
  express "fresh normal task with fields". Rejected.

## Additional simplification and tightening candidates

These are adjacent to the merge mechanism. The first group is worth folding into R09 because it
removes the remaining implicit entry points; the second group is valuable but larger and should
be its own plan.

### Fold into R09

| Candidate | What it removes | Why it fits |
| --- | --- | --- |
| **`TaskMap` profiled collection with key-aware merge** | `Merge for TaskLayer` (including the empty-name path), `merge_tasks`, `merge_task_maps`, and the split ownership of task-map deserialization/schema/normalization. | Task-map merge needs the key. `TaskMapProfile` on a `DictConfig` can own key normalization, duplicate policy, schema and one explicit keyed merge. |
| **One normal entry shape** | `TaskLayer::LongForm` vs `TaskLayer::Composed`, `into_declarations` special cases, and the `needs_extension_resolution` branching between them. | After shorthand removal, a normal task is always an ordered declaration list. Model it as `TaskLayer::Normal(TaskDeclarations)` plus `TaskLayer::Alias`. |
| **`TaskMapEffect` for side effects** | Scattered conditions in `LoadedLayer::merge` that inspect dict `replace`, aliases and reset/suppress. | Compute one effect per higher task map: replace-all, reset(name), suppress(name), alias(name). Apply task-level `cache.enabled` cleanup from that one value. |
| **Typed `Inherit` mode** | A floating `Option<bool>` interpreted in several branches. | Derive `Merge | Fresh | Suppress` from the declaration once. `Fresh` and `Suppress` are explicit; `base`/`extends` presence is part of the derivation. |
| **Collapse `TaskConfiguration` to long form** | `ShortForm`/`LongForm` enum, wrapper accessors returning `Option`, and `into_long_form`. | Shorthand removal already forces this. One struct with direct fields. R09 keeps a minimal long-form `Merge`; R10 removes it with the rest of eager merge. It remains the finalized task value and carries no `inherit` or `alias`. |
| **Orphan side-declaration validation** | Task-level `cache.enabled` side declarations surviving a suppressed/reset task. | After composition, every task-level side declaration must name a surviving task. Drop it with the reset/suppress effect and fail if it still has no target. |

### Follow-up candidates

Presence-aware field typing, layer equivalents for shared types, and removal of eager `Merge`
are owned by [R10](R10-presence-aware-layer-fields.md). The rows below are additional follow-ups
that R10 does not cover.

| Candidate | Benefit | Cost / why later |
| --- | --- | --- |
| **Consolidate `FinalizedProject` cache-enablement maps** into one per-task decision struct | Removes seven parallel maps (`task_cache`, `task_cache_enabled`, `_file`, `_origin`, `_scope`, `_overridden`, `_applied`) that must stay in lockstep. | Cache provenance is High risk; a separate change with its own fixtures is safer. |
| **Separate templates from runnable tasks** | Removes `base: true` from task merge and makes runnability structural rather than a marker. | Authoring/design change; affects C06/C07 and alias validation. Needs its own decision. |
| **Normalize task-map operators after composition** | Avoids carrying `Value`/`Merge` distinctions that no longer change the effective map. | Small serialization difference; low value compared with `TaskMap`. |
| **Replace `TaskAliasLayer` with a string newtype** | Removes a one-field struct and simplifies alias schema handling. | Tiny; do only if touching the alias representation anyway. |

### Rejected or deferred tightenings

- **Drop `extends` multiple parents:** feature loss, and the extension graph already handles
  diamond/dedup correctly.
- **Drop `tasks: { merge | replace }` envelopes:** loses the project-wide escape hatch and the
  disambiguation for operator-named tasks.
- **Auto-convert shorthand:** rejected above; a parse error is safer.
- **A generic `Field<T>` abstraction for merge strategies:** would replace attribute-level
  `replace`/`replace_if_some`/`option::recurse` with another indirection. Prefer the typed
  `Inherit` mode and explicit comments/tests where the distinction matters.

## Implementation interface

The shape below is the intended seam. It keeps authored input separate from composed runtime
entries and gives `TaskMapProfile` sole ownership of task-map semantics.

```rust
/// Authored task value: a normal task object or an alias object.
pub enum TaskInput {
    Task(Box<TaskLongFormLayer>),
    Alias(TaskAliasLayer),
}

/// Composed task entry. A normal entry always holds one or more declarations.
pub enum TaskLayer {
    Normal(TaskDeclarations),
    Alias(TaskAliasLayer),
}

/// A profiled `DictConfig`; `TaskMapProfile` owns task-key decoding,
/// duplicate rejection, schema, key-aware merge and `inherit` normalization.
pub type TaskMap = DictConfig<TaskLayer, TaskMapProfile>;
```

- `ProjectLayer.tasks` is `Option<TaskMap>`. The outer `Option` keeps absent and
  explicit-empty distinct; `TaskMap` is the profiled `DictConfig` alias from
  [R09.1](R09.1-config-collection-profiles.md).
- `TaskInput` is the serde/schema type for authored files. Its schema is the task object or the
  alias object; `TaskMap` adds the `merge` / `replace` operator envelopes.
- `TaskLayer` is the composed runtime type. `LongForm` and `Composed` no longer exist as separate
  variants.
- `TaskLongFormLayer` carries `inherit: bool`, defaulting to `true`. Missing and `true` are
  equivalent; `null` is rejected.
- `TaskConfiguration` becomes the plain long-form struct. `TaskConfigurationLongForm` is removed
  or becomes a re-export of that struct.
- `TaskConfiguration` keeps a minimal long-form `Merge` implementation until R10. It no longer
  handles short forms; `ProjectConfiguration`'s derive continues to compile.
- `TaskMapProfile::prepare_base` consumes stale `inherit` markers before each merge, so a
  composed map has no active marker. `finalize` never sees it.
- `task_map_effect` computes a `TaskMapEffect` (replace-all, reset, suppress, alias) so side
  `cache.enabled` cleanup happens once.

## Steps

Shorthand removal cannot be split into "remove the type" and "fix the callers": the repo does
not load until its own configs and tests are updated. Those stay in one PR.

### S1 — Remove shorthand, collapse the task shape, and introduce `TaskMap`

- Delete `TaskLayer::ShortForm`, `TaskConfiguration::ShortForm`, `TaskConfiguration::short_form`
  and the short-form accessors that return `None`.
- Make the task deserializer object-only. Strings and sequences fail as ordinary invalid
  shapes; the authored schema documents the accepted object form.
- Remove the `^<name>` expansion from layer composition and eager lowering.
- Collapse `TaskConfiguration` to the plain long-form struct; remove the enum. Keep a minimal
  long-form `Merge` implementation so `DictConfig<TaskConfiguration>` still satisfies the current
  bound; R10 removes it.
- Collapse `TaskLayer::LongForm` and `TaskLayer::Composed` into one normal entry holding ordered
  declarations; keep `Alias` as the other entry kind. Add `TaskInput` for authored
  serde/schema.
- Introduce `TaskMap`; R09.1 later makes it the profiled `DictConfig` alias with a
  `TaskMapProfile` owning key normalization, duplicate policy, schema and keyed merge. Remove
  `Merge for TaskLayer` and the hand-written `merge_tasks`/`merge_task_maps`.
- Update the `tasks` schema and the `tasks_schema` operator fallback so `merge`/`replace` values
  are objects, not short commands.
- Migrate in-repo shorthand tasks to `{ exec: ... }`; add explicit `dependencies: ["^name"]`
  where the old behavior was intended. Update site guide examples.
- Update tests across `omni_configurations`, `omni_context`, `omni_api`, `omni_execution_plan`
  and `omni_task_executor` that construct or assert short forms. Remove shorthand-specific
  extension/composition tests and replace them with long-form equivalents.
- **Check:** the full relevant cargo checks above, plus a repo-wide search for the removed
  syntax in `*.omni.yaml` and docs.
- **Risk:** broad but mechanical. The parse rejection prevents silent loss of the implicit
  dependency. `TaskMapProfile` is the part to review most carefully because it centralizes the merge.
  This is the largest and riskiest slice.
- **Undo:** revert the commit; no data change.

### S2 — `inherit`

- Add `inherit` to `TaskLongFormLayer` only, as a plain `bool` with `serde(default = "true")` and
  a `Default` that is `true`. Do not add it to `TaskConfigurationLongForm` or
  `TaskConfiguration`. Reject `null`.
- Derive a typed `Inherit` mode (`Merge | Fresh | Suppress`) from the declaration once, then use
  it in `TaskMapProfile::merge_entry` instead of interpreting a bool in several branches.
  Normalize/consume the marker before storing the declaration so `TaskDeclarations::fold` never
  sees it, and drop it when a single layer is finalized.
- Add `TaskMapEffect` and use it for side-declaration cleanup. Drop earlier same-key task-level
  `cache.enabled` declarations on reset/suppress and validate that no orphan task-level
  declaration remains.
- Add the `inherit` fixtures below, including the cache-side reset cases.
- **Check:** S1 checks plus `cargo test -p omni_api` (schema) and `cargo test -p omni_context`
  (finalization/extraction). Independent review required: this touches the `cache.enabled` side
  channel.
- **Undo:** revert; existing configs cannot contain `inherit` before this change because unknown
  fields are rejected.

### S3 — Docs, fixtures and release note

- Rewrite RFC 0024 §7.2 and §17.9 to remove shorthand; update C10/C11/C12 and add C27
  (`inherit`).
- Update the site guides that teach or use shorthand.
- Add a short release note stating that shorthand is rejected and tasks must be objects, with no
  migration tool.
- Update this package's status and register R09 in the implementation README and task graph when
  the plan is approved.
- **Check:** docs links resolve.
- **Undo:** revert docs only.

### S4 — Integration

- Run the relevant checks once across `omni_configurations`, `omni_api`, `omni_context`,
  `omni_execution_plan` and `omni_task_executor`.
- Verify the final diff contains no change under PR #227.
- Independent review of the combined change; confirm the cache key did not change beyond the
  ordinary config-content change, unless a deliberate cold start is documented.

## Verification fixtures

### Shorthand removal

1. String shorthand and sequence shorthand are rejected as invalid shapes.
2. Object tasks with `exec` and with `command` parse and load.
3. An empty object task is still valid and commandless.
4. No implicit `^self` edge is added to an object task.
5. Explicit `dependencies: ["^self"]` works and dedupes at graph construction.
6. Task extension works over long-form-only tasks; no shorthand-specific path remains.
7. Alias entries still parse, and `inherit` on an alias is rejected.
8. Operator-named tasks still need the explicit envelope; a shorthand value under `merge` or
   `replace` is rejected.
9. The project schema accepts only objects for task values.
10. `omni config schema`, `omni config show` and serialization emit object tasks only.

### `inherit`

1. **Suppress across project layers:** base declares `t`; concrete declares `t: { inherit: false }`.
   `t` is absent; no error; an alias to `t` fails as a missing target.
2. **Fresh task:** base declares `t` with `exec`, `env`, `cache`, dependencies; concrete declares
   `{ inherit: false, exec: "new" }`. Only the new command plus project-level settings survive.
3. **Fresh task with `extends`:** base declares `t` with `extends: old`; concrete declares
   `{ inherit: false, extends: tpl }`. `old` is not used; `tpl` is.
4. **Fresh base template:** `{ inherit: false, base: true, exec: ... }` is a fresh template, not a
   suppression; it is dropped from runnable output and can still be extended.
5. **First declaration:** `{ inherit: false }` alone on a key with no earlier task yields no
   task; `{ inherit: false, description: ... }` and `{ inherit: false, exec: null }` yield one
   fresh commandless task. R10 makes the explicit `null` a present declaration.
6. **Alias interaction:** normal -> alias remains atomic; alias -> `{ inherit: false, ... }`
   starts fresh and does not import the alias target.
7. **Cache side declarations:** an earlier authored task-level `cache.enabled` side declaration
   is dropped on reset; a project-level value survives; a fresh explicit task-level value wins by
   the existing tier rules.
8. **Map operators:** suppression inside `tasks: { merge: ... }` removes the key; a higher
   `tasks: { replace: ... }` makes `inherit` moot.
9. **Re-merge safety:** a layer that was already composed and then merged again does not retain
   an active `inherit` marker.
10. **Schema:** the authored project schema contains `inherit`; the finalized task schema does
    not. The task-map entry schema still has the `oneOf [task object, alias object]` shape.
11. **Finalized behavior:** finalized output never carries `inherit`; a finalized task value has
    no composition directive.

## Migration impact

- **No migration tool and no compatibility shim.** Existing shorthand fails to parse with a
  parse error. That is the intended pre-v1 break.
- **In-repo configs and docs** are updated in the same change so the repository loads and the
  examples stay accurate.
- **Execution behavior:** tasks that relied on the implicit upstream self-dependency must add
  `dependencies: ["^name"]` explicitly. Because shorthand is rejected rather than auto-converted,
  this cannot happen silently.
- **Cache keys:** task definitions and dependency lists change where shorthand was used. This is
  ordinary config-content invalidation, not a cache-key version bump. Verify that no unrelated
  key input changes.
- **Schema:** task values become object-only; the authored project schema includes `inherit` on
  the layer task shape, while the finalized task schema does not.
- **API/serialization:** config output that previously showed a short task now shows the object
  form. Finalized output never carries `inherit`, so it does not become a runtime setting.

## Risks and mitigations

| Risk | Likelihood | Impact | Mitigation |
| --- | --- | --- | --- |
| A user's shorthand is silently converted and loses `^self` | Low if rejected | Silent execution change | Reject with a parse error; never auto-convert. |
| In-repo shorthand is missed, breaking the workspace | Medium | Load failure | Repo-wide search plus a test that parses all repo configs. |
| Removing `TaskConfiguration::ShortForm` breaks a downstream compile | Medium | API break | It is a deliberate break; update all workspace callers; record the change. |
| `inherit` leaks into the finalized type or output | Low | A finalized config carries a composition directive | Keep it on `TaskLongFormLayer` only; drop it at finalization; fixtures 10 and 11. |
| `inherit` interacts badly with task-level `cache.enabled` side declarations | Medium | Wrong cache enablement | Fixtures for reset/suppress; cleanup in one `TaskMapEffect` path. |
| `inherit` is added to the finalized type for schema convenience | Low | The finalized task type carries a layer-only directive | Keep it on `TaskLongFormLayer` only; authored schema covers it; fixture 10. |
| `inherit` survives re-composition | Low | Task resets twice or leaks into output | Consume at merge; re-merge fixture. |

## Open questions

- Presence-aware field typing is owned by [R10](R10-presence-aware-layer-fields.md), not R09.

Resolved in this plan:

- `TaskConfiguration` becomes the plain long-form struct; the enum is removed.
- `inherit` stays layer-only, matching `alias`, and is a plain `bool` defaulting to `true`.
- `inherit: true` is accepted as the explicit default; `null` is rejected.
- Suppression and fresh resets emit a debug/trace log only; no public inspection record is added.
- `{ inherit: false, base: true }` is a fresh template, not a suppression.
- R10 changes `{ inherit: false, exec: null }` from suppression to a fresh commandless task, and
  `{ inherit: false, base: false }` from fresh to suppression because `base: false` is
  absence-equivalent.
- The new fixture is numbered C27 in §7.5, after C26.

## Status

Implemented on `feat/r09-task-merge-simplification`: shorthand is rejected, the task
representation is one long-form shape, `TaskInput` / `TaskLayer` own the authored and composed
task values, and layer-only `inherit` is consumed during composition. The task map is the
profiled `DictConfig` alias from [R09.1](R09.1-config-collection-profiles.md). Presence-aware
fields and full eager-merge removal remain in the [R10 follow-up](R10-presence-aware-layer-fields.md).
No migration tool. PR #227 is untouched.

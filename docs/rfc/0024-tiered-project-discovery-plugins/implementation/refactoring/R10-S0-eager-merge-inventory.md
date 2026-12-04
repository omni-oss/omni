# R10 S0 — eager `Merge` and finalization inventory

This is the S0 artifact for
[R10](R10-presence-aware-layer-fields.md). It records where eager merging
happens before the presence migration and fixes the remaining placement and
migration decisions. It is written before the behavior changes and updated at
integration to match the final tree.

## Eager `Merge` implementations and derives

| Type / site | Kind | R10 disposition |
| --- | --- | --- |
| `Presence<T>` | utility | No blanket `Merge`; `presence::{merge_present, merge_nullable, replace_present, replace_nullable}` strategies. |
| `Replace<T>` | shared leaf | Keep. |
| `MetaConfiguration` | shared leaf | Keep; used by layers and finalized tasks. |
| `TaskDependencyConfiguration` | shared leaf | Keep; element of both layer and eager lists. |
| `MergeSingleOrMany<T>`, `MergeGlobConfig<T>` | shared leaf | Keep; eager glob values merge after finalization. |
| `MergeGlobLayer<T>` | layer type | New layer counterpart; owns its `Merge`. |
| `RedactConfiguration` | shared value | Keep `Merge`; `RedactPolicy::resolve` merges workspace, project and task levels. |
| `OutputLogsConfiguration` | shared value | Keep `Merge`; the extractor merges project and task output logs. |
| `RetryConfiguration` | shared value | Keep `Merge`; `batch_executor.rs` folds a run-level retry over the task's finalized retry. |
| `RetryLayer` | layer type | New in `omni_retry_config`; owns its `Merge`. |
| `ProjectConfiguration`, `TaskConfiguration`, `CacheConfiguration`, `CacheKeyConfiguration`, `TaskOutputConfiguration`, `ProjectEnvConfiguration`, `TaskEnvConfiguration` | finalized top-level | Drop `Merge`; no post-finalization caller merges them. |
| `WorkspaceConfiguration`, `RemoteCacheConfiguration` | out of scope | Leave untouched. |
| Layer types (`ProjectLayer`, `TaskLongFormLayer`, `CacheLayer`, `CacheKeyLayer`, `TaskOutputLayer`, `ProjectEnvLayer`, `TaskEnvLayer`, `RedactLayer`, `RedactPolicyLayer`, `RedactPolicyDetailLayer`, `OutputLogsLayer`, `OutputLogsSplitLayer`) | layers | Keep `Merge`, driven by `Presence` strategies. |

## `.merge(...)` call sites after finalization

| Site | Field | R10 path |
| --- | --- | --- |
| `redact_configuration.rs` `RedactPolicy::resolve` | `RedactConfiguration` | Shared eager `Merge`. |
| `project_data_extractor.rs` output-log resolution | `OutputLogsConfiguration` | Shared eager `Merge`. |
| `project_data_extractor.rs` cache-key config-file ids | `MergeGlobConfig<OmniPath>` | Shared eager `Merge` (`IncludeAndExclude`, include side only). |
| `batch_executor.rs` run retry | `RetryConfiguration` | Shared eager `Merge`; documented post-finalization helper. |
| `layer_migration.rs` old pipeline | all eager types | Replaced by captured legacy literals; the characterization is kept, not deleted. |
| `task_extension.rs` extension node | `TaskLongFormLayer` | Layer merge, not finalized. |
| `LoadedLayer::merge`, `compose_ordered`, task-map folds, tests | layers | Layer merge. |

No finalized `ProjectConfiguration`, `TaskConfiguration`, `CacheConfiguration`,
`CacheKeyConfiguration`, `TaskOutputConfiguration`, `ProjectEnvConfiguration` or
`TaskEnvConfiguration` is merged after finalization.

## Project-to-task cache boundary

`LoadedLayer::finalize_composed` keeps the project-seeded fold:

1. Clone `layer.cache` as the project base and seed each task's cache with it.
2. Fold each task declaration wholesale over the seeded cache with the normal
   field merges, so list/dict/glob operators see the inherited value.
3. Restore only the nullable leaves `cache.enabled`, `cache.remote` and
   `cache.key.defaults` from the project base when the folded leaf is not a
   contributing value. Whole `key`/`files` subtrees are never copied.
4. Accumulate a task-tier `Tracked<bool>` for `cache.enabled` so a later `null`
   erases an earlier task value (`Tracked::Cleared`).
5. Validate the pre-derivation merged value against the replayed explicit
   decision (`ProvenanceMismatch`), then derive the effective value through
   `CacheEnabled::resolve` with explicit, applied and plugin candidates and
   write the result into the effective cache.

## Contributor-to-explicit fold

`compose_ordered` guards raw contributors before composing. Raw contributors must
be additive-only. Plugin canonical contributions (R11) are composed first, then
lowered to a resolved layer with no `Value(None)` and canonical plain lists/dicts;
the resolved form is accepted with whole-value semantics and is not reinterpreted
as `append`. The `no_clears` guard below is unchanged.

- `no_clears` walks every nullable layer field, including whole `output_logs`,
  its facets, whole `retry`, `retry.*`, task `exec`/`retry_exec`, and
  project/task `description`, `output_logs` and `cache.key.defaults`; a present
  `Value(None)` is `ForbiddenForm`. Task `enabled`/`interactive`/`persistent`
  are non-nullable `Presence<T>` fields and reject `null` during
  deserialization.
- Contributor `extends: []` and `cache.enabled`/`cache.remote`/`redact` remain
  forbidden in the layer. Plugin `cache.enabled` is lowered to the F05
  plugin-tier candidate, not `CacheLayer.enabled`; plugin `extends: []` is rejected
  before lowering ([R11](R11-plugin-modules-and-contribution-canonicalization.md)).
- Explicit layers may clear. Plain-field clears are represented as masks
  (`is_value()`), while tiered `cache.enabled` uses `declares_some()` and the
  per-task state machine so a clear does not mask applied/plugin decisions.

## Post-finalization helpers

The tree keeps the existing shared `Merge` implementations on
`RedactConfiguration`, `OutputLogsConfiguration`, `MergeGlobConfig` and
`RetryConfiguration`. The plan names them `merge_redact_levels`,
`merge_output_logs`, `merge_glob_config` and `merge_retry_config`; no thin
wrappers were added because the plan permits keeping `Merge` for these shared
values.

- `RedactConfiguration::merge` / `RedactPolicy::resolve`.
- `OutputLogsConfiguration::merge`.
- `MergeGlobConfig::merge`.
- `RetryConfiguration::merge` in `batch_executor.rs`.

## Finalized optionality reevaluation

After layers became the merge owners, finalized scalar fields stopped carrying
`Replace<T>`:

| Field | Finalized type | Why it stays optional |
| --- | --- | --- |
| `ProjectConfiguration.description` | `Option<String>` | A project may have no description. |
| `TaskConfiguration.exec` / `retry_exec` | `Option<CommandConfig>` | A task may be commandless. |
| `TaskConfiguration.description` | `Option<String>` | A task may have no description. |
| `TaskConfiguration.enabled` / `interactive` / `persistent` | concrete defaults | `enabled` defaults true, `interactive`/`persistent` false; the layer fields are `Presence<T>` and reject `null`. |
| `CacheConfiguration.enabled` / `remote` | `Option<bool>` | Distinguishes "not declared" from an explicit value; tier resolution uses it. |
| `CacheKeyConfiguration.defaults` | `Option<bool>` | Distinguishes "use key defaults" from an explicit policy. |
| `RedactConfiguration` and policy leaves | `Option<...>` | Absence means no policy/all declaration at that level. |
| `RetryConfiguration` scalars | `Option<T>` | Fields default at `into_policy`; layer clears still map to `None`. |
| `OutputLogsSplit` facets | `Option<LogsDisplay>` | One facet may be omitted while the other is set. |

`Replace<T>` remains only for collection entries (`DictConfig`/`ListConfig`
values and glob patterns), where it marks entry-level replacement. No finalized
top-level field is `Option<Replace<T>>`.

## Remaining decisions

- `RetryLayer` lives in `omni_retry_config`, beside `RetryConfiguration`.
- `layer_migration.rs` keeps a captured legacy snapshot, because the eager types
  no longer implement `Merge`; assertions pin today's effective results.

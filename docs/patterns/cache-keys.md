# Cache keys

A task's cache key is a hash of its inputs (`omni_collector::Collector::get_digest`).
Local entries, remote artifacts, the output directory and stale pruning all address by
it. Keys are **not a store format** and are never migrated.

## Key-change policy

**The rule: any change to any cache key input bumps `CACHE_KEY_VERSION` and ships with a
release note.** A change to what a key is computed from (a new, removed or re-encoded
input, a different leaf order, a different input collection rule, a different
contribution of `TaskExecutionInfo`) is a **key change**. A PR that makes one:

1. **Bumps a version tag.** Add a named, versioned leaf (today the identity leaf
   `omni.task-id\0\x01` is the model) or bump the version byte of the leaf you changed.
   An encoding owned by another module (`effective_task::VERSION`) bumps its own tag
   too. Never change an unversioned leaf's bytes silently; wrap the new behavior in a
   versioned leaf.

    **Cache key version tag.** `CACHE_KEY_VERSION` in `omni_collector` names the version of
    the whole key. The collector inserts the leaf
    `BLAKE3(b"omni.cache-key\0" || u32_le(CACHE_KEY_VERSION))` after the identity leaf, then
    the effective-task leaf `BLAKE3(b"omni.effective-task\0" || 0x01 || effective_digest)`;
    both are mandatory in every key, also with `cache.key.defaults: false`. **Bump
    `CACHE_KEY_VERSION` when any key input or the key construction changes**, besides the
    leaf you touch, and move the golden vectors with it (a test pins the constant so the
    bump is a deliberate edit). The one recorded exception is the `omni.task-origin`
    leaf, added while version 1 was still unreleased; do not copy that exception once
    version 1 has shipped.

2. **Is a cold start, never a migration.** Old entries become unreachable; they are not
   rewritten, promoted, dual-read or probed for under the old key. A fallback read is safe
   only for a pure re-encoding of _identical_ inputs. A new input is never that: an old
   entry did not record it, so promoting it could return a wrong hit.
3. **Ships a release note** (`apps/site/content/docs/guides`) with the cold start:
   what changes, that old entries are not matched, `omni cache prune --stale` once the
   fleet is aligned, how to see it, and rollback. Warn that fleet alignment does not
   protect entries created by `--arg` runs: stale pruning computes keys without `--arg`
   and classifies them stale, so recommend `omni cache prune --stale --dry-run` before
   pruning.
4. **Batches with other key changes in the same release.** Before adding one, list the
   key changes already unreleased since the last tag and land it in the same release if
   one is pending, so users get one cold start. Say in the PR what the epoch holds. The
   audit must cover every place a key input is built, not only the collector:

    ```
    git log --oneline <last-tag>..HEAD -- \
      crates/omni_collector crates/omni_hasher crates/omni_task_context \
      crates/omni_cache/src/cache/impls/hybrid.rs crates/omni_cache/src/exts.rs \
      crates/omni_context/src/project_data_extractor.rs \
      crates/omni_context/src/project_hasher.rs \
      crates/omni_context/src/workspace_hasher.rs \
      crates/omni_context/src/loaded_context.rs crates/omni_context/src/env_loader \
      crates/omni_glob_config crates/dir_walker \
      crates/omni_task_executor/src/cache_manager.rs \
      crates/omni_task_executor/src/batch_executor.rs \
      crates/omni_core/src/task_execution_graph.rs
    ```

    Read the diffs, not the subjects: aggregate digest forwarding, glob sides and the
    task graph changed keys without saying so. Say honestly how many cold starts the
    release holds; the list is a best effort, not a proof.

5. **Moves the pinned vectors**: the collector's golden keys and the e2e hash goldens
   change in the same commit, and the commit is `feat!`/`fix!` so the release notes
   catch it.
6. **Changes every constructor at once.** Every place that builds the inputs (collector
   callers, the dry run, the hash commands, the hybrid store and stale pruning) takes
   the input as a non-optional field so the compiler finds them; a key change must not
   leave two cache key versions in one binary.

Platform and display data are **not** key inputs unless a decision says so; do not add
them to make a test pass. The **merged invocation args** (`omni run t --arg k=v`) **are**
key inputs (F06.3 decision Q1, through `TaskExecutionInfo.args`; the effective digest
itself stays invocation-free, so `hash project` does not move with `--arg`). The loaded environment (`.env` contents, process environment) is not keyed;
users opt in with `cache.key.env` and `cache.key.files`.

Record layered inputs **unmerged** when a later layer can read an earlier one. The
`env.vars` of the workspace, project and task are three separate fields of the effective
digest, not one merged map: a project variable that reads a key the workspace also
defines (`Y: ${X}`) sees the project's own `X`, so a merge that keeps only the winner
would miss a change the task can observe. Over-invalidating on a value the task never
reads is the safe direction.

### Audit: plugin inference and workspace defaults (P08 completion)

- `CACHE_KEY_VERSION` stays `1` (`crates/omni_collector/src/collector.rs:45`). No key
  encoding or key construction changed, so no bump.
- Value changes, not key changes: a workspace `defaults` cache setting now reaches
  `CacheInfo.meta.cache_enabled`, and `CacheInfo.meta.cache_enabled_source` changes
  with it. Uncached tasks report a zero result digest. The key fields
  (`key_env_keys`, `key_input_files`, `key_defaults`) are unchanged; the test
  `defaults_reach_the_task_cache_without_changing_the_key` pins this.
- Inference identity: the identity input string format changed (explicit `name=value`
  input limits, JSON containment and capabilities). Inference records written before
  this change have a different identity, so they miss and are recomputed. This is a
  safe cold start for `.inference` records, not a task-cache key change.

### Audit: native JavaScript and Rust adapters (P10/P11)

- `CACHE_KEY_VERSION` stays `1` (`crates/omni_collector/src/collector.rs:45`): the
  collector and key-construction code are unchanged.
- The manifest input is attached to **new inferred task identities** only:
  `@project/package.json` for JavaScript, and `@project/Cargo.toml` plus the owning
  workspace manifest/lockfile for Rust.
  Enabling a builtin on an `Extend` root does not add a collector input to an
  existing explicit task; `extend_root_explicit_task_keeps_its_key_when_the_builtin_is_enabled`
  pins that its key inputs and effective key stay unchanged.
- Dependency-value changes on an `Extend` root are ordinary configuration value
  changes from opting into the plugin, not key-construction changes.
  `inferred_edges_do_not_add_a_collector_input_to_an_explicit_task` pins the edge
  case: the explicit task keeps its inputs while the inferred task owns the manifest
  input.
- The adapters emit no `cache.enabled`; inferred tasks stay uncached by default
  (the inferred-task fallback is false) until opted in, and a manifest edit
  invalidates reuse even with `cache.key.defaults: false`.

### Audit: Wasm plugin runtime (P13/P14)

- `CACHE_KEY_VERSION` stays `1`, and no task-cache key construction, encoding or
  remote-cache protocol changes. `omni_plugin_runtime_wasm` caches compiled
  components in memory only, keyed by the captured component digest, the engine
  fingerprint and the WIT package version. That cache is not a task cache, is not
  persisted, and is not part of any task key. Process exit discards it.
- External plugin output reaches the task model only through the existing host
  commit path, so inferred task identities are built exactly as for native
  plugins.

## Rehearsing mixed versions

Rollback is by binary, so rehearse both directions against one disposable store:

1. Build the previous binary from the base SHA in a temporary `git worktree`.
2. Set `OMNI_TEST_BASELINE_BIN` to it and `OMNI_TEST_BIN` to the new one, then run
   `tests/omni-tests/src/cache-cross-version.e2e.spec.ts`. Across a key change set
   `OMNI_TEST_EXPECT_COLD_START=1`: neither side hits the other's entry, and each side
   still hits its **own** (and the baseline still hits its own entry after the new binary
   ran: the rollback case). Without the switch the spec asserts sharing, for a baseline
   whose key equals the new one. Unset the switch for the first release whose baseline is
   after the key change; a baseline older than the last key change needs it.
3. For a remote, use the fake remote in `omni_cache` tests: the new binary must make no
   request under the old key.
4. Check `omni cache prune --stale --dry-run` from each binary: it classifies the other
   version's entries as stale. That is expected; do not prune while both are in use.

See [F06.3](../rfc/0024-tiered-project-discovery-plugins/implementation/features/F06.3-plumbing-plan.md)
for the first use of this policy and
[task-identity.md](task-identity.md) for the identity leaf.

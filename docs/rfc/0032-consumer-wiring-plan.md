# RFC 0032 consumer wiring plan

**Status:** Maintainer decisions recorded 2026-11-29. Steps 1–6 are merged: the sync `MigrationSys`, the lockfile, reference sets and registrations, the store `VERSION` guard, the projection ledger, the generator session, and the docs/integration close-out in [#215](https://github.com/omni-oss/omni/pull/215). The remote-cache config version tag was approved and has landed ahead of wiring; see [Landed ahead of wiring](#landed-ahead-of-wiring). This plan otherwise wires existing stores onto the `omni_migration` contract. It does **not** add a migration, bump a persisted version, or change a persisted format beyond the additive chain marker described below.
**Readers:** The maintainer approving the wiring work, and the implementer and reviewer of each slice.
**Parent:** [RFC 0032: pre-v1 migration infrastructure](0032-pre-v1-migration-infrastructure.md).

## Assessment

| Question | Assessment |
| --- | --- |
| Kind | **Large.** Six stores, four to six crates, a shared sync `MigrationSys` and several independent owners. |
| Risk tier | **High.** Persistent data, shared stores, committed files and a destructive-operation boundary. Every slice needs independent review. |
| How much changes? | New observation and adapter code in the owning crates; a shared sync `MigrationSys`; additive chain-name markers; a store-wide source guard; atomic save and a guard for the projection ledger and generator session. No production migration step, no version bump, no cache or config format change. |
| How much is unknown? | Store-wide guard ordering and the remaining store adapters. Step 1 proved the `MigrationSys` bridge and sidecar, Step 2 reuses them for refs/registration, and the chain, gating, envelope and cache decisions are recorded. |
| How hard to undo? | Easy while no migration runs. Remove the adapters and dependency; sidecar markers are additive and ignored by older code. No user data is rewritten. |
| Who and how long? | One implementer and an independent reviewer. Six slices, each days rather than weeks; the first slice is a thin end-to-end proof. |
| Execution shape | One thin slice first. After `MigrationSys` and the sidecar are proven, the per-store slices can be split by owning crate; integration and final checks stay with one owner. |
| Checks and next step | Per-crate format, Clippy and tests; contract tests in `omni_migration`; a no-write test per store. All six stores are wired and tested; the test-only v1→v2 fixture is the only second version, and no production catalog has an edge. |
| What would increase scope? | Any production migration, version bump, cache/config format change, encrypted-config or keystore work, or a change that makes ordinary reads take a migration lock. |

## Goal and done

**Goal:** every store in the wire-now set can be observed and planned against through `omni_migration`, at its current on-disk version, so a future migration can be expressed by adding a chain edge. No migration runs and no persisted version changes.

A store is **wired** when:

- its owning crate exposes an observation that returns a coherent `Stamp` with store id, chain name, revision and version;
- a `Catalog` describes the current chain with **zero production steps**;
- a `MigrationStore` adapter can open a guarded session and observe the same state;
- ordinary access can use `gate_access` (or the equivalent version/chain check) without starting a session;
- tests cover the current version, missing/malformed/unknown version, chain mismatch, revision change, guard contention and the no-write path.

**Done for this plan** (met by Steps 1–6):

1. All six stores are wired and tested.
2. A test-only fixture proves a v1-to-v2 plan can be built and executed against a disposable directory. It is the only second version in the tree; production catalogs keep zero edges.
3. `docs/rfc/0032-pre-v1-migration-infrastructure.md` and the implementation README record the wired consumers and the no-migration-before-v1 policy.
4. No production catalog has a step, no persisted version changes, and no user data is migrated.
5. Residual risks (store-wide guard, mixed binaries, chain-marker policy) are stated in the status section.

The remote-cache config version tag is already landed; its `omni_migration` adapter is planned separately and is not counted among the six wiring steps.

## Scope

**In scope:**

| Store | Where | Owner |
| --- | --- | --- |
| Remote-source store `VERSION` | `crates/omni_remote_source/src/manager/default_impl.rs` | `omni_remote_source` |
| Workspace source lockfile | `crates/omni_lockfile/src/{lockfile,lockfile_data}.rs` | `omni_lockfile`, `omni_remote_source` |
| Reference sets | `crates/omni_remote_source/src/refs.rs` | `omni_remote_source` |
| Workspace registrations | `crates/omni_remote_source/src/registration.rs` | `omni_remote_source` |
| Projection ledger | `crates/omni_projections/src/ledger.rs`, `crates/omni_api/src/operations/projection.rs` | `omni_projections`, `omni_api` |
| Generator session | `crates/omni_generator/src/gen_session.rs`, `crates/omni_api/src/operations/generator.rs` | `omni_generator`, `omni_api` |
| Remote-cache config version tag | `crates/omni_configurations/src/remote_cache_configuration.rs`, `crates/omni_setup/src/{get,setup}_remote_caching_config.rs` | `omni_configurations`, `omni_setup` |

**Out of scope, on purpose:**

- Cache store layout, cache entry metadata, `CACHE_KEY_VERSION`, last-used timestamps, hasher index, origin markers and partitions. Cache changes are cold starts, never migrations (`docs/patterns/cache-keys.md`).
- Tree manifests, leases, `.used` markers, `.pending`, store/lockfile locks. Derived or transient.
- `workspace.omni.yaml`, `project.omni.yaml`, `worktree.omni.yaml` and other user-authored configuration. This is a compatibility/aliasing problem, not a store migration.
- The fallback keystore, and a separate version for the remote-cache encryption envelope. The remote-cache config payload tag is landed; the envelope and keystore remain deferred. See [Deferred work](#deferred-work).
- Remote-cache artifact trailer and the server SQL schema. Separate server-owned mechanisms.
- MCP/API in-memory state. Nothing persisted.
- Plugin inference cache. Not present yet; design it on this contract from day one.

## Assumptions

- `omni_migration` stays synchronous and storage-agnostic. Adapters use a sync `MigrationSys` built on `system_traits` (`FsRead`, `FsWrite`, `FsCreateDirAll`, `FsMetadata`, `FsOpen` and `FsFileLock`), which `RealSys` and the test systems already implement. The contract crate gains no async runtime dependency.
- Existing advisory locks and atomic publishers are reused where they exist. The projection ledger and generator session need an atomic save and a guard added as part of wiring.
- Chain identity is supplied by an additive sidecar file, because adding a field to the existing `deny_unknown_fields` documents would make older readers reject the file. Lockfile and refs sidecars are machine-local and ignored.
- Registration is written today but has no reader yet. Wiring makes it observable; it does not add a consumer.
- No production migration is defined or run. Only test fixtures may contain a second version.
- The remote-cache config payload uses the approved `version: "1.0.0"` enum tag and reads legacy untagged files as version one. Its wiring adapter is not part of this plan's six steps.

## Resolved decisions

| Question | Answer | Consequence |
| --- | --- | --- |
| How does a store record its chain? | **Additive sidecar marker.** | Write a small sidecar beside each store; old readers ignore it. No version-tag change. |
| How is an existing store with no sidecar observed? | **As its adapter's legacy chain for the observed version; write the sidecar on the next normal save.** | Existing stores stay readable. This is a documented adoption exception to the contract's missing-name rule; `ChainMismatch` protects once the sidecar exists. |
| How does the sync session bind to the async stores? | **`MigrationSys` over `system_traits`.** | Adapters use the sync `FsRead`/`FsWrite`/`FsCreateDirAll`/`FsMetadata`/`FsOpen`/`FsFileLock` traits already implemented by `RealSys` and test systems. No blocking worker; Step 1 proves the exact trait surface. |
| Where does ordinary access gate? | **Entry points and loaders.** | Command/API entry and document loaders observe once; per-file reads stay free of migration locking. |
| Are lockfile/refs sidecars committed? | **Machine-local, ignored.** | Add them to the managed ignore block; do not commit. |
| How much store-wide guard does `VERSION` get now? | **Add a real store-wide guard now.** | Every store writer joins the guard; Step 3 must define the shared/exclusive ordering and test it. |
| Does the remote-cache encryption envelope get a version header? | **No, payload tag only.** | The landed `version: "1.0.0"` inside the encrypted payload is enough for schema migrations; the envelope changes only with a separate crypto plan. |
| Does the cache get a store-level marker or key migration? | **No. Cold start forever; drop key migration.** | Cache layout/key changes remain cold starts. No cache-root marker, no re-key migration, no dual-key window in this plan. |

No product question blocked the wiring steps. Step 1 proved the `MigrationSys` surface and the sidecar; each later adapter expressed its lock without duplicating `Sys`, so no amendment was needed.

## Impact

- **Crates:** `omni_migration`, `omni_lockfile`, `omni_remote_source`, `omni_projections`, `omni_generator`, `omni_api`, `omni_constants` and `omni_ignore_contributors` for the shared session name and ignore rules, `system_traits` for the real file-lock features, plus the landed `omni_configurations`/`omni_setup` version tag. Test-only support may touch `omni_test_utils`.
- **Data:** all six stores are read; only the projection ledger and generator session gain an atomic write path. The remote-cache config now writes a `version` tag; legacy files still read as version one. No store content is rewritten by wiring.
- **Users:** no behavior change expected. A lockfile/refs read may gain one version/chain check. Sidecar markers appear next to machine-local stores; managed ignore covers them, including nested sidecars beside committed generator sessions, so they do not appear as untracked files.
- **Compatibility:** old binaries ignore additive sidecars and continue to read the existing documents. New binaries read a document without a sidecar as the adapter's legacy chain and write the sidecar on the next normal save.

## Landed ahead of wiring

**Remote-cache config version tag (approved 2026-11-28).** The machine-local remote-cache document is now an internally tagged enum:

```text
{ "version": "1.0.0", ...RemoteCacheConfiguration fields... }
```

- `RemoteCacheConfigurationFile::V1_0_0` is the only variant and `CURRENT` is `"1.0.0"`.
- Plain YAML/JSON/TOML decode through `from_slice`; MessagePack uses a named map through `to_msgpack`.
- A legacy untagged document (JSON, YAML or positional MessagePack) is read as version one.
- An unknown version is not treated as legacy and fails rather than being overwritten.
- Setup writes the tagged document; the existing readers decrypt it and still decrypt legacy encrypted payloads.
- Tests cover the tagged round trip, legacy plain and encrypted fallback, unknown-version refusal, and the YAML load path.

This is a payload version tag, not an encryption-envelope header. The envelope still has no version; see [Deferred work](#deferred-work).

## Approach

### Options

**A. Per-store adapters with additive sidecar chain markers and `MigrationSys` (chosen).** Each owner exposes observation and a zero-step catalog; a sidecar records the chain name. A sync `MigrationSys` over `system_traits` provides reads, writes and file locks; the session stays synchronous and owns the guard. This preserves the contract's `ChainMismatch` protection, keeps every existing version token unchanged, and adds no async bridge.

**B. Adapter-declared chain names with no store change.** The caller's code supplies the chain; the store records nothing. This is simpler and adds no files, but the parser cannot tell a lockfile from a refs file with the same `{version, sources}` shape. It needs an explicit contract amendment and accepts the wrong-store risk.

**C. Defer wiring and only add version tags.** Rejected. It does not meet the goal: a version tag alone still cannot be observed against a chain, and the wiring work remains.

### Chosen approach

Option A, proven by Step 1 before replicating. Sidecars and `MigrationSys` are chosen. If `MigrationSys` cannot express the lock or reads without duplicating `Sys`, stop and amend this plan before Step 2; do not build half of A or fall back to a blocking worker silently.

The contract additions are deliberately narrow:

- `ChainName` constants owned by the store crate.
- A `Version` mapping from the existing token (`"1.0.0"` to `Version(1)`, store `VERSION` `1` to `Version(1)`).
- A `Revision` from a stable content hash of the authoritative bytes.
- A zero-step `Catalog` and a `MigrationStore` adapter.
- A no-op `gate_access` path for current-version access.

No production step IDs, no downgrade, no capability table beyond what the backend can honor.

## Worked example

The first slice must handle this example end to end:

1. **Happy path.** A workspace source store has `.omni/sources/lock.json` with `{"version":"1.0.0","sources":{...}}` and a `source-pins` chain marker. The adapter observes `Ready(Version(1))`, `gate_access` returns `UpToDate`, the cold closure is never called, and the lockfile bytes are unchanged.
2. **Complexity: cross-chain confusion.** A `refs/generator.json` file is presented to the lockfile adapter. Both documents may say `"1.0.0"`. The lockfile adapter sees the `source-refs` chain marker and returns `ChainMismatch` with zero writes.
3. **Complexity: guard and revision.** A peer edits the lockfile after the plan is built. The guarded re-observation sees a different revision and returns `StalePlan`; no write occurs.
4. **Edge: unknown newer.** A `"2.0.0"` lockfile is observed as a well-formed unknown tag and is refused; it is never treated as corrupt or rewritten.
5. **Edge: missing marker.** A legacy lockfile without a chain sidecar is observed as the adapter's legacy chain for the observed version, and the sidecar is written on the next normal save. Observation does not write.
6. **Expressibility.** A test-only catalog with a v1-to-v2 edge builds a plan and executes it against a temporary directory. The production catalog has no such edge. This proves a future migration can be expressed without shipping one.

The example is the acceptance test for the bridge and the adapter shape.

## Steps

| Step | Result | Depends on | Check | Undo |
| --- | --- | --- | --- | --- |
| 1. `MigrationSys` + source lockfile adapter | A sync `MigrationSys` over `system_traits` and one store wired end to end, including the sidecar and the worked example. | — | `omni_lockfile`, `omni_remote_source` and `omni_migration` tests; no-write and cross-chain tests. | Remove the module and dependency; sidecars are additive. |
| 2. Reference sets + registrations | Two more stores wired with the proven bridge; refs and lockfile cannot be confused. | 1 | `omni_remote_source` tests, including refs-vs-lockfile. | Remove adapters; no content changes. |
| 3. Store `VERSION` | Store-root observation and a real store-wide guard that every writer joins. | 1 | `omni_remote_source` tests for `1`, missing, malformed, newer, guard contention and lock ordering; no writes. | Remove adapter and guard; marker unchanged. |
| 4. Projection ledger | Atomic save and a guard, then the adapter. | 1 | `omni_projections` and `omni_api` tests; crash/interrupt and no-write tests. | Revert to the existing save; adapters removed. |
| 5. Generator session | Atomic save and a guard, then the adapter. | 1 | `omni_generator` and `omni_api` tests; no-write and unknown-version tests. | Revert save path; adapters removed. |
| 6. Docs and integration | RFC and implementation README record the wired set and remaining gaps. | 2–5 | Broad checks once at integration. | Revert docs. |

### Step 1: bridge and source lockfile

**Files:** `crates/omni_lockfile/src/lockfile.rs`, `crates/omni_lockfile/src/lockfile_data.rs`, a new migration module in `omni_lockfile`, and `crates/omni_remote_source/src/manager/default_impl.rs` for the caller.

**Work:**

- Add `omni_migration` as a dependency of the owning crate.
- Define the chain constant, version mapping and revision.
- Treat a missing sidecar as the adapter's legacy chain for the observed version, and write the sidecar on the next normal save. Do not write during observation.
- Implement the sync `MigrationSys` surface: reads, writes, metadata and file locks through `system_traits` (`FsRead`, `FsWrite`, `FsCreateDirAll`, `FsMetadata`, `FsOpen`, `FsFileLock`). Acquire the existing advisory lock, read and decode the document, build a `Stamp`, and expose `observe` and a zero-step `Catalog`. No async `Sys` calls and no blocking worker.
- Add a public observation helper and use `gate_access` at the lockfile load path.
- Do not add a step; `capabilities` returns `None` for every step.

**Check:** the worked example, plus a test that compares the file bytes before and after observation. `cargo fmt -p omni_lockfile -- --check`, `cargo clippy -p omni_lockfile -- -D warnings`, `cargo test -p omni_lockfile`, and the same for `omni_remote_source` and `omni_migration`.

**Undo:** remove the migration module and dependency. A sidecar left behind is inert.

### Step 2: reference sets and registrations

**Files:** `crates/omni_remote_source/src/refs.rs`, `crates/omni_remote_source/src/registration.rs`, `crates/omni_remote_source/src/manager/default_impl.rs`.

**Work:** reuse the Step 1 bridge. Give refs and registrations their own chain names and version mappings. A refs file is one store per `<id>`; the chain name may be shared by the family if the revision includes the file id. Registration is observation-only until its F08.7 reader lands.

**Check:** a refs document presented to the lockfile catalog is `ChainMismatch`; a lockfile presented to the refs catalog is `ChainMismatch`. Registration observation does not write.

**Undo:** remove the adapters; the JSON documents are unchanged.

### Step 3: store `VERSION`

**Files:** `crates/omni_remote_source/src/manager/default_impl.rs`.

**Work:** observe the root marker, map `1` to `Version(1)`, and expose a store-level revision. Add the real store-wide guard: normal store writers take it shared, a migration takes it exclusive, and the lock order is documented and tested against the existing per-remote and workspace locks. Every writer into `trees/`, `raw/`, `leases/`, `workspaces/` and the marker must join it.

**Check:** marker `1` is `Ready(1)`; a missing marker follows the existing read-only/create behavior and is documented; malformed and newer markers are refused; observation writes nothing.

**Undo:** remove the adapter and guard reservation; `VERSION` is unchanged.

**Outcome (merged in [#212](https://github.com/omni-oss/omni/pull/212)):** `<store>/.store.lock` is the store-wide guard. Writers hold it shared for the whole write and publication; `StoreVersionStore` holds it exclusively. The observed revision covers the `VERSION` bytes only. `docs/patterns/source-kinds.md` records the lock order, the writers that join, and why lockfile saves stay outside the store.

### Step 4: projection ledger

**Files:** `crates/omni_projections/src/ledger.rs`, `crates/omni_api/src/operations/projection.rs`.

**Work:** first make `save` atomic (same-directory temp, flush, rename) and add a guard file. Then add the chain marker, version mapping, revision and zero-step catalog. Keep the unknown-version refusal added in #201.

**Check:** an interrupted save leaves the old ledger byte-for-byte; a newer version is refused; observation does not write; the destructive teardown paths still require `Ready`.

**Undo:** revert the save path and remove the adapter. A ledger written by the new path is still the same JSON version.

**Outcome (merged in [#213](https://github.com/omni-oss/omni/pull/213)).** `save` now stages a same-directory temp file, flushes and syncs it, and renames it over the ledger, so a failed save leaves the previous document byte-for-byte. Mutations take `<ledger>.lock` exclusively for the whole read-modify-write, acquired through the caller's filesystem: sync acquires it after source materialization and holds it through load, apply and publication; unlink and prune acquire it before load; a migration session takes the same file. The "do not hold it while waiting on a source-store or generator-session lock" order is documented beside the code. `crates/omni_projections/src/migration.rs` observes the `projection-ledger` chain (`CatalogId(0x0032_0005)`), treats a missing sidecar as the legacy chain, and exposes a zero-step catalog whose guarded session's `observe` returns `Ready` for a valid ledger, `probe` reports backend support, and `apply` returns `NotCommitted(Error::MissingStep)`. A normal save records `<ledger>.chain`; the sidecar write is best effort: if it fails after the document is published, `save_locked` logs a warning and still succeeds, the ledger reads as the legacy chain, and a later save retries the sidecar. Observation and dry runs do not write the ledger or its sidecar (a dry run may still materialize uncached Git sources into the source store). Ordinary loaders and destructive teardown gate on the same version and chain checks, so a `2.0.0` ledger is still refused and a foreign marker blocks overwrite or teardown. Tests cover the current version, missing/malformed/newer ledgers, chain mismatch, revision change, a fault-injected failed save, no-write observation, session/save guard contention, and API-level sync/unlink refusal.

### Step 5: generator session

**Files:** `crates/omni_generator/src/gen_session.rs`, `crates/omni_api/src/operations/generator.rs`.

**Work:** make the session write atomic and guarded, then add the chain marker, version mapping, revision and zero-step catalog. Keep the current behavior that an unknown version fails the run rather than overwriting it.

**Check:** unknown version fails without a write; observation does not write; an interrupted save leaves the old session; a session with no marker follows the documented legacy rule.

**Undo:** revert the save path and remove the adapter.

**Outcome (merged in [#214](https://github.com/omni-oss/omni/pull/214)):** the session now publishes through `omni_utils::atomic_file` after taking `<session>.lock` exclusively, so a failed save leaves the previous bytes and the prune path removes the document and its sidecar under the same guard. The guard is taken only after the generator run completes; it is never held across `run_named`, source materialization or source-store locks. `crates/omni_generator/src/migration.rs` adds the `generator-session` chain, catalog `0x0032_0006`, a content revision, a zero-step catalog and guarded observation; a normal save writes the additive `generator.json.chain` sidecar. Loaders reject a foreign sidecar. An unknown or newer session version is never treated as the default session or overwritten; with restoration enabled the run stops before generation, while with session restoration ignored and saving enabled, generated files can be written before the post-run check rejects the session. The session document itself is never written in either case. See [generator session](../patterns/generator-session.md).

### Step 6: docs and integration

Update the RFC status, the implementation README “What remains” bullet, and the consumer table with the wired set. Extend managed ignore so committed generator sessions do not leave their `.chain`/`.lock` sidecars untracked. Run the broad checks once at integration. Do not claim a migration exists.

**Outcome (merged in [#215](https://github.com/omni-oss/omni/pull/215)):** this plan, the parent RFC and the implementation README record the six wired stores, the zero-step catalogs and the no-migration-before-v1 policy; `docs/patterns/` gains the missing generator-session link and updates the sidecar/ignore statements. Managed ignore adds `**/.omni/generator.json.chain` and `**/.omni/generator.json.lock`, built from the shared `OMNI_DIR` and generator-session name, and the repo's ignore files are regenerated with `omni ignore sync`. The unused direct `sys_traits` dependency is removed from the owning crates, with its real file-lock feature requirement moved into `system_traits`' real backends. Broad format, Clippy, test and workspace checks run once. No migration or persisted version change.

## Risks and mitigations

| Risk | Likelihood / impact | Mitigation |
| --- | --- | --- |
| Wrong-store migration because the chain is only in the caller | Medium / severe | Additive sidecar and `ChainMismatch`; test refs-vs-lockfile explicitly. If sidecars are rejected, record the contract amendment and the accepted risk before Step 2. |
| `MigrationSys` cannot express the lock without duplicating `Sys` | Medium / severe | Prove the sync trait surface in Step 1 with a guard-contention test. If it cannot, stop and amend the plan before Step 2. |
| Ordinary reads become slower or take a migration lock | Medium / medium | Gate at entry points/loaders, not every file read; keep `gate_access` on the already-observed path. |
| Committed sidecar files pollute the workspace | Medium / medium | Treat lockfile/refs sidecars as machine-local and add them to managed ignore in Step 1. |
| Atomic save changes ledger/session behavior | Low / high | Add it as a separate, tested change before the adapter; compare old and new bytes; keep the same JSON version. |
| Store-wide guard changes writer ordering | High / severe | Step 3 lands the guard separately, documents the lock order, and tests contention with per-remote and workspace locks before any migration uses it. |
| Scope creep into cache/config/secrets | Medium / high | Keep cache and secrets out of scope; the remote-cache config payload tag is landed, and its adapter and envelope stay separate. |

## Verification

Per slice:

```text
cargo fmt -p <crate> -- --check
cargo clippy -p <crate> -- -D warnings
cargo test -p <crate>
```

Contract tests:

```text
cargo test -p omni_migration
```

Test matrix for every store:

| Case | Expected |
| --- | --- |
| Current version, correct chain | `Ready(Version(1))`; `gate_access` returns `UpToDate`; cold closure not called |
| Missing version | Adapter-specific `MissingVersion`; no write |
| Malformed version | `MalformedVersion`; no write |
| Well-formed unknown tag | `UnknownTag` or `UnknownVersion`; no write |
| Missing chain marker | Documented legacy chain or `MissingChain`; no write |
| Different chain marker | `ChainMismatch`; no write |
| Same-version edit | Revision changes; guarded re-observation returns `StalePlan`; no write |
| Guard held by a peer | `GuardBusy` or the adapter's documented sync wait behavior |
| Observation only | File bytes and mtime unchanged |
| Test-only next version | `build_plan` and `execute` succeed on a temporary fixture; production catalog has no edge |

Integration checks once after Steps 2–5:

```text
cargo test -p omni_api
cargo test -p omni_remote_source
cargo test -p omni_lockfile
cargo test -p omni_projections
cargo test -p omni_generator
```

## Rollout and status

| Item | Status |
| --- | --- |
| Plan | **Done** |
| Step 1: `MigrationSys` + lockfile | **Merged** (#210) |
| Step 2: refs + registration | **Merged** (#211) |
| Step 3: store `VERSION` | **Merged** (#212) |
| Step 4: projection ledger | **Merged** (#213) |
| Step 5: generator session | **Merged** (#214) |
| Step 6: docs + integration | **Merged** (#215) |
| Remote-cache config version tag | **Landed** (enum-tagged `1.0.0`, legacy fallback) |
| Remote-cache config `omni_migration` adapter | Pending, separate from the six steps |
| Cache/config/secrets/server | Out of scope |

Each step is a separate reviewable change and can be reverted alone. Wiring is inert: it adds observation and zero-step catalogs, so no feature flag is needed. If a step discovers that the bridge or chain marker cannot meet the contract, stop and update this plan before continuing.

**Residual risks to state in the completion PR:** mixed binaries are not excluded from the shared store; managed ignore now covers the machine-local sidecars of the source store, lockfile/refs, projection ledger and generator session, including nested `.omni/generator.json.chain` and `.omni/generator.json.lock` beside committed sessions, but it cannot stop an older binary from writing an unmarked document; the remote-cache config has a payload tag but no adapter or envelope version yet; the fallback keystore still has no version tag; cache key changes remain cold starts with no migration. An older binary rejects the newly tagged remote-cache config and falls back to re-running setup.

## Doc changes

Land with the relevant step, not all at the end:

- This plan: status and step outcomes.
- `docs/rfc/0032-pre-v1-migration-infrastructure.md`: status, goal/scope policy, existing version domains, slice table, and a link to this plan.
- `docs/rfc/0024-tiered-project-discovery-plugins/implementation/README.md`: the RFC 0032 “What remains” bullet and the F08 D1 wording that still implies pre-v1 migration.
- `docs/patterns/source-kinds.md`: registration is versioned and wired for observation; the reader is still F08.7 step 3.
- `docs/patterns/cache-keys.md`: one sentence that cache keys are explicitly out of scope for `omni_migration`.
- `crates/omni_migration/README.md`: replace “Unwired” with the wired consumer list and the no-migration-before-v1 policy.

## Deferred work

**Remote-cache encryption envelope and keystore.** The payload version tag is landed. The envelope (`nonce` + ciphertext + tag) still has no version header or AAD-bound version, and the fallback keystore remains unversioned. Add either only with a separate approved plan; the payload tag is enough for a config-schema migration, not for a change to the encryption scheme itself.

## Decisions log

| Id | Decision | Reason | Revisit when |
| --- | --- | --- | --- |
| D1 | Kind Large, risk High. | Six persistent stores, several crates, irreversible-operation boundary. | Scope drops to one store. |
| D2 | No production migration, version bump or cache/config format change in this plan. | Maintainer policy: formats stay until v1 is stable and released. | v1 is released. |
| D3 | Use additive sidecar chain markers. | Preserves `ChainMismatch` without changing version tags or breaking old readers. | A store cannot carry a sidecar, or the contract is amended. |
| D4 | Wire registration for observation now, even without a reader. | It is already written and versioned; deferring only postpones the same work. | F08.7 step 3 lands a reader first. |
| D5 | Remote-cache config gets an enum-tagged `version: "1.0.0"` payload now; legacy untagged files read as version one; unknown versions fail. | Maintainer approved following the other versioned documents; the tag gives a migration anchor without changing the encryption envelope. | A config-schema migration is written, or the envelope format changes. |
| D6 | Gate at entry points/loaders, not every file read. | Keeps the hot path free of migration locking. | A store needs per-read protection. |
| D7 | Use sync `MigrationSys` over `system_traits`, not a blocking worker. | `RealSys` and the test systems already implement the sync read/write/metadata/open/lock traits; the session stays synchronous. | Step 1 cannot express the lock or reads without duplicating `Sys`. |
| D8 | Add a real store-wide guard now. | Mixed writers must be excluded before any future live layout migration. | The guard ordering cannot coexist with per-remote and workspace locks. |
| D9 | Lockfile and refs sidecars are machine-local and ignored. | They describe the local store, not the committed workspace. | Users need to share a store chain identity across machines. |
| D10 | Drop cache key migration; cache changes remain cold starts. | A stored hash cannot be re-keyed without the original preimage, and semantic changes cannot be validated from an old entry. | The cache entry format changes to retain enough input material. |
| D11 | A missing sidecar is the adapter's legacy chain for the observed version; write it on the next normal save. | Existing stores must stay readable, and observation must not write. | Every existing store has a sidecar, or the contract is amended to allow a derived chain identity. |

## Out of scope follow-ups

- Cache store/entry version marker, re-key migration, dual-key window or input manifest. Cold start only.
- Remote-cache encryption-envelope versioning and keystore migration.
- The remote-cache config `omni_migration` adapter (the payload tag is landed; wiring is separate).
- Server SQL schema and artifact trailer versioning.
- A real v1-to-v2 migration for any store.
- Mixed-binary exclusion protocol for the shared source store.

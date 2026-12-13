# P16 build plan: stabilization, compatibility and migrations

**Status:** all 6 slices built, verified and reviewed (PASS); two independent final whole-diff reviews PASS WITH NON-BLOCKING (1.0 contract freeze deferred to [#252](https://github.com/omni-oss/omni/issues/252)).
**Owner approval:** approved (High risk; 1.0 freeze deferred to #252).
**Baseline:** `origin/main` at `c652ae33` (PR #249, P15).
**Branch:** `feat/plugin-p16-stabilization` (one PR).
**Package brief:** [P16-stabilization-and-compat.md](P16-stabilization-and-compat.md).
**RFC:** [§14](../../014.00-versioning-compatibility-and-migrations.md), [§10 step 5](../../010.00-implementation-and-rollout.md).

## Assessment

**Kind: Large. Risk: High.**

Why High, by `docs/guidelines/core/risk-tiers.md`:

- It adds a command (`omni migrate`) that rewrites user configuration files.
- It adds a required CI release gate that every later change must pass.
- It introduces single-source contract version constants and compatibility guards that prepare the `1.0.0` freeze ([#252](https://github.com/omni-oss/omni/issues/252)).

None of the three `AGENTS.md` overrides is violated:
- **Caching:** contract versions stay `0.1.0`, so neither inference-cache nor task-cache keys or inputs change.
- **Directory walking:** `omni migrate` reads and writes only `workspace.omni.*` plus the `apply` files it names; no workspace walk.
- **Capabilities:** untouched.

- **What changes:** single-source contract version constants (`0.1.0`) and version-agreement/explicit-activation guards; provisional `0.1.0` old-artifact compatibility fixtures and negotiation release-gate tests; `omni_config_migration` adapter on `omni_migration`; `omni migrate` CLI and MCP surfaces; author and user docs; automated §14.6 CI release gate; RFC status and deferred 1.0 freeze tracking ([#252](https://github.com/omni-oss/omni/issues/252)).
- **Undo:** revert the PR. No contract version, task-cache key, remote-cache protocol, store layout or lockfile format changes. `omni migrate apply` writes only on explicit invocation with backups.

**Riskiest parts first:** the version-agreement and explicit-activation guards (S1), the old-artifact compat + negotiation gate (S2), and the multi-file apply/recovery protocol (S3). All come before the docs and CI gate that describe them.

## Goal and done

1. **Contract constants and guards (pre-v1 `0.1.0`).** Envelope protocol, `project_discovery` module API and WIT package stay at `0.1.0` (1.0 freeze deferred to [#252](https://github.com/omni-oss/omni/issues/252)). Single-source constants (`omni_plugin::contract`) replace duplicated literals, and tests assert host support, builtin manifests, WIT package and `WIT_PACKAGE_VERSION` agree. Semver policy and support/deprecation window are documented without claiming 1.0 is frozen.
2. **Old-artifact fixtures.** A committed `0.1.0` guest component and golden transcripts under `tests/compat/0.1/` run against the current host on every PR, covering state, hooks, merge behavior and errors, with append-only digest pinning and a tampered-fixture negative test.
3. **Negotiation gate.** Ranges, missing features, optional skips, incompatible module/envelope pairs, Wasm export/manifest overclaims, unknown hook strictness, and single-seam tier enforcement (`Host::build` → `negotiate_graph`) are each covered by a named test, and the release gate fails if one disappears.
4. **SDK source compatibility.** Recorded as a deviation (no Rust authoring SDK crate exists today). A WIT/contract digest guard (`contract/contract-0.1.sha256`) and the compiling example guest serve as the source-level check.
5. **Migrations.** `omni migrate plan [--json]` and `omni migrate apply --plan <digest>` / `--resume <digest>` (CLI) plus `migrate_plan` (MCP, read-only), with previews, adjacent-version composition, idempotence, stale-plan detection, backups, interrupted multi-file recovery and manual-refusal paths, golden-tested, including the unversioned legacy workspace baseline.
6. **Docs.** Plugin author guide, statelessness responsibilities, conformance testing, toolchain pinning; user docs for activation (fixing the stale external-activation note), `apply`, `defaults`, activation-list precedence, compatibility policy, and workspace migration. No claim that 1.0 is frozen.
7. **Explicit activation stays.** A test asserts that an enabled build with an empty `plugins` list loads no plugin and builtins are never auto-activated.
8. **Release gate.** The §14.6 checklist runs as a required CI step inside `plugin-feature-matrix`.

## Scope

**In scope**

- Contract version constants and guards: `crates/omni_plugin/src/contract.rs`, `crates/omni_plugin_host/src/host.rs`, `crates/omni_plugin_builtins/src/registration.rs`, `crates/omni_plugin_runtime_wasm/src/discovery/{cache,mod}.rs`, `contract/contract-0.1.sha256`, `contract/compat-matrix.json`.
- Compat and gate tests in `omni_plugin`, `omni_plugin_host`, `omni_plugin_runtime_wasm`, `omni_context`, plus `scripts/check-plugin-release-gate.sh`.
- New `crates/omni_config_migration` adapter on `omni_migration`, plus `omni_api`, `omni_cli_core` and `omni_mcp_core` surfaces and regenerated `omni migrate` CLI references.
- `.github/workflows/ci.yaml`, `CONTRIBUTING.md`, `docs/tooling.md`, `docs/patterns/diagnostic-prefixes.md` (and `omni_codes` if needed), `apps/site/content/docs/guides/`, `implementation/plugins/README.md`, `000.00-index.md`, `docs/rfc/0032-pre-v1-migration-infrastructure.md`.

**Out of scope**

- Freezing the contract to `1.0.0` (deferred to [#252](https://github.com/omni-oss/omni/issues/252)).
- A `0.1.0` compatibility adapter (deferred with #252).
- A JavaScript runtime (P17) or any new hook, module, claim or host import.
- A Rust authoring SDK crate (recorded as a deviation).
- Any real production migration step: every existing store keeps its zero-step catalog (RFC 0032 policy) and `workspace-config` ships with zero production steps.
- Reworking the §8.4 budget deviations (#250, #251).
- Task-cache key, remote-cache protocol or store layout changes.

## Decisions (resolved with owner)

| ID | Decision | Resolution |
| --- | --- | --- |
| **D1** | **Freeze timing** | **Deferred to [#252](https://github.com/omni-oss/omni/issues/252).** Keep contract at `0.1.0`; remove 1.0-freeze claims from docs; ship all P16 machinery on `0.1.0`. |
| **D2** | **0.1.0 compatibility** | **N/A for P16** (no version flip in this PR; deferred to #252). |
| **D3** | **Rust authoring SDK** | Do not create a crate in P16. Record as a deviation; ship contract/WIT digest guard and compiling example guest. |
| **D4** | **Migration surface** | `omni migrate plan [--json]`, `omni migrate apply --plan <digest> [--json]`, `omni migrate apply --resume <digest> [--json]` (CLI); `migrate_plan` (MCP, read-only). Unversioned legacy baseline is `Version(1)` with zero production steps; no new marker key yet. |
| **D5** | **Migration file scope** | `workspace.omni.*` (inline `defaults`) plus files listed in `plugins[*].modules.project_discovery.apply`. No workspace walk. |
| **D6** | **Release gate CI** | Required step inside `plugin-feature-matrix` reusing the default configuration's target dir. |
| **D7** | **Doc locations and RFC status** | Author docs and compatibility policy in `apps/site/content/docs/guides/` (`references/**` is generated via `omni run gen -p @omni-oss/site`). Keep `project-discovery-v0.md` name and pre-v1 status. Record deferred 1.0 freeze (#252) and deviations in RFC 0024. |
| **D8** | **Support window** | Publish the post-1.0 semver/deprecation policy and a one-row `0.1.0 (pre-v1 experimental)` matrix referencing #252. |

## Approach

### A1: Single-source constants and guards

1. **`omni_plugin::contract` constants.** `ENVELOPE` (`0.1.0`), `MODULE_API` (`0.1.0`), `ENVELOPE_REQ` (`>=0.1.0, <0.2.0`), `MODULE_API_REQ` (`>=0.1.0, <0.2.0`) used by `omni_plugin_host`, `omni_plugin_builtins`, and version-agreement tests.
2. **Contract digest guard.** `contract/contract-0.1.sha256` pins the SHA-256 of `project-discovery.wit`, `project-discovery-v0.md`, and every H/JS/CG fixture. A test in `omni_plugin` recomputes and compares so unintentional contract drift fails CI.
3. **Version-agreement and explicit-activation tests.** Assert `WIT_PACKAGE_VERSION`, `HOST_INTERFACE`, `HOOKS_INTERFACE`, host support, and builtin manifest ranges agree; assert empty `plugins: []` activates zero plugins.

### A2: Old-artifact compat fixtures

`crates/omni_plugin_runtime_wasm/tests/compat/0.1/` holds the committed `plugin.wasm`, `manifest.json`, `transcript.json` (inputs, expected outputs, state round trip, hooks, merge behavior, error kinds), and `digests.json`.
- A test verifies committed `.wasm` bytes match `digests.json` (plus a tampered-bytes negative test).
- Every entry in `contract/compat-matrix.json` must have a fixture directory and pass its transcript against the live host.
- Native tier: `omni_plugin_builtins` gets a golden registration + JS/CG transcript test.

### A3: Release gate

`scripts/check-plugin-release-gate.sh` runs one `cargo test` filter per §14.6 bullet and fails if any filter matches zero tests (with a self-test asserting the zero-match guard fails on a nonexistent filter):
- Old-artifact fixtures (`omni_plugin_runtime_wasm` `compat`, `omni_plugin_builtins` `golden_registration`)
- Negotiation (`omni_plugin` `negotiation` + `negotiation_gate`, `omni_plugin_runtime_wasm` export/overclaim tests, `omni_plugin_host` single-seam tier negotiation test)
- Source/WIT compatibility (`omni_plugin` contract digest guard)
- Migration goldens (`omni_config_migration` `golden`)
- Policy matrix consistency (`omni_plugin` compat-matrix test)

### A4: Migration adapter on `omni_migration`

- **Store:** `workspace.omni.*` plus files named in `plugins[*].modules.project_discovery.apply`. Identity = workspace root; revision = blake3 digest over sorted `(relative_path, len, content_blake3)`. Snapshot observation re-reads until stable.
- **Catalog:** chain `workspace-config`, base `Version(1)` = unversioned legacy workspace baseline, zero production steps. Test-only catalogs prove adjacent composition (v1→v2→v3), lossy refusal, manual refusal, and pinned-artifact refusal.
- **No plugin code runs:** `omni_config_migration` has no dependency on `omni_plugin*` or Wasm crates (asserted by test).
- **Plan/Apply flow:** `apply --plan <digest>` observes unguarded, handles `observed.version == target` as `UpToDate` (zero writes) when the plan matches target, otherwise calls `build_plan`, checks deterministic plan digest (mismatch → `StalePlan`, zero writes), and calls `omni_migration::execute` (which takes the exclusive `MigrationGuard` and re-observes). Multi-file steps declare `StepCapabilities { atomic: false, .. }`, backend reports `BackendSupport::DURABLE_NON_ATOMIC`, and apply passes `Policy { allow_non_atomic: true, .. }`.
- **Per-file apply, backups, journal and recovery:** Before the first replace, write and fsync a journal under `.omni/scratch/migrations/<digest>/journal.json` listing each file's original/target fingerprints and backup path. For each file: backup original to `.omni/scratch/migrations/<digest>/backups/<rel>`, write to exclusive same-directory temp file, fsync, atomic rename, fsync parent dir, update journal. On interrupt, `execute` sees `GuardedObservation::RecoveryRequired` → `Error::Dirty`. Separate guarded recovery (`apply --resume <digest>`) validates journal old/target/backup fingerprints and fails closed with `RecoveryBlocked` on inconsistency, or completes remaining files and removes the journal.
- **Sys abstraction:** all filesystem calls route through `MigrationSys` / `system_traits`; no `std::fs` in production code.

### A5: CLI and MCP surfaces

`omni_api` exposes `migrate_plan`, `migrate_apply`, and `migrate_resume` with structured serde DTOs. `omni_cli_core` adds `omni migrate plan [--json]` and `omni migrate apply (--plan <digest> | --resume <digest>) [--json]`. `omni_mcp_core` adds read-only `migrate_plan`. Reference pages are generated with `omni run gen -p @omni-oss/site`.

## Slices

### Slice 1: Contract constants, version-agreement and explicit-activation guards
- **Files:** `crates/omni_plugin/src/{contract.rs,lib.rs}`, `crates/omni_plugin/tests/contract_guards.rs`, `contract/contract-0.1.sha256`, `crates/omni_plugin_host/src/host.rs`, `crates/omni_plugin_builtins/src/registration.rs`, `crates/omni_plugin_runtime_wasm/tests/wit.rs`, `crates/omni_context/tests/` (explicit activation test).
- **Verified by:** `cargo test -p omni_plugin -p omni_plugin_host -p omni_plugin_builtins`; `cargo test -p omni_plugin_runtime_wasm --features plugin`; `cargo test -p omni_context --no-default-features --features "plugin-native-builtins plugin-wasm-rt"`; clippy and fmt per crate.

### Slice 2: Old-artifact fixtures, negotiation gate, compatibility policy
- **Files:** `contract/compat-matrix.json`, `crates/omni_plugin_runtime_wasm/tests/compat.rs` + `tests/compat/0.1/`, `crates/omni_plugin/tests/negotiation_gate.rs`, `crates/omni_plugin_builtins/tests/golden_registration.rs`, `crates/omni_plugin_host/tests/negotiation_seam.rs`, `apps/site/content/docs/guides/plugin-compatibility.mdx`.
- **Verified by:** `cargo test -p omni_plugin -p omni_plugin_host -p omni_plugin_builtins`; `cargo test -p omni_plugin_runtime_wasm --features plugin`; clippy and fmt per crate; `bun x oxfmt --check`.

### Slice 3: Migration adapter and recovery (`omni_config_migration`)
- **Files:** `crates/omni_config_migration/` (scaffolded/registered in workspace `Cargo.toml`), `docs/patterns/diagnostic-prefixes.md`, `crates/omni_codes/` (if prefix registered there).
- **Verified by:** `cargo test -p omni_config_migration -p omni_migration`; clippy and fmt per crate.

### Slice 4: CLI and MCP surfaces
- **Files:** `crates/omni_api/src/operations/migrate.rs`, `crates/omni_api/src/{api.rs,lib.rs}`, `crates/omni_cli_core/src/commands/{mod.rs,migrate.rs}`, `crates/omni_mcp_core/src/{model,tools}/migrate.rs`, `crates/omni_mcp_core/src/tools/mod.rs`, regenerated `omni-declspec.json` and `apps/site/content/docs/references/commands/omni/migrate/**`.
- **Verified by:** `cargo test -p omni_api -p omni_cli_core -p omni_mcp_core`; clippy and fmt per crate; `omni run gen -p @omni-oss/site` (or verify refdocs); `bun x oxfmt --check`.

### Slice 5: Author and user docs
- **Files:** `apps/site/content/docs/guides/{plugin-authoring,plugin-conformance-testing,plugin-toolchain-pinning,plugin-configuration,migrating-workspace-configuration}.mdx`.
- **Verified by:** `bun x oxfmt --check`; site build/check if available; verify no doc claims 1.0 is frozen.

### Slice 6: CI release gate, status and records
- **Files:** `scripts/check-plugin-release-gate.sh`, `.github/workflows/ci.yaml`, `CONTRIBUTING.md`, `docs/tooling.md`, `docs/rfc/0032-pre-v1-migration-infrastructure.md`, `docs/rfc/0024-tiered-project-discovery-plugins/{000.00-index.md,implementation/plugins/README.md,implementation/plugins/P16-build-plan.md}`.
- **Verified by:** `scripts/check-plugin-release-gate.sh`; `scripts/check-plugin-features.sh`; `python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py`; `bun x oxfmt --check`.

## Status

| Slice | Scope | Status |
| --- | --- | --- |
| S1 | Contract constants, version-agreement & explicit-activation guards | reviewed PASS WITH NON-BLOCKING (uncommitted working tree; N2/N7 folded in) |
| S2 | Old-artifact fixtures, negotiation gate, compatibility policy | reviewed PASS WITH NON-BLOCKING (round 2, uncommitted working tree) |
| S3 | Migration adapter and recovery (`omni_config_migration`) | reviewed PASS WITH NON-BLOCKING (round 2, uncommitted working tree) |
| S4 | CLI and MCP surfaces | reviewed PASS WITH NON-BLOCKING (uncommitted working tree) |
| S5 | Author and user docs | reviewed PASS WITH NON-BLOCKING (uncommitted working tree; N1/N2 folded in) |
| S6 | CI release gate, status and records | reviewed PASS WITH NON-BLOCKING (uncommitted working tree) |

### Plan review log

- **Round 1, review A (`claude-sonnet-5.5`):** FAIL (B1 external activation live + non-blocking N1–N11). Resolved.
- **Round 1, review B (`gemini-4-neon`):** FAIL (5 blockers: external activation, `omni_migration` contract, generated `references/**`, Slice 1 crates, `defaults` inline/`--resume`). Resolved.
- **Round 2, re-review (`claude-sonnet-5.5`):** PASS WITH NON-BLOCKING. Folded in.
- **Owner decision:** Defer 1.0 freeze to [#252](https://github.com/omni-oss/omni/issues/252); approve building all P16 machinery on `0.1.0`.

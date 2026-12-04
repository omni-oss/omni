# P03: `omni_plugin` runtime-neutral contract crate

**Size:** L · **Depends on:** P01, P02, R02 · **Unblocks:** P06, P10, P11, P13

**Status:** P03 and P03.2 are done ([#223](https://github.com/omni-oss/omni/pull/223), [#233](https://github.com/omni-oss/omni/pull/233)); P03.3 canonicalizes the observe DTOs in [#235](https://github.com/omni-oss/omni/pull/235) (open, not merged), and P04.2 consumes the canonical contributions.

## Goal

Typed Rust contract that native handlers implement and runtime adapters (Wasm later)
translate to: requests, results, state views/updates, host-service interfaces, errors,
and typed module registration with negotiation. No engine dependency.

## RFC references

- [§12 Rust trait sketches](../../012.00-rust-trait-sketches.md) (illustrative, not wire)
- [§6.4 schemas](../../006.04-hook-and-claim-schemas.md), [§6.1 lifecycle](../../006.00-hooks-and-lifecycle.md#61-hook-namespaces-and-lifecycle)
- [§14.2 negotiation](../../014.00-versioning-compatibility-and-migrations.md#142-negotiation), [§14.3 protocol vs SDK](../../014.00-versioning-compatibility-and-migrations.md#143-external-protocol-versus-rust-sdk)
- [R11](../refactoring/R11-plugin-modules-and-contribution-canonicalization.md)

## Work

1. New crate `crates/omni_plugin` (depends on P02 types, `omni_configurations`,
   R02 path types). No Wasmtime/JS imports.
2. Separate typed handlers per module (no single `module_id()`); a registry
   that validates declared hooks against the handler's supported set (misspelled names,
   inconsistent exports are errors).
3. Request/result types for `on-workspace`, `filter-candidates`, `infer-projects`,
   `resolve-dependencies`, `observe`, including tagged `accepted`/`declined` inference
   results, `producer_contributions` on `infer-projects` and the resolution-only
   declaration.
4. Canonical `ProjectContribution` and `TaskContribution` DTOs: `Presence` fields,
   tagged `Command`, plain collections, no `append`/`inherit`/alias entries, canonical
   cache/output-log/retry objects. **Task P03.2** adds the restricted contribution
   validators in `omni_plugin`; P04.2 lowering consumes them. P03 itself does not
   depend on P04.
5. `StateValue`/`StateUpdate` (`keep`/`replace`/`clear`; omission = keep), `Notice`,
   `Cursor`, `PackageSystem` (`PackageSystemCore` + namespaced extension) and claim
   types (package identity, workspace membership, package dependency),
   query request/response with paging. P02 owns `PackageSystemId`;
   `omni_plugin` owns `PackageSystemCore`/`ExtensionPackageSystem` and converts via
   `From<PackageSystemId>`. `PackageSystem` is `Clone`, `Eq`, `Hash` but not `Copy`; `Ord` is by
   `as_str()` in UTF-8 bytes. Serde is a custom string serializer/deserializer
   through `PackageSystemId`, not the derived enum representation.
6. Host-service trait views: tracked reads/exists/list, claim query, cancellation,
   budget; async and cancellable.
7. Typed error taxonomy including transport-overflow classification (not decided from
   guest text) and `invalid_prior_contribution`.
8. Negotiation: joint version selection with deterministic tie-breaks; required
   vs optional modules, feature requirements, and the resolved dependency `read` pair
   in cache identity.
9. `FinalProject`/`FinalTask` contract DTOs aligned with the effective host model but
   independent of host configuration types: canonical commands, nested `retry`, no
   `base`/`extends`.
10. Serde with `deny_unknown_fields`; round-trip for the same logical types the WIT
    package (P13) will mirror.

## Acceptance

- H-cases (from P01) that concern pure typing/validation pass against these types.
- Negotiation tests: ranges, missing features, optional skip, envelope fallback,
  overclaiming manifests.
- Fixed records vs dynamic maps, duplicate fields, accepted/declined shape errors,
  canonical command/cache/retry shapes, rejected `append`/alias/`inherit` fields.
- `PackageSystem` round-trips for `npm`/`cargo`; namespaced extensions parse; bare
  unknown ids, malformed extensions and core ids in the extension slot are rejected;
  output/query gate tests for an undeclared or owner-mismatched extension.
- `max_package_system_bytes` is a typed limit id (bytes, claim and query values) with an
  over-limit test for claim and query values.
- Prior-contribution DTO shape and validation round trips; host enforcement tests
  (bound-producer only, same root, earlier validated, read-only) live in P06.
- `cargo tree` shows no runtime-engine dependency.

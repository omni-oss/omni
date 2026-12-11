# Plugin phases: the features themselves

Second half of the [implementation plan](../README.md). The groundwork packages
(B/R/F, in the sibling folders) must land first. These `P` packages build the plugin
system itself, in the order of [RFC §13.3 phases 2-5](../../013.00-implementation-plan.md#133-phases).
Record completion in the implementation PR using the
[shared status rules](../README.md#recommended-prcommit-hygiene).

**Rule that does not bend:** no plugin-specific host, adapter or runtime work starts
until its groundwork gate (below) is merged. Several gates are in the RFC's own text:
cache-eligibility fixes (B01, B04, F05) come before everything here.

## Packages

### Phase A: contract, configuration and composition (no runtime)

P01, P02, P03 and P05 are done, together with the P04.1 `inference` controls P05
needs ([#223](https://github.com/omni-oss/omni/pull/223)), and [R11](../refactoring/R11-plugin-modules-and-contribution-canonicalization.md)'s
P02.1/P03.2 rework is merged ([#233](https://github.com/omni-oss/omni/pull/233)).
P06 (`omni_plugin_host`) is merged: the activation graph,
negotiation/hook-set checks, frozen stage snapshots, dispositions,
dependency-ordered inference, claims/queries, budgets/splitting, a bounded
filter-batch worker pool, and the P04.2 lowering seam. P07 (inference cache) and
P08 (pass integration and semantic identity) are merged with the P08 completion
([#239](https://github.com/omni-oss/omni/pull/239)): P08.1 through P08.5 are done,
with the slices and accepted skips in
[P08-completion-build-plan.md](P08-completion-build-plan.md). P10 (JavaScript)
and P11 (Rust) are merged in
[PR #242](https://github.com/omni-oss/omni/pull/242), with slices and
reviewed SHAs in [P10-P11-build-plan.md](P10-P11-build-plan.md). P12 (plugin
inspection, notices and CLI/MCP surfaces) is merged in
[PR #246](https://github.com/omni-oss/omni/pull/246); see
[P12-build-plan.md](P12-build-plan.md). P13/P14 are merged
([#245](https://github.com/omni-oss/omni/pull/245),
[#247](https://github.com/omni-oss/omni/pull/247)); residuals are tracked in
[P13-P14-completion-build-plan.md](P13-P14-completion-build-plan.md).
P15 (conformance, behavioral suites, budgets and benchmarks) is merged in
[PR #249](https://github.com/omni-oss/omni/pull/249) (`c652ae33`); see
[P15-build-plan.md](P15-build-plan.md) and
[P15-benchmarks.md](P15-benchmarks.md) for the published numbers. P16
(stabilization, compatibility and migrations) machinery is implemented on
`0.1.0` with the 1.0 contract freeze deferred to
[#252](https://github.com/omni-oss/omni/issues/252); see
[P16-build-plan.md](P16-build-plan.md).
P01's [contract](../../contract/README.md) closes the specification gaps
with executable fixtures and adapter specs; P02 adds `omni_plugin_configurations`
and the `plugins` workspace key; P03 adds the `omni_plugin` contract crate
(items 1–4 and 5–9); P05 adds marker indexing, root classification and the
virtual-loading seam. P02.1 applies the module/read-grant/package-system
vocabulary; P03.2 adds the canonical contribution types and restricted
validators in `omni_plugin`, plus the prior-contribution contract; P03.3
canonicalizes the observe DTOs in
[#235](https://github.com/omni-oss/omni/pull/235) (open, not merged); P04.2
consumes the canonical contributions; the rest of P04 remains pending. P01.5's [budget-accounting design](P01.5-budget-accounting.md)
supplies the counter ownership, lifetimes and worked checks.

| ID                                                 | Title                                                                      | Groundwork gate                                   | Size |
| -------------------------------------------------- | -------------------------------------------------------------------------- | ------------------------------------------------- | ---- |
| [P01](P01-contract-and-adapter-specs.md)           | Close the specification gaps (contract, fixtures, adapters)                | none (can start now, in parallel)                 | L    |
| [P02](P02-plugin-configuration-crate.md)           | `omni_plugin_configurations` and `plugins` workspace config                | R01                                               | M    |
| [P03](P03-plugin-contract-crate.md)                | `omni_plugin` runtime-neutral contract crate                               | P01, P02, R02 (P02.1/P03.2 done; P03.3 in #235)   | L    |
| [P04](P04-project-inference-controls-and-apply.md) | Project `inference` controls, `apply`, `defaults`, canonical contributions | R04, R05, F03, F05, F07, P02, P02.1, P03.2, P06.0 | XL   |
| [P05](P05-marker-indexing-and-discovery.md)        | Marker indexing, candidate grouping, virtual-root loading                  | R07, F01, P02                                     | L    |

### Phase B: host and infrastructure

| ID                                                   | Title                                                         | Groundwork gate                        | Size |
| ---------------------------------------------------- | ------------------------------------------------------------- | -------------------------------------- | ---- |
| [P06](P06-plugin-host.md)                            | `omni_plugin_host`: scheduling, claims, transactions, budgets | P02.1, P03.2, P05, F05.2 (cache fixes) | XL   |
| [P07](P07-inference-cache.md)                        | Inference cache (records, indexes, publication)               | R08, P06                               | L    |
| [P08](P08-pass-integration-and-semantic-identity.md) | Full-pass integration into `Context` and execution identity   | F06, F10, P04, P06, P07                | L    |
| [P09](P09-plugin-sources-and-artifacts.md)           | Plugin source contributor, manifests, captured artifacts      | F08, F02, P02                          | L    |

### Phase C: native pilots

| ID                                      | Title                                           | Gate                       | Size |
| --------------------------------------- | ----------------------------------------------- | -------------------------- | ---- |
| [P10](P10-native-javascript-adapter.md) | `@omni/javascript` (npm, Yarn, pnpm, Bun)       | P01 adapter spec, P06, P08 | XL   |
| [P11](P11-native-rust-adapter.md)       | `@omni/rust` (Cargo)                            | P01 adapter spec, P06, P08 | L    |
| [P12](P12-plugin-inspection-cli-mcp.md) | Plugin inspection, notices and CLI/MCP surfaces | P08, F09                   | M    |

### Phase D: Wasm runtime, features, release

| ID                                        | Title                                                        | Gate                                    | Size |
| ----------------------------------------- | ------------------------------------------------------------ | --------------------------------------- | ---- |
| [P13](P13-wasm-runtime.md)                | WIT package and Wasmtime adapter                             | P06, P09, F10; native conformance green | XL   |
| [P14](P14-feature-flags-and-ci-matrix.md) | `wasm-rt` / `plugin-wasm-rt` / `plugin-native-builtins` + CI | P02 (diagnostics), P13 (full)           | M    |
| [P15](P15-conformance-and-benchmarks.md)  | Conformance suite, budgets and benchmarks                    | P10, P11, P13                           | L    |
| [P16](P16-stabilization-and-compat.md)    | Versioning, migration tooling, SDK docs, 1.0 freeze          | P15                                     | L    |
| P17 (deferred)                            | JavaScript plugin runtime                                    | not part of this RFC's v1               | n/a  |

## Waves

```text
Wave P0 (done)
  P01 (spec closure; feeds everything)

Wave P1 (after groundwork R01/R02 and P01 drafts)
  P02 (done) -> P03 (P02.1, P03.2 done; P03.3 in #235)
  P05 (done)

Wave P2 (needs R04/R05/F03/F05/F07)
  P04 (largest; slice it)
  P09 (needs F08, F02)

Wave P3
  P06 host        <- P02.1, P03.2, P05   (implemented in this PR; see the package table for the full gate set)
  P07 inf. cache  <- R08, P06
  P08 pass wiring <- F06, F10, P04, P06, P07

Wave P4 (parallel adapters, each gated on its own spec from P01)
  P10 JavaScript    P11 Rust    P12 inspection

Wave P5
  P13 Wasm -> P14 flags/CI (P14 minimal part lands with P02) -> P15 -> P16
```

## Cross-cutting rules for every P package

1. **Spec before types.** Hook/claim/query payloads (§6.4), adapter tables and the
   fixture cases (H01-H25, C01-C26) are inputs, not afterthoughts. Convert the Markdown
   cases into executable fixtures inside the package that implements the behavior.
2. **Host owns policy.** Plugins return data; the host validates, composes, caches and
   enforces permissions, budgets and cancellation. A plugin never gets write, process
   or network authority.
3. **Explicit activation only.** `plugins: []` by default. Nothing is implicitly
   enabled, fetched or installed, by a manifest, dependency or built-in.
4. **No-plugin cost is zero.** No plugin hook, scan, index, cache or allocation work
   when no plugin is enabled; default behavior equals the groundwork's zero-plugin
   behavior. Verify with benchmarks each time a package touches hot paths.
5. **Native/Wasm parity.** Native handlers use the same logical types; later Wasm must
   produce identical normalized output, provenance and validation outcomes.
6. **Failures are fatal, not empty.** Permission, parse, budget, incompatibility and
   producer failures never degrade to an empty result or stale fallback.
7. **Behavior corrections** from the groundwork have migration notes already; plugin
   packages add none to zero-plugin behavior.

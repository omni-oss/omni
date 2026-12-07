# P11: `@omni/rust` native adapter (Cargo)

**Size:** L · **Depends on:** P01 (Cargo adapter spec), P06, P08

**Status:** implemented in the P10/P11 PR (not merged). P11.1-P11.5 passed
independent slice reviews at `033238fe`. `Cargo.lock` v3 and v4 are accepted;
implicit membership is confirmed from tracked manifests (literal `members`,
inherited workspace declarations, and path targets under the workspace root),
with glob members confirmed when they are inferred.

## Goal

Built-in native handler discovering Cargo packages/workspaces and inferring ordinary
Cargo tasks, without invoking Cargo, rustup or any toolchain.

## RFC references

- [§4.3 Cargo policy](../../004.01-native-ecosystem-adapters.md), [§13.3 Cargo fixture list](../../013.00-implementation-plan.md#133-phases)

## Slices

1. **Package vs aggregate classification:** package roots become candidates; aggregate/
   virtual workspace manifests are declined for projects but publish workspace-
   membership claims. Handle default-members and nested workspaces.
2. **Identity claims:** `package-identity` (system `cargo`), membership,
   `package-dependency` with structured registry/path/workspace/git request forms and
   combined version+path requests; no fabricated versions. Declare
   `package_systems.publishes` and `.consumes` with `cargo`; core systems are not
   implicit.
3. **Project edges:** confirmed workspace-local **normal and build** deps (including
   optional/target-specific, no platform/feature pruning); dev-only omitted but kept as
   workspace-resolution claims for conservative impact; dedupe targets; surviving
   cycles stay errors; bounded notices.
4. **Tasks:** `build`, `check`, `test` via structured argv with
   `--manifest-path Cargo.toml --package <cargo name>`, real project root as cwd, no
   `--workspace`/`--all*`, no task edges, no `cache.enabled`. No automatic `fmt`/
   `clippy`. No toolchain probing.
5. Partial workspaces: excluded confirmed local deps keep claims, no invalid edge.
6. **Impact selection** is shared work in **P08.5** (cycle-safe, transitive affected
   selection over retained dependency claims and project edges, conservative
   excluded-root fallback). This adapter only supplies the claims; P11.5 depends on P08.5.

## Acceptance

- Differing Cargo/omni names and renames keep package targeting correct.
- Multiple packages, nested workspaces, default-members fixtures.
- Dev cycles valid; included-edge cycles error with no arbitrary breaking.
- §4.3 impact fixtures pass through P08.5: dev-dependency change selects the consumer's
  tests, transitive dev chains, excluded roots, shared workspace manifest change.
- Native output matches contract fixtures (also the Wasm parity baseline).

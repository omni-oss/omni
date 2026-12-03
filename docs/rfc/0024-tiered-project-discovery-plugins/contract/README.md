# RFC 0024 discovery contract (P01)

This tree closes the specification gaps [§6.4](../006.04-hook-and-claim-schemas.md#remaining-schema-work),
[§4.3](../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins) and
[§18.3](../018.00-readiness-and-open-decisions.md#183-implementation-gates-grounded-in-current-code)
assigned to [P01](../implementation/plugins/P01-contract-and-adapter-specs.md). It is
the contract that P03 (types), P06 (host), P10/P11 (adapters), P13.1 (WIT) and P15
(calibration) implement against.

Audience: implementers writing the host, the contract crate or an adapter, and
reviewers auditing a fixture against the RFC.

## Contents

| File                                              | What it is                                                                 |
| ------------------------------------------------- | -------------------------------------------------------------------------- |
| [`project-discovery-v0.md`](project-discovery-v0.md) | Normative logical contract: envelope, hooks, state, tracked reads, contributions, claims, queries, errors, disposition, participation, negotiation, limits, paths |
| [`budgets.md`](budgets.md)                        | Counter owners/units, §8.4 candidate values, cache-hit/split/restart accounting |
| [`permissions.md`](permissions.md)                | Read-only discovery permission profile and containment-at-access mapping    |
| [`adapters/javascript.md`](adapters/javascript.md) | `@omni/javascript` manifest/lockfile/ownership/script/task policy          |
| [`adapters/cargo.md`](adapters/cargo.md)          | `@omni/rust` workspace/dependency/task policy                              |
| [`fixtures/h/`](fixtures/h/)                      | H01-H25 conformance fixtures                                               |
| [`fixtures/javascript/`](fixtures/javascript/)    | JS01-JS12 adapter fixtures                                                 |
| [`fixtures/cargo/`](fixtures/cargo/)              | CG01-CG10 adapter fixtures                                                 |
| [`fixtures/validate.py`](fixtures/validate.py)    | Dependency-free validator for everything above                             |

## Status vocabulary

Every statement in this tree is one of four things; the words are used literally.

| Marker in the text            | Meaning                                                                                       |
| ----------------------------- | --------------------------------------------------------------------------------------------- |
| (none)                        | Restatement of an existing RFC rule, with a section citation. Semantics are unchanged.        |
| **(P01 shape)**               | A concrete shape this tree supplies because §6.4 lists it as remaining schema work. It is constrained by the cited rules; it does not add a decision. |
| `candidate; P15 calibrates`   | A numeric value stated by §8.4, not a measurement. P15 replaces it.                            |
| `candidate; parser tests decide` | An external format/version set the RFC does not establish. The adapter ships only what its parser tests prove. |
| Deferred table in the contract | Work owned by another package (WIT spelling, limit values, `expr` binding prototype). Not closed here. |

Nothing here is a passing implementation test. The fixtures are conformance inputs
and expected classifications, exactly like §7.5's `C01`-`C26`.

## Fixture envelope

Every fixture is one JSON object:

```json
{
    "id": "H05",
    "title": "Normalized workspace identities versus non-normalized strings",
    "check": "workspace_path",
    "executable": true,
    "rfc_excerpt": "H05 | ... | ...",
    "rationale": "one line: why the expectation is what it is",
    "input": { "...": "scenario data the check reads" },
    "expected": { "cases": [ { "...": "exact expected classification" } ] }
}
```

- `rfc_excerpt` copies the §6.4 H-case row (or the §4.3 paragraph for adapters) so a
  reviewer can audit the fixture without the RFC open. The validator requires every
  `Hxx` excerpt to be the §6.4 row **verbatim** (`id | input/operation | expected`),
  so an RFC edit and the fixture cannot drift apart.
- `expected.cases` is what the harness compares. Other `expected` keys describe the
  documented consequence unless the fixture's `check` consumes them:
  `slot_scoped` and `local_edge_inferred` (`claim_ownership`), `reuse_valid_after`
  (`tracked_read`), `split_permitted` and `publishes_partial`
  (`split_classification`), and `read_granted` (`declared_relative_path`).
- Ids are stable: `H01`-`H25`, `JS01`-`JS12`, `CG01`-`CG10`. Do not renumber; add a new
  family member and extend `FAMILIES` in the validator.
- Windows portability: `/` separators in identities, no OS-specific absolute paths in
  new fixtures (an `os_constructor` case may name a native form because that is the
  thing under test).

## What the validator executes

`validate.py` is dependency-free Python 3. It checks the envelope and coverage, then
runs one **mechanical** function per `check` kind. Each function restates a rule the
RFC already states; none implements a hook, a scheduler, a parser or a policy engine.
Mechanical here means *rule restatement plus expected-value comparison*, not host
simulation.

| `check` kind              | Restates / compares                                                         | RFC source |
| ------------------------- | ---------------------------------------------------------------------------- | ---------- |
| `workspace_path`          | `WorkspacePath` accept/reject and lexical OS→workspace conversion             | [§6.4 Path normalization](../006.04-hook-and-claim-schemas.md#path-normalization) |
| `declared_relative_path`  | `DeclaredRelativePath` normalization with `..` retained                       | [§6.4 Path normalization](../006.04-hook-and-claim-schemas.md#path-normalization) |
| `inference_outcome`       | Tag exclusivity, required `project` on `accepted`, no declined payload        | [§6.4 Hook requests and results](../006.04-hook-and-claim-schemas.md#hook-requests-and-results) |
| `root_coverage`           | Exactly one result per assigned root: missing/duplicate/unassigned            | [§6.4](../006.04-hook-and-claim-schemas.md#hook-requests-and-results) |
| `closed_record`           | Unknown field and duplicate-alias rejection, dynamic-key acceptance            | [§6.4 Common types](../006.04-hook-and-claim-schemas.md#common-types) |
| `package_system`          | Core `npm`/`cargo` and namespaced extension grammar                           | [§6.4 Package systems](../006.04-hook-and-claim-schemas.md#package-systems) |
| `claim_view_isolation`    | A `self` inference view exposes only stage-start committed data               | [§6.1 Snapshot access](../006.01-claims-and-queries.md#snapshot-access-not-whole-workspace-copies) |
| `query_classification`    | `invalid_query` / `invalid_cursor` / `claim_access_denied` / `ok` precedence  | [§6.4 Claim and catalog queries](../006.04-hook-and-claim-schemas.md#claim-and-catalog-queries) |
| `claim_ownership`         | Exact-duplicate coalescing, one row per owner, slot rendering, tuple ordering, conflict detection | [§6.4 Claim and catalog queries](../006.04-hook-and-claim-schemas.md#claim-and-catalog-queries) |
| `paging`                  | Whole-item page packing, progress rule, oversized single item                 | [§6.4 Claim and catalog queries](../006.04-hook-and-claim-schemas.md#claim-and-catalog-queries) |
| `tracked_read`            | `found`/`missing`/`read_denied`/`input_unavailable`/`limit_exceeded`, revalidation | [§6.4 Tracked reads](../006.04-hook-and-claim-schemas.md#tracked-reads-and-expected-absence) |
| `split_classification`    | Only a trusted host aggregate-overflow permits a split                        | [§6.4 Errors](../006.04-hook-and-claim-schemas.md#errors) |
| `manager_precedence`      | Explicit option → `packageManager` → one lockfile → npm, ambiguity fails       | [§4.3](../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins) |
| `dependency_kind_policy`  | Category → edge/claim/notice for npm and Cargo                                | [§4.3](../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins) |
| `partial_workspace`       | Edge only to a selected project, else retained claim plus notice              | [§4.3 partial workspaces](../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins) |
| `literal_argv`            | Every ecosystem operand is exactly one `{literal: ...}`                        | [§6.3 Literal command operands](../006.03-data-boundary-and-literal-values.md#literal-command-operands) |

### What "mechanical" does and does not mean

Some checks compute a classification from the fixture's own data; others compare the
fixture's expected value against a restated rule and assert it. That distinction is
deliberate and worth stating so the label is not over-read:

- `split_classification` restates "only a trusted host aggregate overflow permits a
  split" and compares the expected split decision per case. It **asserts** the
  invariant "no attempt publishes partial data" as `false` for every case rather than
  deriving it from host state.
- `claim_view_isolation` applies the stated self-view rule (`visible` = authorized
  stage-start committed data) to a declared set. It does not run a stage scheduler or
  model batch ordering.
- `closed_record`, `manager_precedence`, `dependency_kind_policy`,
  `partial_workspace` and `literal_argv` are table lookups over fixture data, not
  record decoders, manifest parsers or adapter implementations.

No check here proves host behaviour; the owning package's runtime tests do that. The
fixtures fix the expected classification, which is what makes them auditable.

### Documented only

`documented_semantics` fixtures assert the exact expected classification but the
harness does not execute the behaviour. Executing them would mean implementing the
host.

| Ids        | Why not mechanical                                                        |
| ---------- | ------------------------------------------------------------------------- |
| H15, H16, H17 | Admission/filter timing and root-set intersection is host scheduling.    |
| JS02, JS06, JS07, JS08, JS09, JS10, JS11, JS12 | Ownership context selection, script inventory, cache-input policy, read-only detection, format coverage and impact fallbacks are adapter behaviour. |
| CG01, CG05, CG06, CG07, CG08, CG09, CG10 | Workspace membership resolution, task set, cycle policy, impact, inheritance base and format coverage. |

They are the audit target for the owning package (P06 for H15-H17, P10 for JS, P11
for CG) and stay `executable: false` until a runtime test exists. The §18.3 marker for
each row records exactly this split, so a row cannot claim closure it does not have.

The validator does **not** parse §18.1 or any other prose. "No new open decisions" is
a reviewer checklist item, not a machine rule.

### Marker vocabulary

Edited §18.3 rows carry machine-readable markers:

```markdown
<!-- p01-fixtures: H01,H02,H03 (executable); H15,H16 (documented) -->
<!-- p01-artifacts: contract/project-discovery-v0.md; contract/budgets.md -->
```

- `p01-fixtures:` lists ids with their mechanical status. The validator resolves each
  id, requires the fixture to exist, and fails if the fixture's `executable` flag
  disagrees with the marker's chunk.
- `p01-artifacts:` names files relative to the RFC directory; the validator requires
  them to exist.
- Every fixture id must appear in at least one `p01-fixtures` marker, so a new fixture
  cannot be added without wiring it into a gate row.

## Running it

```sh
python3 docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures/validate.py
```

The validator:

1. loads the three fixture families and checks the envelope, id grammar, unique ids
   and exact id coverage;
2. runs the mechanical checks and reports each divergence with `got`/`want`;
3. verifies every `Hxx` `rfc_excerpt` against its §6.4 row verbatim;
4. resolves `p01-*` markers in the three edited RFC files;
5. checks every relative Markdown link in this tree and in those RFC files.

Exit code 0 means all fixtures, markers and links are consistent. It performs no
network access and needs no third-party packages.

## Adding a fixture

1. Pick the family and the next free id; never renumber.
2. Copy the `rfc_excerpt` from the RFC row verbatim. If the RFC has no row, write the
   exact paragraph you are pinning and cite it in `rationale`.
3. State `input`, `expected` and a one-line `rationale`.
4. Use an existing `check` kind if one fits; otherwise add a mechanical function, a
   row in the table above, and register it in `MECHANICAL`. A fixture that needs the
   host goes in the documented table and stays `executable: false`.
5. Add the id to the right `p01-fixtures` marker in
   [`018.00`](../018.00-readiness-and-open-decisions.md#183-implementation-gates-grounded-in-current-code).

## Boundaries

- No Rust, no Cargo change, no plugin runtime. This tree is specification and
  fixtures only.
- Budget numbers stay candidates until P15; the RFC's named limits without a value
  stay unset.
- The WIT spelling is P13.1's artifact; the `expr` binding prototype and golden tests
  are §6.3's. The `Command` wire spelling is fixed in the contract.
- Adapter specs are policy, not a compatibility promise: every external version set
  is marked candidate and ships only what the adapter's parser tests prove.

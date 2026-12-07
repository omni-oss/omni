# `@omni/rust` (Cargo) adapter specification (P01)

Status: adapter specification for the built-in Cargo handler. It answers
[§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins)'s
"adapter specification" prerequisite. The generic hook contract is
[`project-discovery-v0.md`](../project-discovery-v0.md); this document only adds
ecosystem policy.

Audience: P11 implementers and P03/P06 consumers. Fixtures:
[`fixtures/cargo/`](../fixtures/cargo/) (`CG01`-`CG10`), validated by the same
[`validate.py`](../fixtures/validate.py).

Format claims cite the Cargo Book, with URLs and a retrieval date under
[Cargo format coverage](#cargo-format-coverage-candidate). The RFC does not promise
every Cargo feature
([§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins)), so
anything outside the rules below fails closed.

## Scope and inputs

- Reads only declared, authorized inputs: `Cargo.toml` manifests (member and
  workspace), `Cargo.lock`, and the tracked membership observations.
- Never invokes `cargo`, `rustup`, rustfmt, Clippy or a version probe during
  discovery; never auto-installs a component.
- All reads are tracked; misses are evidence and host failures are errors.

## Workspace, members and `default-members`

| Rule                                                                                     | Effect                                                                 |
| ---------------------------------------------------------------------------------------- | ---------------------------------------------------------------------- |
| `[workspace] members = [...]` with glob patterns                                          | Declared membership; a pattern match is not a member until the member manifest is confirmed |
| `[workspace] exclude = [...]`                                                             | Removes paths from membership, including glob matches                   |
| Path dependencies of a member located under the workspace root                            | Implicit members (Cargo behavior); record as membership claims          |
| `[workspace] default-members = [...]`                                                     | Command-selection default for `cargo` run at the root; **not** a membership or selection rule for discovery |
| A root `Cargo.toml` with `[workspace]` and no `[package]`                                 | Virtual/aggregate manifest: decline with membership claims, never a package project |
| A root `Cargo.toml` with both `[package]` and `[workspace]`                               | Root package **and** workspace owner                                    |
| A member manifest reached only through an excluded or missing path                       | Not a member; no claim, no inference                                    |

- Implicit membership is confirmed from tracked reads: the workspace manifest's
  own declarations, literals listed in `members`, and the path dependencies of
  those literal member manifests that resolve under the workspace root. An
  inferred glob member publishes membership for its path targets; a target
  inferred separately keeps its own `Cargo.lock` plus the nearest ancestor
  workspace manifest and `Cargo.lock` as conservative cache inputs even when it
  has no owner; only a real owner's lockfile is authoritative.
- Membership is published as one `workspace-membership` claim per
  `(cargo, workspace_root, member_root)` pair ([Claims](../project-discovery-v0.md#claims)).
- `default-members` never enrolls a root that `members`/`exclude` did not, and never
  narrows membership.
- An aggregate workspace root may publish membership claims while declining; that
  grants no project, edge or resolution eligibility.
- Membership never creates a project edge, task or write authority.
- `CG01` pins these cases.

## Package identity

- `package-identity.name` is `[package] name`; `version` is `[package] version` when
  known. `workspace = true` inheritance resolves from `[workspace.package]` through
  tracked workspace-manifest evidence; if it cannot be resolved, omit `version`
  rather than fabricate one.
- The inferred omni project name is not the Cargo name when explicit configuration
  renames the project. Renaming must not redirect package selection.
- Missing or ambiguous identity is never guessed from a directory name or an omni
  project name.

## Dependency kinds, edges and claims

| Declared relationship                                       | Project edge | Retained claim |
| ----------------------------------------------------------- | ------------ | -------------- |
| Workspace-local `[dependencies]` (normal)                    | yes          | yes            |
| Workspace-local `[build-dependencies]` (build)               | yes          | yes            |
| Workspace-local `[dev-dependencies]` (dev only)              | no           | yes (`workspace` resolution, concrete root) |
| A pair with both a normal/build and a dev relationship        | yes (normal/build) | yes      |
| `[target.'cfg(...)'.dependencies]` normal/build              | yes          | yes            |
| `[target.'cfg(...)'.dev-dependencies]`                        | no           | yes            |
| `optional = true` normal/build                               | yes          | yes            |
| External (registry/git) of any kind                          | no           | yes (`external`) |
| Unresolved of any kind                                       | no           | yes (`unresolved`, bounded reason) |

- The category decides consistently; edges are never removed opportunistically to
  break a cycle. Surviving included cycles are errors resolved by ordinary explicit
  composition (`CG06`).
- Optionality and target-specific conditions do **not** prune an included edge; do
  not use the discovery machine's platform, guessed task arguments or default-feature
  assumptions (`CG09`).
- Repeated relationships to one resolved root normalize to one edge.
- Dev-only relationships stay as claim evidence for the cycle-tolerant impact
  relation; they are never scheduling or cycle-validation edges.
- `workspace.dependencies` + `workspace = true` is inheritance, not a `kind:
  workspace` resolution by itself: the declaration base is the workspace manifest
  directory (`CG08`).
- Which `source.kind` values Cargo declares is the per-system table in
  [Claims](../project-discovery-v0.md#per-system-source-kinds).

## Tasks and argv

Initial inferred tasks per accepted package root: exactly `build`, `check` and
`test`, using the corresponding ordinary subcommands.

- Emit long-form tasks with no automatic omni task dependencies and no `cache.enabled`
  value.
- Target the package explicitly at its real root, using both the package manifest and
  the declared Cargo package name:

| Task    | Candidate argv                                                                 |
| ------- | ------------------------------------------------------------------------------ |
| `build` | `cargo build --manifest-path Cargo.toml --package <cargo-name>`                 |
| `check` | `cargo check --manifest-path Cargo.toml --package <cargo-name>`                 |
| `test`  | `cargo test --manifest-path Cargo.toml --package <cargo-name>`                   |

- Every operand is `{literal: ...}`. The Cargo package name is ecosystem data, not
  the omni project name, scoped task name or requested alias.
- Never add `--workspace`, `--all`, `--all-features`, `--all-targets` or similar
  selection flags. Cargo still performs its own dependency work; explicit targeting
  is not a promise to build no dependencies, and selecting several omni projects must
  not repeat one workspace-wide command.
- Deferred, not part of the initial set: `fmt`, `clippy`, `run`, `bench`, `clean`,
  arbitrary aliases/subcommands, and any inference that depends on ambient
  components. Users may author them explicitly (`CG05`, `CG10`).
- `CG04` pins the argv shape.

## Cargo format coverage (candidate)

| Input                              | Accepted                                                              |
| ---------------------------------- | --------------------------------------------------------------------- |
| `Cargo.toml` package/workspace manifest | TOML as documented by the Cargo Book: `[package]`, `[workspace]`, dependency tables including `target.*`, `workspace = true` inheritance, `path`/`git`/`registry` sources, `optional` |
| `Cargo.toml` with unsupported extension forms | `candidate; parser tests decide`; fail with `unsupported_input` rather than guessing |
| `Cargo.lock`                       | Lockfile **versions 3 and 4** are accepted; version 4 is the default since Cargo 1.83 and is used by the omni repository itself. An unknown version is `unsupported_input` |
| `rust-toolchain.toml`              | Read only as workspace evidence if declared; never acted upon, never a component probe |

Sources and retrieval date (retrieved **2026-11-29**; the accepted set stays
`candidate; parser tests decide`):

| Claim                                        | Vendor documentation                                                                                   |
| -------------------------------------------- | ------------------------------------------------------------------------------------------------------ |
| `[workspace]` `members`/`exclude`/`default-members`, implicit path members | Cargo Book "Workspaces" <https://doc.rust-lang.org/cargo/reference/workspaces.html> |
| Dependency tables, `path`/`git`/`registry` sources, `optional`, `workspace = true` | Cargo Book "Specifying Dependencies" <https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html> |
| `Cargo.lock` format (v3 and v4 accepted; v4 default since Cargo 1.83) | Cargo Book "Cargo.toml vs Cargo.lock" <https://doc.rust-lang.org/cargo/guide/cargo-toml-vs-cargo-lock.html>; Cargo changelog <https://doc.rust-lang.org/cargo/CHANGELOG.html> |
| `rust-toolchain.toml`                        | rustup "The rust-toolchain.toml file" <https://rust-lang.github.io/rustup/overrides.html#the-toolchain-file> |

The RFC does not establish a version set
([§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins)), so
the accepted set ships only what the adapter's parser tests prove.

## Partial workspaces and impact

The rules are adapter-independent; Cargo's instance is pinned by `CG03` and `CG07`.

- Emit an edge only to a root selected as a project in the final catalog; otherwise
  retain the `workspace` claim and emit a bounded notice.
- An excluded member publishes no claims, so selected projects cannot establish
  `app -> excluded lib -> selected core` transitively. Fall back conservatively:
  every selected project with a relationship to any excluded root is impacted by a
  change under any excluded root or any selected project.
- A changed workspace-level `Cargo.toml` (for example `[workspace.dependencies]`) or
  `Cargo.lock` selects every selected member of that workspace.
- Expansion is transitive and cycle-safe; if the bounded fallback cannot be
  computed, dependent-expanding selection fails actionably.
- No excluded member becomes a project or task node; no arbitrary edge is dropped.

## Unsupported-form behavior

| Situation                                             | Outcome                                               |
| ----------------------------------------------------- | ----------------------------------------------------- |
| Unknown `Cargo.lock`/manifest form                    | `unsupported_input`                                   |
| Malformed `Cargo.toml`/`Cargo.lock`                   | `malformed_input`                                     |
| Denied or failed required read                         | host `read_denied` / `input_unavailable`               |
| Ambiguous workspace membership (overlapping patterns)  | all matches kept; no arbitrary winner                  |
| Ambiguous package identity of a workspace target       | `ambiguous_evidence` or an unresolved claim, never a guess |
| Missing toolchain component                             | irrelevant to discovery; fails only a user-authored task at execution |

No `cargo` invocation, install or network access is a recovery path.

## Options

**(P01 shape).** Closed record; unknown keys rejected.

| Option                | Type                        | Default        | Effect                                                       |
| --------------------- | --------------------------- | -------------- | ------------------------------------------------------------ |
| `tasks`               | `{append: [build\|check\|test]}` | all three | Narrows the inferred task set; cannot add a task               |
| `infer_project_edges` | bool                        | `true`         | When false, publish dependency claims without project edges    |

The dependency-kind policy, the `default-members` rule and the literal-operand rule
are **not** option-controllable.

## Fixture index

| Id    | Check                    | Covers                                                   |
| ----- | ------------------------ | -------------------------------------------------------- |
| CG01  | documented               | Workspace/member/`default-members`, virtual root decline  |
| CG02  | `dependency_kind_policy` | normal/build edges, dev claims, external targets          |
| CG03  | `partial_workspace`      | Excluded member keeps evidence                            |
| CG04  | `literal_argv`           | `--manifest-path`/`--package` literal argv                |
| CG05  | documented               | Initial task set and deferrals                            |
| CG06  | documented               | Surviving included cycles are errors                      |
| CG07  | documented               | Excluded-member impact chains                             |
| CG08  | documented               | Workspace-inherited declaration base                      |
| CG09  | documented               | Optional/target-specific/repeated relationships           |
| CG10  | documented               | Unsupported forms, no toolchain probing                   |

# `@omni/javascript` adapter specification (P01)

Status: adapter specification for the built-in JavaScript handler. It answers
[§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins)'s
"adapter specification" prerequisite. The generic hook contract is
[`project-discovery-v0.md`](../project-discovery-v0.md); this document only adds
ecosystem policy.

Audience: P10 implementers and P03/P06 consumers. Fixtures:
[`fixtures/javascript/`](../fixtures/javascript/) (`JS01`-`JS12`), validated by the
same [`validate.py`](../fixtures/validate.py).

External format/version claims cite vendor documentation in
[Sources and retrieval date](#manifests-and-lockfiles). Where this RFC does not
establish a version set, the row is marked `candidate; parser tests decide`, and the
adapter must fail closed on anything its own parser tests do not cover.

## Scope and inputs

- Reads only declared, authorized inputs: `package.json` manifests, workspace
  declarations (`package.json.workspaces`, `pnpm-workspace.yaml`), and lockfiles.
- Never executes a package manager, install, script or version probe during
  discovery ([§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins)).
- All reads are tracked `inputs.read` calls; misses are evidence, host failures are
  errors ([Tracked reads](../project-discovery-v0.md#state-notices-and-tracked-reads)).
- Manifests are the source of names, scripts and tasks; lockfiles only enrich
  resolution.

## Supported `package.json` fields

| Field                                   | Use                                                                    |
| --------------------------------------- | ---------------------------------------------------------------------- |
| `name`                                  | Inferred omni project name (preferred); also the `package-identity` name |
| `version`                               | `package-identity.version` when present                                 |
| `workspaces` (array, or `{packages: []}`) | Workspace ownership evidence at this root                              |
| `packageManager`                        | Manager declaration (`<manager>@<version>`), precedence tier 2          |
| `scripts`                               | Inferred task names → manager invocation                                |
| `dependencies`, `devDependencies`, `optionalDependencies` | Relationship declarations → edges/claims                  |
| `peerDependencies`, `peerDependenciesMeta` | Peer declarations; edges need supplier evidence                     |

Ignored for identity and never used as evidence: `main`, `module`, `exports`,
`files`, `private`, `engines`, `resolutions`/`overrides`, and any other field. They
may still change execution, so a manifest edit invalidates inference (see
[Task inputs and outputs](#task-inputs-and-outputs)).

Invalid declared `name` values are diagnosed by the adapter's normal validation; they
do not silently trigger the missing-name fallback.

## Workspace ownership

A root's manager context is determined from **verified ecosystem-workspace
ownership**, never directory ancestry alone.

| Evidence                                                                    | Meaning                                        |
| --------------------------------------------------------------------------- | ---------------------------------------------- |
| `package.json.workspaces` at a root, with a member path matching the package root | That root owns the member                    |
| `pnpm-workspace.yaml` `packages:` list at a root, matching the package root      | That root owns the member (pnpm semantics)   |
| Shared-walk membership observation plus the owning manifest's declaration     | Confirms the pattern actually contains the member |
| A `package.json` without `workspaces` above the root                          | Not ownership evidence; ignore for selection   |

Rules:

- A standalone package uses its own declarations and lockfiles.
- A member may also use those of its **confirmed owning workspace**.
- A genuine nested workspace (a member that itself declares `workspaces` or
  `pnpm-workspace.yaml`) forms a **separate** manager-selection context. It does not
  inherit the outer context merely because it is nested.
- An unrelated ancestor declaration/lockfile does not select the package's manager.
- Conflicting declarations inside one verified context fail actionably and report
  both locations, unless the activation's explicit option resolves the choice.
- Ownership never widens project selection, revives skipped inference or grants read
  authority beyond declared scopes.

`JS02` pins these cases.

## Package-manager precedence

In this order ([§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins)):

1. The activation option `package_manager` (explicit choice).
2. The applicable package/workspace manifest's `packageManager` declaration.
3. A uniquely identified manager from the context's relevant lockfiles.
4. `npm` when no declaration or identifying lockfile is present.

Two or more identifying lockfiles in one verified context, with no stronger choice,
fail with an actionable diagnostic naming the conflicts. Detection never falls
through to `npm` after an unsupported selected declaration or an unreadable required
input. `JS01` pins the matrix; `JS08` pins read-only detection.

An unsupported selected lockfile version is `unsupported_input`, including when a
`package_manager` option or `packageManager` declaration chose the manager before
lockfile evidence was scanned; it never falls back to another manager. Duplicate
keys in `pnpm-workspace.yaml` or `pnpm-lock.yaml` are `malformed_input`. P10 parses
`bun.lock` as selection evidence only: local name-to-path resolution from its map is
not implemented, so local Bun dependencies stay unresolved with a bounded notice.

## Manifests and lockfiles

| File                | Format                                                                                   | Accepted set                                                       |
| ------------------- | ---------------------------------------------------------------------------------------- | ------------------------------------------------------------------ |
| `package.json`      | JSON, npm package format                                                                  | npm-format manifests; `workspaces` array and `{packages: []}` forms |
| `pnpm-workspace.yaml` | YAML with a `packages:` list                                                            | pnpm workspace declarations                                        |
| `package-lock.json` | JSON with `lockfileVersion`; v1 (flat), v2 (npm 7-8), v3 (npm 9+)                        | `candidate; parser tests decide`: {1, 2, 3}                        |
| `pnpm-lock.yaml`    | YAML with `lockfileVersion` and `importers`                                              | `candidate; parser tests decide`: majors 5.x (pnpm 7), 6.0 (pnpm 8), 9.0 (pnpm 9+) |
| `yarn.lock`         | classic v1 (custom format) or berry v2+ (YAML with `__metadata`)                         | `candidate; parser tests decide`: classic v1 and one berry metadata major |
| `bun.lock`          | text (Bun's current lockfile)                                                            | `candidate; parser tests decide`; selection evidence only in P10    |
| `bun.lockb`         | binary (legacy Bun lockfile)                                                             | declared unsupported (`unsupported_input`; use `bun.lock`)          |

Sources and retrieval date (retrieved **2026-11-29**; every accepted set above is
still `candidate; parser tests decide`, not a compatibility promise):

| Claim                                                       | Vendor documentation                                                                                     |
| ----------------------------------------------------------- | -------------------------------------------------------------------------------------------------------- |
| `package.json`, `workspaces`, `packageManager`               | npm `package.json` reference <https://docs.npmjs.com/cli/v10/configuring-npm/package-json>; Corepack `packageManager` <https://nodejs.org/api/corepack.html> |
| `package-lock.json` `lockfileVersion` 1/2/3                  | npm `package-lock.json` reference <https://docs.npmjs.com/cli/v10/configuring-npm/package-lock-json>      |
| `pnpm-workspace.yaml`, pnpm lockfile settings/importers      | pnpm Workspaces <https://pnpm.io/workspaces>; pnpm Settings (lockfile) <https://pnpm.io/settings>         |
| `yarn.lock` classic v1                                      | Yarn classic `yarn.lock` <https://classic.yarnpkg.com/lang/en/docs/yarn-lock/>                            |
| `yarn.lock` berry `__metadata` major                        | Yarn configuration reference (lockfile settings) <https://yarnpkg.com/configuration/yarnrc>; the concrete metadata major is only what the adapter's parser tests accept |
| `bun.lock` text / `bun.lockb` binary                        | Bun lockfile <https://bun.sh/docs/install/lockfile>                                                      |

The RFC does not establish exact accepted versions
([§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins): "not a promise that every lockfile version is supported initially"),
so the set above is a conservative candidate that ships only what the adapter's
parser tests prove. An unknown major is `unsupported_input`, a parse failure is
`malformed_input`; neither becomes a fallback.

## Dependency kinds and edges

| Declared category                          | Confirmed workspace-local | Confirmed external / unresolved |
| ------------------------------------------ | ------------------------- | ------------------------------- |
| `dependencies`                             | project edge              | claim only, no edge             |
| `devDependencies`                          | project edge              | claim only, no edge             |
| `optionalDependencies`                     | project edge              | claim only, no edge             |
| `peerDependencies`                         | edge only with concrete local supplier evidence | claim only, no edge |
| `peerDependenciesMeta`                     | never an edge on its own  | never an edge on its own        |

- Local development tooling can affect consumers, so a confirmed local dev
  relationship is **not** omitted ([§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins)).
- Optionality does not remove a potential relationship.
- Peers need authorized tracked manifest/lockfile evidence that names a concrete
  workspace-local supplier; a matching name or a compatible version is not evidence.
- Repeated relationships to one resolved root normalize to one edge.
- `JS03` pins the table. `JS04` pins the partial-workspace outcome: an edge only to a
  selected project, otherwise a retained `workspace` claim plus a bounded notice.
- Surviving included cycles fail after ordinary composition/target validation; the
  adapter never drops edges to force acyclicity (`JS03`, and §4.3's JavaScript cycle
  policy).

### Local versus external resolution evidence

Resolution is `workspace` only when tracked evidence establishes a concrete member
root. Accepted evidence, in order of strength:

1. A `workspace:` specifier resolved through a declared workspace member (Yarn 2+,
   pnpm, Bun workspace protocol).
2. A `file:`/`link:` specifier whose target is a declared member root.
3. A lockfile entry that records the specifier as linked to a workspace path
   (npm `link: true`; pnpm `link:`/`file:` importer entry).

Declared workspace membership plus a matching member `name` is **not** resolution
evidence on its own: the manager decides whether the declared version requirement
and workspace link actually apply, and only the evidence above records that decision
(npm workspaces link by name, but the lockfile records the resulting link). A
declaration that cannot be confirmed by one of these forms stays `unresolved` with a
bounded notice, even inside a declared workspace.

`external` requires lockfile evidence of a remote/registry resolution (resolved
URL/registry and integrity). Everything else is `unresolved` with a bounded notice —
never a guessed local edge. A bare name match alone is never evidence.

## Script discovery

- Infer **all valid declared** `scripts` entries by default, not a shortlist.
  Custom names such as `generate-client` or `check:translations` are preserved
  verbatim; omni scopes and escapes references without renaming the script.
- Lifecycle-named scripts (`prebuild`, `postinstall`, …) are selectable inferred
  tasks. Their presence adds no automatic omni task dependency and discovering them
  never executes them.
- Valid option narrowing:
  `options.scripts.include` / `options.scripts.exclude` (see
  [Options](#options)); an include list may only narrow.
- Invalid declarations (non-string, empty, NUL, over `max_task_name_bytes`) receive a
  diagnostic; they do not disappear silently.
- `JS06` pins these rules.

## Safe argv and task form

- A script task is the manager's explicit script-runner mechanism with the **raw**
  script name as one literal operand. The script body is never copied into omni
  `exec`.
- Every ecosystem-derived operand is `{literal: ...}`; no shell concatenation, no
  expression operand, no re-parsing of an omni-qualified name as a script name.
- Candidate invocation forms (confirmed by the adapter's execution fixtures; a form
  that cannot express a name unambiguously is rejected for that name with a
  diagnostic instead of being shell-escaped):

| Manager | Candidate argv form                          |
| ------- | -------------------------------------------- |
| npm     | `npm run <script>`; `npm run -- <script>` when the name begins with `-` |
| yarn    | `yarn run <script>`; `yarn run -- <script>` when the name begins with `-` |
| pnpm    | `pnpm run <script>`; a name beginning with `-` is rejected (no unambiguous form) |
| bun     | `bun run <script>`; `bun run -- <script>` when the name begins with `-` |

The `--` separator keeps an option-looking script name literal; pnpm emits no task
for such a name and reports `plugin_builtins_unsupported_script` instead.

- Inferred tasks are emitted in long form with no automatic upstream `build`
  dependency and no implicit shorthand sugar. Upstream wiring is a workspace choice
  through `apply` files.
- `JS05` pins the structured-argv shape.

## Task inputs and outputs

- Contribute the executing package's `package.json` as a **real** task-cache file
  input (`cache.key.files`-class entry), not a default-file input that disappears
  under `cache.key.defaults: false` ([§4.3](../../004.01-native-ecosystem-adapters.md#43-initial-native-ecosystem-plugins)).
- Do not contribute inferred outputs; output locations are ecosystem knowledge the
  adapter does not certify. Users opt into caching through `defaults`, `apply` or
  explicit configuration.
- Emit **no** `cache.enabled` value. Inferred tasks fall back to the host's
  inferred-task default (`false`).
- Observed inference reads (lockfiles, workspace manifests) are not automatic task
  inputs.
- Further workspace/manager files that change execution are the adapter's correctness
  responsibility; add them explicitly when proven, never as a blanket pattern.
- `JS07` pins this policy.

## Unsupported-form behavior

| Situation                                                   | Outcome                                                          |
| ----------------------------------------------------------- | ---------------------------------------------------------------- |
| Unsupported selected manager/declaration                    | `unsupported_input`; no silent fallback to npm                   |
| Unknown lockfile major or unparseable manifest              | `unsupported_input` / `malformed_input`                          |
| Denied or failed required read                              | host `read_denied` / `input_unavailable`                         |
| Source form that would otherwise contribute an edge but cannot be interpreted | `unsupported_input` (fail the root)             |
| Source form that only affects an already non-local relationship | `unresolved` claim with a bounded notice                     |
| Unsupported peer supplier evidence                          | `unresolved` peer claim plus a bounded notice; no guessed edge   |
| Missing required manifest                                   | `malformed_input`/`unsupported_input`, never an empty success    |

No manager invocation, network probe or install is a recovery path.

## Options

**(P01 shape).** The option record is closed: unknown keys are rejected. Values are activation
options, schema-validated by the host and passed in the envelope.

| Option                          | Type                          | Default     | Effect                                                        |
| ------------------------------- | ----------------------------- | ----------- | ------------------------------------------------------------- |
| `package_manager`               | `npm \| yarn \| pnpm \| bun`  | unset       | Precedence tier 1                                              |
| `scripts.include`               | `{append: [string]}`          | absent      | Narrows script selection to these raw names                    |
| `scripts.exclude`               | `{append: [string]}`          | absent      | Removes these raw names                                        |
| `infer_project_edges`           | bool                          | `true`      | When false, publish dependency claims without project edges     |

`infer_project_edges: false` does not change cache safety or task behaviour and is
not a cycle escape hatch; it exists for workspaces that want evidence without graph
edges. The all-scripts default, the dependency-kind policy and the literal-operand
rule are **not** option-controllable.

## Partial workspaces and impact (`JS11`, `JS12`)

- Emit a project edge only to a root selected as a project in the final catalog.
  Otherwise retain the relationship as a `workspace` claim and emit a bounded notice
  (`JS04`).
- Because inference runs only for selected candidates, an excluded root publishes no
  claims of its own. Evidence from selected projects alone cannot connect
  `app -> excluded lib -> selected core`.
- When that transitive evidence is unavailable, fall back conservatively: every
  selected project with a relationship to **any** excluded root is impacted by a
  change under any excluded root or any selected project, so
  `app -> excluded lib -> excluded core` still selects `app` when `core` changes.
- A changed workspace-level manifest or lockfile selects every selected member of
  that workspace, independently of exclusions.
- Expansion is transitive and cycle-safe to a fixed point; if even the bounded
  fallback cannot be computed, selection fails actionably rather than returning an
  incomplete set.
- No excluded root becomes a project or task node, and no task ordering is invented.

## Fixture index

| Id    | Check                    | Covers                                              |
| ----- | ------------------------ | --------------------------------------------------- |
| JS01  | `manager_precedence`     | Precedence tiers and ambiguity failure              |
| JS02  | documented               | Ownership evidence, nested workspace, conflicts     |
| JS03  | `dependency_kind_policy` | Category → edge/claim/notice                        |
| JS04  | `partial_workspace`      | Excluded local dependency, explicit-only target     |
| JS05  | `literal_argv`           | Structured literal argv, raw/expr rejection         |
| JS06  | documented               | Script discovery and lifecycle names                |
| JS07  | documented               | Manifest as real cache input, no `cache.enabled`    |
| JS08  | documented               | Read-only detection                                 |
| JS09  | documented               | Unsupported/malformed input behaviour               |
| JS10  | documented               | Candidate format/version coverage                   |
| JS11  | documented               | Excluded-root impact chains and fallback            |
| JS12  | documented               | Shared-manifest change, cycle-tolerant impact       |

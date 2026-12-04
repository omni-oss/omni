# Discovery permission and path profile (P01)

Status: profile specification for `@omni/*` discovery plugins. It answers
[§18.3's containment row](../018.00-readiness-and-open-decisions.md#183-implementation-gates-grounded-in-current-code),
[§12.4](../012.00-rust-trait-sketches.md#124-host-services-plugin-side-view) and
[P01 item 6](../implementation/plugins/P01-contract-and-adapter-specs.md). It grants
nothing new: discovery's authority is the intersection of policy, containment and
limits.

Audience: P02 (`Discovery` profile type), P06 (host enforcement), P09/P13 (runtime
adapters) and F10 consumers.

## Shape

The profile is a type-level narrowing in `omni_plugin_configurations`. Illustrative
sketch — P02 owns the concrete names and the P02 plan fixes the profile's shape:

```rust
pub struct Discovery; // zero-sized marker

impl CapabilityProfile for Discovery {
    const SUPPORTED: &'static [CapabilityDomain] = &[CapabilityDomain::FsRead];
    const NAME: &'static str = "discovery";
    type AppliesTo = DiscoveryScope; // activation id + stage, host-supplied context
    type Extra = NoExtra;
    type Context = ();                // the host supplies activation/stage/root
}
```

- `SUPPORTED = [FsRead]` filters the schema and `validate`; it does **not** reduce
  what a caller can construct at runtime. The host ABI must independently reject
  `FsWrite`, `Net`, `Env` and `Process` requests.
- `AppliesTo` is a profile-specific selector (`activation`, `stage`), mirroring the
  existing profile pattern; the core imposes no shared selector fields.
- `Extra` is the flattenable empty struct used by other profiles, not `()`.

## Root authorization

- Rules are ordinary `CapabilityRule`s resolved through `PathRoots`, using the
  existing `@workspace/**` and `@project/**` roots. Profile-aware schemas expose only
  `fs.read`.
- Evaluate with the shrink-only `evaluate_layered` engine over levels: host
  ceiling, workspace, activation/declared-input. Levels stay distinct; allow rules
  from different levels are never concatenated into one grant set. `evaluate_layered`
  treats an **empty level as pass-through**, so the host must always supply a
  nonempty read ceiling derived from approved scopes. With no authorized inputs,
  expose no read authority.
- A plugin declaration cannot widen host policy. Compile/cache authorization for
  immutable invocation contexts where safe, so batch size never determines
  permissions.
- Authorization is asked for the concrete lexical `WorkspacePath` (built from the
  held root handle and the normalized suffix) as `Request::Fs { write: false, .. }`.
  A policy that cannot be evaluated is a fatal `PolicyUnavailable` and is treated as
  denied for disclosure: never allow, never `Missing`.

## Effective authority

```text
effective read authority = policy(authorizer) ∩ containment(at access) ∩ limits
```

An F10 `InputView` is the host-side implementation
([design](../implementation/features/F10.1-captured-input-view-design.md)):

- The view holds one root directory handle and never returns a raw handle, an
  absolute path or a canonical path.
- Linux: `openat2` with `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_MAGICLINKS`
  (plus `RESOLVE_NO_XDEV`), non-blocking open. `ENOSYS`/`EPERM` means
  `Containment::Unsupported` and no reads — there is no fallback walk.
- Windows: a held-parent-handle component walk that rejects every reparse point and
  verifies the final handle path stays beneath the root.
- macOS: `Containment::Unsupported` (fail closed) until beneath-root containment is
  proven on native CI.
- The view has no write method and never touches `fs.write`, `net`, `env` or
  `process`.
- Authorization and open happen on the same object, so there is no
  check-then-open window; symlinks and junctions are rejected by default.

This mapping is the F10 obligation: the discovery reader enforces containment **at
access**, not via `PolicyEnforcingSys`'s authorize-then-open decorator, whose own
docs admit the race.

## Tracked reads and misses

| Condition                          | Result                                   |
| ---------------------------------- | ---------------------------------------- |
| Authorized, regular, within limits | `Read::Found(bytes)`; record `File`      |
| Authorized, absent                 | `Read::Missing`; record `Observation::Missing` (success) |
| Denied                             | `Denied` error; never `Missing`          |
| Symlink/reparse/escape/mount crossing | `Containment` error                   |
| FIFO/device/other non-regular      | `NotRegular`/`input_unavailable`         |
| Over a limit                       | `TooLarge`/`Budget`/`limit_exceeded`     |
| I/O failure                        | `Io`/`input_unavailable`                 |

- `Missing` is tracked evidence keyed by the normalized requested address; creation,
  deletion or content change later invalidates reuse and participates in final pass
  revalidation.
- Directory `list` authorizes every entry, not only the directory; a denied child is
  omitted and never disclosed. The raw-scan cap is the single documented residual.
- Evidence is recorded only after a completed operation; budget charges for the
  attempt are kept regardless.
- Revalidation re-reads and re-digests; `FileIdentity` is advisory and never skips
  the digest.

## Requested capabilities and fail-closed validation

`CapabilityRule` is permissive by design (it carries `on_unenforceable` and `direct`).
The profile only narrows the domain enum, so **P06/runtime validation** must reject
these at load time, before a plugin runs:

| Field / shape                                  | Required treatment                                                        |
| ---------------------------------------------- | ------------------------------------------------------------------------- |
| `domain != fs.read`                            | Reject (`SUPPORTED` is not an enforcement gate)                            |
| `access: allow` with an empty `patterns` list  | Reject: an empty list matches nothing and must not read as "everything"    |
| `on_unenforceable` other than `deny`           | Reject; the fail-closed default is required                                |
| `direct: true`                                 | Reject; discovery reads stay broker-mediated and tracked                   |
| Empty host ceiling / no authorized inputs      | Deny all reads; never a pass-through level                                 |
| Unparseable rule or selector                   | Fail load, not "ignore this level"                                         |

This is a **load-time** obligation, not something the type-level profile can
enforce. Until P06 implements it, the profile plus the F10 view is not sufficient on
its own, and no runtime should claim otherwise.

## Not inherited from generator/tool profiles

Discovery must not inherit:

- `CapabilityFloors` generator defaults (workspace read **and write**);
- the experimental unconfined fallback or `on_unenforceable: allow`;
- direct untracked read grants;
- the generator bridge's broader service surface (filesystem, environment, process).

Denying subprocess imports is not enough on its own: emitted strings must not be
executed later by configuration processing either, which is why
[§6.3](../006.03-data-boundary-and-literal-values.md#literal-inferred-values-and-downstream-interpretation)
requires the literal/expandable distinction through composition.

## What the guest can never request

- file content in any hook other than `infer-projects`;
- content or producer inference from `filter-candidates`' index handle;
- any manifest read during `resolve-dependencies`;
- claim data outside declared `publishes`/`consumes` and `package_systems`
  intersections, bound producers, and slots whose resolved `read.claims` is true (claim authority is
  separate from filesystem authority);
- producer project/task fragments unless the dependency explicitly sets
  `read.contributions: true` for that producer and root;
- observation of a root it did not accept;
- environment, clock, randomness, network, process or raw filesystem handles;
- a retry, budget increase or split classification.

## Verification

The authority tests belong to P06/P13 and the F10 suites: refused what the authorizer
denies, refused what containment rejects even when allowed, refused what exceeds
limits, an unevaluable policy fails closed, and a denied path never becomes
`Missing`. The unchanged `omni_capabilities` and `omni_capability_sys` suites only
show those crates were not edited.

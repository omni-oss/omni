# P02: `omni_plugin_configurations` and `plugins` workspace config

**Size:** M · **Depends on:** R01 · **Unblocks:** P03, P04, P05, P09

**Status:** P02 and P02.1 are done ([#223](https://github.com/omni-oss/omni/pull/223), [#233](https://github.com/omni-oss/omni/pull/233)); P04.2 and P06 consume the declarations.

## Goal

Data-only crate owning activation entries, manifests, module/version/hook/claim
declarations, options and limit configuration, plus the `plugins` key in workspace
configuration (empty by default) with validation. Vocabulary and shapes follow
[R11](../refactoring/R11-plugin-modules-and-contribution-canonicalization.md).

## RFC references

- [§5 activation and identity](../../005.00-activation-identity-and-delivery.md), [§5.1 declared dependencies and bindings](../../005.00-activation-identity-and-delivery.md#51-declared-dependencies-and-consumer-bindings)
- [§13.1 crates and dependency direction](../../013.00-implementation-plan.md#131-new-crates)
- [§14.2 negotiation](../../014.00-versioning-compatibility-and-migrations.md#142-negotiation)

## Work

1. New crate `crates/omni_plugin_configurations`, depending on
   `omni_source_configurations` (R01) and `omni_capabilities` (discovery permission
   profile types). It must not depend on `omni_configurations` or the future contract.
2. Entry types: `builtin`/`local`/`git` sources (builtin wrapper lives here, not in the
   shared source enum), optional `id`, `enabled` (default true when listed), and a
   closed `modules` struct with per-module `options`, `apply`, `defaults` and
   `dependency_bindings`.
3. Manifest types (`plugin.omni.*`): `name`, `version`, `protocol`, `runtime`, `entry`,
   and a closed `modules` struct with `project_discovery` (`api`, `required` default
   true, `requires_features`, `hooks`, `claims.publishes/consumes`,
   `package_systems.publishes/consumes` using the validated `PackageSystemId`
   (core or namespaced extension), `participation`,
   `discovery.markers/inputs`, `dependencies` with `plugin` and `read`). Strict
   unknown-field rejection; unknown module keys and duplicate module entries are
   structural errors.
4. Static validation (no source access): id syntax, explicit-id collisions among
   enabled entries, disabled ids reserve nothing, binding slot existence where known,
   `read.contributions` requires the consumer to declare `infer-projects`, an
   all-false `read` object is rejected, `read: null` is rejected, and
   `package_systems` ids use the core-or-namespaced-extension grammar at load; an
   extension id in `publishes` must be owned by the manifest `name`, otherwise the
   manifest is rejected. `max_package_system_bytes` is a host boundary limit
   enforced at claim/query once P15 sets it, not a source-free static default. Omitted `package_systems`,
   or an empty object, means none; `null` and null `publishes`/`consumes` are rejected;
   core systems are not implicit. Checking that
   the bound producer actually produces contributions or publishes a declared
   package system needs the producer manifest; defer that to P09/P06.1.
5. Wire into `omni_configurations` workspace config as `plugins: []`; schema generation.
6. If compiled without plugin features (P14), a non-empty enabled list yields the
   "unsupported feature" diagnostic. Keep this residual code tiny.

## Out of scope

- Reading manifests from sources (P09). Contract types (P03). `apply`/`defaults`
  semantics (P04): only their config shape is declared here if P04 needs it; otherwise
  add in P04.

## Acceptance

- Default config unchanged; schema snapshot shows only the new `plugins` entry.
- Dependency-direction test: no cycle with `omni_configurations`.
- Unit tests: defaults (`enabled` omitted = true; `false` stops access), id collisions
  with both locations in the diagnostic, scoped-name ids unchanged, `::` reserved.
- Manifest examples from §5 parse; unknown module keys and unknown module fields
  rejected.

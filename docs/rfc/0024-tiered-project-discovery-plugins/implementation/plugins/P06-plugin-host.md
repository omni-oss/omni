# P06: `omni_plugin_host`

**Size:** XL (split) · **Depends on:** P02.1, P03.2, P05, F05.2 · **Unblocks:** P04.2, P07, P08, P10, P11, P13

**Status:** implemented in this PR (slices 0-8; bounded filter-batch worker pool, with inference using a deterministic split queue). P04.2 lowering, P07/P08 wiring and adapters remain out of scope.

## Goal

The scheduler and enforcement layer between the contract and any handler: stage
snapshots, root/workspace partitions, hook-set validation, dispositions, dependency
ordering, claims and queries, atomic commits, budgets and cancellation. It accepts a
registry supplied by the composition root and imports no concrete builtins or engines.

## RFC references

- [§6.1 lifecycle, dispositions, partitions, transactions](../../006.00-hooks-and-lifecycle.md#61-hook-namespaces-and-lifecycle)
- [§6.1 claims and queries](../../006.01-claims-and-queries.md)
- [§8.1 shared safeguards](../../008.00-performance-and-shared-safeguards.md#81-shared-safeguards), [§8.4](../../008.03-tier-specific-enforcement.md)
- [P01.5 budget accounting](P01.5-budget-accounting.md)
- [§12.6 hook dispatch](../../012.00-rust-trait-sketches.md)

## Slices

0. **Scaffold `omni_plugin_host` and the P04.2 lowering seam.**
1. **Activation graph:** resolve enabled descriptors, effective ids, producer bindings
   (canonical-name default, explicit id), graph validation (missing, invalid,
   cycles) before any hook. A `read.contributions` slot must bind a producer that
   declares `infer-projects`; otherwise it is a load error, not an empty view.
   `package_systems` declarations are validated per module: core ids are
   host-known; an extension id in `publishes` must be owned by its declaring
   plugin's canonical manifest name (not the effective activation id or alias),
   and a violation is a load error. Multiple activations of the same canonical name
   share the namespace; a different artifact claiming the same name is an
   identity-trust limitation, not a package-system check. A consumer may
   `consumes` another plugin's extension id. No implicit enabling or fetching.
2. **Negotiation + hook-set validation** (P03) before scheduling.
3. **Stage engine:** frozen stage-start snapshots, root assigned to at most one
   invocation per activation/stage, bounded batches (by count and bytes), worker pool,
   cancellation. Atomic stage commit: all-or-nothing state, contributions, notices.
4. **Dispositions:** transition table in §6.1; exactly one result per assigned root;
   reject missing/duplicate/unassigned; declined roots may still publish bounded
   supporting claims.
5. **Dependency-ordered inference:** producers finish and validate before consumers; the
   consumer's frozen producer-claim view is unchanged across retries; provisional
   producer output invisible on consumer failure. Materialize the prior-contribution
   view for slots with `read.contributions`, enforce
   `max_prior_contributions_per_root` and `max_prior_contribution_bytes`, and fail with
   host `invalid_prior_contribution` rather than omitting invalid producer output.
6. **Claims and queries:** a binding selects the producer, not the grant. Claim queries
   require a bound slot, resolved `read.claims: true`, and the
   `publishes`/`consumes` intersection. Self reads use the module's
   `package_systems.publishes`; slot reads use the consumer's
   `package_systems.consumes` ∩ the producer's `package_systems.publishes`, and a
   slot with an empty intersection contributes no view.
   `all` is the union of the authorized self and slot views, filtering each row
   by its own view; an explicit selector outside its applicable view is denied,
   and `all` is denied only when no authorized `(view, system)` pair exists. `read.contributions`
   gates the prior view.
   Scoped bounded queries with paging; denied, unbound or ungranted = error, not empty;
   negative queries participate in snapshot validity. The effective grant set and the
   semantic producer-contribution content are part of cache identity.
7. **Resolution and observe stages:** resolution-only participation; observe is
   read-only over frozen views.
8. **Budgets:** host-wide and per-plugin limits; failed split/retry attempts consume
   budget; typed overflow classification enables size splitting; no retry for timeouts/
   traps.

## Acceptance

- Shuffled batch scheduling gives identical normalized results; cancellation and retries
  lose no state and duplicate no notices.
- Producer-before-consumer fixtures, missing/invalid bindings, cycles, aliased-id
  binding rules (no guessing), claim-schema incompatibility.
- A bound slot with `read.claims: false` is excluded from `scope: all` and denied for
  explicit slot queries; a contribution-only slot reads no claims. Prior-contribution
  tests cover direct bound producers only, same root, earlier validated, read-only,
  no transitive view, declined-root empty vector, both limits and
  `invalid_prior_contribution`. A changed producer contribution invalidates the
  consumer's inference cache (P07).
- Package-system gates: an output system outside `publishes`, or an extension not
  owned by the emitter, is `invalid_output`; an explicit self selector outside
  `publishes` or slot selector outside the consumer/producer pair is
  `claim_access_denied`; `all` filters each row by its own view and is denied only
  when no authorized `(view, system)` pair exists; a malformed id, or an unknown
  bare id is `invalid_query`.
- Declined-root claims visible only via normal authorization; empty successful queries
  distinct from failures.
- Tests must include the per-pair negatives: an explicit self selector outside
  `package_systems.publishes`, an explicit slot selector outside the
  consumer/producer pair, and `all` with a type-authorized but package-system-empty
  slot denying rather than returning an empty page.
- Test with a mock in-process plugin only (native adapters come in P10/P11).
- No-plugin invocations do not initialize host or registry.

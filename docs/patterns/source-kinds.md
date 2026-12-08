# Remote-source kinds

A remote-source _kind_ (`git`) is the id string used as a store path segment and a lockfile key. Its _driver_ implements `SourceDriver` (`crates/omni_remote_source/src/driver.rs`): `kind()`, `slug()`, `resolve()` and `export()`. The store core (`crates/omni_remote_source/src/manager/default_impl.rs`) owns locks, publishing, manifests, pins and prune, and must not mention any kind; a unit test checks it does not import git.

Example driver: `crates/omni_remote_source/src/git.rs`. Test-only driver exercised through the core: `crates/omni_remote_source/tests/fake_kind.rs`.

To add a kind:

1. Implement `SourceDriver`. `resolve` returns a pin that is a safe segment (`[a-z0-9._-]`, at most 128 bytes, no leading `.`); with a locked pin it must return that pin. `export` writes only into `dest` and the driver's `raw_dir`. Connect with `spec.connection`, never `spec.locator`, and keep credentials out of the locator.
2. Register it in `DriverRegistry::builtin`.
3. Add a `RemoteSource` variant and its arms in `kind()` and `spec()` (`crates/omni_remote_source/src/source.rs`).
4. Map its `SourceConfig` variant in `remote_source_for` (`crates/omni_remote_source_contributors/src/lib.rs`).

The lockfile, refs and projection code need no change. Prune needs no kind-specific
code either, but it does rely on `slug`: it reads other workspaces' reference files
and maps each `(kind, locator, selector, pin)` back to the store directory with the
pruner's own driver. So `slug` must be a pure, panic-free function of
`(locator, selector)` that never reads `connection` (which is not stored in a
reference); changing it between omni versions silently stops matching old
references.

## Reference updates

Use `RemoteSourceManager::update_refs` with `RefUpdate::ReplaceComplete` only
after resolving the subsystem's entire set; use `MergeAdditive` for genuinely
partial work. An empty complete update releases old refs. The compatibility
`record_refs` wrapper means complete replacement. Corrupt/unreadable existing
sets are errors in either mode, never an excuse to discard old references.

Reference updates share the workspace advisory lock with pin reconciliation. The
production callers pass the run's `LeaseSet` through the `*_holding` variants, which
move a clone into the owned publisher so the checkout stays leased until the batch
finishes even if the caller is cancelled. The non-holding
`record_refs`/`update_refs`/`update_ref_sets` wrappers are compatibility helpers with
no publication lease: a new production caller must use a `*_holding` variant.
Refs and lockfiles publish with `omni_utils::atomic_file::write`: exclusive-create
staging in the destination directory, flush/sync, close, replacement rename.
Reference publishers own the advisory guard through commit, including after
async cancellation. For pin persistence/reconciliation, an owned task keeps the
guard through disk publication **and** saved-change/memory cleanup, so cancelling
the waiter cannot leave a retained manager trusting a pruned pin or replaying old
saved changes. Keep staging files non-JSON so reconciliation ignores them.
This guarantees complete-file visibility, not power-loss durability or a
cross-file install transaction.

Install resolves every selected contributor before updating any refs. Its
`update_ref_sets` batch stages all selected files before the first rename under
one workspace lock. A contributor, validation or staging failure changes no ref
set or lockfile. Once renaming starts, a failure can leave a prefix committed;
each file stays complete and re-running install converges. Unselected sets are
not rewritten. `atomic_file::write_batch` implements the staging boundary; it is
not a cross-file rollback mechanism.

## Leases and prune

`RemoteSourceManager::materialize_leased` returns the checkout plus an
`Arc<SourceLease>`; hold it for as long as the tree may be read. `prune_store_report`
skips leased checkouts (`skipped_in_use`), reclaims the others, and reports removal
failures instead of hiding them; `prune_store` returns only what was removed. Under
`--unused` it also skips checkouts a live workspace registration (or the pruning
workspace's own refs) names, reporting them as `skipped_referenced`; `--older-than`
and `--larger-than` skip them too unless `--include-referenced` is passed.
Plain `materialize` takes no lease. Lock order within a checkout is remote lock,
then lease; the store guard is outermost (see below), and the workspace advisory
lock is never held while waiting on either. Leases bind cooperating omni processes
only. Design: `docs/rfc/0024-tiered-project-discovery-plugins/implementation/features/F08.1-lease-gc-reference-protocol.md`.

An operation that reads checkouts (generator or tool run, projection sync) must
hold a `LeaseSet` for its whole duration: `manager.materialize_into(&source, &leases)`
for each source, `leases.absorb(&expanded.leases)` for pack roots, and the set bound
to a named variable. Never `let _ = ...`. Do not call plain `materialize` in these
paths; a test in `omni_api` enforces it.

The contributors do not call `materialize_into` directly. They call
`omni_remote_source_contributors::materialize_source` (or `materialize_flat_remote`
for flat lists), which invalidates a mutable ref on `--update`, materializes into
the store, leases the checkout, and returns the `RemoteSourceRef` together with the
checkout root. `materialize_source` is the only fetch site; a contributor that needs
the root, a pin, or a subdir gets it from that one call instead of repeating the
invalidate-materialize-reference sequence. Two configured sources with the same
`store_key` (kind, canonical locator, selector) share one checkout, so a caller that
resolves several entries of one repository keeps its own `store_key` cache.

`update_ref_sets` also publishes the workspace's registration
(`<store>/workspaces/<hash>.json`, see `omni_remote_source::registration`) as the
first file of the same `write_batch`, so a crash cannot leave references without a
registration. It is skipped, with the references still written, when the store has
no `VERSION` marker or is a newer layout. When registration is attempted, a lockfile
path that is not valid UTF-8 fails the update before any reference file is written,
because a lossy registration would point at the wrong directory. The batch also
writes a machine-local `.chain` sidecar beside each reference set and registration;
a missing sidecar reads as the legacy chain. Prune reads registrations and never
deletes them (`protection.rs`); the follow-up `workspaces list/forget` command does
not exist yet.

## Store layout marker and guard

`<store>/VERSION` is a plain decimal integer. `1` is the layout this omni reads and
writes. RFC 0032 observes it as chain `source-store`, `Version(1)`, catalog
`0x0032_0004`, with a revision that hashes only the marker bytes. The revision is
therefore the observed marker-content revision, not a digest of `trees/`, `raw/`,
`leases/` or `workspaces/`; observation never walks the store. A non-integer marker
is `MalformedVersion` and a marker above `1` is `UnknownVersion`; both are refused
without a write. A well-formed `0` is below the chain: the layout guard still
accepts it as before and observation honestly reports `Version(0)`. A missing
marker is `MissingVersion`: read-only operations treat it as an acceptable legacy
store, and an ordinary writer creates it. Observation never creates anything, not
even the lock file.

Every write into `trees/`, `raw/`, `leases/`, `workspaces/` or `VERSION` holds
`<store>/.store.lock` shared for the whole write and through publication. A
migration session (`StoreVersionStore` in `src/migration.rs`) holds the same file
exclusively. The name is fixed and lives at the store root, outside every content
segment, so all writers and any future migration contend on one file; it is never
unlinked. Ordinary reads take no guard, and a per-file read never takes a migration
lock.

Writers that join the guard: materialization (raw cache, tree, `.used`, lease,
including the lock-free fast path), the reference/registration batch when it writes
a registration, the layout initializer that publishes `VERSION`, and a real prune
(pending sweep and every checkout removal; the shared guard covers the whole sweep).
A dry run and a prune with no store directory write nothing and take no guard. A
registration prepares and locks the store before taking the workspace advisory lock
so the guards nest in one direction. Lockfile saves (`persist_pins`,
`reconcile_pins`) write only the workspace lockfile, which is outside the store, so
they take the advisory lock but no store guard: they cannot change store content.

Lock order, outermost first:

1. `<store>/.store.lock` (shared writer, exclusive migration)
2. workspace advisory lock `<lockfile>.lock`
3. per-remote lock `locks/<kind>/<slug>.lock`
4. lease `leases/<kind>/<slug>/<pin>.lease`
5. `.layout.lock` (marker initialization)

The order is acyclic because:

- Nothing takes the store guard after holding another store lock or the advisory
  lock.
- The advisory lock and a remote lock/lease never overlap: the reference batch takes
  the advisory lock and no store checkout lock, while materialize and prune take the
  remote lock and lease and no advisory lock. So the advisory lock is never held
  while waiting on a remote lock or lease.
- `.layout.lock` is taken only after the store guard and, on the materialization
  path, after the remote lock; it is released before the lease is taken. The layout
  initializer re-acquires the store guard shared, which is compatible with the
  caller's shared guard.
- A migration session holds only the store guard, so it cannot form a cycle with the
  per-remote, lease, advisory or layout locks. It waits for writers to finish, and
  writers never wait for it while holding another lock.

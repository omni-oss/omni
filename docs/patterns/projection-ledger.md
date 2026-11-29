# Projection ledger: chain, guard and atomic save

The applied-link ledger at `.omni/sources/projection/links.json` is derived,
machine-local state. It keeps the `1.0.0` JSON version and belongs to the
RFC 0032 `projection-ledger` migration chain
(`crates/omni_projections/src/migration.rs`).

## Chain sidecar

A normal save writes an additive `links.json.chain` sidecar containing
`projection-ledger`. Older omnies ignore it; they read the same document. A
ledger without a sidecar is the legacy chain for the observed version.
Observation never writes the sidecar; the next normal save does.

A sidecar that names another chain is a `ChainMismatch`. Loaders treat it like
an unreadable ledger, so sync, unlink and prune refuse rather than overwrite or
tear down links they cannot identify.

The ledger, its chain sidecar and its lock live under `.omni/sources/`, which
the managed root ignore rule excludes, so they never appear as untracked files.

## Atomic save

`omni_projections::save` stages the document in the ledger's directory, flushes
and syncs it, and renames it over the destination. A failed save leaves the
previous ledger byte-for-byte; the staging file is removed. The chain sidecar is
best effort: it is published after the document, and if it fails `save_locked`
logs a warning and still succeeds. The ledger then reads as the legacy chain,
and a later save retries the sidecar.

The publisher syncs the file but not the parent directory, so publication is
atomic but not durable across a power loss. The migration catalog therefore
reports `BackendSupport { durable: false, atomic_publish: true }`.

## Guard and lock order

Every ledger mutation takes `links.json.lock` exclusively through the caller's
filesystem handle (the OS advisory lock `flock` on Unix, `LockFileEx` on
Windows, for a real filesystem):

- `save` takes it for the write. When a caller has a read-modify-write, it calls
  `begin_guard` before loading and hands the guard to `save_locked`, which keeps
  it through publication.
- `projection sync` acquires it after source materialization and pack
  expansion, then holds it through load, plan, apply and save.
- `projection unlink` and a non-dry `projection prune` acquire it before load
  and hold it through teardown and save.
- A migration session acquires it in `begin_migration` and holds it until the
  session drops.

Projection works on workspace files. Never wait on a source-store lock
(materialization, leases, pin persistence) or the generator session lock while
holding this guard. Resolve sources first, release those locks, then take the
ledger guard. A future migration step follows the same order.

Observation, status and dry runs take no guard. A session and a normal save
contend on the same file; see the guard-contention tests in
`crates/omni_projections/src/migration.rs`.

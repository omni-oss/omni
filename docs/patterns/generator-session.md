# Generator session: chain, guard and atomic save

The generator session at `<output>/.omni/generator.json` records remembered
inputs and targets. It keeps the `1.0.0` JSON version and belongs to the RFC
0032 `generator-session` migration chain
(`crates/omni_generator/src/migration.rs`).

## Chain sidecar

A normal save writes an additive `generator.json.chain` sidecar containing
`generator-session` after publishing the document. Older omnies ignore it and
read the same document. A session without a sidecar is the legacy chain for the
observed version; observation never writes the sidecar, the next normal save
does.

A sidecar that names another chain is a `ChainMismatch`. The session loaders
(`GenSession::from_disk`, `has_changes`, `is_root_marked` and the delta-save
path) refuse the file rather than treating it as this workspace's session. A
missing session file is still the documented default; it is never created by a
load or an observation.

An unknown or newer `version` is never treated as the default session or
overwritten. With restoration enabled the run stops before generation; with
`ignore_session=true` and saving enabled, generated files can be written before
the post-run session check rejects the run. The session document itself is not
written in either case.

## Atomic save

`GenSession::write_to_disk` and `write_delta_or_prune` serialize the same
`SessionFile` envelope as before (`{"version": "1.0.0", ...}`) and publish it
through `omni_utils::atomic_file`: same-directory staging, flush, file sync,
then rename over the destination. A failed save leaves the previous session
byte-for-byte and removes the staging file. The chain sidecar is written after
the document; a sidecar failure only warns, so the session stays readable as the
legacy chain and the next save retries the marker.

Pruning an emptied non-root session removes the document and its chain sidecar.
A failed sidecar removal is retried by the next unchanged save. A lock file is
never removed, since unlinking it could split holders between different files at
the same path.

The publisher syncs the file but not the parent directory, so publication is
atomic but not durable across a power loss. The migration catalog therefore
reports `BackendSupport { durable: false, atomic_publish: true }`.

## Guard and lock order

Every session mutation takes `generator.json.lock` exclusively with the OS
advisory lock (`flock` on Unix, `LockFileEx` on Windows):

- `write_delta_or_prune` acquires it before loading the existing session and
  holds it through the compare, write or prune. Creating the session directory
  happens first so the guard has somewhere to live.
- `write_to_disk` holds it for its write.
- A migration session acquires it in `begin_migration` and holds it until the
  session drops.

The generator run finishes before any of this. Never hold this guard while
running `run_named`, materializing remote sources, or waiting on a source-store
or advisory lock. Take it only after the run completes, around the session
read-modify-write. Inside that path the file guard is acquired before the
in-memory session mutex, never the other way round.

Observation and `delta_differs_from_disk` take no guard. Contention is covered
by tests in `crates/omni_generator/src/gen_session.rs` and
`crates/omni_generator/src/migration.rs`.

The guard file and the chain sidecar are machine-local. Generator sessions can
be committed per output directory, so the managed ignore block excludes
`**/.omni/generator.json.chain` and `**/.omni/generator.json.lock` at any depth
while leaving `generator.json` itself trackable. `omni ignore sync` maintains
those rules from the same constants the session writer uses.

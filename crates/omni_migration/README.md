# omni_migration

Storage-agnostic planner and runner for pre-v1 store migrations, from [RFC 0032](../../docs/rfc/0032-pre-v1-migration-infrastructure.md). The workspace source lockfile, reference sets, workspace registrations and the remote-source store `VERSION` marker now implement observation adapters in [`omni_lockfile`](../omni_lockfile/src/migration.rs) and [`omni_remote_source`](../omni_remote_source/src/migration.rs); they define no transition and run no migration. The store adapter also names the store-wide writer guard, whose shared/exclusive order is documented in [`docs/patterns/source-kinds.md`](../../docs/patterns/source-kinds.md#store-layout-marker-and-guard). It is not production-ready; see the RFC for what is and is not proven.

`src/` is the contract: chain validation and digest, the sealed `Plan` and planner, `Policy`, backend capability checks, the zero-work `gate_access`, the `execute` runner with its adapter traits, and the synchronous `MigrationSys`/guard surface production adapters use. The contract itself has no async runtime or Omni dependency; `MigrationSys` is a thin bundle of synchronous `system_traits` filesystem operations.

`tests/common/` holds the two reference fixtures (an atomic lockfile and a non-atomic index) and a fault-injecting filesystem. They are test-only and not part of the API. The acceptance cases run in `tests/`, including subprocess kill and a barrier race.

Benchmark: `cargo bench -p omni_migration --bench access_gate`.

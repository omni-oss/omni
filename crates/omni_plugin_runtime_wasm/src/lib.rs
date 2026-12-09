//! Reusable Wasmtime engine core and the `project_discovery` Wasm adapter.
//!
//! `wasm-rt` builds only the engine mechanics. `plugin` adds the contract
//! bindings and the external-plugin loader. See
//! `docs/rfc/0024-tiered-project-discovery-plugins/implementation/plugins/P13-P14-build-plan.md`.

#![allow(clippy::result_large_err)]

#[cfg(feature = "wasm-rt")]
pub mod engine;

#[cfg(feature = "plugin")]
pub mod discovery;

//! Configuration types for plugins: workspace activation entries, external
//! `plugin.omni.*` manifests, and the static checks both support.
//!
//! This crate is data-only. It deliberately depends on neither
//! `omni_configurations` nor any host/runtime crate, so the configuration
//! shapes can be built and tested below the workspace configuration layer.

mod artifact;
mod discovery;
mod entry;
mod json_schema;
mod manifest;
mod markers;
mod package_system;
mod support;
mod validation;

pub use artifact::*;
pub use discovery::*;
pub use entry::*;
pub use manifest::*;
pub use markers::*;
pub use package_system::*;
pub use support::*;
pub use validation::*;

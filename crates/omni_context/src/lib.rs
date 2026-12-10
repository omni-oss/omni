#![allow(clippy::redundant_field_names)]

pub mod build;
mod cache_resolution;
mod config;
pub mod constants;
mod context;
#[cfg(test)]
mod diagnostic_tests;
mod env_loader;
mod extracted_data_validator;
#[cfg(feature = "plugin-host")]
pub mod input_view_service;
mod loaded_context;
mod logical_project;
mod maybe_loaded;
#[cfg(all(test, feature = "plugin-host"))]
mod parity_tests;
#[cfg(feature = "plugin-host")]
pub mod plugin_discovery;
pub mod plugin_inspection;
mod project_config_entry;
mod project_config_loader;
mod project_data_extractor;
mod project_discovery;
mod project_hasher;
mod project_query;
mod sources_resolution;
mod sys;
#[cfg(test)]
mod test_fixture;
mod utils;
mod workspace_hasher;

pub use cache_resolution::CacheDirectorySource;
pub use config::WorkspaceInitConfig;
pub use context::*;
pub use env_loader::*;
pub use loaded_context::*;
pub use logical_project::{ConfigLocation, LogicalProjectKey};
pub use maybe_loaded::*;
pub use project_config_entry::ProjectConfigEntry;
pub use project_config_loader::{
    ProjectConfigLoader, ProjectConfigLoaderError,
};
pub use project_data_extractor::CacheEnabledFacts;
pub use project_discovery::{MarkerHit, RootCandidate, RootIndex, RootKind};
pub use sources_resolution::SourcesDirectorySource;
pub use sys::*;
pub use utils::{EnvVarsMap, EnvVarsOsMap};

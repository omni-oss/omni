pub mod cache;
pub mod code;
pub mod generator;
pub mod hash;
pub mod ignore;
pub mod migrate;
pub mod plugin;
pub mod project;
pub mod projection;
pub mod remote_source;
pub mod task;
pub mod tool;
pub mod workspace;

pub use cache::*;
pub use code::*;
pub use generator::*;
pub use hash::*;
pub use ignore::*;
pub use migrate::*;
pub use plugin::*;
pub use project::*;
pub use projection::*;
pub use remote_source::*;
pub use task::*;
pub use tool::*;
pub use workspace::*;

/// MCP-only workspace selection; API operation requests stay workspace-agnostic.
#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct WorkspaceParams<P> {
    /// Absolute existing invocation directory. Omni discovers the nearest
    /// workspace from its canonical (physical) ancestor chain.
    pub working_dir: std::path::PathBuf,
    #[serde(flatten)]
    pub params: P,
}

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
pub struct EmptyParams {}

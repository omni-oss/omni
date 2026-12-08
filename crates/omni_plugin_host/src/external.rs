//! Registration seam for external plugin runtimes.
//!
//! The host owns the trait so a runtime crate does not depend on `omni_context`.

use std::path::Path;
use std::time::Instant;

use async_trait::async_trait;
use omni_configurations::WorkspaceConfiguration;
use omni_plugin::Cancellation;

use crate::ActivationRegistration;

/// One resolved external registration, keyed by its workspace entry index.
#[derive(Clone)]
pub struct ExternalPluginRegistration {
    pub activation_index: usize,
    pub registration: ActivationRegistration,
}

/// A source/load failure. The code is carried as data so the context can put
/// it into a structured discovery cause.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ExternalPluginLoadError {
    pub code: String,
    pub message: String,
}

impl ExternalPluginLoadError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Resolves external plugin entries to host registrations.
#[async_trait]
pub trait ExternalPluginRegistrationSource: Send + Sync {
    /// Update context-derived source-store paths after a reload. Runtimes that
    /// own fixed paths may ignore this.
    fn rebind_paths(&self, _sources_dir: &Path, _lockfile_path: &Path) {}

    async fn registrations(
        &self,
        workspace: &WorkspaceConfiguration,
        workspace_root: &Path,
        cancellation: &dyn Cancellation,
        deadline: Instant,
    ) -> Result<Vec<ExternalPluginRegistration>, ExternalPluginLoadError>;
}

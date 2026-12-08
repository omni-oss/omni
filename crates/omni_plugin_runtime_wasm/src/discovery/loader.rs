//! Installed-only P09 source resolution for the Wasm runtime.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use async_trait::async_trait;
use omni_configurations::WorkspaceConfiguration;
use omni_plugin::Cancellation;
use omni_plugin_configurations::PluginRuntime;
use omni_plugin_host::{
    ExternalPluginLoadError, ExternalPluginRegistration,
    ExternalPluginRegistrationSource,
};
use omni_remote_source::{
    InstallOptions, lease::LeaseSet, manager::RemoteSourceManager,
    manager::config::RemoteSourceConfig, sys::RemoteSourceSys,
};
use omni_remote_source_contributors::{
    PluginDescriptorKind, PluginSourceLimits, PluginSourceResolver,
};

use super::CompiledPlugin;
use super::registration::registration;
use crate::engine::{WasmEngine, WasmEngineConfig};

static ENGINE: OnceLock<WasmEngine> = OnceLock::new();

fn global_engine() -> &'static WasmEngine {
    ENGINE.get_or_init(|| {
        WasmEngine::new(WasmEngineConfig::default())
            .expect("the default Wasm engine is valid")
    })
}

/// Loads enabled external plugin descriptors through P09 and compiles them.
pub struct WasmExternalPluginLoader<TSys> {
    sys: TSys,
    workspace_root: PathBuf,
    sources_dir: PathBuf,
    lockfile_path: PathBuf,
}

impl<TSys> WasmExternalPluginLoader<TSys>
where
    TSys: RemoteSourceSys + Send + Sync + 'static,
{
    pub fn new(
        sys: TSys,
        workspace_root: impl Into<PathBuf>,
        sources_dir: impl Into<PathBuf>,
        lockfile_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            sys,
            workspace_root: workspace_root.into(),
            sources_dir: sources_dir.into(),
            lockfile_path: lockfile_path.into(),
        }
    }
}

#[async_trait]
impl<TSys> ExternalPluginRegistrationSource for WasmExternalPluginLoader<TSys>
where
    TSys: RemoteSourceSys + Send + Sync + 'static,
{
    async fn registrations(
        &self,
        workspace: &WorkspaceConfiguration,
        _workspace_root: &Path,
        cancellation: &dyn Cancellation,
        deadline: Instant,
    ) -> Result<Vec<ExternalPluginRegistration>, ExternalPluginLoadError> {
        if cancellation.is_cancelled() || Instant::now() >= deadline {
            return Err(ExternalPluginLoadError::new(
                "plugin_runtime.cancelled",
                "external plugin loading was cancelled",
            ));
        }
        let manager = RemoteSourceManager::new(
            RemoteSourceConfig::builder()
                .lockfile_path(self.lockfile_path.clone())
                .store_root_path(self.sources_dir.clone())
                .build(),
            self.sys.clone(),
        )
        .await
        .map_err(|error| {
            ExternalPluginLoadError::new(
                "plugin_source.materialize",
                error.to_string(),
            )
        })?;
        let resolver = PluginSourceResolver::new(
            workspace.plugins.clone(),
            self.workspace_root.clone(),
            PluginSourceLimits::default(),
        );
        let leases = LeaseSet::new();
        let sources = resolver
            .resolve(&manager, &InstallOptions { update: false }, &leases)
            .await
            .map_err(|error| {
                ExternalPluginLoadError::new(
                    "plugin_source.materialize",
                    error.to_string(),
                )
            })?;

        let mut out = Vec::new();
        for descriptor in sources.descriptors {
            let PluginDescriptorKind::External {
                source,
                manifest,
                artifact,
            } = descriptor.kind
            else {
                continue;
            };
            if manifest.runtime != PluginRuntime::Wasm {
                continue;
            }
            let component = CompiledPlugin::new(
                global_engine(),
                artifact.load_entry().as_slice(),
            )
            .map_err(|error| {
                ExternalPluginLoadError::new(
                    "plugin_runtime.load",
                    format!(
                        "plugin `{}` failed to compile: {error}",
                        descriptor.canonical_name
                    ),
                )
            })?;
            let registration = registration(
                manifest,
                Arc::new(component),
                source.identity(),
                &artifact,
            )
            .map_err(|error| {
                ExternalPluginLoadError::new(
                    "plugin_runtime.load",
                    error.to_string(),
                )
            })?;
            out.push(ExternalPluginRegistration {
                activation_index: descriptor.activation_index,
                registration,
            });
        }
        Ok(out)
    }
}

//! Installed-only P09 source resolution for the Wasm runtime.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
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

use super::CompiledCache;
use super::registration::registration;
use crate::engine::{WasmEngine, WasmEngineConfig};

const DEFAULT_CACHE_ENTRIES: usize = 8;

static CACHE: OnceLock<Arc<CompiledCache>> = OnceLock::new();

fn global_cache() -> &'static Arc<CompiledCache> {
    CACHE.get_or_init(|| {
        let config = WasmEngineConfig::default();
        let engine = WasmEngine::new(config.clone())
            .expect("the default Wasm engine is valid");
        Arc::new(CompiledCache::new(
            engine,
            DEFAULT_CACHE_ENTRIES,
            config.max_retained_component_bytes as usize,
        ))
    })
}

/// Loads enabled external plugin descriptors through P09 and compiles them.
pub struct WasmExternalPluginLoader<TSys> {
    sys: TSys,
    workspace_root: PathBuf,
    sources_dir: Mutex<PathBuf>,
    lockfile_path: Mutex<PathBuf>,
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
            sources_dir: Mutex::new(sources_dir.into()),
            lockfile_path: Mutex::new(lockfile_path.into()),
        }
    }
}

#[async_trait]
impl<TSys> ExternalPluginRegistrationSource for WasmExternalPluginLoader<TSys>
where
    TSys: RemoteSourceSys + Send + Sync + 'static,
{
    fn rebind_paths(&self, sources_dir: &Path, lockfile_path: &Path) {
        *self.sources_dir.lock().expect("sources path poisoned") =
            sources_dir.to_path_buf();
        *self.lockfile_path.lock().expect("lockfile path poisoned") =
            lockfile_path.to_path_buf();
    }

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
        let lockfile_path = self
            .lockfile_path
            .lock()
            .expect("lockfile path poisoned")
            .clone();
        let sources_dir = self
            .sources_dir
            .lock()
            .expect("sources path poisoned")
            .clone();
        let manager = RemoteSourceManager::new(
            RemoteSourceConfig::builder()
                .lockfile_path(lockfile_path)
                .store_root_path(sources_dir)
                .build(),
            self.sys.clone(),
        )
        .await
        .map_err(|error| {
            ExternalPluginLoadError::new(
                diagnostic_code(&error, "plugin_source.materialize"),
                error.to_string(),
            )
        })?;
        let resolver = PluginSourceResolver::new(
            workspace.plugins.clone(),
            self.workspace_root.clone(),
            PluginSourceLimits::default(),
        );
        let leases = LeaseSet::new();
        let resolve = resolver.resolve(
            &manager,
            &InstallOptions { update: false },
            &leases,
        );
        tokio::pin!(resolve);
        let deadline_future =
            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
        tokio::pin!(deadline_future);
        let sources = tokio::select! {
            result = &mut resolve => result.map_err(|error| {
                ExternalPluginLoadError::new(
                    diagnostic_code(&error, "plugin_source.materialize"),
                    error.to_string(),
                )
            })?,
            () = &mut deadline_future => {
                return Err(ExternalPluginLoadError::new(
                    "plugin_runtime.cancelled",
                    "external plugin source resolution exceeded the command deadline",
                ));
            }
        };

        let mut out = Vec::new();
        for descriptor in sources.descriptors {
            if cancellation.is_cancelled() || Instant::now() >= deadline {
                return Err(ExternalPluginLoadError::new(
                    "plugin_runtime.cancelled",
                    "external plugin loading was cancelled",
                ));
            }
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
            let entry: Arc<[u8]> = Arc::from(artifact.load_entry().as_slice());
            let registration = registration(
                manifest,
                Arc::clone(global_cache()),
                entry,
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

fn diagnostic_code(
    error: &(dyn std::error::Error + 'static),
    fallback: &str,
) -> String {
    omni_diagnostic::find_in_error(error)
        .map(|diagnostic| diagnostic.code().to_owned())
        .unwrap_or_else(|| fallback.to_owned())
}

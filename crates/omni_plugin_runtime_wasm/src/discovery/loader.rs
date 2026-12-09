//! Installed-only P09 source resolution for the Wasm runtime.

use std::path::Path;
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
    lease::LeaseSet, manager::RemoteSourceManager,
    manager::config::RemoteSourceConfig, sys::RemoteSourceSys,
};
use omni_remote_source_contributors::{
    PluginDescriptorKind, PluginSourceLimits, PluginSourceResolver,
};

use super::CompiledCache;
use super::registration::registration;
use crate::engine::{WasmEngine, WasmEngineConfig};

const DEFAULT_CACHE_ENTRIES: usize = 8;

static CACHE: OnceLock<Result<Arc<CompiledCache>, String>> = OnceLock::new();

fn global_cache() -> Result<&'static Arc<CompiledCache>, String> {
    CACHE
        .get_or_init(|| {
            let config = WasmEngineConfig::default();
            let engine = WasmEngine::new(config.clone())
                .map_err(|error| error.to_string())?;
            Ok(Arc::new(CompiledCache::new(
                engine,
                DEFAULT_CACHE_ENTRIES,
                config.max_retained_component_bytes as usize,
            )))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn cancelled_error() -> ExternalPluginLoadError {
    ExternalPluginLoadError::new(
        "plugin_runtime.cancelled",
        "external plugin loading was cancelled",
    )
}

/// Cancels the blocking P09 capture when the loader future is dropped or
/// returns through the deadline/cancellation branch.
struct CancelCaptureOnDrop(omni_input_view::Cancellation);

impl Drop for CancelCaptureOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn deadline_error() -> ExternalPluginLoadError {
    ExternalPluginLoadError::new(
        "plugin_runtime.cancelled",
        "external plugin source resolution exceeded the command deadline",
    )
}

fn source_limits(
    workspace: &WorkspaceConfiguration,
) -> Result<PluginSourceLimits, ExternalPluginLoadError> {
    let fs = workspace.containment.fs_read_limits().map_err(|error| {
        ExternalPluginLoadError::new(
            "plugin_source.limits",
            format!("invalid `containment` configuration: {error}"),
        )
    })?;
    PluginSourceLimits::from_input_limits(omni_contained_read::input_limits(
        &fs,
    ))
    .map_err(|error| {
        ExternalPluginLoadError::new("plugin_source.limits", error.to_string())
    })
}

/// Loads enabled external plugin descriptors through P09 and compiles them.
///
/// The loader owns no paths: the context passes its source store and lockfile
/// on every request, so clones of one context cannot observe another's paths.
pub struct WasmExternalPluginLoader<TSys> {
    sys: TSys,
}

impl<TSys> WasmExternalPluginLoader<TSys>
where
    TSys: RemoteSourceSys + Send + Sync + 'static,
{
    pub fn new(sys: TSys) -> Self {
        Self { sys }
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
        workspace_root: &Path,
        sources_dir: &Path,
        lockfile_path: &Path,
        cancellation: &dyn Cancellation,
        deadline: Instant,
    ) -> Result<Vec<ExternalPluginRegistration>, ExternalPluginLoadError> {
        if cancellation.is_cancelled() {
            return Err(cancelled_error());
        }
        if Instant::now() >= deadline {
            return Err(deadline_error());
        }

        let deadline_future =
            tokio::time::sleep_until(tokio::time::Instant::from_std(deadline));
        tokio::pin!(deadline_future);

        let manager = tokio::select! {
            result = RemoteSourceManager::new(
                RemoteSourceConfig::builder()
                    .lockfile_path(lockfile_path.to_path_buf())
                    .store_root_path(sources_dir.to_path_buf())
                    .build(),
                self.sys.clone(),
            ) => result.map_err(|error| {
                ExternalPluginLoadError::new(
                    diagnostic_code(&error, "plugin_source.materialize"),
                    error.to_string(),
                )
            })?,
            () = &mut deadline_future => return Err(deadline_error()),
            () = cancellation.cancelled() => return Err(cancelled_error()),
        };

        let resolver = PluginSourceResolver::new(
            workspace.plugins.clone(),
            workspace_root.to_path_buf(),
            source_limits(workspace)?,
        );
        let leases = LeaseSet::new();
        let refs_path = lockfile_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("refs")
            .join("plugin.json");
        let capture_cancel = omni_input_view::Cancellation::new();
        let _capture_guard = CancelCaptureOnDrop(capture_cancel.clone());
        let resolve = resolver.resolve_installed_with_cancellation(
            &manager,
            &refs_path,
            &leases,
            &capture_cancel,
        );
        tokio::pin!(resolve);
        let sources = tokio::select! {
            result = &mut resolve => result.map_err(|error| {
                ExternalPluginLoadError::new(
                    diagnostic_code(&error, "plugin_source.materialize"),
                    error.to_string(),
                )
            })?,
            () = &mut deadline_future => return Err(deadline_error()),
            () = cancellation.cancelled() => return Err(cancelled_error()),
        };

        let mut out = Vec::new();
        for descriptor in sources.descriptors {
            if cancellation.is_cancelled() {
                return Err(cancelled_error());
            }
            if Instant::now() >= deadline {
                return Err(deadline_error());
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
            let cache = global_cache().map_err(|error| {
                ExternalPluginLoadError::new("plugin_runtime.load", error)
            })?;
            // Compile and check the import/export boundary before the
            // registration becomes usable, so an invalid component is a
            // load-time `plugin_runtime.invalid_imports` failure rather than a
            // first-hook surprise. The compile runs on the blocking pool so the
            // deadline can stop waiting for it.
            let compile_cache = Arc::clone(cache);
            let compile_entry = Arc::clone(&entry);
            let compile = tokio::task::spawn_blocking(move || {
                compile_cache.get_or_compile(&compile_entry)
            });
            tokio::pin!(compile);
            let compiled = tokio::select! {
                result = &mut compile => result.map_err(|error| {
                    ExternalPluginLoadError::new(
                        "plugin_runtime.load",
                        error.to_string(),
                    )
                })?,
                () = &mut deadline_future => return Err(deadline_error()),
                () = cancellation.cancelled() => return Err(cancelled_error()),
            };
            compiled.map_err(|error| {
                ExternalPluginLoadError::new(
                    load_error_code(&error),
                    error.to_string(),
                )
            })?;
            let registration = registration(
                manifest,
                Arc::clone(cache),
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

fn load_error_code(error: &crate::engine::RuntimeError) -> &'static str {
    match error {
        crate::engine::RuntimeError::InvalidImport(_) => {
            "plugin_runtime.invalid_imports"
        }
        _ => "plugin_runtime.load",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_imports_maps_to_the_import_code() {
        assert_eq!(
            load_error_code(&crate::engine::RuntimeError::InvalidImport(
                "x".into()
            )),
            "plugin_runtime.invalid_imports"
        );
        assert_eq!(
            load_error_code(&crate::engine::RuntimeError::Trap("x".into())),
            "plugin_runtime.load"
        );
    }
}

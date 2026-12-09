// Feature-shaped aliases resolve to `()` without the plugin host; the unit
// expressions are intentional in that configuration.
#![allow(clippy::let_unit_value, clippy::unit_arg, clippy::unused_unit)]
// Test-only accessors are used by the native-gated discovery tests.
#![cfg_attr(
    all(test, not(feature = "plugin-native-builtins")),
    allow(dead_code)
)]

use crate::cache_resolution::{CacheDirectorySource, CacheResolutionState};
use crate::sources_resolution::{
    SourcesDirectorySource, SourcesResolutionState, global_sources_dir,
};
#[cfg(feature = "plugin-host")]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) use crate::env_loader::EnvLoader;
use env_loader::EnvLoaderError;
use omni_cache::impls::{
    EnabledRemoteConfig, HybridTaskExecutionCacheStore, RemoteConfig,
};
use omni_remote_cache_client::{DefaultRemoteCacheClient, RemoteCacheClient};
use omni_tracing_subscriber::TracingConfig;
use owo_colors::OwoColorize as _;
use strum::{EnumDiscriminants, EnumIs, IntoDiscriminant as _};
use tracing::Level;

use crate::{
    ContextSys, LoadedContext,
    constants::{self, OMNI_DIR, SCRATCH_DIR, TRACE_DIR},
    extracted_data_validator::{
        ExtractedDataValidationErrors, ExtractedDataValidator,
    },
    project_config_entry::{ProjectConfigEntry, is_discovered},
    project_config_loader::{
        CaptureRead, ConfigReadCapture, LoadedProjects, ProjectConfigLoader,
        ProjectConfigLoaderError,
    },
    project_data_extractor::{ProjectDataExtractor, ProjectDataExtractorError},
    project_discovery::{
        DiscoveredProjectPaths, ProjectDiscovery, ProjectDiscoveryError,
        RootIndex, build_root_index, classify_roots,
    },
};
use dir_walker::DirWalker;
use omni_core::{ExtensionGraph, ExtensionGraphError};
use system_traits::{FsMetadataValue as _, impls::RealSys as RealSysSync};

use omni_configurations::{
    FinalizedProject, LoadConfigError, LoadedLayer, ProjectConfiguration,
    RemoteCacheConfiguration, TaskExtensionError, WorkspaceConfiguration,
};

/// Per-context external marker cache. Cloning a context starts with an empty
/// cache and equality ignores it, so the cache never changes context identity.
#[cfg(feature = "plugin-host")]
#[derive(Default)]
struct ExternalMarkerCache(
    std::sync::Mutex<Vec<omni_plugin_configurations::MarkerDeclaration>>,
);

#[cfg(feature = "plugin-host")]
impl ExternalMarkerCache {
    fn set(&self, markers: Vec<omni_plugin_configurations::MarkerDeclaration>) {
        *self.0.lock().unwrap_or_else(|error| error.into_inner()) = markers;
    }

    fn get(&self) -> Vec<omni_plugin_configurations::MarkerDeclaration> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

#[cfg(feature = "plugin-host")]
impl Clone for ExternalMarkerCache {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[cfg(feature = "plugin-host")]
impl PartialEq for ExternalMarkerCache {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[cfg(feature = "plugin-host")]
impl std::fmt::Debug for ExternalMarkerCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExternalMarkerCache(..)")
    }
}

/// Builtin marker declarations, or an empty list when the builtin adapter is
/// compiled out. External markers arrive separately from resolved manifests.
fn builtin_marker_declarations(
    entries: &[omni_plugin_configurations::PluginSourceConfiguration],
) -> Vec<omni_plugin_configurations::MarkerDeclaration> {
    #[cfg(feature = "plugin-native-builtins")]
    {
        omni_plugin_builtins::marker_declarations(entries)
    }
    #[cfg(not(feature = "plugin-native-builtins"))]
    {
        let _ = entries;
        Vec::new()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Context<TSys: ContextSys = RealSysSync> {
    env_root_dir_marker: String,
    env: String,
    override_env_files: Option<Vec<PathBuf>>,
    inherit_env_vars: bool,
    workspace: WorkspaceConfiguration,
    /// The workspace configuration file and the exact bytes parsed from it.
    workspace_source: (PathBuf, Vec<u8>),
    remote_cache: Option<RemoteCacheConfiguration>,
    root_dir: PathBuf,
    working_dir: Option<PathBuf>,
    omni_dir: PathBuf,
    cache_dir: PathBuf,
    cache_resolution: CacheResolutionState,
    cache_source: CacheDirectorySource,
    sources_explicit: Option<PathBuf>,
    /// Resolved lazily-failing: an invalid `worktree.omni.*` only matters to
    /// commands that use the store, and an explicit `--cache-dir` still bypasses
    /// worktree configuration errors (RFC 0017).
    sources:
        std::sync::OnceLock<Result<(PathBuf, SourcesDirectorySource), String>>,
    tracing_config: TracingConfig,
    #[cfg(feature = "plugin-host")]
    plugin_discovery:
        Option<std::sync::Arc<crate::plugin_discovery::PluginDiscoveryRuntime>>,
    /// External marker declarations derived by this context's discovery.
    /// Kept per context so a reload sharing the runtime cannot overwrite them.
    #[cfg(feature = "plugin-host")]
    external_markers: ExternalMarkerCache,
    sys: TSys,
}

pub type UnloadedContext<TSys = RealSysSync> = Context<TSys>;

type CapturedWorkspaceSource =
    std::sync::Arc<std::sync::Mutex<Option<(PathBuf, Vec<u8>)>>>;

/// The retained-discovery return type, present only with the plugin host.
#[cfg(feature = "plugin-host")]
type RetainedDiscoveryResult =
    Option<crate::plugin_discovery::RetainedDiscovery>;
#[cfg(not(feature = "plugin-host"))]
type RetainedDiscoveryResult = ();

/// The marker-reselection closure, present only with the plugin host.
#[cfg(feature = "plugin-host")]
type MarkerReselectArg = crate::plugin_discovery::MarkerReselect;
#[cfg(not(feature = "plugin-host"))]
type MarkerReselectArg = ();

#[derive(Clone, Copy, Debug)]
enum LoadEnvironment {
    Normal,
    DefinitionsOnly,
    ReadOnly,
}

/// Whether an accepted plugin pass publishes its inference records. Read-only
/// loads (cache prune, definitions only) never publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublicationMode {
    Publish,
    ReadOnly,
}

impl<TSys: ContextSys> Context<TSys> {
    #[allow(clippy::result_large_err)]
    pub fn new(
        sys: TSys,
        env: impl Into<String>,
        root_dir: &Path,
        inherit_env_vars: bool,
        root_marker: &str,
        override_env_files: Option<Vec<PathBuf>>,
        tracing_config: &TracingConfig,
    ) -> Result<Self, ContextError> {
        Self::new_with_cache_dir(
            sys,
            env,
            root_dir,
            inherit_env_vars,
            root_marker,
            override_env_files,
            tracing_config,
            None,
        )
    }

    /// Like [`Context::new`], but allows overriding the cache directory. When
    /// `cache_dir` is `None`, use machine-local worktree policy and automatically
    /// share the corresponding primary Git workspace's cache when available.
    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    pub fn new_with_cache_dir(
        sys: TSys,
        env: impl Into<String>,
        root_dir: &Path,
        inherit_env_vars: bool,
        root_marker: &str,
        override_env_files: Option<Vec<PathBuf>>,
        tracing_config: &TracingConfig,
        cache_dir: Option<PathBuf>,
    ) -> Result<Self, ContextError> {
        Self::new_with_working_dir(
            sys,
            env,
            root_dir,
            inherit_env_vars,
            root_marker,
            override_env_files,
            tracing_config,
            cache_dir,
            None,
        )
    }

    /// Construct a context with an explicit invocation directory, without
    /// changing process CWD. Relative explicit cache paths use this directory
    /// during initialization; the override is retained across reloads.
    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    pub fn new_with_working_dir(
        sys: TSys,
        env: impl Into<String>,
        root_dir: &Path,
        inherit_env_vars: bool,
        root_marker: &str,
        override_env_files: Option<Vec<PathBuf>>,
        tracing_config: &TracingConfig,
        cache_dir: Option<PathBuf>,
        working_dir: Option<PathBuf>,
    ) -> Result<Self, ContextError> {
        let env = env.into();
        let root_dir = sys.fs_canonicalize(root_dir)?;
        let working_dir = working_dir
            .map(|path| sys.fs_canonicalize(path))
            .transpose()?;
        let cache_dir = cache_dir.map(|path| {
            if !path.is_absolute()
                && !path.as_os_str().is_empty()
                && let Some(dir) = &working_dir
            {
                dir.join(path)
            } else {
                path
            }
        });
        let cache_resolution = CacheResolutionState::new(
            &root_dir,
            cache_dir,
            &sys,
            omni_scm::discover_checkout,
        );
        Self::new_with_cache_resolution(
            sys,
            env,
            &root_dir,
            inherit_env_vars,
            root_marker,
            override_env_files,
            tracing_config,
            cache_resolution,
            None,
            working_dir,
        )
    }

    /// Override the remote-source store directory (the `--sources-dir` flag or
    /// `OMNI_SOURCES_DIR`). `None` keeps the worktree/global resolution. The
    /// override is retained across reloads; relative paths resolve against the
    /// invocation directory.
    #[allow(clippy::result_large_err)]
    pub fn with_sources_dir(
        mut self,
        dir: Option<PathBuf>,
    ) -> Result<Self, ContextError> {
        let Some(dir) = dir else {
            return Ok(self);
        };
        let dir = match &self.working_dir {
            Some(wd) if !dir.is_absolute() && !dir.as_os_str().is_empty() => {
                wd.join(dir)
            }
            _ => dir,
        };
        // Validated now: an explicit value is the user's to get right.
        let state = SourcesResolutionState::new(
            &self.root_dir,
            Some(dir.clone()),
            global_sources_dir(),
            &self.sys,
            |_| unreachable!("explicit sources dir skips discovery"),
        );
        let resolved = state.resolve(&self.root_dir, &self.sys)?;
        self.sources_explicit = Some(dir);
        self.sources = std::sync::OnceLock::from(Ok(resolved));
        Ok(self)
    }

    #[allow(clippy::result_large_err, clippy::too_many_arguments)]
    fn new_with_cache_resolution(
        sys: TSys,
        env: String,
        root_dir: &Path,
        inherit_env_vars: bool,
        root_marker: &str,
        override_env_files: Option<Vec<PathBuf>>,
        tracing_config: &TracingConfig,
        cache_resolution: CacheResolutionState,
        sources_explicit: Option<PathBuf>,
        working_dir: Option<PathBuf>,
    ) -> Result<Self, ContextError> {
        let root_dir = root_dir.to_path_buf();
        let (cache_dir, cache_source) =
            cache_resolution.resolve(&root_dir, &sys)?;

        let (workspace, workspace_source) =
            get_workspace_configuration(&env, &root_dir, &sys)?;
        let omni_dir = root_dir.join(OMNI_DIR);
        let remote_cache = get_remote_cache_configuration(&cache_dir, &sys)?;
        let context = Self {
            env,
            inherit_env_vars,
            override_env_files,
            workspace,
            workspace_source,
            remote_cache,
            root_dir,
            working_dir,
            omni_dir,
            cache_dir,
            cache_resolution,
            cache_source,
            sources_explicit,
            sources: std::sync::OnceLock::new(),
            env_root_dir_marker: root_marker.to_string(),
            sys,
            tracing_config: tracing_config.clone(),
            #[cfg(feature = "plugin-host")]
            plugin_discovery: None,
            #[cfg(feature = "plugin-host")]
            external_markers: ExternalMarkerCache::default(),
        };

        tracing::trace!(
            ?context.env,
            ?context.inherit_env_vars,
            ?context.override_env_files,
            ?context.workspace,
            ?context.remote_cache,
            ?context.root_dir,
            ?context.omni_dir,
            ?context.cache_dir,
            ?context.env_root_dir_marker,
            ?context.tracing_config,
            "context_created"
        );

        Ok(context)
    }

    /// Rebuilds the context from disk with the same construction parameters,
    /// re-reading the workspace and remote cache configurations.
    #[allow(clippy::result_large_err)]
    pub fn reload(&self) -> Result<Self, ContextError> {
        #[allow(unused_mut)]
        let mut context = Self::new_with_cache_resolution(
            self.sys.clone(),
            self.env.clone(),
            &self.root_dir,
            self.inherit_env_vars,
            &self.env_root_dir_marker,
            self.override_env_files.clone(),
            &self.tracing_config,
            self.cache_resolution.clone(),
            self.sources_explicit.clone(),
            self.working_dir.clone(),
        )?;
        omni_plugin_configurations::validate_enabled_support(
            &context.workspace.plugins,
            omni_plugin_configurations::PluginFeatureSupport {
                native_builtins: cfg!(feature = "plugin-native-builtins"),
                wasm: cfg!(feature = "plugin-wasm-rt"),
            },
        )?;
        #[cfg(feature = "plugin-host")]
        {
            context.plugin_discovery = self.plugin_discovery.clone();
        }
        Ok(context)
    }

    /// Captures the size and modification time of every file that
    /// [`Context::new`] reads eagerly. Comparing two fingerprints tells whether
    /// the context needs to be [reloaded](Context::reload).
    pub fn config_fingerprint(&self) -> ConfigFingerprint {
        let workspace_files =
            constants::SUPPORTED_EXTENSIONS.iter().map(|ext| {
                self.root_dir
                    .join(constants::WORKSPACE_OMNI.replace("{ext}", ext))
            });

        let entries = workspace_files
            .chain(self.cache_resolution.configuration_paths(&self.root_dir))
            .chain(self.remote_cache_configuration_paths())
            .map(|path| {
                let stamp = self
                    .sys
                    .fs_metadata(&path)
                    .ok()
                    .map(|m| (m.len(), m.modified().ok()));
                (path, stamp)
            })
            .collect();

        ConfigFingerprint(entries)
    }
}

/// Snapshot of the on-disk state of the configuration files backing a
/// [`Context`]. A file that does not exist is recorded as `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFingerprint(Vec<(PathBuf, Option<FileStamp>)>);

/// File size and, where the platform supports it, last modification time.
type FileStamp = (u64, Option<std::time::SystemTime>);

/// Bounds one section (walk or load) with `InferenceCommandDeadline`.
///
/// On timeout the section's pass token is set, so in-flight blocking reads
/// observe it and the pass publishes nothing. A later load on the same
/// `Context` starts a fresh pass token and succeeds.
#[cfg(feature = "plugin-host")]
#[allow(clippy::result_large_err)]
async fn run_with_command_deadline<T, F>(
    runtime: Option<
        std::sync::Arc<crate::plugin_discovery::PluginDiscoveryRuntime>,
    >,
    future: F,
) -> Result<T, ContextError>
where
    F: std::future::Future<Output = Result<T, ContextError>>,
{
    if let Some(runtime) = runtime {
        // The command deadline includes waiting for a concurrent section.
        let deadline = runtime
            .config
            .limits
            .get(omni_plugin::LimitId::InferenceCommandDeadline)
            .map(|millis| {
                tokio::time::Instant::now()
                    + std::time::Duration::from_millis(millis)
            });
        let guard = match deadline {
            Some(deadline) => {
                match tokio::time::timeout_at(
                    deadline,
                    runtime.pass_lock().lock(),
                )
                .await
                {
                    Ok(guard) => guard,
                    Err(_) => {
                        return Err(
                            ContextErrorInner::PluginDiscoveryCancelled.into(),
                        );
                    }
                }
            }
            None => runtime.pass_lock().lock().await,
        };
        // A fresh pass token so a timeout cancels only this section.
        let pass = runtime.begin_command();
        let result = match deadline {
            Some(deadline) => {
                match tokio::time::timeout_at(deadline, future).await {
                    Ok(result) => result,
                    Err(_) => {
                        pass.cancel();
                        Err(ContextErrorInner::PluginDiscoveryCancelled.into())
                    }
                }
            }
            None => future.await,
        };
        drop(guard);
        runtime.stop_command_watcher();
        return result;
    }
    future.await
}

#[cfg(not(feature = "plugin-host"))]
#[allow(clippy::result_large_err)]
async fn run_with_command_deadline<T, F>(
    _runtime: (),
    future: F,
) -> Result<T, ContextError>
where
    F: std::future::Future<Output = Result<T, ContextError>>,
{
    future.await
}

impl<TSys: ContextSys> Context<TSys> {
    pub fn tracing_config(&self) -> &TracingConfig {
        &self.tracing_config
    }

    pub fn sys(&self) -> &TSys {
        &self.sys
    }

    pub fn env_files(&self) -> &[PathBuf] {
        self.override_env_files
            .as_deref()
            .unwrap_or(&self.workspace.env.files)
    }

    pub fn env_root_dir_marker(&self) -> &str {
        &self.env_root_dir_marker
    }

    pub fn current_dir(&self) -> std::io::Result<PathBuf> {
        match &self.working_dir {
            Some(dir) => Ok(dir.clone()),
            None => self.sys.env_current_dir(),
        }
    }

    pub fn omni_dir(&self) -> &Path {
        &self.omni_dir
    }

    pub fn remote_cache_configuration_paths(&self) -> Vec<PathBuf> {
        get_remote_cache_configuration_paths(&self.cache_dir)
    }

    pub fn remote_cache_configuration_path(&self, ext: &str) -> PathBuf {
        self.cache_dir()
            .join(constants::REMOTE_CACHE_OMNI.replace("{ext}", ext))
    }

    pub fn inherit_env_vars(&self) -> bool {
        self.inherit_env_vars
    }

    /// Guaranteed to be an absolute path to the root dir containing the workspace configuration file
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn workspace_configuration(&self) -> &WorkspaceConfiguration {
        &self.workspace
    }

    /// Supply an already-built plugin discovery runtime. Without it the
    /// ordinary loader path is unchanged. This is the low-level injection
    /// point used by [`Self::with_plugin_discovery`] and by callers that
    /// compose their own runtime.
    #[cfg(feature = "plugin-host")]
    pub fn with_plugin_discovery_runtime(
        mut self,
        runtime: std::sync::Arc<
            crate::plugin_discovery::PluginDiscoveryRuntime,
        >,
    ) -> Self {
        self.plugin_discovery = Some(runtime);
        self
    }

    /// The supported plugin discovery composition root. The runtime keeps only
    /// the unfiltered `registrations`, the open inference store, the canonical
    /// root, the command budgets and the cancellation handle. Workspace
    /// configuration (enabled entries, `id` aliases, options, bindings, defaults,
    /// apply, identity limits) is rebuilt on every load, including `reload`.
    #[allow(clippy::result_large_err)]
    #[cfg(feature = "plugin-host")]
    pub fn with_plugin_discovery(
        self,
        registrations: impl IntoIterator<
            Item = omni_plugin_host::ActivationRegistration,
        >,
        config: omni_plugin_host::HostConfig,
        options: crate::plugin_discovery::DiscoveryOptions,
    ) -> Result<Self, ContextError> {
        let canonical_root = self
            .sys
            .fs_canonicalize(&self.root_dir)
            .unwrap_or_else(|_| self.root_dir.clone());
        let mut registry = omni_plugin_host::HostRegistry::new();
        for registration in registrations {
            registry.register(registration);
        }
        let mut runtime = crate::plugin_discovery::PluginDiscoveryRuntime::new(
            registry, config,
        )
        .with_discovery_root_inner(canonical_root.clone());
        if let Some(limits) = options.input_limits {
            runtime = runtime.with_input_limits(limits);
        }
        if let Some(cancellation) = options.cancellation {
            runtime = runtime.with_cancellation((*cancellation).clone());
        }
        if options.enable_inference_cache {
            runtime = runtime.with_inference_store_inner(
                crate::plugin_discovery::inference_store_inner(
                    &self.cache_dir,
                    &canonical_root,
                ),
            );
        }
        Ok(self.with_plugin_discovery_runtime(std::sync::Arc::new(runtime)))
    }

    /// Attach the external plugin loader to the plugin discovery runtime.
    #[allow(clippy::result_large_err)]
    #[cfg(feature = "plugin-host")]
    pub fn with_external_plugin_registration_source(
        self,
        source: std::sync::Arc<
            dyn omni_plugin_host::ExternalPluginRegistrationSource,
        >,
    ) -> Result<Self, ContextError> {
        let Some(runtime) = &self.plugin_discovery else {
            return Err(ContextErrorInner::Internal(
                "external plugin loader requires a plugin discovery runtime"
                    .to_owned(),
            )
            .into());
        };
        runtime.set_external_source(source);
        Ok(self)
    }

    /// Attach the compiled-in builtin adapters. Production composition roots
    /// call this once after `Context` construction. It validates every enabled
    /// entry against the executing build's features, then attaches a registry
    /// when the plugin host is compiled in. With the host compiled out it
    /// attaches nothing; any enabled entry was already rejected above.
    #[allow(clippy::result_large_err)]
    pub fn with_builtin_plugin_discovery(self) -> Result<Self, ContextError> {
        omni_plugin_configurations::validate_enabled_support(
            &self.workspace.plugins,
            omni_plugin_configurations::PluginFeatureSupport {
                native_builtins: cfg!(feature = "plugin-native-builtins"),
                wasm: cfg!(feature = "plugin-wasm-rt"),
            },
        )?;
        #[cfg(feature = "plugin-host")]
        {
            #[cfg(feature = "plugin-native-builtins")]
            let registrations =
                omni_plugin_builtins::registrations().map_err(|error| {
                    crate::context::ContextErrorInner::Internal(format!(
                        "builtin plugin registration failed: {error}"
                    ))
                })?;
            #[cfg(not(feature = "plugin-native-builtins"))]
            let registrations = std::iter::empty();
            self.with_plugin_discovery(
                registrations,
                omni_plugin_host::discovery_host_config(),
                crate::plugin_discovery::DiscoveryOptions {
                    enable_inference_cache: true,
                    ..Default::default()
                },
            )
        }
        #[cfg(not(feature = "plugin-host"))]
        Ok(self)
    }

    #[cfg(feature = "plugin-host")]
    fn command_runtime(
        &self,
    ) -> Option<std::sync::Arc<crate::plugin_discovery::PluginDiscoveryRuntime>>
    {
        self.plugin_discovery.clone()
    }

    #[cfg(not(feature = "plugin-host"))]
    fn command_runtime(&self) {}

    /// Whether a plugin discovery runtime is configured, independently of
    /// whether the current load retained a pass.
    pub fn has_plugin_discovery(&self) -> bool {
        #[cfg(feature = "plugin-host")]
        {
            self.plugin_discovery.is_some()
        }
        #[cfg(not(feature = "plugin-host"))]
        {
            false
        }
    }

    /// Test-only: the runtime the context was composed with.
    #[cfg(all(test, feature = "plugin-host"))]
    pub(crate) fn plugin_discovery_for_test(
        &self,
    ) -> Option<&std::sync::Arc<crate::plugin_discovery::PluginDiscoveryRuntime>>
    {
        self.plugin_discovery.as_ref()
    }

    pub fn remote_cache_configuration(
        &self,
    ) -> Option<&RemoteCacheConfiguration> {
        self.remote_cache.as_ref()
    }

    #[tracing::instrument(level = Level::DEBUG, skip_all)]
    #[allow(clippy::result_large_err)]
    pub async fn load_project_configurations(
        &self,
    ) -> Result<Vec<ProjectConfiguration>, ContextError> {
        let entries = self.load_project_config_entries().await?;

        Ok(entries.into_iter().map(|entry| entry.config).collect())
    }

    /// Loads every project configuration, including those reached only
    /// through `extends`, tagged with whether discovery found it.
    #[tracing::instrument(level = Level::DEBUG, skip_all)]
    #[allow(clippy::result_large_err)]
    pub async fn load_project_config_entries(
        &self,
    ) -> Result<Vec<ProjectConfigEntry>, ContextError> {
        #[cfg(feature = "plugin-host")]
        {
            Ok(self.load_project_config_entries_with_discovery().await?.0)
        }
        #[cfg(not(feature = "plugin-host"))]
        {
            Ok(self
                .load_project_config_entries_with_discovery_inner(false)
                .await?
                .0)
        }
    }

    /// Like [`Self::load_project_config_entries`], also returning the accepted
    /// pass's retained discovery for inspection.
    #[tracing::instrument(level = Level::DEBUG, skip_all)]
    #[allow(clippy::result_large_err)]
    #[cfg(feature = "plugin-host")]
    pub async fn load_project_config_entries_with_discovery(
        &self,
    ) -> Result<
        (
            Vec<ProjectConfigEntry>,
            Option<crate::plugin_discovery::RetainedDiscovery>,
        ),
        ContextError,
    > {
        self.load_project_config_entries_with_discovery_inner(false)
            .await
    }

    /// Like [`Self::load_project_config_entries_with_discovery`], but gives the
    /// accepted pass fresh command budgets so repeated bare-context inspection
    /// requests do not inherit a spent ledger.
    #[allow(clippy::result_large_err)]
    #[cfg(feature = "plugin-host")]
    pub async fn load_project_config_entries_with_discovery_fresh(
        &self,
    ) -> Result<
        (
            Vec<ProjectConfigEntry>,
            Option<crate::plugin_discovery::RetainedDiscovery>,
        ),
        ContextError,
    > {
        self.load_project_config_entries_with_discovery_inner(true)
            .await
    }

    #[allow(clippy::result_large_err)]
    async fn load_project_config_entries_with_discovery_inner(
        &self,
        fresh_budgets: bool,
    ) -> Result<(Vec<ProjectConfigEntry>, RetainedDiscoveryResult), ContextError>
    {
        let start = std::time::Instant::now();
        let runtime = self.command_runtime();
        let loaded = run_with_command_deadline(runtime, async {
            let project_paths = self.discover_project_paths().await?;
            self.load_discovered_project_configs(
                project_paths,
                self.default_marker_reselect(),
                fresh_budgets,
            )
            .await
        })
        .await?;

        let discovered = crate::project_config_entry::DiscoveredLocations::new(
            loaded.discovered_paths,
            loaded.virtual_roots,
        );

        let entries = loaded
            .configs
            .into_iter()
            .map(|project| {
                let is_discovered = is_discovered(&project, &discovered);
                ProjectConfigEntry::from_finalized(
                    project,
                    is_discovered,
                    self.root_dir(),
                )
                .expect("path should be resolved")
            })
            .collect();
        #[cfg(feature = "plugin-host")]
        let retained = if let Some(prepared) = loaded.prepared {
            #[cfg(test)]
            if let Some(runtime) = &self.plugin_discovery {
                runtime.run_commit_checkpoint_for_test();
            }
            Some(prepared.commit().await?.retained)
        } else {
            None
        };
        #[cfg(not(feature = "plugin-host"))]
        let retained = {
            let _ = loaded;
            ()
        };

        tracing::debug!(
            "{}",
            format!("Loaded project configurations in {:?}", start.elapsed())
                .bold()
        );

        Ok((entries, retained))
    }

    #[tracing::instrument(level = Level::DEBUG, skip_all)]
    #[allow(clippy::result_large_err)]
    pub async fn into_loaded(
        self,
    ) -> Result<LoadedContext<TSys>, ContextError> {
        let start = std::time::Instant::now();
        let runtime = self.command_runtime();
        let project_paths = run_with_command_deadline(runtime, async {
            self.discover_project_paths().await
        })
        .await?;
        let reselect = self.default_marker_reselect();
        let result = self
            .into_loaded_impl(
                project_paths,
                LoadEnvironment::Normal,
                PublicationMode::Publish,
                reselect,
                false,
            )
            .await;

        tracing::debug!(
            "{}",
            format!("Loaded context in {:?}", start.elapsed()).bold()
        );

        result
    }

    #[tracing::instrument(level = Level::DEBUG, skip_all)]
    #[allow(clippy::result_large_err)]
    pub async fn into_loaded_with_walker<TDirWalker>(
        self,
        walker: &TDirWalker,
    ) -> Result<LoadedContext<TSys>, ContextError>
    where
        TDirWalker: DirWalker + Clone + Send + Sync + 'static,
    {
        let start = std::time::Instant::now();
        let runtime = self.command_runtime();
        let project_paths = run_with_command_deadline(runtime, async {
            self.discover_project_paths_with(walker).await
        })
        .await?;
        #[cfg(feature = "plugin-host")]
        let reselect = self.marker_reselect_inner(walker.clone());
        #[cfg(not(feature = "plugin-host"))]
        let reselect = ();
        let result = self
            .into_loaded_impl(
                project_paths,
                LoadEnvironment::Normal,
                PublicationMode::Publish,
                reselect,
                false,
            )
            .await;

        tracing::debug!(
            "{}",
            format!("Loaded context in {:?}", start.elapsed()).bold()
        );

        result
    }

    #[tracing::instrument(level = Level::DEBUG, skip(self, reselect))]
    #[allow(clippy::result_large_err)]
    async fn into_loaded_impl(
        self,
        project_paths: DiscoveredProjectPaths,
        environment: LoadEnvironment,
        publication: PublicationMode,
        reselect: MarkerReselectArg,
        fresh_budgets: bool,
    ) -> Result<LoadedContext<TSys>, ContextError> {
        let runtime = self.command_runtime();
        let loaded = run_with_command_deadline(runtime, async {
            self.load_discovered_project_configs(
                project_paths,
                reselect,
                fresh_budgets,
            )
            .await
        })
        .await?;
        let LoadedProjectConfigs {
            configs: project_configs,
            discovered_paths: project_paths,
            virtual_roots,
            root_index,
            extension_graph: xt_graph,
            ..
        } = loaded;
        #[cfg(feature = "plugin-host")]
        let prepared = loaded.prepared;

        let mut env_loader = self.create_env_loader();
        if matches!(environment, LoadEnvironment::ReadOnly) {
            // Rooted at the workspace so a nested marker elsewhere cannot move
            // the environment boundary above it.
            env_loader = env_loader.without_commands(self.root_dir.clone());
        }

        tracing::trace!(
            inherit_env_vars = self.inherit_env_vars,
            root_dir = ?self.root_dir,
            "extacting_project_data",
        );

        let extractor = ProjectDataExtractor::new(
            self.sys(),
            &self.root_dir,
            &mut env_loader,
            self.inherit_env_vars,
            self.workspace_configuration(),
        );
        let mut extractor =
            if matches!(environment, LoadEnvironment::DefinitionsOnly) {
                extractor.definitions_only()
            } else {
                extractor
            };
        let discovered = crate::project_config_entry::DiscoveredLocations::new(
            project_paths,
            virtual_roots,
        );
        let extractions =
            extractor.extract_all(&project_configs, &discovered, &xt_graph)?;

        tracing::trace!("extacted_project_data");

        // run validations
        ExtractedDataValidator::new(false).validate(&extractions)?;

        #[cfg(test)]
        #[cfg(feature = "plugin-host")]
        if let Some(runtime) = &self.plugin_discovery {
            runtime.run_commit_checkpoint_for_test();
        }

        // Publication waits for every validation above. A rejected or
        // read-only pass drops `prepared`, which discards its records.
        #[cfg(feature = "plugin-host")]
        let retained = match (prepared, publication) {
            (Some(prepared), PublicationMode::Publish) => {
                Some(prepared.commit().await?.retained)
            }
            _ => None,
        };
        #[cfg(not(feature = "plugin-host"))]
        {
            let _ = publication;
        }

        Ok(LoadedContext::new(
            env_loader,
            self,
            extractions,
            root_index,
            #[cfg(feature = "plugin-host")]
            retained,
        ))
    }

    #[allow(clippy::result_large_err)]
    pub(crate) async fn discover_project_paths(
        &self,
    ) -> Result<DiscoveredProjectPaths, ContextError> {
        let walker = project_walker(self.canonical_cache_dir());
        self.discover_project_paths_with(&walker).await
    }

    #[cfg(feature = "plugin-host")]
    fn set_external_markers(
        &self,
        markers: Vec<omni_plugin_configurations::MarkerDeclaration>,
    ) {
        self.external_markers.set(markers);
    }

    #[cfg(feature = "plugin-host")]
    fn external_markers(
        &self,
    ) -> Vec<omni_plugin_configurations::MarkerDeclaration> {
        self.external_markers.get()
    }

    /// The default walk's marker selection, for revalidation.
    pub(crate) fn default_marker_reselect(&self) -> MarkerReselectArg {
        #[cfg(feature = "plugin-host")]
        {
            self.marker_reselect_inner(project_walker(
                self.canonical_cache_dir(),
            ))
        }
        #[cfg(not(feature = "plugin-host"))]
        {
            ()
        }
    }

    /// Re-runs the classification walk's marker selection for revalidation,
    /// with the same walker the classification used, so both agree.
    #[cfg(feature = "plugin-host")]
    pub(crate) fn marker_reselect_inner<W>(
        &self,
        walker: W,
    ) -> crate::plugin_discovery::MarkerReselect
    where
        W: DirWalker + Clone + Send + Sync + 'static,
    {
        let root_dir = self.root_dir().to_path_buf();
        let projects = self.workspace.projects.clone().normalize();
        #[allow(unused_mut)]
        let mut markers = builtin_marker_declarations(&self.workspace.plugins);
        markers.extend(self.external_markers());
        let cache_dir = self.canonical_cache_dir();
        let sys = self.sys.clone();
        std::sync::Arc::new(move || {
            let root_dir = root_dir.clone();
            let include = projects.include.clone();
            let exclude = projects.exclude.clone();
            let markers = markers.clone();
            let cache_dir = cache_dir.clone();
            let sys = sys.clone();
            let walker = walker.clone();
            Box::pin(async move {
                let mut discovered =
                    ProjectDiscovery::new(&root_dir, &include, &exclude)
                        .with_markers(&markers)
                        .discover_with_markers(&walker)
                        .await?;
                retain_outside_cache(&sys, &cache_dir, &mut discovered);
                selected_marker_paths(&root_dir, &discovered.marker_hits)
            })
        })
    }

    /// The one discovery path shared by every `Context` entry point.
    #[allow(clippy::result_large_err)]
    async fn discover_project_paths_with<TDirWalker: DirWalker>(
        &self,
        walker: &TDirWalker,
    ) -> Result<DiscoveredProjectPaths, ContextError> {
        #[cfg(test)]
        walk_count::increment();
        let projects = self.workspace.projects.clone().normalize();
        #[allow(unused_mut)]
        let mut markers = builtin_marker_declarations(&self.workspace.plugins);
        #[cfg(feature = "plugin-host")]
        if let Some(runtime) = &self.plugin_discovery
            && runtime.has_external_source()
        {
            let external = self.external_plugin_registrations(runtime).await?;
            self.set_external_markers(
                external
                    .iter()
                    .flat_map(|item| {
                        item.registration
                            .manifest()
                            .modules
                            .project_discovery
                            .as_ref()
                            .into_iter()
                            .flat_map(|module| {
                                module
                                    .discovery
                                    .as_ref()
                                    .into_iter()
                                    .flat_map(|discovery| {
                                        discovery.markers.iter().map(|marker| {
                                            omni_plugin_configurations::MarkerDeclaration::new(
                                                item.registration.effective_id(),
                                                marker,
                                                omni_plugin_configurations::MarkerKind::Project,
                                            )
                                        })
                                    })
                            })
                    })
                    .collect(),
            );
            markers.extend(self.external_markers());
        }
        let mut discovered = ProjectDiscovery::new(
            self.root_dir(),
            &projects.include,
            &projects.exclude,
        )
        .with_markers(&markers)
        .discover_with_markers(walker)
        .await?;

        // A caller-supplied walker may not exclude the cache directory.
        retain_outside_cache(
            &self.sys,
            &self.canonical_cache_dir(),
            &mut discovered,
        );
        Ok(discovered)
    }

    /// Test-only access to the finalized projects so the parity test can pin
    /// the normalized config and task cache without a second walk.
    #[cfg(all(test, feature = "plugin-host"))]
    #[allow(clippy::result_large_err)]
    pub(crate) async fn finalized_projects_for_parity(
        &self,
    ) -> Result<Vec<FinalizedProject>, ContextError> {
        let paths = self.discover_project_paths().await?;
        let mut loaded = self
            .load_discovered_project_configs(
                paths,
                self.default_marker_reselect(),
                false,
            )
            .await?;
        if let Some(prepared) = loaded.prepared.take() {
            prepared.commit().await?;
        }
        Ok(loaded.configs)
    }

    fn canonical_cache_dir(&self) -> PathBuf {
        self.sys
            .fs_canonicalize(&self.cache_dir)
            .unwrap_or_else(|_| self.cache_dir.clone())
    }

    #[allow(clippy::result_large_err)]
    #[cfg(feature = "plugin-host")]
    async fn external_plugin_registrations(
        &self,
        runtime: &crate::plugin_discovery::PluginDiscoveryRuntime,
    ) -> Result<Vec<omni_plugin_host::ExternalPluginRegistration>, ContextError>
    {
        if !self
            .workspace
            .plugins
            .iter()
            .any(|entry| entry.is_enabled() && !entry.is_builtin())
        {
            return Ok(Vec::new());
        }
        let Some(source) = runtime.external_source() else {
            return Err(
                crate::context::ContextErrorInner::PluginRuntimeUnavailable {
                    message:
                        "an enabled external plugin has no attached loader"
                            .to_owned(),
                }
                .into(),
            );
        };
        let sources_dir = self.sources_dir()?;
        let lockfile = self.omni_dir().join("sources").join("lock.json");
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(
                runtime
                    .config
                    .limits
                    .get(omni_plugin::LimitId::InferenceCommandDeadline)
                    .unwrap_or(30_000),
            );
        let cancellation = runtime.cancellation();
        source
            .registrations(
                &self.workspace,
                self.root_dir(),
                sources_dir,
                &lockfile,
                &cancellation,
                deadline,
            )
            .await
            .map_err(|error| {
                ContextError::from(ContextErrorInner::PluginDiscovery {
                    message: format!(
                        "external plugin load failed: {}",
                        error.message
                    ),
                    causes: vec![crate::plugin_discovery::DiscoveryCause {
                        code: error.code,
                        activation: None,
                        hook: None,
                        root: None,
                        path: None,
                        message: error.message,
                    }],
                })
            })
    }

    #[allow(clippy::result_large_err)]
    async fn load_discovered_project_configs(
        &self,
        project_paths: DiscoveredProjectPaths,
        reselect: MarkerReselectArg,
        fresh_budgets: bool,
    ) -> Result<LoadedProjectConfigs, ContextError> {
        #[cfg(not(feature = "plugin-host"))]
        let _ = (reselect, fresh_budgets);
        let discovered_paths = project_paths.explicit_files().to_vec();
        let marker_hits = project_paths.marker_hits().to_vec();
        #[cfg(feature = "plugin-host")]
        let bootstrap = self.plugin_discovery.as_ref().map(|runtime| {
            runtime.rebind_inference_cache_dir(&self.cache_dir);
            runtime.begin_load()
        });

        crate::project_discovery::validate_project_roots(
            &discovered_paths,
            &self.sys,
        )?;

        let enabled_activations =
            enabled_activation_ids(&self.workspace.plugins);
        #[cfg(feature = "plugin-host")]
        let declared_markers: Vec<String> =
            builtin_marker_declarations(&self.workspace.plugins)
                .into_iter()
                .chain(self.external_markers())
                .map(|declaration| declaration.marker)
                .collect();
        #[cfg(not(feature = "plugin-host"))]
        let declared_markers: Vec<String> = Vec::new();
        let raw = build_root_index(
            DiscoveredProjectPaths {
                explicit_files: discovered_paths.clone(),
                marker_hits,
            },
            self.root_dir(),
            &declared_markers,
            &self.sys,
        )?;

        #[cfg(feature = "plugin-host")]
        if let (Some(runtime), Some(bootstrap)) =
            (&self.plugin_discovery, &bootstrap)
        {
            runtime.capture_loaded_file(
                bootstrap,
                &self.workspace_source.0,
                &self.workspace_source.1,
            );
        }
        #[cfg(feature = "plugin-host")]
        let capture_runtime = self.plugin_discovery.clone();
        #[cfg(feature = "plugin-host")]
        let capture_bootstrap = bootstrap.clone();
        #[allow(unused_mut)]
        let mut loader =
            ProjectConfigLoader::<TSys>::new(&self.sys, self.root_dir());
        #[cfg(feature = "plugin-host")]
        if let (Some(runtime), Some(bootstrap)) =
            (capture_runtime, capture_bootstrap)
        {
            loader = loader.with_capture(std::sync::Arc::new(
                move |path: &std::path::Path, bytes: &[u8]| {
                    runtime.capture_loaded_file(&bootstrap, path, bytes);
                },
            ));
        }
        let loaded = loader.load_project_configs(&discovered_paths).await?;

        crate::project_discovery::validate_inference_allowlists(
            &loaded.projects,
            &discovered_paths,
            &enabled_activations,
        )?;
        let root_index = classify_roots(raw, &loaded.projects, &self.sys)?;
        let mut explicit_layers: std::collections::BTreeMap<
            omni_path_utils::ProjectRootId,
            Vec<omni_configurations::LoadedLayer>,
        > = std::collections::BTreeMap::new();
        for candidate in &root_index.roots {
            if candidate.kind != crate::project_discovery::RootKind::Extend {
                continue;
            }
            let Some(file) = &candidate.explicit_file else {
                continue;
            };
            let layers = loaded
                .raw_layers(file)
                .map_err(|error| {
                    crate::context::ContextErrorInner::Internal(format!(
                        "failed to read explicit layers for {}: {error}",
                        file.display()
                    ))
                })?
                .into_iter()
                .cloned()
                .collect();
            explicit_layers.insert(candidate.root.clone(), layers);
        }
        #[allow(unused_mut)]
        let LoadedProjects {
            mut projects,
            extension_graph,
        } = loaded;
        #[cfg(feature = "plugin-host")]
        let plugin_active = self.has_plugin_discovery()
            && !enabled_activation_ids(&self.workspace.plugins).is_empty();
        #[cfg(not(feature = "plugin-host"))]
        let plugin_active = false;
        #[cfg(feature = "plugin-host")]
        if plugin_active {
            reject_authored_root_prefix(
                &projects,
                &explicit_layers,
                self.root_dir(),
            )?;
        }
        #[allow(unused_mut)]
        let mut virtual_roots = Vec::new();
        #[cfg(feature = "plugin-host")]
        let mut prepared = None;
        #[cfg(feature = "plugin-host")]
        if let (Some(runtime), Some(bootstrap)) =
            (&self.plugin_discovery, &bootstrap)
        {
            let external = self.external_plugin_registrations(runtime).await?;
            self.set_external_markers(
                external
                    .iter()
                    .flat_map(|item| {
                        item.registration
                            .manifest()
                            .modules
                            .project_discovery
                            .as_ref()
                            .into_iter()
                            .flat_map(|module| {
                                module
                                    .discovery
                                    .as_ref()
                                    .into_iter()
                                    .flat_map(|discovery| {
                                        discovery.markers.iter().map(|marker| {
                                            omni_plugin_configurations::MarkerDeclaration::new(
                                                item.registration.effective_id(),
                                                marker,
                                                omni_plugin_configurations::MarkerKind::Project,
                                            )
                                        })
                                    })
                            })
                    })
                    .collect(),
            );
            let mut workspace_inputs =
                crate::plugin_discovery::workspace_load_inputs_with_external(
                    runtime,
                    Some(&self.workspace),
                    self.root_dir(),
                    &self.workspace_source.0,
                    &external,
                )?;
            workspace_inputs.reselect_markers = Some(reselect);
            let input_budget = fresh_budgets.then(|| {
                std::sync::Arc::new(omni_input_view::InputBudget::new(
                    workspace_inputs.input_limits.clone(),
                ))
            });
            let host_budget = fresh_budgets.then(|| runtime.new_budget());
            let mut discovered = runtime
                .inferred_projects(
                    self.root_dir(),
                    &root_index,
                    bootstrap,
                    &explicit_layers,
                    &workspace_inputs,
                    input_budget,
                    host_budget,
                )
                .await?;
            let discovered_projects = discovered.take_projects();
            prepared = Some(discovered);
            for project in discovered_projects {
                if project.file.is_none() {
                    // A fileless inferred project at a directory that also
                    // hosts an extendee is a separate project: keep it and
                    // register its virtual root even when the directory is
                    // already present.
                    if let Ok(root) = project.dir.path() {
                        let root = root.to_path_buf();
                        if !virtual_roots.contains(&root) {
                            virtual_roots.push(root);
                        }
                    }
                    projects.push(project);
                    continue;
                }
                // An explicit Extend result replaces the project selected by
                // the same config file, never an unrelated project at the same
                // directory.
                if let Some(existing) = projects.iter_mut().find(|existing| {
                    existing.file.is_some() && existing.file == project.file
                }) {
                    *existing = project;
                } else {
                    projects.push(project);
                }
            }
        }

        #[cfg(feature = "plugin-host")]
        if plugin_active {
            let discovered_locations =
                crate::project_config_entry::DiscoveredLocations::new(
                    discovered_paths.clone(),
                    virtual_roots.clone(),
                );
            resolve_plugin_root_dependencies(
                &mut projects,
                self.root_dir(),
                &discovered_locations,
            )?;
        }
        #[cfg(not(feature = "plugin-host"))]
        let _ = plugin_active;

        Ok(LoadedProjectConfigs {
            configs: projects,
            discovered_paths,
            virtual_roots,
            root_index,
            extension_graph,
            #[cfg(feature = "plugin-host")]
            prepared,
        })
    }

    pub fn create_env_loader(&self) -> EnvLoader<TSys> {
        EnvLoader::new(
            self.sys.clone(),
            PathBuf::from(&self.env_root_dir_marker),
            self.env_files().to_vec(),
        )
        .with_working_dir(self.working_dir.clone())
    }

    pub fn create_cache_store(&self) -> HybridTaskExecutionCacheStore {
        let remote_config = if let Some(rc) = &self.remote_cache {
            RemoteConfig::new_enabled(EnabledRemoteConfig::from_configuration(
                rc,
                &self.workspace_configuration().remote_cache,
            ))
        } else {
            RemoteConfig::new_disabled()
        };

        HybridTaskExecutionCacheStore::new(
            self.cache_dir(),
            self.root_dir.clone(),
            remote_config,
        )
    }

    pub fn create_remote_cache_client(&self) -> impl RemoteCacheClient {
        DefaultRemoteCacheClient::default()
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone()
    }

    pub fn cache_directory_source(&self) -> &CacheDirectorySource {
        &self.cache_source
    }

    /// Load definitions without environment evaluation, or read environment
    /// values for hashing with command substitution forbidden.
    #[allow(clippy::result_large_err)]
    pub async fn into_loaded_for_cache_prune(
        self,
        needs_digests: bool,
    ) -> Result<LoadedContext<TSys>, ContextError> {
        let environment = if needs_digests {
            LoadEnvironment::ReadOnly
        } else {
            LoadEnvironment::DefinitionsOnly
        };
        let runtime = self.command_runtime();
        let project_paths = run_with_command_deadline(runtime, async {
            self.discover_project_paths().await
        })
        .await?;
        let reselect = self.default_marker_reselect();
        self.into_loaded_impl(
            project_paths,
            environment,
            PublicationMode::ReadOnly,
            reselect,
            false,
        )
        .await
    }

    /// Load project definitions without evaluating any environment, so no
    /// command substitution can run. Task environments are unavailable.
    #[allow(clippy::result_large_err)]
    pub async fn into_loaded_definitions_only(
        self,
    ) -> Result<LoadedContext<TSys>, ContextError> {
        let runtime = self.command_runtime();
        let project_paths = run_with_command_deadline(runtime, async {
            self.discover_project_paths().await
        })
        .await?;
        let reselect = self.default_marker_reselect();
        self.into_loaded_impl(
            project_paths,
            LoadEnvironment::DefinitionsOnly,
            PublicationMode::ReadOnly,
            reselect,
            false,
        )
        .await
    }

    /// Load definitions without evaluating environment values or command
    /// substitution, but keep the accepted plugin pass and publish its
    /// inference records like a normal load.
    #[allow(clippy::result_large_err)]
    pub async fn into_loaded_definitions_only_publishing(
        self,
    ) -> Result<LoadedContext<TSys>, ContextError> {
        let runtime = self.command_runtime();
        let project_paths = run_with_command_deadline(runtime, async {
            self.discover_project_paths().await
        })
        .await?;
        let reselect = self.default_marker_reselect();
        self.into_loaded_impl(
            project_paths,
            LoadEnvironment::DefinitionsOnly,
            PublicationMode::Publish,
            reselect,
            true,
        )
        .await
    }

    /// Other workspaces in the Git worktree family that may use this cache.
    /// Explicit cache paths could have been supplied in any sibling checkout.
    pub async fn load_cache_peer_workspaces(
        &self,
        needs_digests: bool,
    ) -> eyre::Result<Vec<LoadedContext<TSys>>> {
        use eyre::WrapErr as _;

        let Some(family) = omni_scm::discover_checkout_family(&self.root_dir)?
        else {
            if !matches!(self.cache_source, CacheDirectorySource::LocalDefault)
            {
                eyre::bail!(
                    "orphan and stale pruning with a custom cache directory requires a discoverable Git worktree"
                );
            }
            return Ok(Vec::new());
        };
        let relative = self.root_dir.strip_prefix(&family.checkout_root)?;
        let explicit =
            matches!(self.cache_source, CacheDirectorySource::Explicit);
        let mut peers = Vec::new();
        for checkout in family.roots {
            if checkout == family.checkout_root {
                continue;
            }
            let root = checkout.join(relative);
            let mut has_workspace = false;
            for name in
                omni_constants::config_file_names(constants::WORKSPACE_OMNI)
            {
                let file = root.join(name);
                if self.sys.fs_exists(&file)? {
                    if !self.sys.fs_is_file(&file)? {
                        eyre::bail!(
                            "not a workspace configuration file: {}",
                            file.display()
                        );
                    }
                    has_workspace = true;
                }
            }
            if !has_workspace {
                // Automatic sharing maps workspaces by relative path, so a
                // checkout without one does not use this cache. A configured
                // or explicit cache path can be reached from a workspace that
                // moved, which cannot be told apart from an unrelated branch.
                if matches!(
                    self.cache_source,
                    CacheDirectorySource::LocalDefault
                        | CacheDirectorySource::PrimaryDefault
                ) {
                    continue;
                }
                eyre::bail!(
                    "cannot tell whether the worktree {} uses this cache: it has no workspace at {}. Remove or update that worktree (for example with `git worktree remove`), or prune without a configured cache path",
                    checkout.display(),
                    relative.display()
                );
            }
            let root = self.sys.fs_canonicalize(&root)?;
            if !root.starts_with(&checkout) {
                eyre::bail!(
                    "peer workspace is outside its Git worktree: {}",
                    root.display()
                );
            }
            let layout =
                omni_scm::discover_checkout(&root)?.ok_or_else(|| {
                    eyre::eyre!(
                        "cannot discover Git worktree for {}",
                        root.display()
                    )
                })?;
            if layout.checkout_root != checkout {
                eyre::bail!(
                    "peer workspace belongs to a different Git checkout: {}",
                    root.display()
                );
            }
            let resolution = CacheResolutionState::new(
                &root,
                explicit.then(|| self.cache_dir()),
                &self.sys,
                |_| Ok(Some(layout)),
            );
            if resolution.resolve(&root, &self.sys)?.0 != self.cache_dir {
                continue;
            }
            let current = self.current_dir()?;
            let working_dir =
                Some(match current.strip_prefix(&self.root_dir) {
                    Ok(relative) => root.join(relative),
                    Err(_) => root.clone(),
                });
            let peer = Self::new_with_cache_resolution(
                self.sys.clone(),
                self.env.clone(),
                &root,
                self.inherit_env_vars,
                &self.env_root_dir_marker,
                self.override_env_files.clone(),
                &self.tracing_config,
                resolution,
                self.sources_explicit.clone(),
                working_dir,
            )
            .wrap_err_with(|| {
                format!("cannot configure peer workspace {}", root.display())
            })?
            .into_loaded_for_cache_prune(needs_digests)
            .await
            .wrap_err_with(|| {
                format!("cannot load peer workspace {}", root.display())
            })?;
            peers.push(peer);
        }
        Ok(peers)
    }

    /// The remote-source store root, resolved from `--sources-dir`, the
    /// worktree configuration, or the per-user default.
    /// Resolved on first use, not at construction: most commands never touch the
    /// store, and resolving reads the worktree files, discovers the checkout and
    /// asks the OS for the per-user directory.
    fn resolved_sources(
        &self,
    ) -> &Result<(PathBuf, SourcesDirectorySource), String> {
        self.sources.get_or_init(|| {
            SourcesResolutionState::new(
                &self.root_dir,
                self.sources_explicit.clone(),
                global_sources_dir(),
                &self.sys,
                omni_scm::discover_checkout,
            )
            .resolve(&self.root_dir, &self.sys)
            .map_err(|error| error.to_string())
        })
    }

    #[allow(clippy::result_large_err)]
    pub fn sources_dir(&self) -> Result<&Path, ContextError> {
        match self.resolved_sources() {
            Ok((path, _)) => Ok(path),
            Err(message) => {
                Err(ContextErrorInner::SourcesDirectory(message.clone()).into())
            }
        }
    }

    /// Where the store location came from, when it resolved.
    pub fn sources_directory_source(&self) -> Option<&SourcesDirectorySource> {
        self.resolved_sources()
            .as_ref()
            .ok()
            .map(|(_, source)| source)
    }

    pub fn scratch_dir(&self) -> PathBuf {
        self.root_dir.join(SCRATCH_DIR)
    }

    pub fn trace_dir(&self) -> PathBuf {
        self.root_dir.join(TRACE_DIR)
    }
}

#[allow(clippy::result_large_err)]
pub fn get_root_dir(sys: &impl ContextSys) -> Result<PathBuf, ContextError> {
    let current_dir = sys.env_current_dir()?;
    get_root_dir_from(sys, &current_dir)
}

/// Discover the nearest workspace in the supplied directory's ancestor chain.
#[allow(clippy::result_large_err)]
pub fn get_root_dir_from(
    sys: &impl ContextSys,
    start_dir: &Path,
) -> Result<PathBuf, ContextError> {
    for p in start_dir.ancestors() {
        let workspace_files = constants::SUPPORTED_EXTENSIONS
            .iter()
            .map(|ext| constants::WORKSPACE_OMNI.replace("{ext}", ext));

        for workspace_file in workspace_files {
            let f = p.join(workspace_file);
            if sys.fs_exists(&f)? && sys.fs_is_file(&f)? {
                return Ok(p.to_path_buf());
            }
        }
    }

    Err(ContextErrorInner::FailedToFindWorkspaceConfiguration.into())
}

#[allow(clippy::result_large_err)]
fn get_workspace_configuration(
    env: &str,
    root_dir: &Path,
    sys: &impl ContextSys,
) -> Result<(WorkspaceConfiguration, (PathBuf, Vec<u8>)), ContextError> {
    let workspace_files = constants::SUPPORTED_EXTENSIONS
        .iter()
        .map(|ext| constants::WORKSPACE_OMNI.replace("{ext}", ext));

    let mut ws_path = None;

    for workspace_file in workspace_files {
        let f = root_dir.join(workspace_file);
        if sys.fs_exists(&f)? && sys.fs_is_file(&f)? {
            ws_path = Some(f);
            break;
        }
    }

    let ws_path =
        ws_path.ok_or(ContextErrorInner::FailedToFindWorkspaceConfiguration)?;

    let captured: CapturedWorkspaceSource =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let selected = ws_path.clone();
    let captured_for_read = std::sync::Arc::clone(&captured);
    let capture: std::sync::Arc<ConfigReadCapture> =
        std::sync::Arc::new(move |path, bytes| {
            if path == selected {
                *captured_for_read
                    .lock()
                    .expect("workspace capture poisoned") =
                    Some((path.to_path_buf(), bytes.to_vec()));
            }
        });
    let reader = CaptureRead::new(sys, Some(capture.as_ref()));
    let mut w = WorkspaceConfiguration::load(ws_path.as_path(), &reader)
        .map_err(|e| {
            ContextErrorInner::FailedToLoadWorkspaceConfiguration(
                ws_path.clone(),
                e,
            )
        })?;
    let source = captured
        .lock()
        .expect("workspace capture poisoned")
        .take()
        .expect("workspace configuration was read through the capture");

    w.env.files.iter_mut().for_each(|x| {
        let string = x.to_string_lossy();
        if string.contains("{ENV}") {
            *x = string.replace("{ENV}", env).into();
        }
    });

    w.containment
        .fs_read_limits()
        .map_err(ContextErrorInner::Containment)?;

    Ok((w, source))
}

// Resolve the existing prefix even before setup creates the cache directory.
// This keeps its encryption-key identity stable across creation and filesystem
// aliases (for example /var on macOS), without lexically collapsing symlink/..
// components.
pub(crate) fn canonicalize_cache_dir(
    path: &Path,
    sys: &impl ContextSys,
) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        if component == std::path::Component::ParentDir {
            resolved.pop();
        } else {
            resolved.push(component);
            if let Ok(canonical) = sys.fs_canonicalize(&resolved) {
                resolved = canonical;
            }
        }
    }
    resolved
}

fn get_remote_cache_configuration_paths(cache_dir: &Path) -> Vec<PathBuf> {
    vec![
        cache_dir.join(constants::REMOTE_CACHE_OMNI.replace("{ext}", "enc")),
        cache_dir.join(constants::REMOTE_CACHE_OMNI.replace("{ext}", "yaml")),
    ]
}

#[allow(clippy::result_large_err)]
fn get_remote_cache_configuration(
    cache_dir: &Path,
    sys: &impl ContextSys,
) -> Result<Option<RemoteCacheConfiguration>, ContextError> {
    let mut rc_path = None;

    let files = get_remote_cache_configuration_paths(cache_dir);

    for f in &files {
        if sys.fs_exists(f)? && sys.fs_is_file(f)? {
            rc_path = Some(f);
            break;
        }
    }

    if rc_path.is_none() {
        tracing::debug!("No remote cache configuration found");
        return Ok(None);
    }

    let rc_path =
        rc_path.expect("RemoteConfiguration should exist at this point");

    let user = cache_dir.to_string_lossy();
    let rc = omni_setup::get_remote_caching_config(
        &user,
        rc_path.as_path(),
        rc_path.extension().is_some() && rc_path.extension().unwrap() == "enc",
        sys,
    )?;

    tracing::debug!("Remote caching is enabled");

    Ok(Some(rc))
}

struct LoadedProjectConfigs {
    configs: Vec<FinalizedProject>,
    discovered_paths: Vec<PathBuf>,
    virtual_roots: Vec<PathBuf>,
    root_index: RootIndex,
    extension_graph: ExtensionGraph<LoadedLayer>,
    /// The accepted plugin pass, unpublished. Absent without the plugin host.
    #[cfg(feature = "plugin-host")]
    prepared: Option<crate::plugin_discovery::PreparedDiscovery>,
}

/// Reject authored `@root/` project names and dependency entries on a
/// plugin-enabled pass. Host-generated root references are added later, so any
/// prefix here is authored configuration that would collide with them.
#[cfg(feature = "plugin-host")]
#[allow(clippy::result_large_err)]
fn reject_authored_root_prefix(
    projects: &[FinalizedProject],
    explicit_layers: &BTreeMap<
        omni_path_utils::ProjectRootId,
        Vec<LoadedLayer>,
    >,
    root_dir: &Path,
) -> Result<(), ContextError> {
    for project in projects {
        let root = project
            .dir
            .path()
            .ok()
            .and_then(|path| {
                omni_path_utils::WorkspacePath::from_os_path(root_dir, path)
                    .ok()
            })
            .map(|path| path.as_str().to_owned());
        if project.config.name.starts_with("@root/") {
            return Err(crate::context::ContextErrorInner::PluginComposition {
                activation: None,
                root: root.clone(),
                message: format!(
                    "project name `{}` uses the reserved `@root/` prefix",
                    project.config.name
                ),
            }
            .into());
        }
        for dependency in project.config.dependencies.to_vec_inner() {
            if dependency.starts_with("@root/") {
                return Err(crate::context::ContextErrorInner::PluginComposition {
                    activation: None,
                    root: root.clone(),
                    message: format!(
                        "project `{}` declares the reserved root reference `{dependency}`",
                        project.config.name
                    ),
                }
                .into());
            }
        }
    }
    for layers in explicit_layers.values() {
        for layer in layers {
            if let config_utils::Presence::Value(dependencies) =
                &layer.layer().dependencies
            {
                for dependency in dependencies.to_vec_inner() {
                    if dependency.starts_with("@root/") {
                        return Err(
                            crate::context::ContextErrorInner::PluginComposition {
                                activation: None,
                                root: None,
                                message: format!(
                                    "an explicit layer declares the reserved root reference `{dependency}`"
                                ),
                            }
                            .into(),
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

/// Replace host-generated `@root/<path>` project dependencies with final
/// project names, after explicit and inferred projects have been merged. Base
/// templates are not runnable and are not targets.
#[cfg(feature = "plugin-host")]
#[allow(clippy::result_large_err)]
fn resolve_plugin_root_dependencies(
    projects: &mut [FinalizedProject],
    root_dir: &Path,
    discovered: &crate::project_config_entry::DiscoveredLocations,
) -> Result<(), ContextError> {
    let mut by_root: BTreeMap<String, String> = BTreeMap::new();
    for project in projects.iter().filter(|project| {
        crate::project_config_entry::is_runnable_project(project, discovered)
    }) {
        let Ok(path) = project.dir.path() else {
            continue;
        };
        let Ok(root) =
            omni_path_utils::WorkspacePath::from_os_path(root_dir, path)
        else {
            continue;
        };
        let key = root.as_str().to_owned();
        if let Some(existing) = by_root.get(&key) {
            if existing != &project.config.name {
                return Err(crate::context::ContextErrorInner::PluginComposition {
                    activation: None,
                    root: Some(key),
                    message: format!(
                        "project root has more than one runnable project (`{existing}` and `{}`); a root reference is ambiguous",
                        project.config.name
                    ),
                }
                .into());
            }
        } else {
            by_root.insert(key, project.config.name.clone());
        }
    }
    for project in projects.iter_mut().filter(|project| {
        crate::project_config_entry::is_runnable_project(project, discovered)
    }) {
        let dependencies = project.config.dependencies.to_vec_inner();
        if !dependencies
            .iter()
            .any(|dependency| dependency.starts_with("@root/"))
        {
            continue;
        }
        let root = project
            .dir
            .path()
            .ok()
            .and_then(|path| {
                omni_path_utils::WorkspacePath::from_os_path(root_dir, path)
                    .ok()
            })
            .map(|path| path.as_str().to_owned());
        let mut resolved = Vec::with_capacity(dependencies.len());
        for dependency in dependencies {
            if let Some(target) = dependency.strip_prefix("@root/") {
                let Some(name) = by_root.get(target) else {
                    return Err(crate::context::ContextErrorInner::PluginComposition {
                        activation: None,
                        root,
                        message: format!(
                            "project `{}` depends on root `{target}`, which has no final runnable project",
                            project.config.name
                        ),
                    }
                    .into());
                };
                resolved.push(name.clone());
            } else {
                resolved.push(dependency);
            }
        }
        project.config.dependencies = config_utils::ListConfig::value(
            resolved
                .into_iter()
                .map(config_utils::Replace::new)
                .collect(),
        );
    }
    Ok(())
}

fn enabled_activation_ids(
    entries: &[omni_configurations::PluginSourceConfiguration],
) -> BTreeSet<String> {
    entries
        .iter()
        .filter(|entry| entry.is_enabled())
        .filter_map(|entry| entry.effective_id().map(str::to_string))
        .collect()
}

omni_codes::prefixes!("workspace", "plugin_runtime");

#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(forward)]
pub struct ContextError(pub(crate) ContextErrorInner);

impl ContextError {
    pub fn kind(&self) -> ContextErrorKind {
        self.0.discriminant()
    }
}

impl<T: Into<ContextErrorInner>> From<T> for ContextError {
    fn from(value: T) -> Self {
        let repr = value.into();
        Self(repr)
    }
}

#[derive(
    Debug,
    thiserror::Error,
    EnumDiscriminants,
    EnumIs,
    omni_diagnostic::Diagnostic,
)]
#[strum_discriminants(
    name(ContextErrorKind),
    vis(pub),
    derive(strum::IntoStaticStr, strum::Display, strum::EnumIs)
)]
pub(crate) enum ContextErrorInner {
    /// Multiple selected explicit project files share a canonical root.
    ///
    /// Keep one selected `project.omni.*` file per directory. Files reached only
    /// through `extends` do not count as additional selected project files.
    #[error(
        "multiple selected project configuration files at the same canonical root: {conflicts:?}"
    )]
    #[diagnostic(
        code = "workspace.duplicate_project_files",
        hint = "keep one selected `project.omni.*` file per root; remove or rename the others, or exclude them with workspace `projects` patterns and reference shared bases through `extends`"
    )]
    DuplicateProjectFiles {
        #[diagnostic(detail)]
        conflicts: std::collections::BTreeMap<
            PathBuf,
            std::collections::BTreeSet<PathBuf>,
        >,
    },

    /// A project marker root cannot be represented as a workspace path.
    ///
    /// Explicit-only roots keep loading without an index entry; a root that
    /// requests a project candidate must have a stable `ProjectRootId`.
    #[error("project root is not representable as a workspace path: {path}", path = path.display())]
    #[diagnostic(
        code = "workspace.project_root_not_representable",
        hint = "rename the unsupported path component (for example non-UTF-8 or a backslash), exclude the root with workspace `projects` patterns, or disable the plugin that declares its marker"
    )]
    ProjectRootNotRepresentable {
        #[diagnostic(detail)]
        path: PathBuf,
    },

    /// An inference allowlist names an activation that is not enabled.
    #[error("inference allowlist names an unknown or disabled activation `{plugin}` in {path}", path = path.display())]
    #[diagnostic(
        code = "workspace.inference_plugin_not_enabled",
        hint = "use an enabled plugin's effective id in `inference.plugins`, or remove the entry from {path:?}"
    )]
    InferencePluginNotEnabled {
        #[diagnostic(detail)]
        path: PathBuf,
        plugin: String,
    },

    /// An internal discovery invariant was violated.
    #[error("internal project discovery error: {0}")]
    #[diagnostic(skip)]
    Internal(String),

    /// A plugin discovery pass failed. `causes` carries the input-view
    /// failures recorded during the pass (code, activation, hook, root, path).
    #[cfg(feature = "plugin-host")]
    #[error("plugin discovery failed: {message}")]
    #[diagnostic(
        code = "workspace.plugin_discovery",
        hint = "inspect the plugin's activation, hook output and captured inputs"
    )]
    PluginDiscovery {
        message: String,
        #[diagnostic(detail)]
        causes: Vec<crate::plugin_discovery::DiscoveryCause>,
    },

    /// Plugin activation ids, bindings, slots or ownership are inconsistent.
    #[cfg(feature = "plugin-host")]
    #[error("plugin binding failed: {message}")]
    #[diagnostic(
        code = "workspace.plugin_binding",
        hint = "check the enabled plugin ids, `dependency_bindings`, declared slot producers and package-system ownership"
    )]
    PluginBinding { message: String },

    /// A plugin manifest's module, protocol or feature requirements do not match.
    #[cfg(feature = "plugin-host")]
    #[error("plugin module is incompatible: {message}")]
    #[diagnostic(
        code = "workspace.plugin_incompatible_module",
        hint = "check the manifest `protocol`, module `api`, `requires_features` and declared hooks against the build"
    )]
    PluginIncompatibleModule { message: String },

    /// A workspace-selected apply file failed to load or normalize.
    #[cfg(feature = "plugin-host")]
    #[error("plugin apply failed for root `{root}`: {message}")]
    #[diagnostic(
        code = "workspace.plugin_apply",
        hint = "check the `apply` files selected for this plugin in the workspace configuration"
    )]
    PluginApply { root: String, message: String },

    /// A workspace-selected activation default is outside the supported surface.
    #[cfg(feature = "plugin-host")]
    #[error("invalid defaults for plugin `{activation}`: {message}")]
    #[diagnostic(
        code = "workspace.invalid_plugin_defaults",
        hint = "use only the supported `defaults.tasks.cache` surface in the workspace configuration"
    )]
    InvalidPluginDefaults { activation: String, message: String },

    /// Plugin composition inputs are inconsistent (for example an entry with
    /// `defaults` or `apply` and no effective `id`).
    #[cfg(feature = "plugin-host")]
    #[error("plugin composition failed: {message}")]
    #[diagnostic(
        code = "workspace.plugin_composition",
        hint = "give the plugin entry an explicit `id`, or fix the composed project"
    )]
    PluginComposition {
        activation: Option<String>,
        root: Option<String>,
        message: String,
    },

    /// An enabled plugin needs a cargo feature this build does not enable.
    #[error(transparent)]
    #[diagnostic(delegate)]
    UnsupportedPluginFeature(
        #[from] omni_plugin_configurations::UnsupportedPluginFeature,
    ),

    /// An enabled external plugin has no attached runtime loader.
    #[cfg(feature = "plugin-host")]
    #[error("external plugin loading is unavailable: {message}")]
    #[diagnostic(
        code = "plugin_runtime.loader_unavailable",
        hint = "use a production entrypoint that attaches the Wasm loader, or disable the external plugin"
    )]
    PluginRuntimeUnavailable { message: String },

    /// A host-owned input-view failure (view open, bootstrap replay or
    /// revalidation). The `input_view.*` code and its hint are kept.
    #[cfg(feature = "plugin-host")]
    #[error(transparent)]
    #[diagnostic(delegate)]
    InputView(#[from] omni_input_view::InputError),

    /// Captured discovery inputs changed during a pass.
    #[cfg(feature = "plugin-host")]
    #[error("inputs changed during the discovery pass after {attempts} attempt(s) ({} listed, {remainder} more)", changes.len())]
    #[diagnostic(
        code = "workspace.inputs_changed",
        hint = "retry the command; the pass was rejected rather than accepting an inconsistent graph"
    )]
    InputsChanged {
        #[diagnostic(detail)]
        changes: Vec<PathBuf>,
        remainder: u64,
        attempts: u32,
    },

    /// The plugin discovery pass was cancelled before it published.
    #[cfg(feature = "plugin-host")]
    #[error("plugin discovery was cancelled")]
    #[diagnostic(
        code = "workspace.plugin_discovery_cancelled",
        hint = "the command was cancelled; nothing was published"
    )]
    PluginDiscoveryCancelled,

    /// The cache directory configuration is invalid or unsafe.
    #[error("{0}")]
    #[diagnostic(
        code = "workspace.invalid_cache_directory",
        hint = "use one worktree configuration file and a dedicated nonempty literal cache path that neither equals nor contains a workspace"
    )]
    CacheDirectory(String),

    /// The remote-source store directory configuration is invalid or unsafe.
    #[error("{0}")]
    #[diagnostic(
        code = "workspace.invalid_sources_directory",
        hint = "use one worktree configuration file and a dedicated nonempty literal sources path that neither equals nor contains a workspace"
    )]
    SourcesDirectory(String),

    /// The `containment` block of the workspace configuration is invalid.
    ///
    /// A limit is `0`, above its host ceiling, or `max_file_bytes` is above
    /// `max_total_bytes`. The configuration parser reports only the key path, so
    /// the bounds are checked after the parse and this names the key and bound.
    #[error("invalid `containment` configuration")]
    #[diagnostic(
        code = "workspace.invalid_containment",
        hint = "set each `containment.limits.fs.read` value between 1 and its host ceiling, and keep `max_file_bytes` at or below `max_total_bytes`"
    )]
    Containment(#[source] omni_configurations::LimitsError),

    /// The worktree configuration file could not be loaded.
    #[error("failed to load worktree configuration: '{0}'")]
    #[diagnostic(
        code = "workspace.worktree_config_load_failed",
        hint = "fix the syntax or schema errors in {0:?}, or remove the file"
    )]
    WorktreeConfiguration(
        #[diagnostic(detail = "path")] PathBuf,
        #[source] LoadConfigError,
    ),

    #[error(transparent)]
    #[diagnostic(skip)]
    Io(#[from] std::io::Error),

    /// No workspace configuration was found.
    ///
    /// Omni looks for a `workspace.omni.*` file in the current directory and
    /// each of its ancestors.
    #[error("failed to find workspace configuration")]
    #[diagnostic(
        code = "workspace.not_found",
        hint = "run omni inside a workspace, or create a `workspace.omni.yaml` at the workspace root"
    )]
    FailedToFindWorkspaceConfiguration,

    /// The workspace configuration file could not be loaded.
    #[error("failed to load workspace configuration: '{0}'")]
    #[diagnostic(
        code = "workspace.config_load_failed",
        hint = "fix the syntax or schema errors in {0:?}"
    )]
    FailedToLoadWorkspaceConfiguration(
        #[diagnostic(detail = "path")] PathBuf,
        #[source] LoadConfigError,
    ),

    #[error(transparent)]
    #[diagnostic(delegate)]
    ProjectLoader(#[from] ProjectConfigLoaderError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    ProjectDataExtractor(#[from] ProjectDataExtractorError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    ProjectDiscovery(#[from] ProjectDiscoveryError),

    #[error(transparent)]
    #[diagnostic(skip)]
    Glob(#[from] globset::Error),

    #[error(transparent)]
    #[diagnostic(delegate)]
    EnvLoader(#[from] EnvLoaderError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    ExtensionGraph(#[from] ExtensionGraphError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    TaskExtension(#[from] TaskExtensionError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    ValidationError(#[from] ExtractedDataValidationErrors),

    #[error(transparent)]
    #[diagnostic(delegate)]
    OmniSetup(#[from] omni_setup::GetRemoteCachingConfigError),
}

#[cfg(test)]
mod walk_count {
    use std::cell::Cell;

    thread_local! {
        static CALLS: Cell<usize> = const { Cell::new(0) };
    }

    pub fn increment() {
        CALLS.with(|calls| calls.set(calls.get() + 1));
    }

    pub fn reset() {
        CALLS.with(|calls| calls.set(0));
    }

    pub fn take() -> usize {
        CALLS.with(|calls| calls.replace(0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fixture::*;
    use system_traits::*;

    fn ctx<TSys: ContextSys + 'static>(
        env: &str,
        root_dir: &Path,
        sys: TSys,
    ) -> Context<TSys> {
        Context::new(
            sys,
            env,
            root_dir,
            false,
            "workspace.omni.yaml",
            Some(vec![
                PathBuf::from(".env"),
                ".env.local".into(),
                ".env.{ENV}".into(),
                ".env.{ENV}.local".into(),
            ]),
            &TracingConfig::default(),
        )
        .expect("Can't create context")
    }

    #[tokio::test]
    async fn explicit_working_dir_survives_reload_and_loading() {
        let (tmp, sys) = default_fixture();
        let cwd_before = std::env::current_dir().unwrap();
        let dir =
            std::fs::canonicalize(tmp.path().join("nested/project-1")).unwrap();
        let context = Context::new_with_working_dir(
            sys.clone(),
            "testing",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            Some(vec![".env".into(), ".env.local".into()]),
            &TracingConfig::disabled(),
            Some("request-cache".into()),
            Some(dir.clone()),
        )
        .unwrap();
        assert_eq!(
            get_root_dir_from(&sys, &dir).unwrap(),
            std::fs::canonicalize(tmp.path()).unwrap()
        );
        assert_eq!(context.current_dir().unwrap(), dir);
        assert_eq!(context.cache_dir(), dir.join("request-cache"));
        let reloaded = context.reload().unwrap();
        assert_eq!(reloaded.current_dir().unwrap(), dir);
        assert_eq!(reloaded.cache_dir(), context.cache_dir());
        let env = reloaded
            .create_env_loader()
            .get(&Default::default())
            .unwrap();
        assert_eq!(env["SHARED_ENV"], "root-local-nested-local-project-local");
        let loaded = reloaded.into_loaded().await.unwrap();
        assert_eq!(loaded.current_dir().unwrap(), dir);
        assert_eq!(std::env::current_dir().unwrap(), cwd_before);
    }

    #[cfg(feature = "plugin-host")]
    #[test]
    fn plugin_discovery_details_carry_the_structured_input_cause() {
        use omni_diagnostic::Diagnostic as _;
        let error = ContextErrorInner::PluginDiscovery {
            message: "read denied".into(),
            causes: vec![crate::plugin_discovery::DiscoveryCause {
                code: "input_view.denied".into(),
                activation: Some("@omni/javascript".into()),
                hook: Some("infer-projects"),
                root: Some("solo".into()),
                path: Some("secret/key".into()),
                message: "outside the input scope".into(),
            }],
        };
        let details = error.details().expect("causes are details");
        let cause = &details["causes"][0];
        assert_eq!(cause["code"], "input_view.denied");
        assert_eq!(cause["path"], "secret/key");
        assert_eq!(cause["activation"], "@omni/javascript");
        assert_eq!(cause["root"], "solo");
    }

    #[test]
    fn an_invalid_worktree_file_only_fails_commands_that_use_the_store() {
        let (tmp, sys) = default_fixture();
        let root = tmp.path();
        std::fs::write(
            root.join("worktree.omni.yaml"),
            "sources: {dir: '~/s'}",
        )
        .unwrap();

        // With an explicit cache directory the context still loads (RFC 0017:
        // explicit overrides bypass worktree configuration errors) ...
        let explicit = Context::new_with_cache_dir(
            sys,
            "testing",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
            Some(root.join("fixed")),
        )
        .expect("the context loads");
        // ... and only asking for the store location reports the problem.
        let error = explicit.sources_dir().expect_err("invalid sources.dir");
        assert!(error.to_string().contains("sources.dir"), "{error}");

        // An explicit sources directory resolves it and bypasses the file.
        let fixed = explicit
            .with_sources_dir(Some(root.join("store")))
            .expect("explicit override");
        assert!(fixed.sources_dir().unwrap().ends_with("store"));
    }

    #[tokio::test]
    async fn reload_tracks_worktree_file_lifecycle_and_remote_cache_location() {
        let (tmp, sys) = default_fixture();
        let root = tmp.path();
        let original = ctx("testing", root, sys.clone());
        let fingerprint = original.config_fingerprint();
        let policy = root.join("worktree.omni.yaml");
        std::fs::write(&policy, "cache: {dir: shared}").unwrap();
        assert_ne!(fingerprint, original.config_fingerprint());
        let changed = original.reload().unwrap();
        assert_eq!(
            changed.cache_dir(),
            std::fs::canonicalize(root).unwrap().join("shared")
        );
        assert_ne!(original.cache_dir(), changed.cache_dir());
        assert!(
            changed
                .remote_cache_configuration_paths()
                .iter()
                .all(|path| path.starts_with(changed.cache_dir()))
        );
        std::fs::create_dir_all(changed.cache_dir()).unwrap();
        std::fs::write(changed.cache_dir().join("remote-cache.omni.yaml"),
            "api_key: fixture-key\napi_base_url: http://localhost\ntenant_code: tenant\norganization_code: org\nworkspace_code: workspace\n").unwrap();
        let with_remote = changed.reload().unwrap();
        assert_eq!(
            with_remote.remote_cache_configuration().unwrap().api_key,
            "fixture-key"
        );
        std::fs::write(&policy, "cache: {dir: other-cache}").unwrap();
        assert!(
            with_remote
                .reload()
                .unwrap()
                .remote_cache_configuration()
                .is_none()
        );
        std::fs::write(root.join("worktree.omni.json"), "{}").unwrap();
        assert!(changed.reload().is_err());
        std::fs::remove_file(root.join("worktree.omni.json")).unwrap();
        for contents in ["cache: null", "cache: {dir: null}"] {
            std::fs::write(&policy, contents).unwrap();
            let inherited = with_remote.reload().unwrap();
            assert_eq!(inherited.cache_dir(), original.cache_dir());
            assert!(inherited.remote_cache_configuration().is_none());
        }
        std::fs::remove_file(&policy).unwrap();
        assert_eq!(changed.reload().unwrap().cache_dir(), original.cache_dir());

        let explicit = Context::new_with_cache_dir(
            sys,
            "testing",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
            Some(root.join("fixed")),
        )
        .unwrap()
        .with_sources_dir(Some(root.join("fixed-sources")))
        .unwrap();
        let fingerprint = explicit.config_fingerprint();
        std::fs::write(&policy, "invalid: true").unwrap();
        assert_eq!(fingerprint, explicit.config_fingerprint());
        assert_eq!(
            explicit.reload().unwrap().cache_dir(),
            explicit.cache_dir()
        );
    }

    #[tokio::test]
    async fn cache_identity_is_stable_before_and_after_directory_creation() {
        let (tmp, sys) = default_fixture();
        let cache = tmp.path().join("new/cache");
        let first = Context::new_with_cache_dir(
            sys.clone(),
            "testing",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
            Some(cache.clone()),
        )
        .unwrap();
        std::fs::create_dir_all(&cache).unwrap();
        let second = first.reload().unwrap();
        assert_eq!(
            first.cache_dir().as_os_str(),
            second.cache_dir().as_os_str()
        );
    }

    #[cfg(unix)]
    #[test]
    fn missing_cache_directory_resolves_existing_filesystem_aliases() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("target");
        let alias = temp.path().join("alias");
        std::fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, &alias).unwrap();
        let before =
            canonicalize_cache_dir(&alias.join("new/cache"), &real_sys());
        std::fs::create_dir_all(target.join("new/cache")).unwrap();
        let after =
            canonicalize_cache_dir(&alias.join("new/cache"), &real_sys());
        assert_eq!(before.as_os_str(), after.as_os_str());
        assert_eq!(
            before,
            std::fs::canonicalize(target.join("new/cache")).unwrap()
        );
    }

    #[tokio::test]
    async fn custom_cache_is_excluded_from_project_discovery() {
        let (tmp, sys) = default_fixture();
        let cache = tmp.path().join("nested/custom-cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("project.omni.yaml"), "invalid: [yaml")
            .unwrap();
        std::fs::write(cache.join("project.omni.json"), "invalid").unwrap();
        let mut context = ctx("testing", tmp.path(), sys);
        context.cache_dir = std::fs::canonicalize(cache).unwrap();
        let loaded = context.clone().into_loaded().await.unwrap();
        assert_eq!(loaded.projects().len(), 3);
        let walker = dir_walker::impls::IgnoreRealDirWalker::new_with_config(
            dir_walker::impls::IgnoreRealDirWalkerConfig::builder()
                .standard_filters(false)
                .build(),
        );
        let loaded = context.into_loaded_with_walker(&walker).await.unwrap();
        assert_eq!(loaded.projects().len(), 3);
    }

    #[tokio::test]
    async fn duplicate_selected_files_fail_before_loading_for_both_walkers() {
        use omni_diagnostic::Diagnostic as _;

        let (tmp, sys) = default_fixture();
        let dir = tmp.path().join("nested/project-1");
        std::fs::write(dir.join("project.omni.json"), "invalid json").unwrap();
        let context = ctx("testing", tmp.path(), sys);
        let error = context.clone().into_loaded().await.unwrap_err();
        assert_eq!(error.code(), "workspace.duplicate_project_files");
        let walker = dir_walker::impls::IgnoreRealDirWalker::new_with_config(
            dir_walker::impls::IgnoreRealDirWalkerConfig::builder()
                .standard_filters(false)
                .build(),
        );
        let error = context.into_loaded_with_walker(&walker).await.unwrap_err();
        assert_eq!(error.code(), "workspace.duplicate_project_files");
    }

    #[tokio::test]
    async fn ignored_excluded_and_unselected_files_do_not_count() {
        let (tmp, sys) = default_fixture();
        let dir = tmp.path().join("nested/project-1");
        for name in
            ["project.omni.json", "project.omni.toml", "project.omni.yml"]
        {
            std::fs::write(dir.join(name), "invalid").unwrap();
        }
        // These ecosystem markers must not count either.
        for name in ["package.json", "Cargo.toml"] {
            std::fs::write(dir.join(name), "invalid").unwrap();
        }
        std::fs::write(
            tmp.path().join(".omniignore"),
            "**/project.omni.json\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects:\n  include: ['nested/**/*.yaml', 'nested/**/*.json', 'nested/**/*.toml']\n  exclude: ['**/project.omni.toml']\n",
        ).unwrap();
        let loaded =
            ctx("testing", tmp.path(), sys).into_loaded().await.unwrap();
        // The default fixture also loads two shared bases through `extends`.
        assert_eq!(loaded.projects().len(), 3);
    }

    #[tokio::test]
    async fn extends_only_files_at_the_same_root_remain_valid() {
        let (tmp, sys) = default_fixture();
        let dir = tmp.path().join("nested/project-1");
        std::fs::write(
            dir.join("project.omni.yml"),
            "name: shared-base\nbase: true\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("project.omni.yaml"),
            "name: project-1\nextends: project.omni.yml\n",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("workspace.omni.yaml"),
            "projects: ['nested/**/project.omni.yaml']\n",
        )
        .unwrap();
        let loaded =
            ctx("testing", tmp.path(), sys).into_loaded().await.unwrap();
        assert_eq!(loaded.projects().len(), 3);
    }

    #[tokio::test]
    async fn test_load_projects() {
        let (tmp, sys) = default_fixture();

        let loaded = ctx("testing", tmp.path(), sys)
            .into_loaded()
            .await
            .expect("can't load projects");

        let projects = loaded.projects();

        assert_eq!(projects.len(), 3, "Should be 3 projects");

        let project_1 = projects.iter().find(|p| p.name == "project-1");

        assert!(project_1.is_some(), "Can't find project-1");

        let project_2 = projects.iter().find(|p| p.name == "project-2");

        assert!(project_2.is_some(), "Can't find project-2");

        let project_3 = projects.iter().find(|p| p.name == "project-3");

        assert!(project_3.is_some(), "Can't find project-3");
    }

    #[tokio::test]
    async fn cache_enablement_files_use_separate_project_and_task_names() {
        let tmp = tmp();
        let root = tmp.path();
        std::fs::write(
            root.join("workspace.omni.yaml"),
            "projects: ['**/project.omni.yaml']\n",
        )
        .unwrap();
        let first = root.join("first/project.omni.yaml");
        let second = root.join("second/project.omni.yaml");
        for (file, config) in [
            (
                &first,
                "name: a\ncache:\n  enabled: true\ntasks:\n  'b\\#c':\n    exec: echo\n",
            ),
            (
                &second,
                "name: 'a#b'\ncache:\n  enabled: false\ntasks:\n  c:\n    exec: echo\n",
            ),
        ] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, config).unwrap();
        }

        // Discovery canonicalizes paths; a temp directory can use a short
        // path alias on Windows.
        let first = first.canonicalize().unwrap();
        let second = second.canonicalize().unwrap();
        let loaded = ctx("testing", root, real_sys())
            .into_loaded()
            .await
            .unwrap();
        assert_eq!(
            loaded.cache_enabled_file("a", r"b\#c"),
            Some(first.as_path())
        );
        assert_eq!(
            loaded.cache_enabled_file("a#b", "c"),
            Some(second.as_path())
        );

        std::fs::write(&second, "name: 'a#b'\ntasks:\n  c:\n    exec: echo\n")
            .unwrap();
        let loaded = ctx("testing", root, real_sys())
            .into_loaded()
            .await
            .unwrap();
        assert_eq!(
            loaded.cache_enabled_file("a", r"b\#c"),
            Some(first.as_path())
        );
        assert_eq!(loaded.cache_enabled_file("a#b", "c"), None);
    }

    #[tokio::test]
    async fn test_extractor_resolves_output_logs_project_to_task() {
        use omni_task_output_logs::LogsDisplay;

        let (tmp, sys) = default_fixture();

        let loaded = ctx("testing", tmp.path(), sys)
            .into_loaded()
            .await
            .expect("can't load projects");

        // Task-level `new: all` overrides the project-level `failed`; the
        // `cached` facet inherits the project-level `failed`.
        let run = loaded
            .get_output_logs("project-1", "run")
            .expect("run should have resolved output_logs");
        assert_eq!(
            run.normalized(),
            (Some(LogsDisplay::All), Some(LogsDisplay::Failed))
        );

        // A task with no override inherits the project-level `failed` for both
        // facets.
        let build = loaded
            .get_output_logs("project-1", "build")
            .expect("build should inherit project output_logs");
        assert_eq!(
            build.normalized(),
            (Some(LogsDisplay::Failed), Some(LogsDisplay::Failed))
        );
    }

    #[tokio::test]
    async fn test_reload_picks_up_workspace_changes() {
        let (tmp, sys) = default_fixture();
        let ws = tmp.path().join("workspace.omni.yaml");

        let ctx = ctx("testing", tmp.path(), sys.clone());
        let before = ctx.config_fingerprint();
        assert_eq!(before, ctx.config_fingerprint(), "fingerprint is stable");

        let original = sys.fs_read_to_string(&ws).expect("can't read ws");
        sys.fs_write(&ws, format!("{original}\nname: renamed-ws\n"))
            .expect("can't write ws");

        assert_ne!(
            before,
            ctx.config_fingerprint(),
            "fingerprint must change when the workspace file changes"
        );
        assert_eq!(
            ctx.workspace_configuration().name,
            None,
            "old ctx is stale"
        );

        let reloaded = ctx.reload().expect("can't reload");
        assert_eq!(
            reloaded.workspace_configuration().name.as_deref(),
            Some("renamed-ws")
        );
        assert_eq!(reloaded.root_dir(), ctx.root_dir());
        assert_eq!(reloaded.env_files(), ctx.env_files());
    }

    #[tokio::test]
    async fn test_load_projects_with_duplicate_names() {
        let sys = real_sys();
        let tmp = tmp();
        let project4dir = tmp.path().join("nested").join("project-4");

        sys.fs_create_dir_all(&project4dir)
            .expect("Can't create project-4 dir");
        sys.fs_write(
            project4dir.join("project.omni.yaml"),
            include_str!("../test_fixtures/project-1.omni.yaml"),
        )
        .expect("Can't write project config file");

        setup_fixture(tmp.path(), sys.clone());

        let ctx = ctx("testing", tmp.path(), sys);

        let loaded = ctx.into_loaded().await;
        let error = loaded.expect_err("should be an error");

        assert_eq!(
            error.kind(),
            ContextErrorKind::ValidationError,
            "should be a validation error"
        );
        assert!(
            error.to_string().contains("duplicate project name"),
            "should report duplicate project name"
        );
    }

    #[tokio::test]
    async fn test_project_extensions() {
        let (tmp, sys) = default_fixture();

        let ctx = ctx("testing", tmp.path(), sys.clone())
            .into_loaded()
            .await
            .expect("can't load context");

        let project_graph = ctx.get_project_graph().expect("Can't get graph");
        let project3 = project_graph
            .get_project_by_name("project-3")
            .expect("Can't get project-3");

        assert_eq!(project3.tasks.len(), 2, "Should be 2 tasks");
        assert_eq!(
            project3.tasks["from-base-1"]
                .exec
                .as_ref()
                .unwrap()
                .canonical(),
            "echo \"from base-1\""
        );
        assert_eq!(
            project3.tasks["from-base-2"]
                .exec
                .as_ref()
                .unwrap()
                .canonical(),
            "echo \"from base-2\""
        );
    }

    #[tokio::test]
    async fn test_loaded_environmental_variables() {
        let (tmp, sys) = default_fixture();

        let ctx = ctx("testing", tmp.path(), sys.clone())
            .into_loaded()
            .await
            .expect("can't load context");

        let project3dir = tmp.path().join("nested").join("project-3");
        let envs = ctx
            .get_cached_env_vars(&project3dir)
            .expect("can't get env vars");

        assert_eq!(envs["PROJECT_NAME"], "project-3");

        let project3dircanon = sys
            .fs_canonicalize(project3dir)
            .expect("can't canonicalize");

        let env_project3dircanon = sys
            .fs_canonicalize(Path::new(&envs["PROJECT_DIR"]))
            .expect("can't canonicalize");

        assert_eq!(env_project3dircanon, project3dircanon);
    }

    /// Object task declarations load through the full pipeline, and only an
    /// explicit `^name` produces an upstream dependency.
    #[tokio::test]
    async fn test_object_tasks_load_and_need_an_explicit_upstream_dependency() {
        let sys = real_sys();
        let tmp = tmp();
        let root = tmp.path();

        sys.fs_create_dir_all(root.join(cross_path("nested/plain")))
            .expect("can't create plain project dir");
        sys.fs_create_dir_all(root.join(cross_path("nested/upstream")))
            .expect("can't create upstream project dir");

        sys.fs_write(
            root.join(cross_path("workspace.omni.yaml")),
            "projects:\n  - nested/**\n",
        )
        .expect("can't write workspace config");

        sys.fs_write(
            root.join(cross_path("nested/plain/project.omni.yaml")),
            "name: plain\ntasks:\n  build:\n    exec: cargo build\n",
        )
        .expect("can't write plain project config");

        sys.fs_write(
            root.join(cross_path("nested/upstream/project.omni.yaml")),
            "name: upstream\ntasks:\n  build:\n    exec: cargo build\n    dependencies:\n      - \"^build\"\n",
        )
        .expect("can't write upstream project config");

        let loaded = ctx("testing", root, sys)
            .into_loaded()
            .await
            .expect("can't load projects");

        let graph = loaded.get_project_graph().expect("can't get graph");
        let plain = graph
            .get_project_by_name("plain")
            .expect("can't get plain project");
        let upstream = graph
            .get_project_by_name("upstream")
            .expect("can't get upstream project");

        assert_eq!(
            plain.tasks["build"].exec,
            Some(omni_command_config::CommandConfig::Shell(
                "cargo build".to_string()
            ))
        );
        assert!(plain.tasks["build"].dependencies.is_empty());
        assert_eq!(
            upstream.tasks["build"].dependencies,
            vec![omni_core::TaskDependency::Upstream {
                task: "build".to_string(),
            }],
        );
    }

    /// A task may extend a `base` task that the project inherited from a parent
    /// project via project-level `extends`, because task extension is resolved
    /// after the project extension graph is merged.
    #[tokio::test]
    async fn test_task_extends_parent_inherited_base_task() {
        use omni_command_config::CommandConfig;

        let sys = real_sys();
        let tmp = tmp();
        let root = tmp.path();

        sys.fs_create_dir_all(root.join(cross_path("base")))
            .expect("can't create base dir");
        sys.fs_create_dir_all(root.join(cross_path("nested/child")))
            .expect("can't create child project dir");

        sys.fs_write(
            root.join(cross_path("workspace.omni.yaml")),
            "projects:\n  - nested/**\n",
        )
        .expect("can't write workspace config");

        sys.fs_write(
            root.join(cross_path("base/parent.omni.yaml")),
            "base: true\nname: parent\ntasks:\n  base_task:\n    base: true\n    exec: echo base\n",
        )
        .expect("can't write parent config");

        sys.fs_write(
            root.join(cross_path("nested/child/project.omni.yaml")),
            "name: child\nextends:\n  - ../../base/parent.omni.yaml\ntasks:\n  derived:\n    extends: base_task\n",
        )
        .expect("can't write child config");

        let loaded = ctx("testing", root, sys)
            .into_loaded()
            .await
            .expect("can't load projects");

        let graph = loaded.get_project_graph().expect("can't get graph");
        let child = graph
            .get_project_by_name("child")
            .expect("can't get child project");

        assert!(
            child.tasks.contains_key("derived"),
            "derived task must be emitted"
        );
        assert!(
            !child.tasks.contains_key("base_task"),
            "inherited base task must be dropped"
        );
        assert_eq!(
            child.tasks["derived"].exec,
            Some(CommandConfig::Shell("echo base".to_string())),
            "derived must inherit the base task's command"
        );
    }

    /// A discovered project that is also `extends`-ed by another discovered
    /// project must be loaded only once, regardless of which one the loader
    /// processes first.
    #[tokio::test]
    async fn test_discovered_extendee_is_loaded_once() {
        let sys = real_sys();
        let tmp = tmp();
        let root = tmp.path();

        sys.fs_create_dir_all(root.join(cross_path("libs/aaa")))
            .expect("can't create aaa dir");
        sys.fs_create_dir_all(root.join(cross_path("libs/zzz")))
            .expect("can't create zzz dir");

        sys.fs_write(
            root.join(cross_path("workspace.omni.yaml")),
            "projects:\n  - libs/**\n",
        )
        .expect("can't write workspace config");

        // `aaa` sorts before `zzz`, so `zzz` is processed first and pushes
        // `aaa` again while its discovered entry is still pending.
        sys.fs_write(
            root.join(cross_path("libs/aaa/project.omni.yaml")),
            "name: aaa\nbase: true\ntasks:\n  from-aaa:\n    exec: echo aaa\n    dependencies:\n      - \"^from-aaa\"\n",
        )
        .expect("can't write aaa config");

        sys.fs_write(
            root.join(cross_path("libs/zzz/project.omni.yaml")),
            "name: zzz\nextends:\n  - ../aaa/project.omni.yaml\n",
        )
        .expect("can't write zzz config");

        let context = ctx("testing", root, sys);

        let configs = context
            .load_project_configurations()
            .await
            .expect("can't load project configurations");
        let mut names =
            configs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["aaa", "zzz"]);

        let loaded = context.into_loaded().await.expect("can't load projects");
        let graph = loaded.get_project_graph().expect("can't get graph");
        let zzz = graph
            .get_project_by_name("zzz")
            .expect("can't get zzz project");
        assert!(zzz.tasks.contains_key("from-aaa"));
    }

    /// Writes a workspace at `<tmp>/ws` with one project `app` extending
    /// `extends`, plus a base config at `<tmp>/shared/base.omni.yaml` that
    /// lies outside the workspace root.
    fn write_extends_workspace(tmp: &Path, extends: &str) -> PathBuf {
        let sys = real_sys();
        let root = tmp.join("ws");

        sys.fs_create_dir_all(root.join(cross_path("apps/app")))
            .expect("can't create app dir");
        sys.fs_create_dir_all(tmp.join("shared"))
            .expect("can't create shared dir");
        sys.fs_create_dir_all(root.join("shared"))
            .expect("can't create inner shared dir");

        sys.fs_write(
            root.join("workspace.omni.yaml"),
            "projects:\n  - apps/**\n",
        )
        .expect("can't write workspace config");

        let base = "name: base\nbase: true\ntasks:\n  hello:\n    exec: echo hello\n    dependencies:\n      - \"^hello\"\n";
        sys.fs_write(tmp.join(cross_path("shared/base.omni.yaml")), base)
            .expect("can't write outer base config");
        sys.fs_write(root.join(cross_path("shared/base.omni.yaml")), base)
            .expect("can't write inner base config");

        sys.fs_write(
            root.join(cross_path("apps/app/project.omni.yaml")),
            format!("name: app\nextends:\n  - {extends}\n"),
        )
        .expect("can't write app config");

        root
    }

    #[tokio::test]
    async fn test_extends_outside_workspace_root_is_rejected() {
        for extends in [
            "../../../shared/base.omni.yaml",
            "\"@workspace/../shared/base.omni.yaml\"",
        ] {
            let tmp = tmp();
            let root = write_extends_workspace(tmp.path(), extends);

            let error = ctx("testing", &root, real_sys())
                .load_project_configurations()
                .await
                .expect_err("extends outside the root must be rejected");

            let message = error.to_string();
            assert!(
                message.contains("outside the workspace root"),
                "unexpected error for {extends}: {message}"
            );
            assert!(
                message.contains("project.omni.yaml"),
                "error must name the extending file: {message}"
            );
        }
    }

    #[tokio::test]
    async fn test_extends_with_parent_segments_inside_workspace_root_loads() {
        let tmp = tmp();
        let root =
            write_extends_workspace(tmp.path(), "../../shared/base.omni.yaml");

        let configs = ctx("testing", &root, real_sys())
            .load_project_configurations()
            .await
            .expect("extends inside the root must load");

        let mut names =
            configs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["app", "base"]);
    }

    #[tokio::test]
    async fn test_project_config_entries_tag_discovery() {
        let sys = real_sys();
        let tmp = tmp();
        let root = tmp.path();

        for dir in ["apps/app", "apps/tpl", "shared"] {
            sys.fs_create_dir_all(root.join(cross_path(dir)))
                .expect("can't create dir");
        }

        sys.fs_write(
            root.join("workspace.omni.yaml"),
            "projects:\n  - apps/**\n",
        )
        .expect("can't write workspace config");

        sys.fs_write(
            root.join(cross_path("apps/tpl/project.omni.yaml")),
            "name: tpl\nbase: true\n",
        )
        .expect("can't write tpl config");
        sys.fs_write(
            root.join(cross_path("shared/base.omni.yaml")),
            "name: shared-base\nbase: true\n",
        )
        .expect("can't write base config");
        sys.fs_write(
            root.join(cross_path("shared/common.omni.yaml")),
            "name: shared-common\n",
        )
        .expect("can't write common config");
        sys.fs_write(
            root.join(cross_path("apps/app/project.omni.yaml")),
            "name: app\nextends:\n  - ../tpl/project.omni.yaml\n  - ../../shared/base.omni.yaml\n  - ../../shared/common.omni.yaml\n",
        )
        .expect("can't write app config");

        let entries = ctx("testing", root, sys)
            .load_project_config_entries()
            .await
            .expect("can't load project config entries");

        let mut tagged = entries
            .iter()
            .map(|e| {
                (
                    e.config.name.as_str(),
                    e.config.base,
                    e.discovered,
                    e.is_runnable(),
                )
            })
            .collect::<Vec<_>>();
        tagged.sort();

        assert_eq!(
            tagged,
            [
                ("app", false, true, true),
                ("shared-base", true, false, false),
                ("shared-common", false, false, false),
                ("tpl", true, true, false),
            ]
        );
    }

    /// A task marked `base` is neither discoverable nor runnable: it is absent
    /// from the emitted task set, while an unrelated sibling task is preserved.
    #[tokio::test]
    async fn test_base_task_is_not_emitted() {
        use omni_command_config::CommandConfig;

        let sys = real_sys();
        let tmp = tmp();
        let root = tmp.path();

        sys.fs_create_dir_all(root.join(cross_path("nested/app")))
            .expect("can't create app project dir");

        sys.fs_write(
            root.join(cross_path("workspace.omni.yaml")),
            "projects:\n  - nested/**\n",
        )
        .expect("can't write workspace config");

        sys.fs_write(
            root.join(cross_path("nested/app/project.omni.yaml")),
            "name: app\ntasks:\n  helper:\n    base: true\n    exec: echo helper\n  build:\n    exec: echo build\n",
        )
        .expect("can't write app config");

        let loaded = ctx("testing", root, sys)
            .into_loaded()
            .await
            .expect("can't load projects");

        let graph = loaded.get_project_graph().expect("can't get graph");
        let app = graph
            .get_project_by_name("app")
            .expect("can't get app project");

        assert!(
            !app.tasks.contains_key("helper"),
            "base task must not be emitted"
        );
        assert!(
            app.tasks.contains_key("build"),
            "non-base task must be emitted"
        );
        assert_eq!(
            app.tasks["build"].exec,
            Some(CommandConfig::Shell("echo build".to_string())),
        );
        assert!(
            app.tasks["build"].dependencies.is_empty(),
            "an object task has no implicit upstream self-dependency"
        );
    }
}

#[cfg(test)]
mod walk_count_tests {
    use system_traits::impls::RealSys;

    use super::*;
    use crate::test_fixture::{default_fixture, real_sys};

    fn context(root: &Path) -> Context<RealSys> {
        Context::new(
            real_sys(),
            "testing",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn every_entry_point_runs_discovery_once() {
        let (tmp, _) = default_fixture();
        let ctx = context(tmp.path());

        walk_count::reset();
        ctx.load_project_config_entries().await.unwrap();
        assert_eq!(walk_count::take(), 1, "load_project_config_entries");

        walk_count::reset();
        ctx.clone().into_loaded().await.unwrap();
        assert_eq!(walk_count::take(), 1, "into_loaded");

        walk_count::reset();
        ctx.clone()
            .into_loaded_for_cache_prune(false)
            .await
            .unwrap();
        assert_eq!(walk_count::take(), 1, "into_loaded_for_cache_prune");

        walk_count::reset();
        ctx.into_loaded_definitions_only().await.unwrap();
        assert_eq!(walk_count::take(), 1, "into_loaded_definitions_only");

        let walker = dir_walker::impls::IgnoreRealDirWalker::new_with_config(
            dir_walker::impls::IgnoreRealDirWalkerConfig::builder()
                .standard_filters(true)
                .build(),
        );
        walk_count::reset();
        context(tmp.path())
            .into_loaded_with_walker(&walker)
            .await
            .unwrap();
        assert_eq!(walk_count::take(), 1, "into_loaded_with_walker");
    }
}

#[cfg(all(test, feature = "plugin-native-builtins"))]
mod marker_tests {
    use std::path::Path;

    use omni_diagnostic::Diagnostic as _;
    use system_traits::impls::RealSys;

    use super::*;
    use crate::RootKind;
    use crate::test_fixture::{cross_path, tmp};

    #[test]
    fn builtin_marker_helper_matches_the_builtin_table() {
        let entries: Vec<
            omni_plugin_configurations::PluginSourceConfiguration,
        > = serde_json::from_value(serde_json::json!([
            {"source": "builtin", "name": "@omni/javascript"},
            {"source": "builtin", "name": "@omni/rust"}
        ]))
        .expect("entries");
        assert_eq!(
            builtin_marker_declarations(&entries),
            omni_plugin_builtins::marker_declarations(&entries)
        );
    }

    fn workspace(root: &Path, projects: &str, plugins: &str) {
        std::fs::write(
            root.join("workspace.omni.yaml"),
            format!("projects: {projects}\nplugins: {plugins}\n"),
        )
        .unwrap();
    }

    fn write(root: &Path, path: &str, contents: &str) {
        let path = root.join(cross_path(path));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    fn context(root: &Path, projects: &str, plugins: &str) -> Context<RealSys> {
        workspace(root, projects, plugins);
        Context::new(
            RealSys,
            "testing",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
    }

    fn js() -> &'static str {
        r#"
  - source: builtin
    name: "@omni/javascript"
"#
    }

    fn rust() -> &'static str {
        r#"
  - source: builtin
    name: "@omni/rust"
"#
    }

    #[tokio::test]
    async fn inferred_only_marker_root_is_classified_without_a_project() {
        let dir = tmp();
        let root = dir.path();
        write(root, "app/package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        assert!(loaded.projects().is_empty());
        let roots = loaded.project_roots();
        assert_eq!(roots.roots.len(), 1);
        let candidate = &roots.roots[0];
        assert_eq!(candidate.root.to_string(), "app");
        assert_eq!(candidate.kind, RootKind::InferredOnly);
        assert_eq!(
            candidate.eligible_activations,
            ["@omni/javascript".to_string()].into_iter().collect()
        );
    }

    #[tokio::test]
    async fn extend_root_keeps_the_explicit_project() {
        let dir = tmp();
        let root = dir.path();
        write(root, "app/project.omni.yaml", "name: app\n");
        write(root, "app/package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        assert_eq!(loaded.projects().len(), 1);
        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.kind, RootKind::Extend);
        assert!(candidate.eligible_activations.contains("@omni/javascript"));
    }

    #[tokio::test]
    async fn replace_root_suppresses_inference_eligibility() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "app/project.omni.yaml",
            "name: app\ninference: {mode: replace}\n",
        );
        write(root, "app/package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        assert_eq!(loaded.projects().len(), 1);
        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.kind, RootKind::Replace);
        assert!(candidate.eligible_activations.is_empty());
    }

    #[tokio::test]
    async fn base_template_at_a_marker_root_is_not_runnable() {
        let dir = tmp();
        let root = dir.path();
        write(root, "app/project.omni.yaml", "name: app\nbase: true\n");
        write(root, "app/package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        assert!(loaded.projects().is_empty());
        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.kind, RootKind::BaseTemplate);
    }

    #[tokio::test]
    async fn explicit_only_root_has_no_inference_eligibility() {
        let dir = tmp();
        let root = dir.path();
        write(root, "app/project.omni.yaml", "name: app\n");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        assert_eq!(loaded.projects().len(), 1);
        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.kind, RootKind::ExplicitOnly);
        assert!(candidate.eligible_activations.is_empty());
    }

    #[tokio::test]
    async fn structural_and_lockfile_markers_create_no_project() {
        let dir = tmp();
        let root = dir.path();
        write(root, "pnpm-workspace.yaml", "packages: []\n");
        write(root, "pnpm-lock.yaml", "lockfileVersion: 9\n");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        assert!(loaded.projects().is_empty());
        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.kind, RootKind::EvidenceOnly);
        assert!(candidate.eligible_activations.is_empty());
    }

    #[tokio::test]
    async fn shared_workspace_lock_leaves_only_members_as_candidates() {
        let dir = tmp();
        let root = dir.path();
        write(root, "pnpm-workspace.yaml", "packages: [packages/*]\n");
        write(root, "pnpm-lock.yaml", "lockfileVersion: 9\n");
        write(root, "packages/a/package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        assert!(loaded.projects().is_empty());
        let roots = loaded.project_roots();
        let kinds = roots
            .roots
            .iter()
            .map(|root| (root.root.to_string(), root.kind))
            .collect::<Vec<_>>();
        assert!(kinds.contains(&(".".to_string(), RootKind::EvidenceOnly)));
        assert!(
            kinds.contains(&("packages/a".to_string(), RootKind::InferredOnly))
        );
    }

    #[tokio::test]
    async fn multiple_markers_at_one_root_group_once() {
        let dir = tmp();
        let root = dir.path();
        write(root, "app/package.json", "{}");
        write(root, "app/Cargo.toml", "[package]\nname = \"app\"\n");
        let plugins = format!("{}{}", js(), rust());
        let loaded = context(root, r#"["**"]"#, &plugins)
            .into_loaded()
            .await
            .unwrap();

        let roots = loaded.project_roots();
        assert_eq!(roots.roots.len(), 1);
        let candidate = &roots.roots[0];
        assert_eq!(candidate.markers.len(), 2);
        assert!(candidate.eligible_activations.contains("@omni/javascript"));
        assert!(candidate.eligible_activations.contains("@omni/rust"));
    }

    #[tokio::test]
    async fn a_project_include_that_names_only_explicit_files_skips_markers() {
        let dir = tmp();
        let root = dir.path();
        write(root, "app/project.omni.yaml", "name: app\n");
        write(root, "app/package.json", "{}");
        let loaded = context(root, r#"["**/project.omni.yaml"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.kind, RootKind::ExplicitOnly);
        assert!(candidate.markers.is_empty());
    }

    #[tokio::test]
    async fn ignored_and_cache_markers_are_absent() {
        let dir = tmp();
        let root = dir.path();
        std::fs::write(root.join(".omniignore"), "ignored/**\n").unwrap();
        write(root, "ignored/package.json", "{}");
        write(root, "keep/package.json", "{}");
        let cache = root.join(".cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("package.json"), "{}").unwrap();

        workspace(root, r#"["**"]"#, js());
        let context = Context::new_with_cache_dir(
            RealSys,
            "testing",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &omni_tracing_subscriber::TracingConfig::disabled(),
            Some(cache),
        )
        .unwrap();
        let loaded = context.into_loaded().await.unwrap();
        let roots = loaded.project_roots();
        let names = roots
            .roots
            .iter()
            .map(|root| root.root.to_string())
            .collect::<Vec<_>>();
        assert!(names.contains(&"keep".to_string()));
        assert!(!names.contains(&"ignored".to_string()));
        assert!(!names.iter().any(|name| name.starts_with(".cache")));
    }

    #[tokio::test]
    async fn root_level_marker_has_the_dot_identity() {
        let dir = tmp();
        let root = dir.path();
        write(root, "package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        let roots = loaded.project_roots();
        assert_eq!(roots.roots.len(), 1);
        assert_eq!(roots.roots[0].root.to_string(), ".");
        assert_eq!(roots.roots[0].kind, RootKind::InferredOnly);
    }

    #[tokio::test]
    async fn a_base_extendee_does_not_supply_inference_controls() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "app/base.omni.yaml",
            "name: base\nbase: true\ninference: {mode: replace}\n",
        );
        write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: base.omni.yaml\n",
        );
        write(root, "app/package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();

        // `base.omni.yaml` is not a discovered project.omni.* file, so only the
        // concrete file classifies the root.
        let candidate = loaded
            .project_roots()
            .roots
            .iter()
            .find(|root| root.root.to_string() == "app")
            .unwrap();
        assert_eq!(candidate.kind, RootKind::Extend);
        assert!(candidate.eligible_activations.contains("@omni/javascript"));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn bad_dir(root: &Path, name: &[u8]) -> PathBuf {
        use std::os::unix::ffi::OsStringExt as _;
        let path = root.join(std::ffi::OsString::from_vec(name.to_vec()));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn context_at(root: &Path) -> Context<RealSys> {
        Context::new(
            RealSys,
            "testing",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn non_utf8_explicit_only_root_still_loads_without_indexing() {
        let dir = tmp();
        let root = dir.path();
        let bad = bad_dir(root, b"bad\xff");
        std::fs::write(bad.join("project.omni.yaml"), "name: bad\n").unwrap();
        workspace(root, r#"["**"]"#, js());
        let loaded = context_at(root).into_loaded().await.unwrap();

        assert_eq!(loaded.projects().len(), 1);
        assert_eq!(loaded.project_roots().roots.len(), 0);
        assert_eq!(loaded.project_roots().unindexed_explicit_files.len(), 1);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn non_utf8_project_marker_root_fails_actionably() {
        let dir = tmp();
        let root = dir.path();
        let bad = bad_dir(root, b"bad\xff");
        std::fs::write(bad.join("package.json"), "{}").unwrap();
        workspace(root, r#"["**"]"#, js());
        let error = context_at(root).into_loaded().await.unwrap_err();
        assert_eq!(error.code(), "workspace.project_root_not_representable");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn non_utf8_evidence_root_loads_without_error() {
        let dir = tmp();
        let root = dir.path();
        let bad = bad_dir(root, b"bad\xff");
        std::fs::write(bad.join("pnpm-lock.yaml"), "lockfileVersion: 9\n")
            .unwrap();
        workspace(root, r#"["**"]"#, js());
        let loaded = context_at(root).into_loaded().await.unwrap();
        assert!(loaded.projects().is_empty());
        assert!(loaded.project_roots().roots.is_empty());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn non_utf8_workspace_root_keeps_the_preexisting_glob_limitation() {
        let dir = tmp();
        let bad = bad_dir(dir.path(), b"ws\xff");
        std::fs::write(bad.join("package.json"), "{}").unwrap();
        std::fs::write(
            bad.join("workspace.omni.yaml"),
            "projects: [\"**\"]\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        )
        .unwrap();
        // Pre-existing: the rooted glob matcher cannot select files under a
        // non-UTF-8 workspace root. P05 adds no new error and claims no support.
        let loaded = context_at(&bad).into_loaded().await.unwrap();
        assert!(loaded.projects().is_empty());
        assert!(loaded.project_roots().roots.is_empty());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn duplicate_non_utf8_roots_still_report_the_duplicate() {
        let dir = tmp();
        let root = dir.path();
        let bad = bad_dir(root, b"bad\xff");
        std::fs::write(bad.join("project.omni.yaml"), "name: a\n").unwrap();
        std::fs::write(bad.join("project.omni.json"), r#"{"name":"b"}"#)
            .unwrap();
        workspace(root, r#"["**"]"#, "[]");
        let error = context_at(root).into_loaded().await.unwrap_err();
        assert_eq!(error.code(), "workspace.duplicate_project_files");
    }

    #[tokio::test]
    async fn the_shared_helper_excludes_a_non_hidden_cache_dir_on_both_paths() {
        let dir = tmp();
        let root = dir.path();
        write(root, "keep/package.json", "{}");
        let cache = root.join("shared-cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("project.omni.yaml"), "name: cached\n")
            .unwrap();
        std::fs::write(cache.join("package.json"), "{}").unwrap();
        workspace(root, r#"["**"]"#, js());

        let context = Context::new_with_cache_dir(
            RealSys,
            "testing",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
            Some(cache.clone()),
        )
        .unwrap();
        let loaded = context.into_loaded().await.unwrap();
        let names = loaded
            .projects()
            .iter()
            .map(|project| project.name.clone())
            .collect::<Vec<_>>();
        assert!(names.is_empty(), "{names:?}");
        let roots = loaded
            .project_roots()
            .roots
            .iter()
            .map(|root| root.root.to_string())
            .collect::<Vec<_>>();
        assert!(roots.contains(&"keep".to_string()), "{roots:?}");
        assert!(!roots.iter().any(|root| root.contains("shared-cache")));

        let walker = dir_walker::impls::IgnoreRealDirWalker::new_with_config(
            dir_walker::impls::IgnoreRealDirWalkerConfig::builder()
                .standard_filters(true)
                .build(),
        );
        let context = Context::new_with_cache_dir(
            RealSys,
            "testing",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
            Some(cache),
        )
        .unwrap();
        let loaded = context.into_loaded_with_walker(&walker).await.unwrap();
        assert!(loaded.projects().is_empty());
        assert!(
            loaded
                .project_roots()
                .roots
                .iter()
                .all(|root| !root.root.to_string().contains("shared-cache"))
        );
    }

    #[tokio::test]
    async fn an_explicitly_empty_projects_include_selects_no_markers() {
        let dir = tmp();
        let root = dir.path();
        write(root, "app/package.json", "{}");
        let loaded = context(root, "[]", js()).into_loaded().await.unwrap();
        assert!(loaded.project_roots().roots.is_empty());
    }

    #[tokio::test]
    async fn a_root_level_explicit_file_and_marker_classify_as_extend() {
        let dir = tmp();
        let root = dir.path();
        write(root, "project.omni.yaml", "name: root\n");
        write(root, "package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();
        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.root.to_string(), ".");
        assert_eq!(candidate.kind, RootKind::Extend);
    }

    #[tokio::test]
    async fn two_activations_declaring_the_same_marker_yield_two_hits() {
        let dir = tmp();
        let root = dir.path();
        write(root, "app/package.json", "{}");
        let plugins = r#"
  - source: builtin
    name: "@omni/javascript"
    id: a
  - source: builtin
    name: "@omni/javascript"
    id: b
"#;
        let loaded = context(root, r#"["**"]"#, plugins)
            .into_loaded()
            .await
            .unwrap();
        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.markers.len(), 2);
        assert!(candidate.eligible_activations.contains("a"));
        assert!(candidate.eligible_activations.contains("b"));
    }

    #[tokio::test]
    async fn a_null_allowlist_allows_every_activation() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "app/project.omni.yaml",
            "name: app\ninference: {plugins: null}\n",
        );
        write(root, "app/package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();
        let candidate = &loaded.project_roots().roots[0];
        assert!(candidate.eligible_activations.contains("@omni/javascript"));
    }

    #[tokio::test]
    async fn an_explicit_empty_allowlist_allows_no_activation() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "app/project.omni.yaml",
            "name: app\ninference: {plugins: []}\n",
        );
        write(root, "app/package.json", "{}");
        let loaded = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap();
        let candidate = &loaded.project_roots().roots[0];
        assert_eq!(candidate.kind, RootKind::Extend);
        assert!(candidate.eligible_activations.is_empty());
    }

    #[tokio::test]
    async fn unknown_allowlist_ids_fail_with_zero_plugins() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "app/project.omni.yaml",
            "name: app\ninference: {plugins: [\"missing\"]}\n",
        );
        let error = context(root, r#"["**"]"#, "[]")
            .into_loaded()
            .await
            .unwrap_err();
        assert_eq!(error.code(), "workspace.inference_plugin_not_enabled");
    }

    #[tokio::test]
    async fn a_base_allowlist_does_not_fail_the_concrete_project() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "app/base.omni.yaml",
            "name: base\nbase: true\ninference: {plugins: [\"missing\"]}\n",
        );
        write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: base.omni.yaml\n",
        );
        let loaded = context(root, r#"["**"]"#, "[]")
            .into_loaded()
            .await
            .unwrap();
        assert_eq!(loaded.projects().len(), 1);
    }

    #[tokio::test]
    async fn unknown_allowlist_ids_fail_clearly() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "app/project.omni.yaml",
            "name: app\ninference: {plugins: [\"missing\"]}\n",
        );
        write(root, "app/package.json", "{}");
        let error = context(root, r#"["**"]"#, js())
            .into_loaded()
            .await
            .unwrap_err();
        assert_eq!(error.code(), "workspace.inference_plugin_not_enabled");
    }
}

/// The classification walker: ignore-aware, `.omniignore`-aware, and never
/// descending into the cache directory. Shared by discovery and by
/// revalidation's re-selection, so both make the same decisions.
fn project_walker(
    cache_dir: PathBuf,
) -> dir_walker::impls::IgnoreRealDirWalker {
    dir_walker::impls::IgnoreRealDirWalker::new_with_config(
        dir_walker::impls::IgnoreRealDirWalkerConfig::builder()
            .standard_filters(true)
            .custom_ignore_filenames(vec![constants::OMNI_IGNORE.to_string()])
            .filter_entry(move |entry| !entry.path().starts_with(&cache_dir))
            .build(),
    )
}

/// Drops explicit files and marker hits whose canonical target lies under the
/// cache directory. Classification and revalidation both use this, so a file
/// reached through a link into the cache is unselected in both.
fn retain_outside_cache<TSys: ContextSys>(
    sys: &TSys,
    cache_dir: &Path,
    discovered: &mut DiscoveredProjectPaths,
) {
    let outside = |path: &Path| {
        let target = sys
            .fs_canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf());
        !target.starts_with(cache_dir)
    };
    discovered.explicit_files.retain(|file| outside(file));
    discovered.marker_hits.retain(|hit| outside(&hit.file));
}

/// Workspace-relative paths of the walk's marker hits, `/`-separated, under
/// the same rule classification applies. A path that is not a valid workspace
/// path is a non-UTF-8 or unrepresentable hit: a project marker there is the
/// `ProjectRootNotRepresentable` error, and an evidence hit is dropped, as
/// classification drops it. Backslashes are separators only on Windows.
#[allow(clippy::result_large_err)]
#[cfg(feature = "plugin-host")]
pub(crate) fn selected_marker_paths(
    root_dir: &Path,
    hits: &[crate::project_discovery::MarkerHit],
) -> Result<Vec<String>, ContextError> {
    let mut paths = Vec::new();
    for hit in hits {
        let relative = hit.file.strip_prefix(root_dir).map_err(|_| {
            ContextErrorInner::Internal(format!(
                "marker `{}` is outside the workspace root",
                hit.file.display()
            ))
        })?;
        let text = relative.to_str().map(|text| {
            if cfg!(windows) {
                text.replace('\\', "/")
            } else {
                text.to_owned()
            }
        });
        match text
            .as_deref()
            .and_then(|text| omni_path_utils::WorkspacePath::parse(text).ok())
        {
            Some(path) => paths.push(path.as_str().to_owned()),
            None if hit.kind
                == omni_plugin_configurations::MarkerKind::Project =>
            {
                return Err(ContextErrorInner::ProjectRootNotRepresentable {
                    path: hit.file.clone(),
                }
                .into());
            }
            None => {}
        }
    }
    Ok(paths)
}

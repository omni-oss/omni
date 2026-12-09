use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[cfg(feature = "plugin-host")]
use std::collections::BTreeMap;

#[cfg(feature = "plugin-host")]
use std::collections::BTreeSet;

#[cfg(feature = "plugin-host")]
use crate::plugin_discovery::{DiscoveryDiagnostics, RetainedDiscovery};
use env::{ExpansionError, expand_into_with_command_config};
use env_loader::EnvLoaderError;
use omni_configurations::{
    MetaConfiguration, RedactPolicy, RemoteCacheConfiguration,
    WorkspaceConfiguration,
};
use omni_core::{Project, ProjectGraph, ProjectGraphError, TaskExecutionNode};
use omni_execution_plan::{DefaultExecutionPlanProvider, TaskSelector};
use omni_glob::GlobPatterns;
use omni_hasher::impls::DefaultHash;
#[cfg(feature = "plugin-host")]
use omni_plugin::{DependencyResolution, ProjectRootId, WorkspacePath};
use omni_task_context::CacheInfo;
use omni_task_output_logs::OutputLogsConfiguration;
use omni_tracing_subscriber::TracingConfig;
use omni_types::OmniPath;
use strum::{EnumDiscriminants, EnumIs, IntoDiscriminant as _};
use system_traits::impls::RealSys;

use crate::{
    Context, ContextSys, EnvLoader, GetVarsArgs,
    project_data_extractor::ProjectDataExtractions,
    project_hasher::{ProjectHasher, ProjectHasherError},
    project_query::ProjectQuery,
    utils::{EnvVarsMap, vars_os},
    workspace_hasher::{WorkspaceHasher, WorkspaceHasherError},
};

#[derive(Clone, Debug)]
pub struct LoadedContext<TSys: ContextSys = RealSys> {
    env_loader: EnvLoader<TSys>,
    unloaded_context: Context<TSys>,
    extracted: ProjectDataExtractions,
    project_roots: crate::RootIndex,
    #[cfg(feature = "plugin-host")]
    retained: Option<RetainedDiscovery>,
}

impl<TSys: ContextSys> LoadedContext<TSys> {
    #[cfg(feature = "plugin-host")]
    pub(crate) fn new(
        env_loader: EnvLoader<TSys>,
        unloaded_context: Context<TSys>,
        extracted: ProjectDataExtractions,
        project_roots: crate::RootIndex,
        retained: Option<RetainedDiscovery>,
    ) -> Self {
        Self {
            env_loader,
            unloaded_context,
            extracted,
            project_roots,
            retained,
        }
    }

    #[cfg(not(feature = "plugin-host"))]
    pub(crate) fn new(
        env_loader: EnvLoader<TSys>,
        unloaded_context: Context<TSys>,
        extracted: ProjectDataExtractions,
        project_roots: crate::RootIndex,
    ) -> Self {
        Self {
            env_loader,
            unloaded_context,
            extracted,
            project_roots,
        }
    }
}

impl<TSys: ContextSys> LoadedContext<TSys> {
    pub fn tracing_config(&self) -> &TracingConfig {
        self.unloaded_context.tracing_config()
    }

    pub fn as_context(&self) -> &Context<TSys> {
        &self.unloaded_context
    }

    pub fn sys(&self) -> &TSys {
        self.unloaded_context.sys()
    }

    pub fn env_files(&self) -> &[PathBuf] {
        self.unloaded_context.env_files()
    }

    pub fn env_root_dir_marker(&self) -> &str {
        self.unloaded_context.env_root_dir_marker()
    }

    pub fn current_dir(&self) -> std::io::Result<PathBuf> {
        self.unloaded_context.current_dir()
    }

    pub fn root_dir(&self) -> &Path {
        self.unloaded_context.root_dir()
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.unloaded_context.cache_dir()
    }

    pub fn scratch_dir(&self) -> PathBuf {
        self.unloaded_context.scratch_dir()
    }

    pub fn trace_dir(&self) -> PathBuf {
        self.unloaded_context.trace_dir()
    }

    pub fn workspace_configuration(&self) -> &WorkspaceConfiguration {
        self.unloaded_context.workspace_configuration()
    }

    pub fn remote_cache_configuration(
        &self,
    ) -> Option<&RemoteCacheConfiguration> {
        self.unloaded_context.remote_cache_configuration()
    }

    pub fn remote_cache_configuration_paths(&self) -> Vec<PathBuf> {
        self.unloaded_context.remote_cache_configuration_paths()
    }

    pub fn projects(&self) -> &[Project] {
        self.extracted.projects.as_slice()
    }

    /// The classified discovery roots for this pass.
    ///
    /// Inferred-only roots are present without a project; the host owns their
    /// later admission. Classification is produced by the same single walk as
    /// the projects, so reading it does not walk again.
    pub fn project_roots(&self) -> &crate::RootIndex {
        &self.project_roots
    }

    /// What the plugin discovery pass retained, or `None` without a plugin
    /// discovery runtime or on a read-only load. A publishing definitions-only
    /// load (`into_loaded_definitions_only_publishing`) retains its accepted
    /// pass. A zero-plugin runtime retains empty data with zero metrics.
    #[cfg(feature = "plugin-host")]
    pub fn retained_discovery(&self) -> Option<&RetainedDiscovery> {
        self.retained.as_ref()
    }

    #[cfg(feature = "plugin-host")]
    pub fn discovery_diagnostics(&self) -> Option<&DiscoveryDiagnostics> {
        self.retained.as_ref().map(|retained| &retained.diagnostics)
    }

    /// The accepted pass's plugin inspection data, when one was retained.
    #[cfg(feature = "plugin-host")]
    pub fn plugin_inspection(
        &self,
    ) -> Option<&crate::plugin_inspection::PluginInspection> {
        self.retained
            .as_ref()
            .map(|retained| retained.inspection.as_ref())
    }

    /// Whether the context has a plugin discovery runtime at all.
    pub fn has_plugin_discovery(&self) -> bool {
        self.unloaded_context.has_plugin_discovery()
    }

    /// Project names selected by the P08.5 impact relation for the changed
    /// workspace-relative paths. `None` means no plugin evidence.
    #[cfg(feature = "plugin-host")]
    pub fn impacted_projects(
        &self,
        changed_workspace_paths: &[PathBuf],
    ) -> Result<Option<BTreeSet<String>>, LoadedContextError> {
        let Some(retained) = self.retained.as_ref() else {
            return Ok(None);
        };
        if retained.claims.is_empty()
            && retained.edges.is_empty()
            && retained.declared_markers.is_empty()
        {
            // A zero-plugin runtime retains no discovery evidence. Keep the
            // pre-plugin affected-selection behavior unchanged.
            return Ok(None);
        }
        if changed_workspace_paths.is_empty() {
            return Ok(Some(BTreeSet::new()));
        }
        let mut candidates: BTreeSet<ProjectRootId> = BTreeSet::new();
        let mut membership_roots: BTreeSet<WorkspacePath> = BTreeSet::new();
        for candidate in &self.project_roots.roots {
            if let Ok(root) = ProjectRootId::try_from(
                candidate.root.path().as_str().to_owned(),
            ) {
                candidates.insert(root);
            }
        }
        for stored in &retained.claims {
            match &stored.claim {
                omni_plugin::Claim::PackageIdentity {
                    project_root, ..
                } => {
                    if let Ok(root) = ProjectRootId::try_from(
                        project_root.as_str().to_owned(),
                    ) {
                        candidates.insert(root);
                    }
                }
                omni_plugin::Claim::WorkspaceMembership {
                    workspace_root,
                    member_root,
                    ..
                } => {
                    membership_roots.insert(workspace_root.clone());
                    if let Ok(root) =
                        ProjectRootId::try_from(member_root.as_str().to_owned())
                    {
                        candidates.insert(root);
                    }
                }
                omni_plugin::Claim::PackageDependency {
                    source_root,
                    resolution,
                    ..
                } => {
                    if let Ok(root) =
                        ProjectRootId::try_from(source_root.as_str().to_owned())
                    {
                        candidates.insert(root);
                    }
                    if let DependencyResolution::Workspace { project_root } =
                        resolution
                        && let Ok(root) = ProjectRootId::try_from(
                            project_root.as_str().to_owned(),
                        )
                    {
                        candidates.insert(root);
                    }
                }
            }
        }
        let mut selected_by_root: BTreeMap<ProjectRootId, String> =
            BTreeMap::new();
        for project in &self.extracted.projects {
            let Ok(path) = WorkspacePath::from_os_path(
                self.unloaded_context.root_dir(),
                &project.dir,
            ) else {
                continue;
            };
            let Ok(root) = ProjectRootId::try_from(path.as_str().to_owned())
            else {
                continue;
            };
            candidates.insert(root.clone());
            selected_by_root.insert(root, project.name.clone());
        }
        let mut changed = BTreeSet::new();
        let mut changed_shared_roots = BTreeSet::new();
        let mut excluded: BTreeSet<ProjectRootId> = BTreeSet::new();
        for root in &candidates {
            if !selected_by_root.contains_key(root) {
                excluded.insert(root.clone());
            }
        }
        for path in changed_workspace_paths {
            let Ok(relative) = WorkspacePath::from_os_path(
                self.unloaded_context.root_dir(),
                path,
            ) else {
                continue;
            };
            let text = relative.as_str();
            let (parent, name) = text
                .rsplit_once('/')
                .map_or((".", text), |(parent, name)| (parent, name));
            let shared = membership_roots.iter().find(|workspace| {
                workspace.as_str() == parent
                    && retained.declared_markers.contains(name)
            });
            if let Some(workspace) = shared {
                changed_shared_roots.insert(workspace.clone());
                continue;
            }
            let matched = candidates
                .iter()
                .filter(|root| path_is_at_or_under(text, root.as_str()))
                .max_by_key(|root| root.as_str().len());
            match matched {
                Some(root) => {
                    changed.insert(root.clone());
                }
                None => {
                    let parent = WorkspacePath::parse(parent)
                        .or_else(|_| WorkspacePath::parse("."))
                        .map_err(|error| LoadedContextErrorInner::Impact {
                            message: error.to_string(),
                        })?;
                    let synthetic =
                        ProjectRootId::try_from(parent.as_str().to_owned())
                            .map_err(|error| {
                                LoadedContextErrorInner::Impact {
                                    message: error.to_string(),
                                }
                            })?;
                    changed.insert(synthetic.clone());
                    excluded.insert(synthetic);
                }
            }
        }
        let selected = selected_by_root.keys().cloned().collect();
        let relation = retained.impact_relation(&candidates);
        let impacted = relation
            .impacted(&omni_plugin_host::ImpactQuery {
                changed,
                changed_shared_roots,
                selected,
                excluded: excluded.clone(),
                excluded_evidence_complete: excluded.is_empty(),
            })
            .map_err(|error| LoadedContextErrorInner::Impact {
                message: error.to_string(),
            })?;
        Ok(Some(
            impacted
                .into_iter()
                .filter_map(|root| selected_by_root.get(&root).cloned())
                .collect(),
        ))
    }

    pub fn query_projects(&self) -> ProjectQuery<'_> {
        ProjectQuery::new(self.projects())
    }

    pub fn get_cache_info(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> Option<&CacheInfo> {
        self.extracted.cache_infos.get(project_name, task_name)
    }

    /// The file that supplied the resolved task's authored `cache.enabled`.
    /// Defaults and tasks without a known declaring file return `None`.
    pub fn cache_enabled_file(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> Option<&Path> {
        self.extracted
            .cache_enabled_files
            .get(project_name)?
            .get(task_name)
            .and_then(|file| file.path().ok())
    }

    /// The winning and overridden provenance of a task's effective
    /// `cache.enabled`. Configuration only: never runs anything.
    pub fn cache_enabled_provenance(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> Option<&crate::CacheEnabledFacts> {
        self.extracted
            .cache_enabled_provenance
            .get(project_name)?
            .get(task_name)
    }

    pub fn get_output_logs(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> Option<&OutputLogsConfiguration> {
        self.extracted
            .output_logs_configs
            .get(project_name, task_name)
    }

    /// The resolved redaction policy for a task. Display only.
    pub fn get_redact_policy(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> Option<&RedactPolicy> {
        self.extracted.redact_policies.get(project_name, task_name)
    }

    pub fn get_task_meta_config(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> Option<&MetaConfiguration> {
        self.extracted
            .task_meta_configs
            .get(project_name, task_name)
    }

    pub fn get_project_meta_config(
        &self,
        project_name: &str,
    ) -> Option<&MetaConfiguration> {
        self.extracted.project_meta_configs.get(project_name)
    }

    pub async fn get_workspace_hash(
        &self,
    ) -> Result<DefaultHash, LoadedContextError> {
        let cache_dir = self.cache_dir();
        let hasher = self.get_workspace_hasher(&cache_dir)?;

        Ok(hasher.hash(Some(self.seed()), &self.extracted).await?)
    }

    pub async fn get_workspace_hash_string(
        &self,
    ) -> Result<String, LoadedContextError> {
        let cache_dir = self.cache_dir();
        let hasher = self.get_workspace_hasher(&cache_dir)?;

        Ok(hasher
            .hash_string(Some(self.seed()), &self.extracted)
            .await?)
    }

    fn get_execution_plan_provider<'a>(
        &'a self,
    ) -> DefaultExecutionPlanProvider<'a, ContextWrapper<'a, TSys>> {
        DefaultExecutionPlanProvider::new(ContextWrapper(self))
    }

    pub async fn get_project_hash(
        &self,
        project_name: &str,
        tasks: &[TaskSelector],
    ) -> Result<DefaultHash, LoadedContextError> {
        let cache_dir = self.cache_dir();
        let hasher = self.get_project_hasher(&cache_dir)?;
        let execution_plan_provider = self.get_execution_plan_provider();

        Ok(hasher
            .hash(project_name, tasks, None, self, &execution_plan_provider)
            .await?)
    }

    pub async fn get_project_hash_string(
        &self,
        project_name: &str,
        tasks: &[TaskSelector],
    ) -> Result<String, LoadedContextError> {
        let cache_dir = self.cache_dir();
        let hasher = self.get_project_hasher(&cache_dir)?;
        let execution_plan_provider = self.get_execution_plan_provider();

        Ok(hasher
            .hash_string(
                project_name,
                tasks,
                None,
                self,
                &execution_plan_provider,
            )
            .await?)
    }

    pub fn get_project_graph(
        &self,
    ) -> Result<ProjectGraph, LoadedContextError> {
        let projects = self.projects().to_vec();

        Ok(ProjectGraph::from_projects(projects)?)
    }

    pub fn get_env_vars(
        &mut self,
        args: Option<&GetVarsArgs>,
    ) -> Result<Arc<EnvVarsMap>, EnvLoaderError> {
        let envs = self
            .env_loader
            .get(args.unwrap_or(&GetVarsArgs::default()))?;

        Ok(envs)
    }

    pub fn get_cached_env_vars(&self, path: &Path) -> Option<Arc<EnvVarsMap>> {
        self.env_loader.get_cached(path)
    }

    pub fn get_task_env_vars(
        &self,
        task: &TaskExecutionNode,
    ) -> Result<Option<Arc<EnvVarsMap>>, LoadedContextError> {
        let cached = self.env_loader.get_cached(task.project_dir());
        let overrides = self
            .extracted
            .task_env_var_overrides
            .get(task.project_name(), task.task_name());

        Ok(match (cached, overrides) {
            (None, None) => None,
            (None, Some(overrides)) => Some(Arc::new(overrides.clone())),
            (Some(cached), None) => Some(cached),
            (Some(cached), Some(overrides)) => {
                let mut cached = (*cached).clone();
                let mut overrides = overrides.clone();

                let vars = vars_os(&cached);
                let cfg =
                    self.env_loader.command_config(task.project_dir(), &vars);
                expand_into_with_command_config(&mut overrides, &cached, &cfg)?;

                cached.extend(overrides);
                Some(Arc::new(cached))
            }
        })
    }

    fn seed(&self) -> &str {
        self.unloaded_context
            .workspace_configuration()
            .name
            .as_deref()
            .unwrap_or("DEFAULT_SEED")
    }

    fn get_workspace_hasher<'a>(
        &'a self,
        cache_dir: &'a Path,
    ) -> Result<WorkspaceHasher<'a, TSys>, LoadedContextError> {
        let hasher = WorkspaceHasher::new(
            self.root_dir(),
            cache_dir,
            self.unloaded_context.sys(),
        );

        Ok(hasher)
    }

    fn get_project_hasher<'a>(
        &'a self,
        cache_dir: &'a Path,
    ) -> Result<ProjectHasher<'a, TSys>, LoadedContextError> {
        let hasher = ProjectHasher::new(
            self.root_dir(),
            cache_dir,
            self.unloaded_context.sys(),
        );

        Ok(hasher)
    }
}

#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(forward)]
pub struct LoadedContextError(pub(crate) LoadedContextErrorInner);

impl LoadedContextError {
    pub fn kind(&self) -> LoadedContextErrorKind {
        self.0.discriminant()
    }
}

impl<T: Into<LoadedContextErrorInner>> From<T> for LoadedContextError {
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
    name(LoadedContextErrorKind),
    vis(pub),
    derive(strum::IntoStaticStr, strum::Display, strum::EnumIs)
)]
pub(crate) enum LoadedContextErrorInner {
    #[error(transparent)]
    #[diagnostic(skip)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    #[diagnostic(skip)]
    Glob(#[from] globset::Error),

    #[error(transparent)]
    #[diagnostic(delegate)]
    ProjectGraph(#[from] ProjectGraphError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    EnvLoader(#[from] EnvLoaderError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    WorkspaceHasher(#[from] WorkspaceHasherError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    ProjectHasher(#[from] ProjectHasherError),

    #[error(transparent)]
    #[diagnostic(skip)]
    Expansion(#[from] ExpansionError),

    #[cfg(feature = "plugin-host")]
    #[error("project impact selection failed: {message}")]
    #[diagnostic(code = "workspace.plugin_impact")]
    Impact { message: String },
}

// Private impls
pub struct ContextWrapper<'a, TSys: ContextSys>(&'a LoadedContext<TSys>);

impl<'a, TSys: ContextSys> omni_execution_plan::Context
    for ContextWrapper<'a, TSys>
{
    type Error = LoadedContextError;

    fn get_project_meta_config(
        &self,
        project_name: &str,
    ) -> Option<&MetaConfiguration> {
        self.0.get_project_meta_config(project_name)
    }

    fn get_task_meta_config(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> Option<&MetaConfiguration> {
        self.0.get_task_meta_config(project_name, task_name)
    }

    fn get_project_graph(&self) -> Result<ProjectGraph, Self::Error> {
        self.0.get_project_graph()
    }

    fn projects(&self) -> &[Project] {
        self.0.projects()
    }

    fn root_dir(&self) -> &Path {
        self.0.root_dir()
    }

    fn get_cache_input_files(
        &self,
        project_name: &str,
        task_name: &str,
    ) -> &GlobPatterns<OmniPath> {
        match self.0.get_cache_info(project_name, task_name) {
            Some(c) => &c.key_input_files,
            None => omni_execution_plan::empty_cache_input_files(),
        }
    }

    #[cfg(feature = "plugin-host")]
    fn impacted_projects(
        &self,
        changed_workspace_paths: &[PathBuf],
    ) -> Result<Option<BTreeSet<String>>, Self::Error> {
        self.0.impacted_projects(changed_workspace_paths)
    }
}

#[cfg(feature = "plugin-host")]
fn path_is_at_or_under(path: &str, root: &str) -> bool {
    if root == "." {
        return true;
    }
    path == root
        || (path.starts_with(root)
            && path.as_bytes().get(root.len()) == Some(&b'/'))
}

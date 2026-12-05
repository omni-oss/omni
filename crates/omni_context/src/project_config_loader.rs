use std::{
    borrow::Cow,
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use async_trait::async_trait;
use derive_new::new;
use enum_map::enum_map;
use omni_configurations::{
    FinalizeError, FinalizedProject, LayerId, LoadConfigError,
    LoadConfigErrorKind, LoadedLayer, ProjectLayer, TaskAliasError,
    TaskExtensionError, types::SingleOrMany,
};
use omni_core::{ExtensionGraph, ExtensionGraphError};
use omni_types::{OmniPath, Root};
use path_clean::clean;
use strum::{EnumDiscriminants, IntoDiscriminant as _};
use system_traits::{BaseFsRead, BaseFsReadAsync};
use thiserror::Error;
use tracing::Level;

use crate::ContextSys;

pub type ConfigReadCapture = dyn Fn(&Path, &[u8]) + Send + Sync + 'static;

pub struct CaptureRead<'a, TSys: ContextSys> {
    inner: &'a TSys,
    capture: Option<&'a ConfigReadCapture>,
}

impl<'a, TSys: ContextSys> CaptureRead<'a, TSys> {
    pub(crate) fn new(
        inner: &'a TSys,
        capture: Option<&'a ConfigReadCapture>,
    ) -> Self {
        Self { inner, capture }
    }
}

impl<TSys: ContextSys> BaseFsRead for CaptureRead<'_, TSys> {
    fn base_fs_read(&self, path: &Path) -> io::Result<Cow<'static, [u8]>> {
        let bytes = self.inner.fs_read(path)?;
        if let Some(capture) = self.capture {
            capture(path, &bytes);
        }
        Ok(bytes)
    }
}

#[async_trait]
impl<TSys: ContextSys> BaseFsReadAsync for CaptureRead<'_, TSys> {
    async fn base_fs_read_async(
        &self,
        path: &Path,
    ) -> io::Result<Cow<'static, [u8]>> {
        let bytes = self.inner.fs_read_async(path).await?;
        if let Some(capture) = self.capture {
            capture(path, &bytes);
        }
        Ok(bytes)
    }
}

#[derive(Clone)]
pub struct ProjectConfigLoader<'a, TSys: ContextSys> {
    sys: &'a TSys,
    root_dir: &'a Path,
    capture: Option<Arc<ConfigReadCapture>>,
}

#[derive(new, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Clone)]
struct RelatedPath {
    path: PathBuf,
    extender: Option<PathBuf>,
}

impl<'a, TSys: ContextSys> ProjectConfigLoader<'a, TSys> {
    pub fn new(sys: &'a TSys, root_dir: &'a Path) -> Self {
        Self {
            sys,
            root_dir,
            capture: None,
        }
    }

    pub fn with_capture(mut self, capture: Arc<ConfigReadCapture>) -> Self {
        self.capture = Some(capture);
        self
    }

    #[tracing::instrument(level = Level::DEBUG, skip(self))]
    #[allow(clippy::result_large_err)]
    pub async fn load_project_layers(
        &self,
        project_paths: &[PathBuf],
    ) -> Result<Vec<LoadedLayer>, ProjectConfigLoaderError> {
        let mut layers = vec![];
        let mut loaded = HashSet::new();
        let mut to_process = project_paths
            .iter()
            .map(|p| RelatedPath::new(p.clone(), None))
            .collect::<Vec<_>>();
        to_process.sort();
        let root_dir = &self.root_dir;

        while let Some(conf) = to_process.pop() {
            // A discovered config can also be queued as an extendee before its
            // own discovered entry is popped, so skip anything already loaded.
            let file: OmniPath = conf.path.clone().into();
            if loaded.contains(&file) {
                continue;
            }

            let start_time = std::time::SystemTime::now();

            let capture_read =
                CaptureRead::new(self.sys, self.capture.as_deref());
            let mut layer =
                ProjectLayer::load(&conf.path as &Path, &capture_read)
                    .await
                .map_err(|e| {
                    if e.kind() == LoadConfigErrorKind::FileNotFound {
                        if let Some(extendee_path) = &conf.extender {
                            ProjectConfigLoaderErrorInner::ExtendedProjectConfigDoesNotExist {
                                extender_path: extendee_path.clone(),
                                extendee_path: conf.path.clone(),
                            }
                        } else {
                            ProjectConfigLoaderErrorInner::ProjectConfigDoesNotExist {
                                path: conf.path.clone(),
                            }
                        }
                    } else {
                        ProjectConfigLoaderErrorInner::LoadConfig(e)
                    }
                })?;

            let elapsed = start_time.elapsed().unwrap_or_default();
            tracing::trace!(
                project_layer = ?layer,
                "loaded project configuration file {:?} in {} ms",
                conf,
                elapsed.as_millis()
            );

            let project_dir = conf.path.parent().ok_or_else(|| {
                ProjectConfigLoaderErrorInner::NoParentDirFoundForPath(
                    conf.path.clone(),
                )
            })?;
            loaded.insert(file.clone());

            let bases = enum_map! {
                Root::Workspace => root_dir,
                Root::Project => project_dir,
            };

            // Resolve @project paths against this layer's own directory.
            layer.resolve_origin_paths(&bases);

            for extended_parent in layer
                .extends
                .as_value_mut()
                .into_iter()
                .flat_map(SingleOrMany::iter_mut)
            {
                if extended_parent.is_any_rooted() {
                    extended_parent.resolve_in_place(&bases);
                }

                let extended_path = clean(project_dir.join(
                    extended_parent.path().expect("path should be resolved"),
                ));

                if !extended_path.starts_with(root_dir) {
                    return Err(ProjectConfigLoaderErrorInner::ExtendedProjectConfigOutsideWorkspace {
                        extender_path: conf.path.clone(),
                        extendee_path: extended_path,
                    }
                    .into());
                }

                *extended_parent = extended_path.into();

                if !loaded.contains(extended_parent) {
                    to_process.push(RelatedPath::new(
                        extended_parent
                            .path()
                            .expect("path should be resolved")
                            .to_path_buf(),
                        Some(conf.path.clone()),
                    ));
                }
            }

            layers.push(LoadedLayer::from_file(
                file,
                project_dir.into(),
                layer,
            ));
        }

        Ok(layers)
    }

    /// Load every layer, compose each project's extension closure by
    /// replaying the raw layers in extension order, then finalize: task
    /// extensions and project-to-task inheritance first, defaults and
    /// validation last.
    #[tracing::instrument(level = Level::DEBUG, skip(self))]
    #[allow(clippy::result_large_err)]
    pub async fn load_project_configs(
        &self,
        project_paths: &[PathBuf],
    ) -> Result<LoadedProjects, ProjectConfigLoaderError> {
        let layers = self.load_project_layers(project_paths).await?;
        let mut extension_graph = ExtensionGraph::from_nodes(layers)?;
        let projects = extension_graph
            .get_or_process_all_nodes()?
            .into_iter()
            .map(|composed| {
                let path = composed
                    .file()
                    .path()
                    .map(Path::to_path_buf)
                    .unwrap_or_default();
                composed.finalize_composed().map_err(|e| match e {
                    FinalizeError::MissingName(_) => {
                        ProjectConfigLoaderErrorInner::MissingProjectName {
                            path,
                        }
                    }
                    FinalizeError::TaskExtension(e) => e.into(),
                    FinalizeError::TaskAlias(e) => e.into(),
                    FinalizeError::OrphanCacheEnabled { task } => {
                        ProjectConfigLoaderErrorInner::OrphanTaskCacheEnabled {
                            path,
                            task,
                        }
                    }
                    FinalizeError::InvalidInferenceControls { message } => {
                        ProjectConfigLoaderErrorInner::InvalidInferenceControls {
                            path,
                            message,
                        }
                    }
                    e @ FinalizeError::ProvenanceMismatch { .. } => {
                        ProjectConfigLoaderErrorInner::Internal(e.to_string())
                    }
                })
            })
            .collect::<Result<Vec<_>, _>>()?;

        Ok(LoadedProjects {
            projects,
            extension_graph,
        })
    }
}

impl<TSys: ContextSys> ProjectConfigLoader<'_, TSys> {
    /// Finalize one fileless project layer at `dir` (R07 identity).
    ///
    /// A virtual project has no concrete file, so it cannot resolve an
    /// `extends` closure; that is rejected. The caller supplies the layer an
    /// inference provider accepted. The returned project keeps `file == None`
    /// and `dir` as its real root.
    #[allow(clippy::result_large_err)]
    pub fn load_virtual_project(
        &self,
        dir: &Path,
        layer: ProjectLayer,
    ) -> Result<FinalizedProject, ProjectConfigLoaderError> {
        let root = dir.to_path_buf();
        if layer.extends.is_value() {
            return Err(
                ProjectConfigLoaderErrorInner::InvalidInferenceControls {
                    path: root,
                    message:
                        "a virtual project cannot use `extends`: it has no config file to resolve the closure"
                            .to_string(),
                }
                .into(),
            );
        }
        let mut layer = layer;
        let bases = enum_map! {
            Root::Workspace => self.root_dir,
            Root::Project => dir,
        };
        layer.resolve_origin_paths(&bases);
        let id = LayerId::new(format!("inferred:{}", dir.display()));
        LoadedLayer::fileless(id, dir.to_path_buf().into(), layer)
            .finalize_composed()
            .map_err(|error| match error {
                FinalizeError::MissingName(_) => {
                    ProjectConfigLoaderErrorInner::MissingInferredProjectName {
                        root,
                    }
                    .into()
                }
                FinalizeError::InvalidInferenceControls { message } => {
                    ProjectConfigLoaderErrorInner::InvalidInferenceControls {
                        path: root,
                        message,
                    }
                    .into()
                }
                FinalizeError::TaskExtension(error) => error.into(),
                FinalizeError::TaskAlias(error) => error.into(),
                FinalizeError::OrphanCacheEnabled { task } => {
                    ProjectConfigLoaderErrorInner::OrphanTaskCacheEnabled {
                        path: root,
                        task,
                    }
                    .into()
                }
                error @ FinalizeError::ProvenanceMismatch { .. } => {
                    ProjectConfigLoaderErrorInner::Internal(error.to_string())
                        .into()
                }
            })
    }
}

/// Finalized projects and the extension graph they were composed from.
#[derive(Debug)]
pub struct LoadedProjects {
    pub projects: Vec<FinalizedProject>,
    pub extension_graph: ExtensionGraph<LoadedLayer>,
}

impl LoadedProjects {
    /// The raw explicit layers of `file`'s extension closure, in the order
    /// they are replayed to compose it, ending with `file`'s own layer.
    ///
    /// Layers are the unmerged parsed files: absent fields stay absent, merge
    /// operations are kept as written, and each layer keeps its own path
    /// origin. Nothing here is a computed or defaulted value of any root.
    #[allow(clippy::result_large_err, unused)]
    pub fn raw_layers(
        &self,
        file: &Path,
    ) -> Result<Vec<&LoadedLayer>, ProjectConfigLoaderError> {
        Ok(self
            .extension_graph
            .raw_layers_by_id(&OmniPath::from(file.to_path_buf()))?)
    }
}

#[derive(Error, Debug, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(forward)]
pub struct ProjectConfigLoaderError(pub(crate) ProjectConfigLoaderErrorInner);

impl ProjectConfigLoaderError {
    #[allow(unused)]
    pub fn kind(&self) -> ProjectConfigLoaderErrorKind {
        self.0.discriminant()
    }
}

impl<T: Into<ProjectConfigLoaderErrorInner>> From<T>
    for ProjectConfigLoaderError
{
    fn from(value: T) -> Self {
        let inner = value.into();
        Self(inner)
    }
}

#[derive(Error, Debug, EnumDiscriminants, new, omni_diagnostic::Diagnostic)]
#[strum_discriminants(vis(pub), name(ProjectConfigLoaderErrorKind))]
pub(crate) enum ProjectConfigLoaderErrorInner {
    #[error(transparent)]
    #[diagnostic(delegate)]
    LoadConfig(#[from] LoadConfigError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    ExtensionGraph(#[from] ExtensionGraphError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    TaskExtension(#[from] TaskExtensionError),

    #[error(transparent)]
    #[diagnostic(delegate)]
    TaskAlias(#[from] TaskAliasError),

    #[error("{0}")]
    #[diagnostic(skip)]
    Internal(String),

    #[error("no parent dir found for path: {0}")]
    #[diagnostic(skip)]
    NoParentDirFoundForPath(PathBuf),

    /// A project extends a configuration file that does not exist.
    #[error("project configuration file does not exist: {extendee}, loaded by {extender}", extender = extender_path.display(), extendee = extendee_path.display())]
    #[diagnostic(
        code = "workspace.extends_not_found",
        hint = "fix the `extends` entry in {extender_path:?} so it points at an existing project configuration"
    )]
    ExtendedProjectConfigDoesNotExist {
        #[diagnostic(detail = "extender")]
        extender_path: PathBuf,
        #[diagnostic(detail = "extendee")]
        extendee_path: PathBuf,
    },

    /// A project extends a configuration file outside the workspace root.
    #[error("project configuration file is outside the workspace root: {extendee}, extended by {extender}", extender = extender_path.display(), extendee = extendee_path.display())]
    #[diagnostic(
        code = "workspace.extends_outside_workspace",
        hint = "`extends` in {extender_path:?} may only reference files inside the workspace root; move or copy the file into the workspace"
    )]
    ExtendedProjectConfigOutsideWorkspace {
        #[diagnostic(detail = "extender")]
        extender_path: PathBuf,
        #[diagnostic(detail = "extendee")]
        extendee_path: PathBuf,
    },

    /// A project has no `name` once its layers are composed.
    #[error("project configuration has no `name`: {path}", path = path.display())]
    #[diagnostic(
        code = "workspace.project_name_missing",
        hint = "add a `name` to {path:?} or to a file it extends"
    )]
    MissingProjectName {
        #[diagnostic(detail)]
        path: PathBuf,
    },

    /// A task-level `cache.enabled` side declaration names no surviving task.
    #[error(
        "task-level `cache.enabled` declaration names task `{task}`, which {path} does not declare",
        path = path.display()
    )]
    #[diagnostic(
        code = "workspace.task_cache_enabled_unknown_task",
        hint = "remove the task-level `cache.enabled` declaration for `{task}`, or declare that task in {path:?}"
    )]
    OrphanTaskCacheEnabled {
        #[diagnostic(detail)]
        path: PathBuf,
        #[diagnostic(detail)]
        task: String,
    },

    /// A project's inference controls are invalid.
    #[error("invalid inference controls in {path}: {message}", path = path.display())]
    #[diagnostic(
        code = "workspace.invalid_inference_controls",
        hint = "fix the `inference` block in {path:?}; `inference.plugins` is invalid with `mode: replace`, and a virtual project cannot use `extends`"
    )]
    InvalidInferenceControls {
        #[diagnostic(detail)]
        path: PathBuf,
        message: String,
    },

    /// An inferred virtual project has no name.
    #[error("inferred project at {root} has no name", root = root.display())]
    #[diagnostic(
        code = "workspace.inferred_project_name_missing",
        hint = "enable an inference plugin that supplies a project name for {root:?}, or add a project configuration file"
    )]
    #[allow(dead_code)]
    MissingInferredProjectName {
        #[diagnostic(detail)]
        root: PathBuf,
    },

    /// A discovered project configuration file does not exist.
    #[error("project configuration file does not exist: {path}", path = path.display())]
    #[diagnostic(
        code = "workspace.project_config_not_found",
        hint = "check that {path:?} exists and that the workspace `projects` globs match it"
    )]
    ProjectConfigDoesNotExist {
        #[diagnostic(detail)]
        path: PathBuf,
    },
}

#[cfg(test)]
mod tests {
    use std::fs;

    use merge::Merge as _;
    use omni_diagnostic::Diagnostic as _;
    use system_traits::impls::RealSys;

    use super::*;
    use crate::test_fixture::tmp;

    fn write(root: &Path, rel: &str, content: &str) -> PathBuf {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    async fn layers(root: &Path, files: &[PathBuf]) -> Vec<LoadedLayer> {
        ProjectConfigLoader::new(&RealSys, root)
            .load_project_layers(files)
            .await
            .unwrap()
    }

    #[test]
    fn virtual_project_has_a_root_but_no_file() {
        let dir = tmp();
        let root = dir.path().join("app");
        let layer: ProjectLayer =
            serde_json::from_str(r#"{"name":"app"}"#).unwrap();
        let project = ProjectConfigLoader::new(&RealSys, dir.path())
            .load_virtual_project(&root, layer)
            .unwrap();
        assert_eq!(project.file, None);
        assert_eq!(project.dir.path().unwrap(), root);
        assert_eq!(project.config.name, "app");
    }

    #[test]
    fn empty_virtual_project_reports_the_inferred_name_error() {
        let dir = tmp();
        let root = dir.path().join("app");
        let error = ProjectConfigLoader::new(&RealSys, dir.path())
            .load_virtual_project(&root, ProjectLayer::default())
            .unwrap_err();
        assert_eq!(error.code(), "workspace.inferred_project_name_missing");
    }

    #[test]
    fn virtual_project_resolves_project_origin_paths() {
        let dir = tmp();
        let root = dir.path().join("app");
        let layer: ProjectLayer = serde_json::from_str(
            r#"{"name":"app","tasks":{"build":{"exec":"x","cache":{"key":{"files":["@project/src/**"]}}}}}"#,
        )
        .unwrap();
        let project = ProjectConfigLoader::new(&RealSys, dir.path())
            .load_virtual_project(&root, layer)
            .unwrap();
        let json = serde_json::to_string(&project.config)
            .unwrap()
            .replace("\\\\", "/")
            .replace('\\', "/");
        assert!(!json.contains("@project"), "{json}");
        assert!(json.contains("src/**"), "{json}");
    }

    #[test]
    fn virtual_project_cannot_extend_a_file() {
        let dir = tmp();
        let root = dir.path().join("app");
        let layer: ProjectLayer = serde_json::from_str(
            r#"{"name":"app","extends":"base.omni.yaml"}"#,
        )
        .unwrap();
        let error = ProjectConfigLoader::new(&RealSys, dir.path())
            .load_virtual_project(&root, layer)
            .unwrap_err();
        assert_eq!(error.code(), "workspace.invalid_inference_controls");
    }

    #[tokio::test]
    async fn replace_with_an_allowlist_fails_through_the_loader() {
        let dir = tmp();
        let root = dir.path();
        let file = write(
            root,
            "app/project.omni.yaml",
            "name: app\ninference: {mode: replace, plugins: [js]}\n",
        );
        let error = ProjectConfigLoader::new(&RealSys, root)
            .load_project_configs(&[file])
            .await
            .unwrap_err();
        assert_eq!(error.code(), "workspace.invalid_inference_controls");
    }

    #[tokio::test]
    async fn layer_keeps_absent_fields_and_its_own_origin() {
        let dir = tmp();
        let root = dir.path();
        let file = write(root, "app/project.omni.yaml", "name: app\n");

        let layers = layers(root, std::slice::from_ref(&file)).await;

        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].file(), &OmniPath::from(file));
        assert_eq!(layers[0].dir(), &OmniPath::from(root.join("app")));
        assert_eq!(
            layers[0].layer().name.as_value().map(String::as_str),
            Some("app")
        );
        assert!(layers[0].layer().cache.is_absent());
        assert!(
            layers[0]
                .layer()
                .tasks
                .as_value()
                .is_none_or(|tasks| tasks.as_map().is_empty())
        );
    }

    #[tokio::test]
    async fn a_layer_without_a_name_loads() {
        let dir = tmp();
        let root = dir.path();
        let file = write(root, "app/project.omni.yaml", "base: true\n");

        let layers = layers(root, &[file]).await;

        assert!(layers[0].layer().name.is_absent());
    }

    #[tokio::test]
    async fn project_paths_resolve_against_each_layers_own_directory() {
        let dir = tmp();
        let root = dir.path();
        let base = write(
            root,
            "shared/base.omni.yaml",
            "name: base\ncache:\n  key:\n    files: ['@project/in.txt']\ntasks:\n  t:\n    cache:\n      output:\n        files: ['@project/out']\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../shared/base.omni.yaml\n",
        );

        let layers = layers(root, &[app]).await;

        let by_file = |f: &Path| {
            layers
                .iter()
                .find(|l| l.file() == &OmniPath::from(f))
                .unwrap()
        };
        let base = by_file(&base);
        let key_files = base
            .layer()
            .cache
            .as_value()
            .cloned()
            .unwrap()
            .key
            .into_value()
            .unwrap()
            .files
            .into_value()
            .unwrap()
            .into_config()
            .normalize();
        assert_eq!(
            key_files.include[0].path().unwrap(),
            root.join("shared/in.txt")
        );
        let tasks = base.layer().tasks.as_value().unwrap().as_map();
        let omni_configurations::TaskLayer::Normal(declarations) = &tasks["t"]
        else {
            panic!("normal task")
        };
        let task = declarations
            .first_task()
            .expect("a parsed task has one declaration");
        let out = task
            .cache
            .as_value()
            .cloned()
            .unwrap()
            .output
            .into_value()
            .unwrap()
            .files
            .into_value()
            .unwrap()
            .into_config()
            .normalize();
        assert_eq!(out.include[0].path().unwrap(), root.join("shared/out"));

        let app = layers
            .iter()
            .find(|l| {
                l.layer().name.as_value().map(String::as_str) == Some("app")
            })
            .unwrap();
        assert_eq!(app.dir(), &OmniPath::from(root.join("app")));
        assert_eq!(
            app.layer().extends.as_value().cloned(),
            Some(SingleOrMany::Single(OmniPath::from(
                root.join("shared/base.omni.yaml")
            )))
        );
    }

    #[tokio::test]
    async fn extends_outside_the_workspace_is_rejected() {
        let dir = tmp();
        let root = dir.path().join("ws");
        let app = write(
            &root,
            "app/project.omni.yaml",
            "name: app\nextends: ../../outside.yaml\n",
        );

        let err = ProjectConfigLoader::new(&RealSys, root.as_path())
            .load_project_layers(&[app])
            .await
            .unwrap_err();

        assert_eq!(
            err.kind(),
            ProjectConfigLoaderErrorKind::ExtendedProjectConfigOutsideWorkspace
        );
    }

    #[tokio::test]
    async fn missing_extendee_is_reported_with_its_extender() {
        let dir = tmp();
        let root = dir.path();
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../nope.yaml\n",
        );

        let err = ProjectConfigLoader::new(&RealSys, root)
            .load_project_layers(&[app])
            .await
            .unwrap_err();

        assert_eq!(
            err.kind(),
            ProjectConfigLoaderErrorKind::ExtendedProjectConfigDoesNotExist
        );
    }

    #[tokio::test]
    async fn the_eager_entry_point_requires_a_name() {
        let dir = tmp();
        let root = dir.path();
        let file = write(root, "app/project.omni.yaml", "base: true\n");

        let err = ProjectConfigLoader::new(&RealSys, root)
            .load_project_configs(&[file])
            .await
            .unwrap_err();

        assert_eq!(
            err.kind(),
            ProjectConfigLoaderErrorKind::MissingProjectName
        );
    }

    async fn compose(root: &Path, files: &[PathBuf]) -> Vec<FinalizedProject> {
        ProjectConfigLoader::new(&RealSys, root)
            .load_project_configs(files)
            .await
            .unwrap()
            .projects
    }

    fn named<'a>(
        projects: &'a [FinalizedProject],
        name: &str,
    ) -> &'a FinalizedProject {
        projects.iter().find(|p| p.config.name == name).unwrap()
    }

    fn deps(p: &FinalizedProject) -> Vec<String> {
        p.config.dependencies.clone().into_vec_inner()
    }

    #[tokio::test]
    async fn base_replace_then_child_append_replays_in_order() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "lib/a.yaml",
            "name: a\nbase: true\ndependencies: [x]\n",
        );
        write(
            root,
            "lib/b.yaml",
            "name: b\nbase: true\nextends: a.yaml\ndependencies:\n  replace: [base]\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../lib/b.yaml\ndependencies:\n  append: [child]\n",
        );

        let projects = compose(root, &[app]).await;

        assert_eq!(deps(named(&projects, "app")), ["base", "child"]);
    }

    fn env_vars(p: &FinalizedProject) -> Vec<(String, String)> {
        let mut vars = p
            .config
            .env
            .vars
            .to_map_inner()
            .into_iter()
            .collect::<Vec<_>>();
        vars.sort();
        vars
    }

    fn pairs(entries: &[(&str, &str)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn project_env_vars_replace_then_child_add_replays_in_order() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "lib/a.yaml",
            "name: a\nbase: true\nenv:\n  vars:\n    A: '1'\n    B: '2'\n",
        );
        write(
            root,
            "lib/b.yaml",
            "name: b\nbase: true\nextends: a.yaml\nenv:\n  vars:\n    replace:\n      C: '3'\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../lib/b.yaml\nenv:\n  vars:\n    D: '4'\n",
        );

        let projects = compose(root, &[app]).await;

        assert_eq!(
            env_vars(named(&projects, "app")),
            pairs(&[("C", "3"), ("D", "4")])
        );
    }

    #[tokio::test]
    async fn project_env_vars_replace_in_one_branch_of_a_diamond() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "lib/top.yaml",
            "name: top\nbase: true\nenv:\n  vars:\n    A: '1'\n",
        );
        write(
            root,
            "lib/l.yaml",
            "name: l\nbase: true\nextends: top.yaml\nenv:\n  vars:\n    replace:\n      L: '2'\n",
        );
        write(
            root,
            "lib/r.yaml",
            "name: r\nbase: true\nextends: top.yaml\nenv:\n  vars:\n    R: '3'\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: [../lib/l.yaml, ../lib/r.yaml]\n",
        );

        let projects = compose(root, &[app]).await;

        // `top`, then `l` (which replaces `top`'s vars), then `r`.
        assert_eq!(
            env_vars(named(&projects, "app")),
            pairs(&[("L", "2"), ("R", "3")])
        );
    }

    #[tokio::test]
    async fn multiple_bases_apply_in_order_and_diamond_ancestor_applies_once() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "lib/top.yaml",
            "name: top\nbase: true\ndependencies: [top]\n",
        );
        write(
            root,
            "lib/l.yaml",
            "name: l\nbase: true\nextends: top.yaml\ndependencies:\n  append: [l]\n",
        );
        write(
            root,
            "lib/r.yaml",
            "name: r\nbase: true\nextends: top.yaml\ndependencies:\n  append: [r]\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: [../lib/l.yaml, ../lib/r.yaml]\n",
        );

        let projects = compose(root, &[app]).await;

        let d = deps(named(&projects, "app"));
        assert_eq!(d.iter().filter(|x| *x == "top").count(), 1, "{d:?}");
        assert!(d.contains(&"l".to_string()) && d.contains(&"r".to_string()));
    }

    #[tokio::test]
    async fn explicit_values_survive_a_child_that_omits_them() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "lib/base.yaml",
            "name: base\nbase: true\ncache:\n  output:\n    logs: false\ntasks:\n  t:\n    exec: x\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../lib/base.yaml\ncache:\n  key:\n    env: [E]\ntasks:\n  t:\n    cache:\n      key:\n        env: [T]\n",
        );

        let projects = compose(root, &[app]).await;

        let app = named(&projects, "app");
        assert!(!app.config.cache.output.logs);
        assert!(!app.task_cache["t"].output.logs);
    }

    #[tokio::test]
    async fn an_explicit_default_in_the_child_wins() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "lib/base.yaml",
            "name: base\nbase: true\ncache:\n  output:\n    logs: false\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../lib/base.yaml\ncache:\n  output:\n    logs: true\n",
        );

        let projects = compose(root, &[app]).await;

        assert!(named(&projects, "app").config.cache.output.logs);
    }

    #[tokio::test]
    async fn defaults_apply_only_after_composition() {
        let dir = tmp();
        let root = dir.path();
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\ntasks:\n  t:\n    exec: echo\n    dependencies:\n      - \"^t\"\n",
        );

        let projects = compose(root, &[app]).await;

        let app = named(&projects, "app");
        assert!(app.task_cache["t"].output.logs);
        assert!(!app.config.base);
    }

    #[tokio::test]
    async fn a_child_may_take_its_name_from_a_base() {
        let dir = tmp();
        let root = dir.path();
        write(root, "lib/base.yaml", "name: shared\nbase: true\n");
        let app =
            write(root, "app/project.omni.yaml", "extends: ../lib/base.yaml\n");

        let projects = compose(root, &[app]).await;

        assert!(projects.iter().any(|p| p.config.name == "shared"));
    }

    #[tokio::test]
    async fn a_project_without_any_name_fails_at_finalization() {
        let dir = tmp();
        let root = dir.path();
        let app = write(root, "app/project.omni.yaml", "description: d\n");

        let err = ProjectConfigLoader::new(&RealSys, root)
            .load_project_configs(&[app])
            .await
            .unwrap_err();

        assert_eq!(
            err.kind(),
            ProjectConfigLoaderErrorKind::MissingProjectName
        );
    }

    #[tokio::test]
    async fn base_is_declaration_local() {
        let dir = tmp();
        let root = dir.path();
        write(root, "lib/base.yaml", "name: base\nbase: true\n");
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../lib/base.yaml\n",
        );

        let projects = compose(root, &[app]).await;

        assert!(!named(&projects, "app").config.base);
        assert!(named(&projects, "base").config.base);
    }

    #[tokio::test]
    async fn task_extension_keeps_omitted_fields_absent() {
        let dir = tmp();
        let root = dir.path();
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\ncache:\n  output:\n    logs: false\ntasks:\n  tpl:\n    base: true\n    exec: x\n  t:\n    extends: tpl\n",
        );

        let projects = compose(root, &[app]).await;

        let app = named(&projects, "app");
        assert!(!app.task_cache["t"].output.logs);
        assert!(!app.config.tasks.as_map().contains_key("tpl"));
    }

    async fn loaded(root: &Path, files: &[PathBuf]) -> LoadedProjects {
        ProjectConfigLoader::new(&RealSys, root)
            .load_project_configs(files)
            .await
            .unwrap()
    }

    fn names(layers: &[&LoadedLayer]) -> Vec<String> {
        layers
            .iter()
            .map(|l| l.layer().name.as_value().cloned().unwrap_or_default())
            .collect()
    }

    #[tokio::test]
    async fn cache_enablement_keeps_the_deciding_file_through_inheritance() {
        let dir = tmp();
        let root = dir.path();
        let base = write(
            root,
            "shared/base.yaml",
            "name: base\nbase: true\ncache:\n  enabled: false\ntasks:\n  tpl:\n    base: true\n    exec: x\n    cache:\n      enabled: true\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../shared/base.yaml\ncache:\n  output:\n    logs: false\ntasks:\n  plain:\n    exec: x\n    dependencies:\n      - \"^plain\"\n  inherited:\n    extends: tpl\n  overridden:\n    extends: tpl\n    cache:\n      enabled: true\n",
        );
        let no_setting = write(
            root,
            "fallback/project.omni.yaml",
            "name: fallback\ntasks:\n  plain:\n    exec: x\n    dependencies:\n      - \"^plain\"\n",
        );
        let projects = loaded(root, &[app.clone(), no_setting]).await;
        let composed = named(&projects.projects, "app");
        for (task, value, file) in [
            ("plain", false, base.as_path()),
            ("inherited", true, base.as_path()),
            ("overridden", true, app.as_path()),
        ] {
            assert_eq!(composed.task_cache_enabled[task].value, value);
            assert_eq!(
                composed.task_cache_enabled_file[task].path().unwrap(),
                file
            );
        }
        assert!(!composed.task_cache_enabled_file.contains_key("tpl"));
        assert!(
            named(&projects.projects, "fallback")
                .task_cache_enabled_file
                .is_empty()
        );
    }

    #[tokio::test]
    async fn raw_layers_follow_closure_order_and_apply_a_diamond_once() {
        let dir = tmp();
        let root = dir.path();
        write(root, "lib/top.yaml", "name: top\nbase: true\n");
        write(root, "lib/l.yaml", "name: l\nextends: top.yaml\n");
        write(root, "lib/r.yaml", "name: r\nextends: top.yaml\n");
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: [../lib/l.yaml, ../lib/r.yaml]\n",
        );

        let projects = loaded(root, std::slice::from_ref(&app)).await;
        let layers = projects.raw_layers(&app).unwrap();
        let order = names(&layers);

        assert_eq!(order.first().map(String::as_str), Some("top"));
        assert_eq!(order.last().map(String::as_str), Some("app"));
        assert_eq!(order.iter().filter(|n| *n == "top").count(), 1);
        assert_eq!(order.len(), 4);
    }

    #[tokio::test]
    async fn raw_layers_replay_to_the_composed_project() {
        let dir = tmp();
        let root = dir.path();
        write(
            root,
            "lib/a.yaml",
            "name: a\nbase: true\ndependencies: [x]\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../lib/a.yaml\ndependencies:\n  append: [y]\n",
        );

        let projects = loaded(root, std::slice::from_ref(&app)).await;
        let mut iter = projects.raw_layers(&app).unwrap().into_iter().cloned();
        let mut replayed = iter.next().unwrap();
        for l in iter {
            replayed.merge(l);
        }
        let finalized = replayed.finalize_composed().unwrap();

        assert_eq!(deps(&finalized), ["x", "y"]);
        assert_eq!(deps(named(&projects.projects, "app")), ["x", "y"]);
    }

    #[tokio::test]
    async fn raw_layers_keep_operations_and_per_layer_origin() {
        let dir = tmp();
        let root = dir.path();
        let base = write(
            root,
            "shared/base.yaml",
            "name: base\nbase: true\ndependencies:\n  replace: [b]\ncache:\n  key:\n    files: ['@project/in.txt']\n",
        );
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../shared/base.yaml\ndependencies:\n  append: [c]\n",
        );

        let projects = loaded(root, std::slice::from_ref(&app)).await;
        let layers = projects.raw_layers(&app).unwrap();

        assert_eq!(layers[0].file(), &OmniPath::from(base));
        assert_eq!(layers[0].dir(), &OmniPath::from(root.join("shared")));
        assert_eq!(layers[1].file(), &OmniPath::from(app));
        assert_eq!(layers[1].dir(), &OmniPath::from(root.join("app")));
        let ops = |l: &LoadedLayer| {
            serde_json::to_value(&l.layer().dependencies).unwrap()
        };
        assert_eq!(ops(layers[0]), serde_json::json!({"replace": ["b"]}));
        assert_eq!(ops(layers[1]), serde_json::json!({"append": ["c"]}));
        let key_files = layers[0]
            .layer()
            .cache
            .as_value()
            .cloned()
            .unwrap()
            .key
            .into_value()
            .unwrap()
            .files
            .into_value()
            .unwrap()
            .into_config()
            .normalize();
        assert_eq!(
            key_files.include[0].path().unwrap(),
            root.join("shared/in.txt")
        );
    }

    #[tokio::test]
    async fn extending_a_file_never_imports_the_extended_roots_defaults() {
        let dir = tmp();
        let root = dir.path();
        // The extended root has its own effective defaults once finalized,
        // but its raw layer holds only what the file says.
        write(root, "lib/base.yaml", "name: base\nbase: true\n");
        let app = write(
            root,
            "app/project.omni.yaml",
            "name: app\nextends: ../lib/base.yaml\n",
        );

        let projects = loaded(root, std::slice::from_ref(&app)).await;
        let layers = projects.raw_layers(&app).unwrap();

        for layer in &layers {
            assert!(layer.layer().cache.is_absent());
            assert!(
                layer
                    .layer()
                    .tasks
                    .as_value()
                    .is_none_or(|tasks| tasks.as_map().is_empty())
            );
            assert!(layer.layer().dependencies.is_absent());
            assert!(layer.layer().env.is_absent());
            assert!(layer.layer().output_logs.is_absent());
        }
        assert!(layers[0].layer().base);
        assert!(!layers[1].layer().base);
        assert!(!named(&projects.projects, "app").config.base);
    }

    #[tokio::test]
    async fn raw_layers_of_an_unknown_file_is_an_error() {
        let dir = tmp();
        let root = dir.path();
        let app = write(root, "app/project.omni.yaml", "name: app\n");

        let projects = loaded(root, &[app]).await;

        assert!(projects.raw_layers(&root.join("nope.yaml")).is_err());
    }
}

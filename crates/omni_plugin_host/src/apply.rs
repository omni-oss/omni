//! P04.3 standard host-managed `apply`.
//!
//! Workspace-selected application files are ordinary authored configuration
//! layers, loaded with the same extension-closure traversal and raw-layer
//! replay as explicit project files. They are resolved relative to the
//! workspace configuration file that declares them, but their `@project` paths
//! resolve against the effective inferred project root.
//!
//! Task entries in an application file patch only the originating activation's
//! inferred tasks. A patch for a task that activation did not infer is skipped
//! with an inspection reason; an unqualified own/upstream dependency on a task
//! the activation did not infer is omitted while the surrounding collection
//! operation is preserved.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use config_utils::Presence;
use omni_config_types::SingleOrMany;
use omni_configurations::{
    LoadConfigError, LoadedLayer, ProjectLayer, TaskLayer,
};
use omni_core::{ExtensionGraph, ExtensionGraphError};
use omni_types::{OmniPath, Root, TaskReference};
use path_clean::clean;
use system_traits::FsReadAsync;

/// One activation's workspace-selected application files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplySelection {
    /// Effective activation id.
    pub activation: String,
    /// File references in application order, as written in workspace
    /// configuration.
    pub files: Vec<String>,
    /// The workspace configuration file that declares them. Relative
    /// references resolve against its directory.
    pub declaring_file: PathBuf,
}

/// A task patch that did not apply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedApply {
    pub activation: String,
    pub file: Option<OmniPath>,
    /// The task key as written in the application file.
    pub task: String,
    /// The unqualified dependency or `with` reference that was omitted.
    pub reference: Option<String>,
    pub reason: ApplySkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplySkipReason {
    /// The activation did not infer that task at this root.
    TaskNotInferred,
    /// An unqualified own/upstream target was not inferred by this activation.
    DependencyTargetNotInferred,
}

impl ApplySkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TaskNotInferred => "task-not-inferred",
            Self::DependencyTargetNotInferred => {
                "dependency-target-not-inferred"
            }
        }
    }
}

/// Loaded and normalized application layers, plus inspection reasons.
#[derive(Debug, Clone, Default)]
pub struct ApplyReport {
    /// Raw layers in application order. Replay them where the activation
    /// contribution ends and before ordinary explicit project layers.
    pub layers: Vec<LoadedLayer>,
    /// The same layers grouped by the activation that selected them.
    pub by_activation: BTreeMap<String, Vec<LoadedLayer>>,
    pub skipped: Vec<SkippedApply>,
}

/// Load every selection's extension closure and normalize its task patches.
#[allow(clippy::result_large_err)]
pub async fn apply_files<TSys: FsReadAsync + Send + Sync>(
    sys: &TSys,
    workspace_root: &Path,
    project_root: &Path,
    inferred_tasks: &BTreeMap<String, BTreeSet<String>>,
    selections: &[ApplySelection],
) -> Result<ApplyReport, ApplyError> {
    let workspace_root = clean(
        std::path::absolute(workspace_root)
            .unwrap_or_else(|_| workspace_root.to_path_buf()),
    );
    let project_root = clean(
        std::path::absolute(project_root)
            .unwrap_or_else(|_| project_root.to_path_buf()),
    );
    let mut loaded: BTreeMap<PathBuf, LoadedLayer> = BTreeMap::new();
    let mut selected: Vec<(String, Vec<PathBuf>)> = Vec::new();

    for selection in selections {
        let declaring_file = std::path::absolute(&selection.declaring_file)
            .unwrap_or_else(|_| selection.declaring_file.clone());
        let declaring_dir = declaring_file.parent().ok_or_else(|| {
            ApplyError::NoParentDirectory {
                path: declaring_file.clone(),
            }
        })?;
        let mut roots = Vec::new();
        for file in &selection.files {
            let path = clean(declaring_dir.join(file));
            if !path.starts_with(&workspace_root) {
                return Err(ApplyError::OutsideWorkspace {
                    path,
                    workspace_root: workspace_root.to_path_buf(),
                });
            }
            load_closure(
                sys,
                &workspace_root,
                &project_root,
                &path,
                &mut loaded,
            )
            .await?;
            roots.push(path);
        }
        selected.push((selection.activation.clone(), roots));
    }

    let graph = if loaded.is_empty() {
        None
    } else {
        Some(ExtensionGraph::from_nodes(
            loaded.values().cloned().collect(),
        )?)
    };

    let mut report = ApplyReport::default();
    for (activation, roots) in selected {
        let inferred =
            inferred_tasks.get(&activation).cloned().unwrap_or_default();
        for root in roots {
            let id = OmniPath::from(root.clone());
            let raw = match &graph {
                Some(graph) => graph.raw_layers_by_id(&id)?,
                None => Vec::new(),
            };
            for layer in raw {
                let layer = normalize_layer(
                    layer.clone(),
                    &activation,
                    &inferred,
                    &mut report.skipped,
                )?;
                report
                    .by_activation
                    .entry(activation.clone())
                    .or_default()
                    .push(layer.clone());
                report.layers.push(layer);
            }
        }
    }
    Ok(report)
}

#[allow(clippy::result_large_err)]
async fn load_closure<TSys: FsReadAsync + Send + Sync>(
    sys: &TSys,
    workspace_root: &Path,
    project_root: &Path,
    root: &Path,
    loaded: &mut BTreeMap<PathBuf, LoadedLayer>,
) -> Result<(), ApplyError> {
    let mut queue = vec![root.to_path_buf()];
    while let Some(path) = queue.pop() {
        if loaded.contains_key(&path) {
            continue;
        }
        let mut layer = ProjectLayer::load(path.as_path(), sys).await.map_err(
            |source| ApplyError::Load {
                path: path.clone(),
                source,
            },
        )?;
        let bases = enum_map::enum_map! {
            Root::Workspace => workspace_root,
            Root::Project => project_root,
        };
        layer.resolve_origin_paths(&bases);
        let Some(dir) = path.parent() else {
            return Err(ApplyError::NoParentDirectory { path: path.clone() });
        };
        let dir = dir.to_path_buf();
        let mut extendees = Vec::new();
        for extendee in layer
            .extends
            .as_value_mut()
            .into_iter()
            .flat_map(SingleOrMany::iter_mut)
        {
            if extendee.is_any_rooted() {
                extendee.resolve_in_place(&bases);
            }
            let resolved =
                clean(dir.join(extendee.path().map_err(|source| {
                    ApplyError::UnresolvedExtends {
                        path: path.clone(),
                        source,
                    }
                })?));
            if !resolved.starts_with(workspace_root) {
                return Err(ApplyError::OutsideWorkspace {
                    path: resolved,
                    workspace_root: workspace_root.to_path_buf(),
                });
            }
            *extendee = OmniPath::from(resolved.clone());
            extendees.push(resolved);
        }
        loaded.insert(
            path.clone(),
            LoadedLayer::from_file(path.into(), project_root.into(), layer),
        );
        queue.extend(extendees);
    }
    Ok(())
}

fn normalize_layer(
    loaded: LoadedLayer,
    activation: &str,
    inferred: &BTreeSet<String>,
    skipped: &mut Vec<SkippedApply>,
) -> Result<LoadedLayer, ApplyError> {
    // The application file's own `extends` and `base` were consumed by loading
    // and must never become project-extension or template markers. Inference
    // controls belong to the concrete discovered file, not to an applied layer.
    let file = loaded.file().clone();
    let mut normalized = loaded;
    let mut tasks = Presence::Absent;
    normalized.update_layer(|layer| {
        layer.base = false;
        layer.extends = Presence::Absent;
        layer.inference = Presence::Absent;
        tasks = std::mem::take(&mut layer.tasks);
    });
    let tasks = normalize_tasks(tasks, activation, inferred, &file, skipped)?;
    normalized.update_layer(|layer| layer.tasks = tasks);
    Ok(normalized)
}

fn normalize_tasks(
    tasks: Presence<omni_configurations::TaskMap>,
    activation: &str,
    inferred: &BTreeSet<String>,
    file: &OmniPath,
    skipped: &mut Vec<SkippedApply>,
) -> Result<Presence<omni_configurations::TaskMap>, ApplyError> {
    let Some(tasks) = tasks.into_value() else {
        return Ok(Presence::Absent);
    };
    let replace = tasks.is_replace();
    let merge = tasks.is_merge();
    let mut normalized = maps::Map::default();
    let mut authored_keys: BTreeMap<String, String> = BTreeMap::new();
    for (key, mut task) in tasks.into_map() {
        let target = applied_task_target(&key, activation);
        if !inferred.contains(&target) {
            skipped.push(SkippedApply {
                activation: activation.to_owned(),
                file: Some(file.clone()),
                task: omni_configurations::display_task_key(&key),
                reference: None,
                reason: ApplySkipReason::TaskNotInferred,
            });
            continue;
        }
        if let Some(first) = authored_keys.get(&target) {
            return Err(ApplyError::DuplicateAppliedTask {
                file: file.clone(),
                activation: activation.to_owned(),
                target: omni_configurations::display_task_key(&target),
                first: first.clone(),
                second: key,
            });
        }
        authored_keys.insert(target.clone(), key.clone());
        filter_task_refs(&mut task, activation, inferred, file, &key, skipped);
        normalized.insert(target, task);
    }
    let map = if replace {
        omni_configurations::TaskMap::replace_with_profile(normalized)
    } else if merge {
        omni_configurations::TaskMap::merge_with_profile(normalized)
    } else {
        omni_configurations::TaskMap::value_with_profile(normalized)
    };
    Ok(Presence::Value(map))
}

fn applied_task_target(key: &str, activation: &str) -> String {
    if let Some(literal) = omni_configurations::literal_task_key_parts(key) {
        return omni_configurations::scoped_task_key(activation, literal);
    }
    if let Some((plugin, task)) =
        omni_configurations::scoped_task_key_parts(key)
    {
        return omni_configurations::scoped_task_key(plugin, task);
    }
    match TaskReference::parse(key) {
        Ok(reference) => {
            omni_configurations::scoped_task_key(activation, reference.task())
        }
        Err(_) => key.to_owned(),
    }
}

fn filter_task_refs(
    task: &mut TaskLayer,
    activation: &str,
    inferred: &BTreeSet<String>,
    file: &OmniPath,
    authored_key: &str,
    skipped: &mut Vec<SkippedApply>,
) {
    for declaration in task.declarations_mut() {
        if let Presence::Value(extends) = &mut declaration.extends {
            match extends {
                SingleOrMany::Single(spelling) => {
                    *spelling = scope_extends(activation, spelling);
                }
                SingleOrMany::Many(spellings) => {
                    for spelling in spellings {
                        *spelling = scope_extends(activation, spelling);
                    }
                }
            }
        }
        for field in [&mut declaration.dependencies, &mut declaration.with] {
            let Presence::Value(list) = field else {
                continue;
            };
            if list.as_vec().is_empty() {
                continue;
            }
            let mut omitted = Vec::new();
            list.as_vec_mut().retain_mut(|reference| {
                if let omni_configurations::TaskDependencyConfiguration::ExplicitProject {
                    project,
                    task,
                }
                | omni_configurations::TaskDependencyConfiguration::ExplicitProjectLiteral {
                    project,
                    task,
                } = &*reference
                {
                    let project = project.clone();
                    let task = task.clone();
                    *reference =
                        omni_configurations::TaskDependencyConfiguration::ScopedExplicitProject {
                            project,
                            plugin: activation.to_owned(),
                            task,
                        };
                    return true;
                }
                let upstream = match &*reference {
                    omni_configurations::TaskDependencyConfiguration::Own {
                        ..
                    }
                    | omni_configurations::TaskDependencyConfiguration::OwnLiteral {
                        ..
                    } => false,
                    omni_configurations::TaskDependencyConfiguration::Upstream {
                        ..
                    }
                    | omni_configurations::TaskDependencyConfiguration::UpstreamLiteral {
                        ..
                    } => true,
                    _ => return true,
                };
                let local = reference.task().to_owned();
                if inferred.contains(&omni_plugin_host_qualify(
                    activation, &local,
                )) {
                    *reference = if upstream {
                        omni_configurations::TaskDependencyConfiguration::ScopedUpstream {
                            plugin: activation.to_owned(),
                            task: local,
                        }
                    } else {
                        omni_configurations::TaskDependencyConfiguration::ScopedOwn {
                            plugin: activation.to_owned(),
                            task: local,
                        }
                    };
                    true
                } else {
                    omitted.push(local);
                    false
                }
            });
            for reference in omitted {
                skipped.push(SkippedApply {
                    activation: activation.to_owned(),
                    file: Some(file.clone()),
                    task: omni_configurations::display_task_key(authored_key),
                    reference: Some(reference),
                    reason: ApplySkipReason::DependencyTargetNotInferred,
                });
            }
        }
    }
}

fn scope_extends(activation: &str, spelling: &str) -> String {
    let Ok(reference) = TaskReference::parse(spelling) else {
        return spelling.to_owned();
    };
    if reference.plugin().is_some()
        || reference.project().is_some()
        || reference.upstream()
    {
        return spelling.to_owned();
    }
    TaskReference::from_raw_components(
        false,
        None,
        Some(activation.to_owned()),
        reference.task().to_owned(),
    )
    .map(|reference| reference.format())
    .unwrap_or_else(|_| spelling.to_owned())
}

fn omni_plugin_host_qualify(activation: &str, local: &str) -> String {
    omni_configurations::scoped_task_key(activation, local)
}

/// A failure while loading or normalizing application files.
#[derive(Debug, thiserror::Error)]
pub enum ApplyError {
    #[error("apply file `{path}` has no parent directory")]
    NoParentDirectory { path: PathBuf },
    #[error(
        "apply file `{path}` is outside the workspace root `{workspace_root}`"
    )]
    OutsideWorkspace {
        path: PathBuf,
        workspace_root: PathBuf,
    },
    #[error("could not load apply file `{path}`: {source}")]
    Load {
        path: PathBuf,
        #[source]
        source: LoadConfigError,
    },
    #[error("apply file `{path}` has an unresolved `extends` path: {source}")]
    UnresolvedExtends {
        path: PathBuf,
        #[source]
        source: omni_types::OmniPathError,
    },
    #[error(
        "apply file `{file}` in activation `{activation}` declares task keys `{first}` and `{second}`, which both target `{target}`"
    )]
    DuplicateAppliedTask {
        file: OmniPath,
        activation: String,
        target: String,
        first: String,
        second: String,
    },
    #[error(transparent)]
    ExtensionGraph(#[from] ExtensionGraphError),
}

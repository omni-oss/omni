use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use derive_new::new;
use dir_walker::DirWalker;
use omni_configuration_discovery::ConfigurationDiscovery;
use omni_configurations::{FinalizedProject, InferenceMode};
use omni_path_utils::{ProjectRootId, WorkspacePath};
use omni_plugin_configurations::{MarkerDeclaration, MarkerKind};
use thiserror::Error;

use crate::{ConfigLocation, LogicalProjectKey, constants};
use crate::{ContextError, ContextSys, context::ContextErrorInner};

/// Validate only selected concrete files, never the `extends` closure.
#[allow(clippy::result_large_err)]
pub(crate) fn validate_project_roots<TSys: ContextSys>(
    files: &[PathBuf],
    sys: &TSys,
) -> Result<(), ContextError> {
    #[derive(Default)]
    struct RootFiles {
        names: BTreeSet<OsString>,
        selected_paths: BTreeSet<PathBuf>,
    }

    let mut roots: BTreeMap<PathBuf, RootFiles> = BTreeMap::new();
    for file in files {
        if let (Some(parent), Some(name)) = (file.parent(), file.file_name()) {
            let root = sys.fs_canonicalize(parent)?;
            let files = roots.entry(root).or_default();
            // Different spellings of a parent must not turn one manifest into
            // multiple files. Retain every selected spelling for diagnostics.
            files.names.insert(name.to_os_string());
            files.selected_paths.insert(file.clone());
        }
    }
    let conflicts: BTreeMap<_, _> = roots
        .into_iter()
        .filter(|(_, files)| files.names.len() > 1)
        .map(|(root, files)| (root, files.selected_paths))
        .collect();
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(ContextErrorInner::DuplicateProjectFiles { conflicts }.into())
    }
}

#[derive(Debug, Clone)]
pub struct ProjectDiscovery<'a> {
    discovery: ConfigurationDiscovery<'a, String, String, String>,
    markers: Vec<MarkerDeclaration>,
}

static IGNORE_FILES: LazyLock<[String; 1]> =
    LazyLock::new(|| [constants::OMNI_IGNORE.to_string()]);

static CONFIG_FILES: LazyLock<Vec<String>> = LazyLock::new(|| {
    constants::SUPPORTED_EXTENSIONS
        .iter()
        .map(|ext| constants::PROJECT_OMNI.replace("{ext}", ext))
        .collect()
});

impl<'a> ProjectDiscovery<'a> {
    pub fn new(
        root_dir: &'a Path,
        include_patterns: &'a [String],
        exclude_patterns: &'a [String],
    ) -> Self {
        Self {
            discovery: ConfigurationDiscovery::new(
                root_dir,
                include_patterns,
                exclude_patterns,
                &CONFIG_FILES[..],
                &IGNORE_FILES[..],
                "project",
            ),
            markers: Vec::new(),
        }
    }

    /// Add the enabled plugins' static marker declarations to the same walk.
    pub fn with_markers(mut self, markers: &[MarkerDeclaration]) -> Self {
        self.markers = markers.to_vec();
        self
    }
}

impl<'a> ProjectDiscovery<'a> {
    /// Zero-marker compatibility wrapper: explicit files only.
    pub async fn discover_project_files_with_walker<TDirWalker: DirWalker>(
        &self,
        walker: &TDirWalker,
    ) -> Result<Vec<DiscoveredPath>, ProjectDiscoveryError> {
        let discovered = self.discover_with_markers(walker).await?;

        Ok(discovered
            .explicit_files
            .into_iter()
            .map(DiscoveredPath::new_real)
            .collect())
    }

    /// One walk that returns explicit project files and grouped marker hits.
    pub async fn discover_with_markers<TDirWalker: DirWalker>(
        &self,
        walker: &TDirWalker,
    ) -> Result<DiscoveredProjectPaths, ProjectDiscoveryError> {
        let marker_names = self
            .markers
            .iter()
            .map(|marker| marker.marker.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let discovered = self
            .discovery
            .discover_with_walker_and_markers(walker, &marker_names)
            .await?;

        let mut by_name: BTreeMap<&str, Vec<&MarkerDeclaration>> =
            BTreeMap::new();
        for marker in &self.markers {
            by_name.entry(marker.marker.as_str()).or_default().push(marker);
        }

        let mut marker_hits = Vec::new();
        for file in discovered.marker_files {
            let Some(name) = file.file_name().and_then(|name| name.to_str())
            else {
                continue;
            };
            for declaration in by_name.get(name).into_iter().flatten() {
                marker_hits.push(MarkerHit {
                    activation: declaration.activation.clone(),
                    marker: declaration.marker.clone(),
                    kind: declaration.kind,
                    file: file.clone(),
                });
            }
        }
        marker_hits.sort_by(|a, b| {
            (&a.activation, &a.marker, a.kind, &a.file).cmp(&(
                &b.activation,
                &b.marker,
                b.kind,
                &b.file,
            ))
        });

        Ok(DiscoveredProjectPaths {
            explicit_files: discovered.config_files,
            marker_hits,
        })
    }
}

/// A marker file observed by the shared walk.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct MarkerHit {
    pub activation: String,
    pub marker: String,
    pub kind: MarkerKind,
    /// Walker path; [`build_root_index`] canonicalizes it before it reaches a
    /// [`RootCandidate`].
    pub file: PathBuf,
}

/// Explicit files and marker hits from one walk.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveredProjectPaths {
    pub(crate) explicit_files: Vec<PathBuf>,
    pub(crate) marker_hits: Vec<MarkerHit>,
}

impl DiscoveredProjectPaths {
    pub fn explicit_files(&self) -> &[PathBuf] {
        &self.explicit_files
    }

    pub fn marker_hits(&self) -> &[MarkerHit] {
        &self.marker_hits
    }
}

/// How a discovered root participates in project selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    /// A project marker with no explicit file and no accepted inference yet.
    InferredOnly,
    /// An explicit file that may receive inference.
    Extend,
    /// An explicit file that bypasses inference.
    Replace,
    /// An explicit `base: true` template; never runnable.
    BaseTemplate,
    /// An explicit file with no project marker.
    ExplicitOnly,
    /// Only evidence markers (lockfiles/workspace declarations); no project.
    EvidenceOnly,
}

/// One canonical root and its classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootCandidate {
    pub root: ProjectRootId,
    /// Canonical root directory.
    pub root_dir: PathBuf,
    /// Canonical concrete explicit file, when the root has one.
    pub explicit_file: Option<PathBuf>,
    /// Canonical marker hits, sorted.
    pub markers: Vec<MarkerHit>,
    pub kind: RootKind,
    /// Activations eligible to infer at this root. Empty for replace, base,
    /// explicit-only and evidence-only roots.
    pub eligible_activations: BTreeSet<String>,
}

/// The classified roots of one pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootIndex {
    /// Sorted by `ProjectRootId`.
    pub roots: Vec<RootCandidate>,
    /// Explicit files whose relative path could not become a `ProjectRootId`.
    /// They still load; they are absent from `roots`.
    pub unindexed_explicit_files: Vec<PathBuf>,
}

/// Pre-classification groups built from one walk.
#[derive(Debug, Default)]
pub(crate) struct RawRootIndex {
    groups: Vec<RawRootGroup>,
    unindexed_explicit_files: Vec<PathBuf>,
}

#[derive(Debug)]
struct RawRootGroup {
    root: ProjectRootId,
    canonical_dir: PathBuf,
    explicit_files: Vec<PathBuf>,
    marker_hits: Vec<MarkerHit>,
}

/// Convert a canonical root directory to a workspace identity.
///
/// The conversion deliberately strips the canonical workspace root first:
/// `WorkspacePath::from_os_path` refuses a non-UTF-8 root string, but a
/// non-UTF-8 workspace root can still contain UTF-8 project directories.
fn workspace_path_for(
    root: &Path,
    dir: &Path,
) -> Result<WorkspacePath, ()> {
    let relative = dir.strip_prefix(root).map_err(|_| ())?;
    if relative.as_os_str().is_empty() {
        return Ok(WorkspacePath::root());
    }
    let mut text = relative.to_str().ok_or(())?.to_string();
    if cfg!(windows) {
        text = text.replace('\\', "/");
    }
    WorkspacePath::parse(&text).map_err(|_| ())
}

/// Group explicit files and marker hits by canonical parent directory.
///
/// Explicit files are never dropped from loading. A group whose relative path
/// cannot become a [`WorkspacePath`] is:
/// - an error when it has at least one `Project` marker, because a candidate
///   root cannot be classified;
/// - recorded in `unindexed_explicit_files` with a warning when it has explicit
///   files but no `Project` marker;
/// - dropped with a warning when it is marker-only evidence.
#[allow(clippy::result_large_err)]
pub(crate) fn build_root_index<TSys: ContextSys>(
    discovered: DiscoveredProjectPaths,
    canonical_root_dir: &Path,
    sys: &TSys,
) -> Result<RawRootIndex, ContextError> {
    let mut groups: BTreeMap<PathBuf, (Vec<PathBuf>, Vec<MarkerHit>)> =
        BTreeMap::new();

    for file in discovered.explicit_files {
        let parent = file.parent().ok_or_else(|| {
            ContextErrorInner::Internal(format!(
                "project file has no parent: {file:?}"
            ))
        })?;
        let dir = sys.fs_canonicalize(parent)?;
        groups.entry(dir).or_default().0.push(file);
    }

    for hit in discovered.marker_hits {
        let file = sys.fs_canonicalize(&hit.file).unwrap_or(hit.file.clone());
        let parent = file.parent().ok_or_else(|| {
            ContextErrorInner::Internal(format!(
                "marker file has no parent: {file:?}"
            ))
        })?;
        let dir = sys.fs_canonicalize(parent)?;
        groups.entry(dir).or_default().1.push(MarkerHit {
            file,
            ..hit
        });
    }

    let mut raw = RawRootIndex::default();
    for (canonical_dir, (mut explicit_files, mut marker_hits)) in groups {
        marker_hits.sort();
        explicit_files.sort();
        match workspace_path_for(canonical_root_dir, &canonical_dir) {
            Ok(path) => raw.groups.push(RawRootGroup {
                root: ProjectRootId::new(path),
                canonical_dir,
                explicit_files,
                marker_hits,
            }),
            Err(()) => {
                let has_project_marker = marker_hits
                    .iter()
                    .any(|hit| hit.kind == MarkerKind::Project);
                if has_project_marker {
                    let path = explicit_files
                        .first()
                        .cloned()
                        .or_else(|| marker_hits.first().map(|hit| hit.file.clone()))
                        .unwrap_or(canonical_dir);
                    return Err(
                        ContextErrorInner::ProjectRootNotRepresentable { path }
                            .into(),
                    );
                }
                if explicit_files.is_empty() {
                    tracing::warn!(
                        ?canonical_dir,
                        "dropping an evidence-only marker root outside workspace identity"
                    );
                } else {
                    tracing::warn!(
                        ?canonical_dir,
                        "project root is not representable as a workspace path; it still loads but is not classified"
                    );
                    raw.unindexed_explicit_files.extend(explicit_files);
                }
            }
        }
    }

    raw.groups.sort_by(|a, b| a.root.cmp(&b.root));
    raw.unindexed_explicit_files.sort();
    Ok(raw)
}

/// Apply the §6.1/§7.1 root classification to the grouped roots.
#[allow(clippy::result_large_err)]
pub(crate) fn classify_roots<TSys: ContextSys>(
    raw: RawRootIndex,
    projects: &[FinalizedProject],
    enabled_activations: &BTreeSet<String>,
    sys: &TSys,
) -> Result<RootIndex, ContextError> {
    let mut by_file = BTreeMap::new();
    for project in projects {
        let Some(file) = &project.file else {
            continue;
        };
        let path = file.path().map_err(|error| {
            ContextErrorInner::Internal(format!(
                "project config path is unresolved: {error}"
            ))
        })?;
        let canonical = sys
            .fs_canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf());
        by_file.insert(canonical, project);
    }

    let mut roots = Vec::with_capacity(raw.groups.len());
    for group in raw.groups {
        let explicit_file = group.explicit_files.first().cloned();
        let project = match &explicit_file {
            Some(file) => Some(*by_file.get(file).ok_or_else(|| {
                ContextErrorInner::Internal(format!(
                    "discovered project file was not finalized: {file:?}"
                ))
            })?),
            None => None,
        };

        if let (Some(file), Some(project)) = (&explicit_file, project) {
            for plugin in &project.config.inference.plugins {
                if !enabled_activations.contains(plugin) {
                    return Err(ContextErrorInner::InferencePluginNotEnabled {
                        path: file.clone(),
                        plugin: plugin.clone(),
                    }
                    .into());
                }
            }
        }

        let has_project_marker = group
            .marker_hits
            .iter()
            .any(|hit| hit.kind == MarkerKind::Project);
        let kind = match project {
            Some(project) if project.config.base => RootKind::BaseTemplate,
            Some(project)
                if project.config.inference.mode == InferenceMode::Replace =>
            {
                RootKind::Replace
            }
            Some(_) if has_project_marker => RootKind::Extend,
            Some(_) => RootKind::ExplicitOnly,
            None if has_project_marker => RootKind::InferredOnly,
            None => RootKind::EvidenceOnly,
        };

        let mut eligible_activations = BTreeSet::new();
        if matches!(kind, RootKind::InferredOnly | RootKind::Extend) {
            let allowlist = project.map(|project| &project.config.inference.plugins);
            for hit in &group.marker_hits {
                if hit.kind != MarkerKind::Project {
                    continue;
                }
                let allowed = allowlist.is_none_or(|plugins| {
                    plugins.is_empty() || plugins.contains(&hit.activation)
                });
                if allowed {
                    eligible_activations.insert(hit.activation.clone());
                }
            }
        }

        roots.push(RootCandidate {
            root: group.root,
            root_dir: group.canonical_dir,
            explicit_file,
            markers: group.marker_hits,
            kind,
            eligible_activations,
        });
    }

    Ok(RootIndex {
        roots,
        unindexed_explicit_files: raw.unindexed_explicit_files,
    })
}

#[derive(Debug, Clone, new)]
pub enum DiscoveredPath {
    Real {
        #[new(into)]
        file: PathBuf,
    },
    /// A project with no config file. No discovery source produces these yet.
    #[allow(unused)]
    Virtual {
        #[new(into)]
        dir: PathBuf,
    },
}

/// Discovery results split by how each project's configuration is located.
#[derive(Debug, Default)]
pub(crate) struct ClassifiedPaths {
    /// Real config files, the only paths that may be read or hashed.
    pub files: Vec<PathBuf>,
    /// Projects with no config file, identified by their logical key.
    pub virtual_locations: Vec<ConfigLocation>,
}

impl ClassifiedPaths {
    /// Split `paths`, keeping only real files accepted by `keep_file`.
    /// A virtual project outside `root_dir` has no valid key and is dropped.
    pub fn classify(
        paths: Vec<DiscoveredPath>,
        root_dir: &Path,
        keep_file: impl Fn(&Path) -> bool,
    ) -> Self {
        let mut out = Self::default();
        for path in paths {
            match path {
                DiscoveredPath::Real { file } => {
                    if keep_file(&file) {
                        out.files.push(file);
                    }
                }
                DiscoveredPath::Virtual { dir } => {
                    match WorkspacePath::from_os_path(root_dir, &dir) {
                        Ok(root) => out.virtual_locations.push(
                            ConfigLocation::Virtual(LogicalProjectKey::new(
                                ProjectRootId::new(root),
                            )),
                        ),
                        Err(error) => tracing::warn!(
                            ?dir,
                            %error,
                            "ignoring virtual project outside the workspace"
                        ),
                    }
                }
            }
        }
        out
    }
}

#[derive(Error, Debug, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(delegate)]
pub struct ProjectDiscoveryError(
    #[from] pub(crate) omni_configuration_discovery::error::Error,
);

#[cfg(test)]
mod tests {
    use omni_diagnostic::Diagnostic as _;
    use system_traits::impls::RealSys;

    use super::*;

    #[test]
    fn duplicate_roots_report_all_formats_in_stable_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = vec![];
        for project in ["a", "b"] {
            let root = dir.path().join(project);
            std::fs::create_dir(&root).unwrap();
            for ext in ["yaml", "yml", "json", "toml"] {
                files.push(root.join(format!("project.omni.{ext}")));
            }
        }
        for count in [2, 3, 4, 8] {
            let mut selected = files[..count].to_vec();
            let error =
                validate_project_roots(&selected, &RealSys).unwrap_err();
            assert_eq!(error.code(), "workspace.duplicate_project_files");
            let details = error.details().unwrap();
            let conflicts = details["conflicts"].as_object().unwrap();
            assert_eq!(
                conflicts
                    .values()
                    .map(|v| v.as_array().unwrap().len())
                    .sum::<usize>(),
                count
            );
            for file in &selected {
                assert!(error.to_string().contains(&format!("{file:?}")));
            }
            assert!(error.hints()[0].contains("projects"));
            selected.reverse();
            let reversed =
                validate_project_roots(&selected, &RealSys).unwrap_err();
            assert_eq!(error.to_string(), reversed.to_string());
            assert_eq!(error.details(), reversed.details());
        }
    }

    #[test]
    fn separate_roots_and_repeated_hits_are_not_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let file = dir.path().join("project.omni.yaml");
        validate_project_roots(
            &[file.clone(), file, child.join("project.omni.json")],
            &RealSys,
        )
        .unwrap();
        validate_project_roots(&[], &RealSys).unwrap();
    }

    #[test]
    fn aliases_of_one_selected_file_do_not_count_as_distinct_files() {
        let dir = tempfile::tempdir().unwrap();
        let child = dir.path().join("child");
        std::fs::create_dir(&child).unwrap();
        let file = dir.path().join("project.omni.yaml");
        std::fs::write(&file, "name: app\n").unwrap();
        validate_project_roots(
            &[file, child.join("../project.omni.yaml")],
            &RealSys,
        )
        .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn parent_symlinks_share_a_canonical_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("real");
        let alias = dir.path().join("alias");
        std::fs::create_dir(&root).unwrap();
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        std::fs::write(root.join("project.omni.yaml"), "name: app\n").unwrap();
        let mut selected = vec![
            root.join("project.omni.yaml"),
            alias.join("project.omni.yaml"),
        ];
        validate_project_roots(&selected, &RealSys).unwrap();
        selected.push(alias.join("project.omni.json"));
        let error = validate_project_roots(&selected, &RealSys).unwrap_err();
        let details = error.details().unwrap();
        let canonical = std::fs::canonicalize(root).unwrap();
        assert!(
            details["conflicts"]
                .get(canonical.to_str().unwrap())
                .is_some()
        );
        for path in &selected {
            assert!(error.to_string().contains(&format!("{path:?}")));
        }
        selected.reverse();
        assert_eq!(
            error.details(),
            validate_project_roots(&selected, &RealSys)
                .unwrap_err()
                .details()
        );
    }

    #[test]
    fn classification_keeps_files_and_virtual_projects_apart() {
        let root = Path::new("/w");
        let paths = vec![
            DiscoveredPath::new_real("/w/a/project.omni.yaml"),
            DiscoveredPath::new_virtual("/w/b"),
            DiscoveredPath::new_real("/w/.cache/x/project.omni.yaml"),
        ];

        let out = ClassifiedPaths::classify(paths, root, |p| {
            !p.starts_with("/w/.cache")
        });

        assert_eq!(out.files, vec![PathBuf::from("/w/a/project.omni.yaml")]);
        assert_eq!(out.virtual_locations.len(), 1);
        let loc = &out.virtual_locations[0];
        assert_eq!(loc.file_path(), None);
        assert_eq!(loc.logical_key().unwrap().to_string(), "project:b");
    }

    #[test]
    fn reordered_marker_hits_produce_the_same_index() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        for path in ["a/package.json", "b/package.json", "pnpm-lock.yaml"] {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"{}").unwrap();
        }
        let hit = |file: &str, activation: &str, kind| MarkerHit {
            activation: activation.to_string(),
            marker: file.rsplit('/').next().unwrap().to_string(),
            kind,
            file: root.join(file),
        };
        let mut hits = vec![
            hit("a/package.json", "js", MarkerKind::Project),
            hit("b/package.json", "js", MarkerKind::Project),
            hit("pnpm-lock.yaml", "js", MarkerKind::Evidence),
        ];
        let forward = build_root_index(
            DiscoveredProjectPaths {
                explicit_files: vec![],
                marker_hits: hits.clone(),
            },
            &root,
            &RealSys,
        )
        .unwrap();
        hits.reverse();
        let reversed = build_root_index(
            DiscoveredProjectPaths {
                explicit_files: vec![],
                marker_hits: hits,
            },
            &root,
            &RealSys,
        )
        .unwrap();

        let classify = |raw| {
            classify_roots(
                raw,
                &[],
                &["js".to_string()].into_iter().collect(),
                &RealSys,
            )
            .unwrap()
        };
        assert_eq!(classify(forward), classify(reversed));
        let index = classify(
            build_root_index(
                DiscoveredProjectPaths {
                    explicit_files: vec![],
                    marker_hits: vec![hit(
                        "a/package.json",
                        "js",
                        MarkerKind::Project,
                    )],
                },
                &root,
                &RealSys,
            )
            .unwrap(),
        );
        assert_eq!(index.roots[0].kind, RootKind::InferredOnly);
    }

    #[test]
    fn virtual_project_outside_the_workspace_is_dropped() {
        let out = ClassifiedPaths::classify(
            vec![DiscoveredPath::new_virtual("/elsewhere/b")],
            Path::new("/w"),
            |_| true,
        );

        assert!(out.files.is_empty());
        assert!(out.virtual_locations.is_empty());
    }
}

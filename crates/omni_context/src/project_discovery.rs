use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use dir_walker::DirWalker;
use omni_configuration_discovery::ConfigurationDiscovery;
use omni_configurations::{FinalizedProject, InferenceMode};
use omni_path_utils::{ProjectRootId, WorkspacePath};
use omni_plugin_configurations::{MarkerDeclaration, MarkerKind};
use thiserror::Error;

use crate::constants;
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
            by_name
                .entry(marker.marker.as_str())
                .or_default()
                .push(marker);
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
    /// Walker path; [`build_root_index`] path-cleans it and canonicalizes only
    /// when it is outside the canonical root before it reaches a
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

/// One classified root and its classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootCandidate {
    pub root: ProjectRootId,
    /// Path-cleaned walker directory; canonicalized only when it is outside
    /// the canonical root.
    pub root_dir: PathBuf,
    /// Concrete explicit file from the same walker, when the root has one.
    pub explicit_file: Option<PathBuf>,
    /// Marker hits from the same walker, sorted.
    pub markers: Vec<MarkerHit>,
    pub kind: RootKind,
    /// Activations eligible to infer at this root. Empty for replace, base,
    /// explicit-only and evidence-only roots.
    pub eligible_activations: BTreeSet<String>,
    /// Declared marker names present in `root_dir` that the classification walk
    /// did not select (ignored, excluded or otherwise invisible to the walk).
    /// Recorded at classification, so membership revalidation can tell a marker
    /// that was already there from one that appeared after classification.
    pub unselected_markers: BTreeSet<String>,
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

#[cfg(feature = "plugin-host")]
impl RawRootIndex {
    /// True when at least one discovered root has a selected or unselected
    /// plugin marker.
    pub(crate) fn has_any_markers(&self) -> bool {
        self.groups.iter().any(|group| {
            !group.marker_hits.is_empty()
                || !group.unselected_markers.is_empty()
        })
    }

    /// Concrete explicit config files whose root has neither selected nor
    /// unselected plugin markers. Their `project.omni.yaml` cannot affect
    /// plugin classification or composition.
    pub(crate) fn explicit_only_files(&self) -> BTreeSet<PathBuf> {
        self.groups
            .iter()
            .filter(|group| {
                group.marker_hits.is_empty()
                    && group.unselected_markers.is_empty()
            })
            .flat_map(|group| group.explicit_files.iter().cloned())
            .collect()
    }
}

#[derive(Debug)]
struct RawRootGroup {
    root: ProjectRootId,
    dir: PathBuf,
    explicit_files: Vec<PathBuf>,
    marker_hits: Vec<MarkerHit>,
    unselected_markers: BTreeSet<String>,
}

/// Convert a canonical root directory to a workspace identity.
///
/// The conversion deliberately strips the canonical workspace root first:
/// `WorkspacePath::from_os_path` refuses a non-UTF-8 root string, but a
/// non-UTF-8 workspace root can still contain UTF-8 project directories.
fn workspace_path_for(root: &Path, dir: &Path) -> Result<WorkspacePath, ()> {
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

/// The declared marker names directly in `dir` that the walk did not select.
///
/// Probes only the unique declared marker filenames via `fs_symlink_metadata`
/// instead of listing every entry in `dir`, avoiding `opendir`/`readdir` over
/// large project directories when no markers matched.
#[allow(clippy::result_large_err)]
fn unselected_markers<TSys: ContextSys>(
    dir: &Path,
    selected: &[MarkerHit],
    unique_declared: &[&str],
    sys: &TSys,
) -> Result<BTreeSet<String>, ContextError> {
    if unique_declared.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut unselected = BTreeSet::new();
    for &name in unique_declared {
        let already_selected = selected.iter().any(|hit| {
            hit.file
                .file_name()
                .is_some_and(|file_name| file_name == name)
        });
        if already_selected {
            continue;
        }
        let path = dir.join(name);
        match sys.fs_symlink_metadata(&path) {
            Ok(_) => {
                unselected.insert(name.to_owned());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ContextErrorInner::Internal(format!(
                    "could not stat `{}` for marker membership: {error}",
                    path.display()
                ))
                .into());
            }
        }
    }
    Ok(unselected)
}

#[allow(clippy::result_large_err)]
fn grouped_parent<TSys: ContextSys>(
    root: &Path,
    parent: &Path,
    sys: &TSys,
) -> Result<PathBuf, ContextError> {
    let cleaned = path_clean::clean(parent);
    if cleaned.strip_prefix(root).is_err() {
        Ok(sys.fs_canonicalize(&cleaned).unwrap_or(cleaned))
    } else {
        Ok(cleaned)
    }
}

/// Group explicit files and marker hits by path-cleaned parent directory.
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
    declared: &[String],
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
        let dir = grouped_parent(canonical_root_dir, parent, sys)?;
        groups.entry(dir).or_default().0.push(file);
    }

    for hit in discovered.marker_hits {
        let file = path_clean::clean(&hit.file);
        let file = if file.strip_prefix(canonical_root_dir).is_err() {
            sys.fs_canonicalize(&file).unwrap_or(file)
        } else {
            file
        };
        let parent = file.parent().ok_or_else(|| {
            ContextErrorInner::Internal(format!(
                "marker file has no parent: {file:?}"
            ))
        })?;
        let dir = grouped_parent(canonical_root_dir, parent, sys)?;
        groups
            .entry(dir)
            .or_default()
            .1
            .push(MarkerHit { file, ..hit });
    }

    let unique_declared: Vec<&str> = declared
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut raw = RawRootIndex::default();
    for (dir, (mut explicit_files, mut marker_hits)) in groups {
        marker_hits.sort();
        explicit_files.sort();
        match workspace_path_for(canonical_root_dir, &dir) {
            Ok(path) => {
                let unselected_markers = unselected_markers(
                    &dir,
                    &marker_hits,
                    &unique_declared,
                    sys,
                )?;
                raw.groups.push(RawRootGroup {
                    root: ProjectRootId::new(path),
                    dir,
                    explicit_files,
                    marker_hits,
                    unselected_markers,
                })
            }
            Err(()) => {
                let has_project_marker = marker_hits
                    .iter()
                    .any(|hit| hit.kind == MarkerKind::Project);
                if has_project_marker {
                    let path = explicit_files
                        .first()
                        .cloned()
                        .or_else(|| {
                            marker_hits.first().map(|hit| hit.file.clone())
                        })
                        .unwrap_or(dir);
                    return Err(
                        ContextErrorInner::ProjectRootNotRepresentable { path }
                            .into(),
                    );
                }
                if explicit_files.is_empty() {
                    tracing::warn!(
                        ?dir,
                        "dropping an evidence-only marker root outside workspace identity"
                    );
                } else {
                    tracing::warn!(
                        ?dir,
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
pub(crate) fn validate_inference_allowlists(
    projects: &[FinalizedProject],
    discovered_files: &[PathBuf],
    enabled_activations: &BTreeSet<String>,
) -> Result<(), ContextError> {
    let discovered = discovered_files.iter().collect::<BTreeSet<_>>();
    for project in projects {
        let Some(plugins) = &project.config.inference.plugins else {
            continue;
        };
        if plugins.is_empty() {
            continue;
        }
        let Some(file) = &project.file else {
            continue;
        };
        let path = file.path().map_err(|error| {
            ContextErrorInner::Internal(format!(
                "project config path is unresolved: {error}"
            ))
        })?;
        // Only the concrete discovered file owns inference controls; a base
        // reached through `extends` must not fail the load for a stale id.
        if !discovered.contains(&path.to_path_buf()) {
            continue;
        }
        for plugin in plugins {
            if !enabled_activations.contains(plugin) {
                return Err(ContextErrorInner::InferencePluginNotEnabled {
                    path: path.to_path_buf(),
                    plugin: plugin.clone(),
                }
                .into());
            }
        }
    }
    Ok(())
}

#[allow(clippy::result_large_err)]
pub(crate) fn classify_roots<TSys: ContextSys>(
    raw: RawRootIndex,
    projects: &[FinalizedProject],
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
        // The shared walker already yields paths under the canonical root.
        // Canonicalize only as a fallback for a caller-supplied walker.
        by_file.insert(path.to_path_buf(), project);
    }

    let mut roots = Vec::with_capacity(raw.groups.len());
    for group in raw.groups {
        let explicit_file = group.explicit_files.first().cloned();
        let project = match &explicit_file {
            Some(file) => {
                let project = by_file.get(file).copied().or_else(|| {
                    let canonical = sys
                        .fs_canonicalize(file)
                        .unwrap_or_else(|_| file.clone());
                    by_file.get(&canonical).copied()
                });
                Some(project.ok_or_else(|| {
                    ContextErrorInner::Internal(format!(
                        "discovered project file was not finalized: {file:?}"
                    ))
                })?)
            }
            None => None,
        };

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
            let allowlist = project
                .and_then(|project| project.config.inference.plugins.as_ref());
            for hit in &group.marker_hits {
                if hit.kind != MarkerKind::Project {
                    continue;
                }
                let allowed = allowlist
                    .is_none_or(|plugins| plugins.contains(&hit.activation));
                if allowed {
                    eligible_activations.insert(hit.activation.clone());
                }
            }
        }

        roots.push(RootCandidate {
            root: group.root,
            root_dir: group.dir,
            unselected_markers: group.unselected_markers,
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

#[derive(Error, Debug, omni_diagnostic::Diagnostic)]
#[error(transparent)]
#[diagnostic(delegate)]
pub struct ProjectDiscoveryError(
    #[from] pub(crate) omni_configuration_discovery::error::Error,
);

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use dir_walker::{
        DirWalkerBase,
        impls::{
            InMemoryDirEntry, InMemoryDirWalker, InMemoryDirWalkerError,
            InMemoryMetadata, InMemoryWalkDir,
        },
    };
    use omni_diagnostic::Diagnostic as _;
    use system_traits::impls::RealSys;

    use super::*;

    struct CountingWalker {
        inner: InMemoryDirWalker,
        calls: Cell<usize>,
    }

    impl CountingWalker {
        fn new(entries: Vec<InMemoryDirEntry>) -> Self {
            Self {
                inner: InMemoryDirWalker::new(entries),
                calls: Cell::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.get()
        }
    }

    impl DirWalkerBase for CountingWalker {
        type DirEntry = InMemoryDirEntry;
        type Error = InMemoryDirWalkerError;
        type IterError = InMemoryDirWalkerError;
        type WalkDir = InMemoryWalkDir;

        fn base_walk_dir(
            &self,
            paths: &[&Path],
        ) -> Result<Self::WalkDir, Self::Error> {
            self.calls.set(self.calls.get() + 1);
            self.inner.base_walk_dir(paths)
        }
    }

    #[tokio::test]
    async fn marker_count_does_not_add_traversals() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let entries = vec![
            InMemoryDirEntry::new(
                root.join("a/package.json"),
                false,
                InMemoryMetadata::new(false, true),
            ),
            InMemoryDirEntry::new(
                root.join("b/Cargo.toml"),
                false,
                InMemoryMetadata::new(false, true),
            ),
        ];
        for count in [0, 1, 2, 5] {
            let walker = CountingWalker::new(entries.clone());
            let declarations = (0..count)
                .map(|index| {
                    MarkerDeclaration::new(
                        "js",
                        format!("marker-{index}.json"),
                        MarkerKind::Project,
                    )
                })
                .collect::<Vec<_>>();
            let discovered = ProjectDiscovery::new(&root, &[], &[])
                .with_markers(&declarations)
                .discover_with_markers(&walker)
                .await
                .unwrap();
            assert_eq!(walker.calls(), 1, "{count} declarations");
            assert_eq!(discovered.explicit_files().len(), 0);
            assert_eq!(discovered.marker_hits().len(), 0);
        }
    }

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
    fn parent_segments_in_a_walker_path_do_not_split_a_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::write(root.join("app/package.json"), b"{}").unwrap();
        let hit = MarkerHit {
            activation: "js".to_string(),
            marker: "package.json".to_string(),
            kind: MarkerKind::Project,
            file: root.join("app/../app/package.json"),
        };
        let raw = build_root_index(
            DiscoveredProjectPaths {
                explicit_files: vec![],
                marker_hits: vec![hit],
            },
            &root,
            &[],
            &RealSys,
        )
        .unwrap();
        assert_eq!(raw.groups.len(), 1);
        assert_eq!(raw.groups[0].dir, root.join("app"));
    }

    #[test]
    fn classification_rejects_a_discovered_file_with_no_finalized_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let file = root.join("app/project.omni.yaml");
        let raw = RawRootIndex {
            groups: vec![RawRootGroup {
                root: ProjectRootId::new(WorkspacePath::parse("app").unwrap()),
                dir: root.join("app"),
                explicit_files: vec![file],
                marker_hits: vec![],
                unselected_markers: BTreeSet::new(),
            }],
            unindexed_explicit_files: vec![],
        };
        let error = classify_roots(raw, &[], &RealSys).unwrap_err();
        assert!(error.to_string().contains("was not finalized"));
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
            &[],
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
            &[],
            &RealSys,
        )
        .unwrap();

        let classify = |raw| classify_roots(raw, &[], &RealSys).unwrap();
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
                &[],
                &RealSys,
            )
            .unwrap(),
        );
        assert_eq!(index.roots[0].kind, RootKind::InferredOnly);
    }
}

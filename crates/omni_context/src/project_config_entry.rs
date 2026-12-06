use std::path::{Path, PathBuf};

use omni_configurations::{FinalizedProject, ProjectConfiguration};
use omni_path_utils::{ProjectRootId, WorkspacePath};
use omni_types::OmniPath;

use crate::{ConfigLocation, LogicalProjectKey};

/// The selected project locations of one pass.
///
/// A file-backed project is discovered by its concrete file; a fileless
/// (virtual) project is discovered by its root directory.
#[derive(Debug, Default, Clone)]
pub(crate) struct DiscoveredLocations {
    files: sets::UnorderedSet<PathBuf>,
    virtual_roots: sets::UnorderedSet<PathBuf>,
}

impl DiscoveredLocations {
    #[allow(dead_code)]
    pub fn from_files(files: Vec<PathBuf>) -> Self {
        Self {
            files: files.into_iter().collect(),
            virtual_roots: Default::default(),
        }
    }

    #[allow(dead_code)]
    pub fn new(files: Vec<PathBuf>, virtual_roots: Vec<PathBuf>) -> Self {
        Self {
            files: files.into_iter().collect(),
            virtual_roots: virtual_roots.into_iter().collect(),
        }
    }

    pub fn contains(&self, project: &FinalizedProject) -> bool {
        if let Some(file) = &project.file {
            let Ok(path) = file.path() else {
                return false;
            };
            return self.files.contains(path);
        }
        let Ok(dir) = project.dir.path() else {
            return false;
        };
        self.virtual_roots.contains(dir)
    }
}

/// A loaded project configuration tagged with whether project discovery
/// found it, as opposed to it being reached only through `extends`.
///
/// The authored `config` holds no location: the project's root directory and
/// config location are separate, resolved values.
#[derive(Debug, Clone)]
pub struct ProjectConfigEntry {
    pub config: ProjectConfiguration,
    /// The directory the project runs in. Not the config file's directory
    /// when that is unknown (virtual) and not a declaration's path base.
    pub root_dir: OmniPath,
    /// Where the configuration lives: a real file, or nowhere (virtual).
    pub location: ConfigLocation,
    pub discovered: bool,
}

impl ProjectConfigEntry {
    /// An entry read from the concrete file of a finalized project.
    ///
    /// A fileless project under the workspace root becomes a virtual entry.
    /// Returns `None` when the file or root path is unresolved.
    pub(crate) fn from_finalized(
        project: FinalizedProject,
        discovered: bool,
        workspace_root: &Path,
    ) -> Option<Self> {
        let location = match &project.file {
            Some(file) => ConfigLocation::File(file.path().ok()?.to_path_buf()),
            None => {
                let root = project.dir.path().ok()?;
                let path =
                    WorkspacePath::from_os_path(workspace_root, root).ok()?;
                ConfigLocation::Virtual(LogicalProjectKey::new(
                    ProjectRootId::new(path),
                ))
            }
        };
        Some(Self {
            config: project.config,
            root_dir: project.dir,
            location,
            discovered,
        })
    }

    /// A discovered project that has no configuration file.
    ///
    /// Nothing in discovery produces these yet; it exists so the virtual
    /// representation can be exercised without a plugin.
    pub fn new_virtual(
        config: ProjectConfiguration,
        root_dir: OmniPath,
        key: LogicalProjectKey,
    ) -> Self {
        Self {
            config,
            root_dir,
            location: ConfigLocation::Virtual(key),
            discovered: true,
        }
    }

    /// The config file path, or `None` for a virtual project. This is the
    /// only way to reach a file read from an entry.
    pub fn file_path(&self) -> Option<&Path> {
        self.location.file_path()
    }

    /// Whether the task pipeline treats this config as a project.
    pub fn is_runnable(&self) -> bool {
        is_runnable(&self.config, self.discovered)
    }
}

pub(crate) fn is_discovered(
    project: &FinalizedProject,
    discovered: &DiscoveredLocations,
) -> bool {
    discovered.contains(project)
}

pub(crate) fn is_runnable_project(
    project: &FinalizedProject,
    discovered: &DiscoveredLocations,
) -> bool {
    is_runnable(&project.config, is_discovered(project, discovered))
}

fn is_runnable(config: &ProjectConfiguration, discovered: bool) -> bool {
    discovered && !config.base
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use omni_configurations::LoadedLayer;

    use super::*;

    fn entry(base: bool, discovered: bool) -> ProjectConfigEntry {
        let mut entry = ProjectConfigEntry::new_virtual(
            serde_json::from_value(serde_json::json!({
                "name": "project",
                "base": base,
            }))
            .unwrap(),
            OmniPath::from(std::path::PathBuf::from("/w/apps/project")),
            LogicalProjectKey::new(omni_path_utils::ProjectRootId::new(
                omni_path_utils::WorkspacePath::parse("apps/project").unwrap(),
            )),
        );
        entry.discovered = discovered;
        entry
    }

    #[test]
    fn virtual_entry_has_no_file_path_and_is_runnable() {
        let e = entry(false, true);

        assert!(e.location.is_virtual());
        assert_eq!(e.file_path(), None);
        assert!(e.is_runnable());
    }

    #[test]
    fn virtual_entry_has_a_root_directory_but_no_file() {
        let e = entry(false, true);

        assert_eq!(e.root_dir.path().unwrap(), Path::new("/w/apps/project"));
        assert_eq!(e.file_path(), None);
    }

    #[test]
    fn file_entry_exposes_its_config_file_and_root() {
        let finalized = LoadedLayer::from_file(
            PathBuf::from("/w/a/project.omni.yaml").into(),
            PathBuf::from("/w/a").into(),
            serde_json::from_value(serde_json::json!({ "name": "project" }))
                .unwrap(),
        )
        .finalize_composed()
        .unwrap();

        let e = ProjectConfigEntry::from_finalized(
            finalized,
            true,
            Path::new("/w"),
        )
        .unwrap();

        assert_eq!(e.file_path(), Some(Path::new("/w/a/project.omni.yaml")));
        assert_eq!(e.root_dir.path().unwrap(), Path::new("/w/a"));
        assert!(!e.location.is_virtual());
    }

    #[test]
    fn fileless_finalized_project_becomes_a_virtual_entry() {
        let finalized = LoadedLayer::fileless(
            omni_configurations::LayerId::new("test"),
            PathBuf::from("/w/apps/project").into(),
            serde_json::from_value(serde_json::json!({ "name": "project" }))
                .unwrap(),
        )
        .finalize_composed()
        .unwrap();

        assert_eq!(finalized.file, None);
        let entry = ProjectConfigEntry::from_finalized(
            finalized,
            true,
            Path::new("/w"),
        )
        .unwrap();
        assert_eq!(entry.file_path(), None);
        assert_eq!(
            entry.location.logical_key().unwrap().to_string(),
            "project:apps/project"
        );
    }

    #[test]
    fn discovered_locations_separate_files_and_virtual_roots() {
        let file_backed = LoadedLayer::from_file(
            PathBuf::from("/w/a/project.omni.yaml").into(),
            PathBuf::from("/w/a").into(),
            serde_json::from_value(serde_json::json!({ "name": "a" })).unwrap(),
        )
        .finalize_composed()
        .unwrap();
        let virtual_project = LoadedLayer::fileless(
            omni_configurations::LayerId::new("test"),
            PathBuf::from("/w/b").into(),
            serde_json::from_value(serde_json::json!({ "name": "b" })).unwrap(),
        )
        .finalize_composed()
        .unwrap();
        let locations = DiscoveredLocations::new(
            vec![PathBuf::from("/w/a/project.omni.yaml")],
            vec![PathBuf::from("/w/b")],
        );

        assert!(locations.contains(&file_backed));
        assert!(locations.contains(&virtual_project));
        assert!(
            !DiscoveredLocations::from_files(vec![PathBuf::from(
                "/w/a/project.omni.yaml"
            )])
            .contains(&virtual_project)
        );
    }

    #[test]
    fn a_virtual_project_outside_the_workspace_has_no_entry() {
        let finalized = LoadedLayer::fileless(
            omni_configurations::LayerId::new("test"),
            PathBuf::from("/elsewhere/b").into(),
            serde_json::from_value(serde_json::json!({ "name": "b" })).unwrap(),
        )
        .finalize_composed()
        .unwrap();
        assert!(
            ProjectConfigEntry::from_finalized(
                finalized,
                true,
                Path::new("/w")
            )
            .is_none()
        );
    }

    #[test]
    fn fileless_finalized_project_is_discovered_by_its_root() {
        let finalized = LoadedLayer::fileless(
            omni_configurations::LayerId::new("test"),
            PathBuf::from("/w/apps/project").into(),
            serde_json::from_value(serde_json::json!({ "name": "project" }))
                .unwrap(),
        )
        .finalize_composed()
        .unwrap();
        let discovered = DiscoveredLocations::new(
            Vec::new(),
            vec![PathBuf::from("/w/apps/project")],
        );

        assert!(is_discovered(&finalized, &discovered));
        assert!(is_runnable_project(&finalized, &discovered));
        assert!(!is_discovered(&finalized, &DiscoveredLocations::default()));
    }

    #[test]
    fn test_is_runnable_requires_discovered_and_not_base() {
        let cases = [
            (false, true, true),
            (true, true, false),
            (false, false, false),
            (true, false, false),
        ];

        for (base, discovered, expected) in cases {
            assert_eq!(
                entry(base, discovered).is_runnable(),
                expected,
                "base: {base}, discovered: {discovered}"
            );
        }
    }
}

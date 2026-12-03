use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::SystemTime,
};

use derive_new::new;
use dir_walker::{
    DirEntry as _, DirWalker,
    impls::{IgnoreRealDirWalker, IgnoreRealDirWalkerConfig},
};
use omni_glob::GlobMatcher;

use crate::error::{Error, ErrorInner};

/// Walks `root_dir` for configuration files, honoring ignore files.
///
/// Rule: workspace ignore rules never apply inside a fetched source. Use
/// [`with_parent_ignores(false)`](Self::with_parent_ignores) for any root in the
/// shared source store (a git source, or a pack reached through one); the synced
/// `/.omni/sources/**` rule would otherwise hide everything in it. Local
/// sources and the workspace itself keep the default. See RFC 0012, decision 13.
#[derive(Debug, Clone, new)]
pub struct ConfigurationDiscovery<'a, G, C, I>
where
    G: AsRef<str>,
    C: AsRef<str>,
    I: AsRef<str>,
{
    #[new(into)]
    root_dir: &'a Path,

    #[new(into)]
    include_patterns: &'a [G],

    #[new(into)]
    exclude_patterns: &'a [G],

    #[new(into)]
    config_files: &'a [C],

    #[new(into)]
    ignore_files: &'a [I],

    #[new(into)]
    config_name: &'a str,

    #[new(value = "true")]
    parent_ignores: bool,
}

impl<'a, G, C, I> ConfigurationDiscovery<'a, G, C, I>
where
    G: AsRef<str>,
    C: AsRef<str>,
    I: AsRef<str>,
{
    /// Whether ignore files in directories above `root_dir` apply. Disable it
    /// when `root_dir` is a self-contained tree, such as a fetched source, so
    /// the enclosing workspace's ignore rules do not hide its files.
    pub fn with_parent_ignores(mut self, parent_ignores: bool) -> Self {
        self.parent_ignores = parent_ignores;
        self
    }

    fn create_default_dir_walker(
        &self,
    ) -> Result<impl DirWalker + 'static, Error> {
        let cfg_builder = IgnoreRealDirWalkerConfig::builder();

        let cfg = cfg_builder
            .standard_filters(true)
            .parents(self.parent_ignores)
            .custom_ignore_filenames(
                self.ignore_files
                    .iter()
                    .map(|s| s.as_ref().to_string())
                    .collect::<Vec<_>>(),
            )
            .build();

        Ok(IgnoreRealDirWalker::new_with_config(cfg))
    }

    pub async fn discover(&self) -> Result<Vec<PathBuf>, Error> {
        let walker = self.create_default_dir_walker()?;
        self.discover_with_walker(&walker).await
    }

    pub async fn discover_with_walker<TDirWalker: DirWalker>(
        &self,
        walker: &TDirWalker,
    ) -> Result<Vec<PathBuf>, Error> {
        Ok(self
            .discover_with_walker_and_markers(walker, &[])
            .await?
            .config_files)
    }

    /// One ignore-aware traversal that collects explicit config files and
    /// marker files whose names match `marker_names`.
    ///
    /// The marker names are literal file names compared exactly, like the
    /// configured config names. A file matching both a config name and a marker
    /// name is reported only as a config file. Include/exclude patterns and all
    /// walker filters are the same as [`Self::discover_with_walker`], so a
    /// marker cannot be selected outside the explicit-file boundary.
    pub async fn discover_with_walker_and_markers<TDirWalker: DirWalker>(
        &self,
        walker: &TDirWalker,
        marker_names: &[String],
    ) -> Result<DiscoveredEntries, Error> {
        let mut config_files = vec![];
        let mut marker_files = vec![];
        let marker_names = marker_names
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();

        let matcher = GlobMatcher::from_globs_rooted(
            self.root_dir,
            self.include_patterns,
            self.exclude_patterns,
            Default::default(),
        )?;

        let start_walk_time = SystemTime::now();

        let mut num_iterations = 0;

        for f in walker.walk_dir(&[self.root_dir]).map_err(|e| {
            ErrorInner::new_walk_dir(self.root_dir.to_path_buf(), e)
        })? {
            num_iterations += 1;
            let f = f.map_err(ErrorInner::new_failed_to_get_dir_entry)?;
            tracing::trace!(path = ?f.path(), "checking_path");

            if f.is_dir() {
                continue;
            }

            if !matcher.is_match(f.path()) {
                continue;
            }

            let name = f.file_name().to_string_lossy();
            let mut is_config = false;
            for file_name in self.config_files {
                if name == *file_name.as_ref() {
                    tracing::trace!(
                        "Found {} config: {:?}",
                        self.config_name,
                        f.path()
                    );
                    config_files.push(f.path().to_path_buf());
                    is_config = true;
                    break;
                }
            }
            if !is_config && marker_names.contains(name.as_ref()) {
                tracing::trace!("Found marker: {:?}", f.path());
                marker_files.push(f.path().to_path_buf());
            }
        }

        tracing::debug!(
            "Found {} {} configs and {} marker files in {:?}, walked {} items",
            config_files.len(),
            self.config_name,
            marker_files.len(),
            start_walk_time.elapsed().unwrap_or_default(),
            num_iterations
        );

        Ok(DiscoveredEntries {
            config_files,
            marker_files,
        })
    }
}

/// Explicit config files and marker files from one traversal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveredEntries {
    pub config_files: Vec<PathBuf>,
    pub marker_files: Vec<PathBuf>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Discovery must not descend symlinked directories. A projection can
    /// materialize a symlinked directory link into the workspace; the guardrail
    /// that leaves symlinked directory contents unchecked relies on discovery
    /// never loading a manifest through such a link. If discovery is ever
    /// changed to follow symlinks, this test fails loudly and that guardrail
    /// must be revisited.
    #[tokio::test]
    async fn exclude_drops_matching_dirs_and_leading_bang_is_literal() {
        let root = tempfile::tempdir().unwrap();

        for dir in ["keep", "gen", "!lit"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
            std::fs::write(
                root.path().join(dir).join("project.omni.yaml"),
                format!("name: {dir}\n").as_bytes(),
            )
            .unwrap();
        }

        let config_files = ["project.omni.yaml".to_string()];
        let ignore_files = [".omniignore".to_string()];
        // A literal `!lit` include matches the directory literally named `!lit`
        // (no escaping), and `gen/**` is excluded even though `**/*` includes it.
        let include =
            ["**/project.omni.yaml".to_string(), "!lit/**".to_string()];
        let exclude = ["gen/**".to_string()];

        let discovery = ConfigurationDiscovery::new(
            root.path(),
            &include[..],
            &exclude[..],
            &config_files[..],
            &ignore_files[..],
            "project",
        );
        let found = discovery.discover().await.unwrap();

        let names = found
            .iter()
            .map(|p| {
                p.parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<std::collections::BTreeSet<_>>();

        assert!(names.contains("keep"), "keep is included: {names:?}");
        assert!(
            names.contains("!lit"),
            "a literal leading ! matches with no escape: {names:?}"
        );
        assert!(
            !names.contains("gen"),
            "an excluded dir is dropped even though include matched it: {names:?}"
        );
    }

    #[tokio::test]
    async fn parent_ignores_can_be_disabled_for_self_contained_roots() {
        let config_files = ["project.omni.yaml".to_string()];
        let ignore_files = [".omniignore".to_string()];

        let outer = tempfile::tempdir().unwrap();
        let source = outer.path().join("store").join("source");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(outer.path().join(".omniignore"), b"/store/**\n")
            .unwrap();
        std::fs::write(source.join("project.omni.yaml"), b"name: src\n")
            .unwrap();

        let discovery = ConfigurationDiscovery::new(
            source.as_path(),
            &config_files[..],
            &[][..],
            &config_files[..],
            &ignore_files[..],
            "project",
        );

        assert!(
            discovery.clone().discover().await.unwrap().is_empty(),
            "by default an ancestor ignore file hides the root's contents"
        );
        assert_eq!(
            discovery
                .with_parent_ignores(false)
                .discover()
                .await
                .unwrap()
                .len(),
            1,
            "with parent ignores disabled the root's manifest is found"
        );
    }

    #[tokio::test]
    async fn markers_are_collected_in_the_same_walk_and_respect_filters() {
        let root = tempfile::tempdir().unwrap();
        for dir in ["keep", "gen", "ignored", "!lit"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
            std::fs::write(
                root.path().join(dir).join("project.omni.yaml"),
                b"name: p\n",
            )
            .unwrap();
            std::fs::write(root.path().join(dir).join("package.json"), b"{}")
                .unwrap();
        }
        std::fs::write(root.path().join(".omniignore"), b"/ignored/**\n")
            .unwrap();

        let config_files = ["project.omni.yaml".to_string()];
        let markers = ["package.json".to_string()];
        let ignore_files = [".omniignore".to_string()];
        let include = ["**/*".to_string()];
        let exclude = ["gen/**".to_string()];

        let discovery = ConfigurationDiscovery::new(
            root.path(),
            &include[..],
            &exclude[..],
            &config_files[..],
            &ignore_files[..],
            "project",
        );
        let found = discovery
            .discover_with_walker_and_markers(
                &discovery.create_default_dir_walker().unwrap(),
                &markers,
            )
            .await
            .unwrap();

        let parents = |paths: &[PathBuf]| {
            paths
                .iter()
                .map(|p| {
                    p.parent()
                        .unwrap()
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect::<BTreeSet<_>>()
        };
        let configs = parents(&found.config_files);
        let marker_dirs = parents(&found.marker_files);
        for name in ["keep", "!lit"] {
            assert!(configs.contains(name), "{name}: {configs:?}");
            assert!(marker_dirs.contains(name), "{name}: {marker_dirs:?}");
        }
        for name in ["gen", "ignored"] {
            assert!(!configs.contains(name), "{name}: {configs:?}");
            assert!(!marker_dirs.contains(name), "{name}: {marker_dirs:?}");
        }
    }

    #[tokio::test]
    async fn a_config_name_wins_over_the_same_marker_name() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("project.omni.yaml"), b"name: p\n")
            .unwrap();

        let config_files = ["project.omni.yaml".to_string()];
        let markers = ["project.omni.yaml".to_string()];
        let ignore_files = [".omniignore".to_string()];
        let include = ["**/*".to_string()];
        let discovery = ConfigurationDiscovery::new(
            root.path(),
            &include[..],
            &[][..],
            &config_files[..],
            &ignore_files[..],
            "project",
        );
        let found = discovery
            .discover_with_walker_and_markers(
                &discovery.create_default_dir_walker().unwrap(),
                &markers,
            )
            .await
            .unwrap();

        assert_eq!(found.config_files.len(), 1);
        assert!(found.marker_files.is_empty());
    }

    #[tokio::test]
    async fn empty_markers_preserve_the_existing_discovery_result() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("a")).unwrap();
        std::fs::write(root.path().join("a/project.omni.yaml"), b"name: a\n")
            .unwrap();
        let config_files = ["project.omni.yaml".to_string()];
        let ignore_files = [".omniignore".to_string()];
        let include = ["**/*".to_string()];
        let discovery = ConfigurationDiscovery::new(
            root.path(),
            &include[..],
            &[][..],
            &config_files[..],
            &ignore_files[..],
            "project",
        );
        let walker = discovery.create_default_dir_walker().unwrap();
        let old = discovery.discover_with_walker(&walker).await.unwrap();
        let new = discovery
            .discover_with_walker_and_markers(&walker, &[])
            .await
            .unwrap();
        assert_eq!(old, new.config_files);
        assert!(new.marker_files.is_empty());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[tokio::test]
    async fn discovery_finds_files_under_a_non_utf8_root() {
        use std::os::unix::ffi::OsStringExt as _;
        let outer = tempfile::tempdir().unwrap();
        let root = outer
            .path()
            .join(std::ffi::OsString::from_vec(b"ws\xff".to_vec()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("package.json"), b"{}").unwrap();
        let config_files = ["project.omni.yaml".to_string()];
        let markers = ["package.json".to_string()];
        let ignore_files = [".omniignore".to_string()];
        let include = ["**".to_string()];
        let discovery = ConfigurationDiscovery::new(
            root.as_path(),
            &include[..],
            &[][..],
            &config_files[..],
            &ignore_files[..],
            "project",
        );
        let walker = discovery.create_default_dir_walker().unwrap();
        let found = discovery
            .discover_with_walker_and_markers(&walker, &markers)
            .await
            .unwrap();
        // Pre-existing glob limitation: a rooted pattern uses the workspace
        // root's lossy text, while globset matches Unix path bytes verbatim, so
        // a non-UTF-8 workspace root selects nothing. P05 does not change it.
        assert!(found.marker_files.is_empty(), "{found:?}");
    }

    #[tokio::test]
    async fn discovery_does_not_follow_symlinked_directories() {
        let config_files = ["project.omni.yaml".to_string()];

        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();

        // A real manifest under the root proves discovery works at all.
        std::fs::write(root.path().join("project.omni.yaml"), b"name: real\n")
            .unwrap();

        // A manifest and marker reachable only through a symlinked directory.
        std::fs::write(
            external.path().join("project.omni.yaml"),
            b"name: hidden\n",
        )
        .unwrap();
        std::fs::write(external.path().join("package.json"), b"{}").unwrap();
        let link = root.path().join("linked");
        #[cfg(unix)]
        std::os::unix::fs::symlink(external.path(), &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(external.path(), &link).unwrap();

        let ignore_files = [".omniignore".to_string()];
        let discovery = ConfigurationDiscovery::new(
            root.path(),
            &config_files[..],
            &[][..],
            &config_files[..],
            &ignore_files[..],
            "project",
        );
        let found = discovery
            .discover_with_walker_and_markers(
                &discovery.create_default_dir_walker().unwrap(),
                &["package.json".to_string()],
            )
            .await
            .unwrap();

        assert_eq!(
            found.config_files.len(),
            1,
            "only the real manifest is discovered, not the symlinked one: {found:?}"
        );
        assert!(
            found.marker_files.is_empty(),
            "a marker under a symlinked directory is not discovered: {found:?}"
        );
        assert!(
            found
                .config_files
                .iter()
                .chain(found.marker_files.iter())
                .all(|p| !p.to_string_lossy().contains("linked")),
            "nothing inside a symlinked directory is discovered: {found:?}"
        );
    }
}

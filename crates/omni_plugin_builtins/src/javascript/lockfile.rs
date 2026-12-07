//! Lockfile-backed local and external dependency evidence.

use std::collections::{BTreeMap, BTreeSet};

use omni_plugin::{
    InferenceContext, ProjectDiscoveryError, ProjectRootId, WorkspacePath,
};
use serde_json::Value;

use super::manager::Manager;
use super::workspace::{read_bytes_for_root, workspace_input};

#[derive(Debug, Default)]
pub(crate) struct LockfileIndex {
    pub links: BTreeMap<String, WorkspacePath>,
    /// Yarn Berry workspace links keyed by the package and the declared range.
    pub selector_links: BTreeMap<(String, String), WorkspacePath>,
    pub external: BTreeSet<String>,
    /// Yarn Berry registry evidence keyed by the package and declared range.
    pub external_selectors: BTreeSet<(String, String)>,
}

impl LockfileIndex {
    #[cfg(test)]
    pub(crate) fn workspace(&self, name: &str) -> Option<&WorkspacePath> {
        self.links.get(name).or_else(|| {
            self.selector_links
                .iter()
                .find(|((candidate, _), _)| candidate == name)
                .map(|(_, path)| path)
        })
    }

    /// Local evidence for one declared dependency, preferring an exact
    /// selector match so a registry range cannot borrow a workspace link.
    pub(crate) fn workspace_for(
        &self,
        name: &str,
        spec: &str,
    ) -> Option<&WorkspacePath> {
        self.selector_links
            .get(&(name.to_owned(), spec.to_owned()))
            .or_else(|| self.links.get(name))
    }

    #[cfg(test)]
    pub(crate) fn is_external(&self, name: &str) -> bool {
        self.external.contains(name)
    }

    pub(crate) fn is_external_for(&self, name: &str, spec: &str) -> bool {
        self.external_selectors
            .contains(&(name.to_owned(), spec.to_owned()))
            || self.external.contains(name)
    }
}

pub(crate) async fn load(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    owner: Option<&str>,
    manager: Manager,
) -> Result<LockfileIndex, ProjectDiscoveryError> {
    let mut index = LockfileIndex::default();
    let file = lockfile_name(manager);
    let mut sources: Vec<Option<&str>> = vec![None];
    if let Some(owner) = owner
        && owner != root.path().as_str()
    {
        sources.push(Some(owner));
    }
    for source in sources {
        let (path, base, declaring) = match source {
            Some(owner) => (
                workspace_input(owner, file),
                owner.to_owned(),
                relative_root(root.path().as_str(), owner),
            ),
            None => (
                format!("@project/{file}"),
                root.path().as_str().to_owned(),
                ".".to_owned(),
            ),
        };
        let Some(bytes) = read_bytes_for_root(ctx, root, root, &path).await?
        else {
            continue;
        };
        match manager {
            Manager::Npm => parse_npm(&bytes, &base, &mut index)?,
            Manager::Pnpm => parse_pnpm(&bytes, &base, &declaring, &mut index)?,
            Manager::Yarn => parse_yarn(&bytes, &base, &mut index),
            Manager::Bun => {}
        }
    }
    Ok(index)
}

fn lockfile_name(manager: Manager) -> &'static str {
    match manager {
        Manager::Npm => "package-lock.json",
        Manager::Pnpm => "pnpm-lock.yaml",
        Manager::Yarn => "yarn.lock",
        Manager::Bun => "bun.lock",
    }
}

fn parse_npm(
    bytes: &[u8],
    base: &str,
    index: &mut LockfileIndex,
) -> Result<(), ProjectDiscoveryError> {
    let value: omni_plugin::StrictJson = serde_json::from_slice(bytes)
        .map_err(|error| malformed(error.to_string()))?;
    let value = value.into_value();
    if let Some(packages) = value.get("packages").and_then(Value::as_object) {
        for (path, entry) in packages {
            let Some(name) = path.strip_prefix("node_modules/") else {
                continue;
            };
            if entry.get("link").and_then(Value::as_bool) == Some(true)
                && let Some(resolved) =
                    entry.get("resolved").and_then(Value::as_str)
            {
                if let Some(target) = join_relative(base, resolved)
                    && let Ok(target) = WorkspacePath::parse(&target)
                {
                    index.links.insert(name.to_owned(), target);
                }
            } else if entry.get("integrity").is_some() {
                index.external.insert(name.to_owned());
            }
        }
        return Ok(());
    }
    if let Some(dependencies) =
        value.get("dependencies").and_then(Value::as_object)
    {
        collect_v1_dependencies(dependencies, index);
    }
    Ok(())
}

fn collect_v1_dependencies(
    dependencies: &serde_json::Map<String, Value>,
    index: &mut LockfileIndex,
) {
    for (name, entry) in dependencies {
        if entry.get("integrity").is_some() {
            index.external.insert(name.clone());
        }
        if let Some(nested) =
            entry.get("dependencies").and_then(Value::as_object)
        {
            collect_v1_dependencies(nested, index);
        }
    }
}

fn parse_pnpm(
    bytes: &[u8],
    base: &str,
    declaring: &str,
    index: &mut LockfileIndex,
) -> Result<(), ProjectDiscoveryError> {
    let config = noyalib::ParserConfig::new()
        .duplicate_key_policy(noyalib::DuplicateKeyPolicy::Error);
    let value: Value = noyalib::from_slice_with_config(bytes, &config)
        .map_err(|error| malformed(error.to_string()))?;
    if let Some(packages) = value.get("packages").and_then(Value::as_object) {
        for (key, entry) in packages {
            let name = pnpm_package_name(key);
            let registry = entry
                .get("resolution")
                .and_then(Value::as_object)
                .is_some_and(|resolution| {
                    resolution.get("integrity").is_some()
                        || resolution
                            .get("tarball")
                            .and_then(Value::as_str)
                            .is_some_and(|url| url.starts_with("http"))
                });
            if registry && let Some(name) = name {
                index.external.insert(name.to_owned());
            }
        }
    }
    let table = value
        .get("importers")
        .and_then(Value::as_object)
        .and_then(|importers| importers.get(declaring))
        .or_else(|| (declaring == ".").then_some(&value));
    if let Some(table) = table {
        parse_pnpm_table(table, base, declaring, index);
    }
    Ok(())
}

fn pnpm_package_name(key: &str) -> Option<&str> {
    let key = key.strip_prefix('/').unwrap_or(key);
    let end = if key.starts_with('@') {
        let first = key.find('/')?;
        let after_scope = &key[first + 1..];
        let separator = after_scope.find(['@', '/'])?;
        first + 1 + separator
    } else {
        key.find(['@', '/'])?
    };
    let name = &key[..end];
    (!name.is_empty()).then_some(name)
}

fn parse_pnpm_table(
    table: &Value,
    base: &str,
    importer: &str,
    index: &mut LockfileIndex,
) {
    for key in ["dependencies", "devDependencies", "optionalDependencies"] {
        let Some(deps) = table.get(key).and_then(Value::as_object) else {
            continue;
        };
        for (name, entry) in deps {
            let Some(version) = entry.get("version").and_then(Value::as_str)
            else {
                continue;
            };
            let local = version
                .strip_prefix("link:")
                .map(|link| (link, false))
                .or_else(|| {
                    version.strip_prefix("file:").map(|file| (file, true))
                });
            if let Some((link, is_file)) = local {
                if is_file && is_archive(link) {
                    continue;
                }
                let importer_path = join_relative(base, importer)
                    .unwrap_or_else(|| importer.to_owned());
                if let Some(target) = join_relative(&importer_path, link)
                    && let Ok(target) = WorkspacePath::parse(&target)
                {
                    index.links.insert(name.clone(), target);
                }
            }
        }
    }
}

fn parse_yarn(bytes: &[u8], base: &str, index: &mut LockfileIndex) {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    let mut group: Option<(String, Vec<String>)> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "__metadata:" {
            continue;
        }
        if !line.starts_with(' ') && trimmed.ends_with(':') {
            let key = trimmed.trim_end_matches(':').trim_matches('"');
            let selectors: Vec<&str> = key.split(',').map(str::trim).collect();
            let name = selectors
                .first()
                .and_then(|selector| yarn_package_name(selector))
                .map(str::to_owned);
            let ranges = selectors
                .iter()
                .filter_map(|selector| yarn_selector_range(selector))
                .collect::<Vec<_>>();
            group = name.map(|name| (name, ranges));
            if let Some((name, ranges)) = &group {
                for range in ranges {
                    if !range.contains('/') {
                        continue;
                    }
                    if let Some(target) = join_relative(base, range)
                        && let Ok(target) = WorkspacePath::parse(&target)
                    {
                        index
                            .selector_links
                            .insert((name.clone(), range.clone()), target);
                    }
                }
            }
            continue;
        }
        let Some((name, ranges)) = &group else {
            continue;
        };
        if let Some(value) = trimmed.strip_prefix("resolution:") {
            let value = value.trim().trim_matches('"');
            if let Some((_, locator)) = value.split_once("@workspace:") {
                let locator = locator.trim();
                let Some(target) = join_relative(base, locator)
                    .and_then(|target| WorkspacePath::parse(&target).ok())
                else {
                    continue;
                };
                for range in ranges {
                    index
                        .selector_links
                        .insert((name.clone(), range.clone()), target.clone());
                }
                index
                    .selector_links
                    .insert((name.clone(), locator.to_owned()), target);
            } else if value.contains("@npm:") || value.contains("@yarnpkg:") {
                index.external.insert(name.clone());
                for range in ranges {
                    index
                        .external_selectors
                        .insert((name.clone(), range.clone()));
                }
            }
        } else if trimmed.starts_with("resolved \"http")
            || trimmed.starts_with("integrity ")
        {
            index.external.insert(name.clone());
            for range in ranges {
                index
                    .external_selectors
                    .insert((name.clone(), range.clone()));
            }
        }
    }
}

fn yarn_selector_range(selector: &str) -> Option<String> {
    let start = usize::from(selector.starts_with('@'));
    let at = selector[start..].find('@')? + start;
    let suffix = &selector[at + 1..];
    let version = suffix
        .split_once(':')
        .map(|(_, version)| version)
        .unwrap_or(suffix);
    (!version.is_empty()).then(|| version.to_owned())
}

fn is_archive(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".tgz")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tar")
        || lower.ends_with(".zip")
}

fn yarn_package_name(selector: &str) -> Option<&str> {
    if selector.is_empty() || selector == "__metadata" {
        return None;
    }
    let start = usize::from(selector.starts_with('@'));
    let at = selector[start..].find('@')? + start;
    let name = &selector[..at];
    (!name.is_empty()).then_some(name)
}

fn relative_root(root: &str, owner: &str) -> String {
    if root == owner {
        ".".to_owned()
    } else {
        root.strip_prefix(owner)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(root)
            .to_owned()
    }
}

pub(super) fn join_relative(base: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = base
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    })
}

fn malformed(message: String) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::MalformedInput,
        message,
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn npm_links_and_externals_are_separated() {
        let bytes = br#"{
            "lockfileVersion": 3,
            "packages": {
                "node_modules/@acme/lib": {"resolved": "packages/lib", "link": true},
                "node_modules/lodash": {"version": "4.17.21", "integrity": "sha512-x", "resolved": "https://registry.example/lodash.tgz"}
            }
        }"#;
        let mut index = LockfileIndex::default();
        parse_npm(bytes, ".", &mut index).unwrap();
        assert_eq!(
            index.workspace("@acme/lib").map(WorkspacePath::as_str),
            Some("packages/lib")
        );
        assert!(index.is_external("lodash"));
    }

    #[test]
    fn pnpm_importer_links_are_relative_to_the_importer() {
        let bytes = b"lockfileVersion: 9.0\nimporters:\n  packages/app:\n    dependencies:\n      '@acme/lib':\n        version: link:../lib\n      lodash:\n        version: 4.17.21\npackages:\n  lodash@4.17.21:\n    resolution: {integrity: sha512-x}\n";
        let mut index = LockfileIndex::default();
        parse_pnpm(bytes, ".", "packages/app", &mut index).unwrap();
        assert_eq!(
            index.workspace("@acme/lib").map(WorkspacePath::as_str),
            Some("packages/lib")
        );
        assert!(index.is_external("lodash"));
    }

    #[test]
    fn npm_v1_dependencies_are_external_evidence() {
        let bytes = br#"{"lockfileVersion":1,"dependencies":{"lodash":{"version":"4.17.21","integrity":"sha512-x"}}}"#;
        let mut index = LockfileIndex::default();
        parse_npm(bytes, ".", &mut index).unwrap();
        assert!(index.is_external("lodash"));
    }

    #[test]
    fn version_alone_is_not_external_evidence() {
        let npm = br#"{"lockfileVersion":3,"packages":{"node_modules/git-dep":{"version":"1.0.0","resolved":"git+https://example/repo.git"}}}"#;
        let mut index = LockfileIndex::default();
        parse_npm(npm, ".", &mut index).unwrap();
        assert!(!index.is_external("git-dep"));

        let yarn =
            b"\"git-dep@git+https://example/repo.git\":\n  version: 1.0.0\n";
        let mut index = LockfileIndex::default();
        parse_yarn(yarn, ".", &mut index);
        assert!(!index.is_external("git-dep"));
    }

    #[test]
    fn yarn_registry_entries_are_external_evidence() {
        let bytes = b"\"lodash@npm:^4.17.21\":\n  version: 4.17.21\n  resolved \"https://registry.example/lodash.tgz\"\n";
        let mut index = LockfileIndex::default();
        parse_yarn(bytes, ".", &mut index);
        assert!(index.is_external("lodash"));
    }

    #[test]
    fn pnpm_evidence_is_scoped_to_the_declaring_importer() {
        let bytes = b"lockfileVersion: 9.0\nimporters:\n  packages/app:\n    dependencies:\n      lib:\n        version: 1.0.0\n  packages/other:\n    dependencies:\n      lib:\n        version: link:../lib\n";
        let mut app = LockfileIndex::default();
        parse_pnpm(bytes, ".", "packages/app", &mut app).unwrap();
        assert!(app.workspace("lib").is_none());
        let mut other = LockfileIndex::default();
        parse_pnpm(bytes, ".", "packages/other", &mut other).unwrap();
        assert_eq!(
            other.workspace("lib").map(WorkspacePath::as_str),
            Some("packages/lib")
        );
    }

    #[test]
    fn yarn_berry_registry_entries_are_external_evidence() {
        let bytes = b"\"lodash@npm:^4.17.21\":\n  version: 4.17.21\n  resolution: \"lodash@npm:4.17.21\"\n  checksum: 10c0/abc\n  linkType: hard\n";
        let mut index = LockfileIndex::default();
        parse_yarn(bytes, ".", &mut index);
        assert!(index.is_external("lodash"));
    }

    #[test]
    fn pnpm_v6_package_keys_are_external_evidence() {
        let bytes = b"lockfileVersion: 6.0\npackages:\n  /lodash@4.17.21:\n    resolution: {integrity: sha512-x}\n  /@acme/lib@1.0.0:\n    resolution: {integrity: sha512-y}\n";
        let mut index = LockfileIndex::default();
        parse_pnpm(bytes, ".", "packages/app", &mut index).unwrap();
        assert!(index.is_external("lodash"));
        assert!(index.is_external("@acme/lib"));
    }

    #[test]
    fn yarn_berry_git_entries_are_not_external_evidence() {
        let bytes = b"\"git-dep@git+https://example/repo.git\":\n  version: 1.0.0\n  resolution: \"git-dep@git+https://example/repo.git\"\n  checksum: 10c0/abc\n  linkType: hard\n";
        let mut index = LockfileIndex::default();
        parse_yarn(bytes, ".", &mut index);
        assert!(!index.is_external("git-dep"));
    }

    #[test]
    fn pnpm_v5_package_keys_are_external_evidence() {
        let bytes = b"lockfileVersion: 5.4\npackages:\n  /lodash/4.17.21:\n    resolution: {integrity: sha512-x}\n  /@acme/lib/1.0.0:\n    resolution: {integrity: sha512-y}\n";
        let mut index = LockfileIndex::default();
        parse_pnpm(bytes, ".", "packages/app", &mut index).unwrap();
        assert!(index.is_external("lodash"));
        assert!(index.is_external("@acme/lib"));
    }

    #[test]
    fn owner_links_are_relative_to_the_lockfile_root() {
        let bytes = b"lockfileVersion: 9.0\nimporters:\n  app:\n    dependencies:\n      lib:\n        version: link:../lib\n";
        let mut index = LockfileIndex::default();
        parse_pnpm(bytes, "packages", "app", &mut index).unwrap();
        assert_eq!(
            index.workspace("lib").map(WorkspacePath::as_str),
            Some("packages/lib")
        );
    }

    #[test]
    fn yarn_workspace_resolutions_are_links() {
        let bytes =
            b"\"@acme/lib@workspace:packages/lib\":\n  version: 1.0.0\n";
        let mut index = LockfileIndex::default();
        parse_yarn(bytes, ".", &mut index);
        assert_eq!(
            index.workspace("@acme/lib").map(WorkspacePath::as_str),
            Some("packages/lib")
        );
    }
}

#[cfg(test)]
mod additional_tests {
    use super::*;

    #[test]
    fn pnpm_file_directory_resolutions_are_local_links() {
        let bytes = b"lockfileVersion: 9.0\nimporters:\n  packages/app:\n    dependencies:\n      lib:\n        version: file:../lib\n";
        let mut index = LockfileIndex::default();
        parse_pnpm(bytes, ".", "packages/app", &mut index).unwrap();
        assert_eq!(
            index.workspace("lib").map(WorkspacePath::as_str),
            Some("packages/lib")
        );
    }

    #[test]
    fn pnpm_link_paths_are_directories_even_with_archive_suffixes() {
        let bytes = b"lockfileVersion: 9.0\nimporters:\n  packages/app:\n    dependencies:\n      lib:\n        version: link:../lib.zip\n";
        let mut index = LockfileIndex::default();
        parse_pnpm(bytes, ".", "packages/app", &mut index).unwrap();
        assert_eq!(
            index.workspace("lib").map(WorkspacePath::as_str),
            Some("packages/lib.zip")
        );
    }

    #[test]
    fn pnpm_file_tarballs_are_not_project_links() {
        let bytes = b"lockfileVersion: 9.0\nimporters:\n  packages/app:\n    dependencies:\n      lib:\n        version: file:../lib.tgz\n";
        let mut index = LockfileIndex::default();
        parse_pnpm(bytes, ".", "packages/app", &mut index).unwrap();
        assert!(index.workspace("lib").is_none());
    }

    #[test]
    fn grouped_yarn_workspace_keys_keep_the_concrete_locator() {
        let bytes = b"\"lib@workspace:^, lib@workspace:packages/lib\":\n  version: 0.0.0-use.local\n  resolution: \"lib@workspace:packages/lib\"\n";
        let mut index = LockfileIndex::default();
        parse_yarn(bytes, ".", &mut index);
        assert_eq!(
            index.workspace_for("lib", "^").map(WorkspacePath::as_str),
            Some("packages/lib")
        );
        assert_eq!(
            index
                .workspace_for("lib", "packages/lib")
                .map(WorkspacePath::as_str),
            Some("packages/lib")
        );
    }

    #[test]
    fn a_registry_range_does_not_borrow_a_workspace_link() {
        let bytes = b"\"lib@workspace:packages/lib\":\n  version: 0.0.0-use.local\n  resolution: \"lib@workspace:packages/lib\"\n\n\"lib@npm:^2\":\n  version: 2.0.0\n  resolution: \"lib@npm:2.0.0\"\n";
        let mut index = LockfileIndex::default();
        parse_yarn(bytes, ".", &mut index);
        assert_eq!(
            index.workspace_for("lib", "^2").map(WorkspacePath::as_str),
            None
        );
        assert!(index.is_external_for("lib", "^2"));
        assert_eq!(
            index
                .workspace_for("lib", "packages/lib")
                .map(WorkspacePath::as_str),
            Some("packages/lib")
        );
    }
}

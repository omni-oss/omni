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
    pub external: BTreeSet<String>,
}

impl LockfileIndex {
    pub(crate) fn workspace(&self, name: &str) -> Option<&WorkspacePath> {
        self.links.get(name)
    }

    pub(crate) fn is_external(&self, name: &str) -> bool {
        self.external.contains(name)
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
            if let Some(link) = version.strip_prefix("link:") {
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
    let mut current: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed == "__metadata:" {
            continue;
        }
        if let Some((left, rest)) = line.split_once("@workspace:") {
            let path = rest
                .trim()
                .trim_matches('"')
                .split('"')
                .next()
                .unwrap_or(rest)
                .trim();
            let name = left.trim().trim_matches('"');
            if let Some(target) = join_relative(base, path)
                && let Ok(target) = WorkspacePath::parse(&target)
            {
                index.links.insert(name.to_owned(), target);
            }
            current = None;
        } else if trimmed.ends_with(':') && trimmed.len() > 1 {
            let key = trimmed.trim_end_matches(':').trim_matches('"');
            current = key
                .split(',')
                .next()
                .and_then(yarn_package_name)
                .map(str::to_owned);
        } else if (trimmed.starts_with("resolved \"http")
            || trimmed.starts_with("integrity ")
            || (trimmed.starts_with("resolution:")
                && (trimmed.contains("@npm:")
                    || trimmed.contains("@yarnpkg:"))))
            && let Some(name) = &current
        {
            index.external.insert(name.clone());
        }
    }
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

//! Cargo manifest classification, workspace ownership and lockfile checks.

use omni_plugin::{
    ErrorKind, InferenceContext, InputPath, ProjectDiscoveryError,
    ProjectRootId, ReadObservation, ReadRequest, WorkspacePath,
};

#[derive(Debug, Clone)]
pub(crate) struct CargoPackage {
    pub name: String,
    pub version: Option<String>,
}

#[derive(Debug)]
pub(crate) struct WorkspaceContext {
    pub owner: String,
}

#[derive(Debug)]
pub(crate) struct CargoRoot {
    pub manifest: toml::Value,
    pub package: Option<CargoPackage>,
    #[allow(dead_code)]
    pub workspace: Option<toml::Table>,
    pub owner: Option<String>,
    pub owner_manifest: Option<toml::Value>,
    /// Nearest ancestor workspace manifest, even when it does not own the
    /// root. Used only for conservative cache inputs.
    pub context: Option<WorkspaceContext>,
    #[allow(dead_code)]
    pub lockfile: Option<(String, toml::Value)>,
}

pub(crate) async fn inspect(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
) -> Result<CargoRoot, ProjectDiscoveryError> {
    let manifest = read_manifest(ctx, root, root, "@project/Cargo.toml")
        .await?
        .ok_or_else(|| malformed(root, "the root has no Cargo.toml"))?;
    let workspace = manifest
        .get("workspace")
        .and_then(toml::Value::as_table)
        .cloned();
    let mut owner = workspace.as_ref().map(|_| root.path().as_str().to_owned());
    let mut owner_manifest = workspace.as_ref().map(|_| manifest.clone());
    let mut context = workspace.as_ref().map(|_| WorkspaceContext {
        owner: root.path().as_str().to_owned(),
    });
    if let Some(package) = manifest.get("package")
        && package.is_table()
        && owner.is_none()
    {
        for ancestor in ancestors(root.path().as_str()) {
            let Some(candidate) = read_manifest(
                ctx,
                root,
                root,
                &workspace_input(&ancestor, "Cargo.toml"),
            )
            .await?
            else {
                continue;
            };
            let Some(workspace) =
                candidate.get("workspace").and_then(toml::Value::as_table)
            else {
                continue;
            };
            if context.is_none() {
                context = Some(WorkspaceContext {
                    owner: ancestor.clone(),
                });
            }
            let relative = member_relative(&ancestor, root.path().as_str());
            if workspace_owns(workspace, relative)?
                || implicit_workspace_member(
                    ctx, workspace, &candidate, &ancestor, root,
                )
                .await?
            {
                owner = Some(ancestor);
                owner_manifest = Some(candidate);
                break;
            }
        }
    }
    let package = manifest
        .get("package")
        .and_then(toml::Value::as_table)
        .map(|package| parse_package(root, package, owner_manifest.as_ref()))
        .transpose()?;
    if package.is_none() && workspace.is_none() {
        return Err(malformed(
            root,
            "Cargo.toml has neither a [package] nor a [workspace] table",
        ));
    }
    let lockfile_owner = owner
        .as_deref()
        .or_else(|| context.as_ref().map(|context| context.owner.as_str()));
    let lockfile = read_lockfile(ctx, root, lockfile_owner).await?;
    Ok(CargoRoot {
        manifest,
        package,
        workspace,
        owner,
        owner_manifest,
        context,
        lockfile,
    })
}

fn parse_package(
    root: &ProjectRootId,
    package: &toml::Table,
    owner_manifest: Option<&toml::Value>,
) -> Result<CargoPackage, ProjectDiscoveryError> {
    let name = package
        .get("name")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| malformed(root, "`[package].name` must be a string"))?
        .to_owned();
    let version = match package.get("version") {
        Some(toml::Value::String(version)) => Some(version.clone()),
        Some(toml::Value::Table(table))
            if table.get("workspace").and_then(toml::Value::as_bool)
                == Some(true) =>
        {
            owner_manifest
                .and_then(|manifest| manifest.get("workspace"))
                .and_then(toml::Value::as_table)
                .and_then(|workspace| workspace.get("package"))
                .and_then(toml::Value::as_table)
                .and_then(|package| package.get("version"))
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
        }
        Some(_) => {
            return Err(malformed(
                root,
                "`[package].version` must be a string or workspace inheritance",
            ));
        }
        None => None,
    };
    Ok(CargoPackage { name, version })
}

fn workspace_owns(
    workspace: &toml::Table,
    member: &str,
) -> Result<bool, ProjectDiscoveryError> {
    if is_excluded(workspace, member) {
        return Ok(false);
    }
    Ok(patterns_match(workspace.get("members"), member))
}

fn patterns_match(patterns: Option<&toml::Value>, member: &str) -> bool {
    patterns
        .and_then(toml::Value::as_array)
        .is_some_and(|patterns| {
            patterns.iter().any(|pattern| {
                pattern
                    .as_str()
                    .is_some_and(|pattern| glob_matches(pattern, member))
            })
        })
}

pub(super) fn is_excluded(workspace: &toml::Table, member: &str) -> bool {
    patterns_match(workspace.get("exclude"), member)
}

/// Whether `path` is `owner` or below it at a path-segment boundary.
pub(super) fn contains(owner: &str, path: &str) -> bool {
    if owner == "." {
        return true;
    }
    path == owner
        || path
            .strip_prefix(owner)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Whether the owning workspace's `exclude` patterns cover `target`.
pub(super) fn excluded(
    owner_manifest: Option<&toml::Value>,
    owner: &str,
    target: &str,
) -> bool {
    owner_manifest
        .and_then(|manifest| manifest.get("workspace"))
        .and_then(toml::Value::as_table)
        .is_some_and(|workspace| {
            is_excluded(workspace, member_relative(owner, target))
        })
}

/// Path targets declared by a manifest's dependency tables. `workspace = true`
/// dependencies resolve from the workspace table, whose paths are relative to
/// the workspace root rather than to the declaring member.
fn dependency_targets(
    manifest: &toml::Value,
    workspace: &toml::Table,
    member_base: &str,
    workspace_base: &str,
) -> Vec<String> {
    let inherited = workspace
        .get("dependencies")
        .and_then(toml::Value::as_table);
    let mut out = Vec::new();
    for (name, value) in dependency_declarations(manifest) {
        let Some(table) = value.as_table() else {
            continue;
        };
        if let Some(path) = table.get("path").and_then(toml::Value::as_str) {
            if let Some(target) = join_relative(member_base, path) {
                out.push(target);
            }
            continue;
        }
        if table.get("workspace").and_then(toml::Value::as_bool) != Some(true) {
            continue;
        }
        let Some(path) = inherited
            .and_then(|dependencies| dependencies.get(name))
            .and_then(toml::Value::as_table)
            .and_then(|declaration| declaration.get("path"))
            .and_then(toml::Value::as_str)
        else {
            continue;
        };
        if let Some(target) = join_relative(workspace_base, path) {
            out.push(target);
        }
    }
    out
}

fn dependency_declarations(
    manifest: &toml::Value,
) -> Vec<(&str, &toml::Value)> {
    let mut tables: Vec<&toml::Table> = Vec::new();
    for key in DEPENDENCY_TABLES {
        if let Some(table) = manifest.get(key).and_then(toml::Value::as_table) {
            tables.push(table);
        }
    }
    if let Some(targets) =
        manifest.get("target").and_then(toml::Value::as_table)
    {
        for target in targets.values().filter_map(toml::Value::as_table) {
            for key in DEPENDENCY_TABLES {
                if let Some(table) =
                    target.get(key).and_then(toml::Value::as_table)
                {
                    tables.push(table);
                }
            }
        }
    }
    tables
        .into_iter()
        .flat_map(|table| {
            table.iter().map(|(name, value)| (name.as_str(), value))
        })
        .collect()
}

const DEPENDENCY_TABLES: [&str; 3] =
    ["dependencies", "build-dependencies", "dev-dependencies"];

/// Cargo enrols path dependencies under the workspace root as implicit
/// members. Only tracked manifests can confirm that: the workspace manifest's
/// own declarations and literals listed in `members` are read here; a glob
/// member's path dependencies are confirmed when that member is inferred.
async fn implicit_workspace_member(
    ctx: &InferenceContext<'_>,
    workspace: &toml::Table,
    workspace_manifest: &toml::Value,
    owner: &str,
    root: &ProjectRootId,
) -> Result<bool, ProjectDiscoveryError> {
    if is_excluded(workspace, member_relative(owner, root.path().as_str())) {
        return Ok(false);
    }
    if declared_targets(ctx, workspace, workspace_manifest, owner, root)
        .await?
        .iter()
        .any(|target| {
            target.path().as_str() == root.path().as_str()
                && contains(owner, target.path().as_str())
        })
    {
        return Ok(true);
    }
    Ok(false)
}

/// Path targets declared by the workspace manifest and its literal members.
async fn declared_targets(
    ctx: &InferenceContext<'_>,
    workspace: &toml::Table,
    workspace_manifest: &toml::Value,
    owner: &str,
    root: &ProjectRootId,
) -> Result<Vec<ProjectRootId>, ProjectDiscoveryError> {
    let mut targets: Vec<ProjectRootId> = Vec::new();
    for target in
        dependency_targets(workspace_manifest, workspace, owner, owner)
    {
        if let Ok(target) = ProjectRootId::try_from(target) {
            targets.push(target);
        }
    }
    let Some(members) =
        workspace.get("members").and_then(toml::Value::as_array)
    else {
        return Ok(targets);
    };
    for member in members {
        let Some(member) = member.as_str() else {
            continue;
        };
        if member.contains(['*', '?', '[', '{']) {
            continue;
        }
        let Some(member_path) = join_relative(owner, member) else {
            continue;
        };
        if is_excluded(workspace, member_relative(owner, &member_path)) {
            continue;
        }
        let member_root = ProjectRootId::try_from(member_path.clone())
            .map_err(|error| malformed(root, error.to_string()))?;
        let Some(manifest) = read_manifest(
            ctx,
            root,
            &member_root,
            &workspace_input(&member_path, "Cargo.toml"),
        )
        .await?
        else {
            continue;
        };
        for target in
            dependency_targets(&manifest, workspace, &member_path, owner)
        {
            if let Ok(target) = ProjectRootId::try_from(target) {
                targets.push(target);
            }
        }
    }
    Ok(targets)
}

fn glob_matches(pattern: &str, member: &str) -> bool {
    globset::GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher().is_match(member))
        .unwrap_or(false)
}

pub(super) async fn read_manifest(
    ctx: &InferenceContext<'_>,
    authorizing_root: &ProjectRootId,
    read_root: &ProjectRootId,
    path: &str,
) -> Result<Option<toml::Value>, ProjectDiscoveryError> {
    let Some(bytes) =
        read_bytes(ctx, authorizing_root, read_root, path).await?
    else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|error| malformed(read_root, error.to_string()))?;
    toml::from_str(text)
        .map(Some)
        .map_err(|error| malformed(read_root, format!("{path}: {error}")))
}

async fn read_lockfile(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    owner: Option<&str>,
) -> Result<Option<(String, toml::Value)>, ProjectDiscoveryError> {
    let mut candidates = Vec::new();
    if let Some(owner) = owner {
        candidates.push(workspace_input(owner, "Cargo.lock"));
    }
    candidates.push("@project/Cargo.lock".to_owned());
    for path in candidates {
        let Some(bytes) = read_bytes(ctx, root, root, &path).await? else {
            continue;
        };
        let text = std::str::from_utf8(&bytes)
            .map_err(|error| malformed(root, error.to_string()))?;
        let value: toml::Value = toml::from_str(text)
            .map_err(|error| malformed(root, format!("{path}: {error}")))?;
        let version = value.get("version").and_then(toml::Value::as_integer);
        if matches!(version, Some(3 | 4)) {
            return Ok(Some((path, value)));
        }
        return Err(ProjectDiscoveryError {
            kind: ErrorKind::UnsupportedInput,
            message: format!(
                "unsupported Cargo.lock version {version:?} in {path}"
            ),
            root: Some(root.clone()),
            path: None,
            detail: None,
            format: None,
            version: version.map(|version| version.to_string()),
        });
    }
    Ok(None)
}

async fn read_bytes(
    ctx: &InferenceContext<'_>,
    authorizing_root: &ProjectRootId,
    _read_root: &ProjectRootId,
    path: &str,
) -> Result<Option<Vec<u8>>, ProjectDiscoveryError> {
    let path = InputPath::parse(path)
        .map_err(|error| malformed(authorizing_root, error.to_string()))?;
    match ctx
        .inputs
        .read(ReadRequest {
            root: authorizing_root.clone(),
            path,
        })
        .await?
    {
        ReadObservation::Found { bytes, .. } => Ok(Some(bytes)),
        ReadObservation::Missing { .. } => Ok(None),
    }
}

fn ancestors(root: &str) -> Vec<String> {
    if root == "." {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut current = root;
    while let Some((parent, _)) = current.rsplit_once('/') {
        out.push(parent.to_owned());
        current = parent;
    }
    out.push(".".to_owned());
    out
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

pub(super) fn workspace_input(ancestor: &str, file: &str) -> String {
    if ancestor == "." {
        format!("@workspace/{file}")
    } else {
        format!("@workspace/{ancestor}/{file}")
    }
}

fn member_relative<'a>(owner: &str, root: &'a str) -> &'a str {
    if owner == "." {
        root
    } else {
        root.strip_prefix(owner)
            .and_then(|rest| rest.strip_prefix('/'))
            .unwrap_or(root)
    }
}

pub(crate) async fn virtual_membership_claims(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    cargo: &CargoRoot,
) -> Result<Vec<omni_plugin::Claim>, ProjectDiscoveryError> {
    let Some(workspace) = &cargo.workspace else {
        return Ok(Vec::new());
    };
    let mut targets = std::collections::BTreeSet::new();
    for member in literal_members(workspace) {
        let Some(target) = join_relative(root.path().as_str(), &member) else {
            continue;
        };
        targets.insert(
            ProjectRootId::try_from(target)
                .map_err(|error| malformed(root, error.to_string()))?,
        );
    }
    for target in declared_targets(
        ctx,
        workspace,
        &cargo.manifest,
        root.path().as_str(),
        root,
    )
    .await?
    {
        targets.insert(target);
    }
    let mut claims = Vec::new();
    for target in targets {
        if !contains(root.path().as_str(), target.path().as_str()) {
            continue;
        }
        let relative =
            member_relative(root.path().as_str(), target.path().as_str());
        if is_excluded(workspace, relative) {
            continue;
        }
        let Some(manifest) = read_manifest(
            ctx,
            root,
            &target,
            &workspace_input(target.path().as_str(), "Cargo.toml"),
        )
        .await?
        else {
            continue;
        };
        if manifest
            .get("package")
            .and_then(toml::Value::as_table)
            .is_none()
        {
            continue;
        }
        claims.push(workspace_membership(&target, root.path().as_str())?);
    }
    Ok(claims)
}

fn literal_members(workspace: &toml::Table) -> Vec<String> {
    workspace
        .get("members")
        .and_then(toml::Value::as_array)
        .map(|members| {
            members
                .iter()
                .filter_map(toml::Value::as_str)
                .filter(|member| !member.contains(['*', '?', '[', '{']))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn workspace_membership(
    root: &ProjectRootId,
    owner: &str,
) -> Result<omni_plugin::Claim, ProjectDiscoveryError> {
    Ok(omni_plugin::Claim::WorkspaceMembership {
        package_system: omni_plugin::PackageSystem::Core(
            omni_plugin::PackageSystemCore::Cargo,
        ),
        workspace_root: WorkspacePath::parse(owner)
            .map_err(|error| malformed(root, error.to_string()))?,
        member_root: WorkspacePath::parse(root.path().as_str())
            .map_err(|error| malformed(root, error.to_string()))?,
    })
}

fn malformed(
    root: &ProjectRootId,
    message: impl Into<String>,
) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: ErrorKind::MalformedInput,
        message: message.into(),
        root: Some(root.clone()),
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
    fn containment_respects_path_segments() {
        assert!(contains(".", "crates/app"));
        assert!(contains("crates", "crates/app"));
        assert!(contains("crates", "crates"));
        assert!(!contains("crates", "crates2/app"));
        assert!(!contains("crates", "other"));
    }

    #[test]
    fn workspace_globs_do_not_cross_separators_and_honor_exclude() {
        let table: toml::Table = toml::from_str(
            "members = [\"crates/*\"]\nexclude = [\"crates/legacy\"]\n",
        )
        .unwrap();
        assert!(workspace_owns(&table, "crates/core").unwrap());
        assert!(!workspace_owns(&table, "crates/legacy").unwrap());
        assert!(!workspace_owns(&table, "crates/group/app").unwrap());
    }
}

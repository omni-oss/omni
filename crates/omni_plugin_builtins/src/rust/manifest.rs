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
pub(crate) struct CargoRoot {
    pub manifest: toml::Value,
    pub package: Option<CargoPackage>,
    #[allow(dead_code)]
    pub workspace: Option<toml::Table>,
    pub owner: Option<String>,
    pub owner_manifest: Option<toml::Value>,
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
            let relative = member_relative(&ancestor, root.path().as_str());
            if workspace_owns(workspace, relative)?
                || implicit_workspace_member(
                    workspace,
                    &ancestor,
                    root.path().as_str(),
                )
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
    let lockfile = read_lockfile(ctx, root, owner.as_deref()).await?;
    Ok(CargoRoot {
        manifest,
        package,
        workspace,
        owner,
        owner_manifest,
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
    let excluded = workspace
        .get("exclude")
        .and_then(toml::Value::as_array)
        .is_some_and(|patterns| {
            patterns.iter().any(|pattern| {
                pattern
                    .as_str()
                    .is_some_and(|pattern| glob_matches(pattern, member))
            })
        });
    if excluded {
        return Ok(false);
    }
    Ok(workspace
        .get("members")
        .and_then(toml::Value::as_array)
        .is_some_and(|patterns| {
            patterns.iter().any(|pattern| {
                pattern
                    .as_str()
                    .is_some_and(|pattern| glob_matches(pattern, member))
            })
        }))
}

fn implicit_workspace_member(
    workspace: &toml::Table,
    owner: &str,
    root: &str,
) -> bool {
    workspace
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .is_some_and(|dependencies| {
            dependencies.values().any(|dependency| {
                let Some(path) = dependency
                    .as_table()
                    .and_then(|table| table.get("path"))
                    .and_then(toml::Value::as_str)
                else {
                    return false;
                };
                join_relative(owner, path).is_some_and(|target| target == root)
            })
        })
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
    let mut members = Vec::new();
    if let Some(list) = workspace.get("members").and_then(toml::Value::as_array)
    {
        for member in list {
            let Some(member) = member.as_str() else {
                continue;
            };
            if member.contains(['*', '?', '[', '{']) {
                continue;
            }
            members.push(member.to_owned());
        }
    }
    if let Some(dependencies) = workspace
        .get("dependencies")
        .and_then(toml::Value::as_table)
    {
        for dependency in dependencies.values() {
            let Some(path) = dependency
                .as_table()
                .and_then(|table| table.get("path"))
                .and_then(toml::Value::as_str)
            else {
                continue;
            };
            members.push(path.to_owned());
        }
    }
    let mut claims = Vec::new();
    for member in members {
        let Some(target) = join_relative(root.path().as_str(), &member) else {
            continue;
        };
        let excluded = workspace
            .get("exclude")
            .and_then(toml::Value::as_array)
            .is_some_and(|excluded| {
                excluded.iter().any(|pattern| {
                    pattern
                        .as_str()
                        .is_some_and(|pattern| glob_matches(pattern, &target))
                })
            });
        if excluded {
            continue;
        }
        let target_root = ProjectRootId::try_from(target.clone())
            .map_err(|error| malformed(root, error.to_string()))?;
        if read_manifest(
            ctx,
            root,
            &target_root,
            &workspace_input(&target, "Cargo.toml"),
        )
        .await?
        .is_some()
        {
            claims.push(workspace_membership(
                &target_root,
                root.path().as_str(),
            )?);
        }
    }
    Ok(claims)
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

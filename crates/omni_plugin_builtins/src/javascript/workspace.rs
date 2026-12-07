//! JavaScript workspace ownership and naming.

use globset::GlobBuilder;
use noyalib::{DuplicateKeyPolicy, ParserConfig};
use omni_plugin::{
    Claim, ErrorKind, InferenceContext, InferenceOutcome, InferenceRoot,
    InputPath, PackageSystem, PackageSystemCore, ProjectContribution,
    ProjectDiscoveryError, ProjectRootId, ReadObservation, ReadRequest,
    StrictJson, WorkspacePath,
};
use serde::Deserialize;
use serde_json::Value;

use super::options::JsOptions;

#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub(crate) struct PackageJson {
    pub name: Option<String>,
    pub version: Option<String>,
    pub workspaces: Option<Vec<String>>,
    pub package_manager: Option<String>,
    pub dependencies: std::collections::BTreeMap<String, String>,
    pub dev_dependencies: std::collections::BTreeMap<String, String>,
    pub optional_dependencies: std::collections::BTreeMap<String, String>,
    pub peer_dependencies: std::collections::BTreeMap<String, String>,
    pub scripts: std::collections::BTreeMap<String, Value>,
}

/// The result of owning one JS root.
#[allow(dead_code)]
pub(crate) struct OwnedRoot {
    pub package: PackageJson,
    pub owner: Option<String>,
    #[allow(dead_code)]
    pub manager: super::manager::Manager,
    pub contribution: ProjectContribution,
    pub claims: Vec<Claim>,
    pub notices: Vec<omni_plugin::Notice>,
}

pub(crate) async fn infer_root(
    ctx: &InferenceContext<'_>,
    root: &InferenceRoot,
    options: &JsOptions,
) -> Result<omni_plugin::InferProjectsResult, ProjectDiscoveryError> {
    let owned = own_root(ctx, &root.root, options).await?;
    Ok(omni_plugin::InferProjectsResult {
        root: root.root.clone(),
        outcome: InferenceOutcome::Accepted {
            project: Box::new(owned.contribution),
        },
        state: omni_plugin::StateUpdate::Keep {},
        claims: owned.claims,
        notices: owned.notices,
    })
}

pub(crate) async fn own_root(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    options: &JsOptions,
) -> Result<OwnedRoot, ProjectDiscoveryError> {
    let package =
        read_package_json(ctx, root, root, "@project/package.json", true)
            .await?
            .ok_or_else(|| {
                malformed(root, "package.json", "the root has no package.json")
            })?;
    let own_pnpm =
        read_pnpm_workspaces(ctx, root, "@project/pnpm-workspace.yaml").await?;
    let own_is_workspace = package.workspaces.is_some() || own_pnpm.is_some();

    let root_path = root.path().as_str().to_owned();
    let mut owner = own_is_workspace.then(|| root_path.clone());
    if owner.is_none() {
        for ancestor in ancestors(&root_path) {
            let ancestor_root = ProjectRootId::try_from(ancestor.clone())
                .map_err(|error| {
                    malformed(root, &ancestor, error.to_string())
                })?;
            let ancestor_package = read_package_json(
                ctx,
                root,
                &ancestor_root,
                &workspace_input(&ancestor, "package.json"),
                false,
            )
            .await?;
            let ancestor_pnpm = read_pnpm_workspaces(
                ctx,
                root,
                &workspace_input(&ancestor, "pnpm-workspace.yaml"),
            )
            .await?;
            let package_patterns = ancestor_package
                .as_ref()
                .and_then(|package| package.workspaces.as_deref());
            let pnpm_patterns = ancestor_pnpm.as_deref();
            if package_patterns.is_none() && pnpm_patterns.is_none() {
                continue;
            }
            let member = member_relative(&ancestor, &root_path);
            let owned = package_patterns
                .map(|patterns| matches_member(patterns, member))
                .transpose()?
                .unwrap_or(false)
                || pnpm_patterns
                    .map(|patterns| matches_member(patterns, member))
                    .transpose()?
                    .unwrap_or(false);
            if owned {
                // The member manifest is confirmed by the read above.
                owner = Some(ancestor);
                break;
            }
        }
    }

    let name = match &package.name {
        Some(name) => {
            if name.is_empty() || name.contains('\0') {
                return Err(malformed(
                    root,
                    "package.json",
                    "the declared package name is empty or contains NUL",
                ));
            }
            name.clone()
        }
        None => root_path.clone(),
    };
    let mut contribution = ProjectContribution {
        name: config_utils::Presence::Value(Some(name)),
        ..Default::default()
    };
    let mut claims = Vec::new();
    if let Some(owner) = &owner {
        claims.push(Claim::WorkspaceMembership {
            package_system: PackageSystem::Core(PackageSystemCore::Npm),
            workspace_root: WorkspacePath::parse(owner)
                .map_err(|error| malformed(root, owner, error.to_string()))?,
            member_root: WorkspacePath::parse(&root_path).map_err(|error| {
                malformed(root, &root_path, error.to_string())
            })?,
        });
    }
    let manager = super::manager::select_manager(
        ctx,
        root,
        &package,
        owner.as_deref(),
        options,
    )
    .await?;
    let index =
        super::lockfile::load(ctx, root, owner.as_deref(), manager).await?;
    let (mut dependency_claims, mut notices) =
        super::claims::build(ctx, root, &package, &index).await?;
    claims.append(&mut dependency_claims);
    let (tasks, task_notices) =
        super::tasks::build(manager, &package, options, ctx.limits);
    if !tasks.is_empty() {
        contribution.tasks = config_utils::Presence::Value(Some(tasks));
    }
    notices.extend(task_notices);
    Ok(OwnedRoot {
        package,
        owner,
        manager,
        contribution,
        claims,
        notices,
    })
}

pub(super) async fn read_package_json(
    ctx: &InferenceContext<'_>,
    authorizing_root: &ProjectRootId,
    read_root: &ProjectRootId,
    path: &str,
    strict_name: bool,
) -> Result<Option<PackageJson>, ProjectDiscoveryError> {
    let Some(value) = read_json(ctx, authorizing_root, read_root, path).await?
    else {
        return Ok(None);
    };
    let object = value.as_object().ok_or_else(|| {
        malformed(read_root, path, "package.json must be a JSON object")
    })?;
    let name = match object.get("name") {
        None => None,
        Some(Value::String(name)) => Some(name.clone()),
        Some(_) if !strict_name => None,
        Some(_) => {
            return Err(malformed(
                read_root,
                path,
                "package.json `name` must be a string",
            ));
        }
    };
    let version = match object.get("version") {
        None => None,
        Some(Value::String(version)) => Some(version.clone()),
        Some(_) if !strict_name => None,
        Some(_) => {
            return Err(malformed(
                read_root,
                path,
                "package.json `version` must be a string",
            ));
        }
    };
    let workspaces = match object.get("workspaces") {
        None => None,
        Some(value) => Some(parse_workspaces(read_root, path, value)?),
    };
    let package_manager = match object.get("packageManager") {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(_) if !strict_name => None,
        Some(_) => {
            return Err(malformed(
                read_root,
                path,
                "package.json `packageManager` must be a string",
            ));
        }
    };
    Ok(Some(PackageJson {
        name,
        version,
        workspaces,
        package_manager,
        dependencies: string_map(object.get("dependencies"), read_root, path)?,
        dev_dependencies: string_map(
            object.get("devDependencies"),
            read_root,
            path,
        )?,
        optional_dependencies: string_map(
            object.get("optionalDependencies"),
            read_root,
            path,
        )?,
        peer_dependencies: string_map(
            object.get("peerDependencies"),
            read_root,
            path,
        )?,
        scripts: scripts_map(object.get("scripts"), read_root, path)?,
    }))
}

fn scripts_map(
    value: Option<&Value>,
    root: &ProjectRootId,
    path: &str,
) -> Result<std::collections::BTreeMap<String, Value>, ProjectDiscoveryError> {
    let Some(value) = value else {
        return Ok(std::collections::BTreeMap::new());
    };
    let object = value
        .as_object()
        .ok_or_else(|| malformed(root, path, "`scripts` must be an object"))?;
    Ok(object
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect())
}

fn string_map(
    value: Option<&Value>,
    root: &ProjectRootId,
    path: &str,
) -> Result<std::collections::BTreeMap<String, String>, ProjectDiscoveryError> {
    let Some(value) = value else {
        return Ok(std::collections::BTreeMap::new());
    };
    let object = value.as_object().ok_or_else(|| {
        malformed(root, path, "a dependency table must be an object")
    })?;
    object
        .iter()
        .map(|(name, spec)| {
            spec.as_str()
                .map(|spec| (name.clone(), spec.to_owned()))
                .ok_or_else(|| {
                    malformed(root, path, "dependency versions must be strings")
                })
        })
        .collect()
}

fn parse_workspaces(
    root: &ProjectRootId,
    path: &str,
    value: &Value,
) -> Result<Vec<String>, ProjectDiscoveryError> {
    let list = match value {
        Value::Array(list) => list,
        Value::Object(object) => object
            .get("packages")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                malformed(
                    root,
                    path,
                    "`workspaces` object must contain a `packages` array",
                )
            })?,
        _ => {
            return Err(malformed(
                root,
                path,
                "`workspaces` must be an array or a `{packages: []}` object",
            ));
        }
    };
    list.iter()
        .map(|entry| {
            entry.as_str().map(str::to_owned).ok_or_else(|| {
                malformed(root, path, "`workspaces` entries must be strings")
            })
        })
        .collect()
}

async fn read_pnpm_workspaces(
    ctx: &InferenceContext<'_>,
    authorizing_root: &ProjectRootId,
    path: &str,
) -> Result<Option<Vec<String>>, ProjectDiscoveryError> {
    let Some(bytes) = read_bytes(ctx, authorizing_root, path).await? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|error| {
        malformed(authorizing_root, path, error.to_string())
    })?;
    let config =
        ParserConfig::new().duplicate_key_policy(DuplicateKeyPolicy::Error);
    let value: PnpmWorkspace = noyalib::from_str_with_config(text, &config)
        .map_err(|error| {
            malformed(authorizing_root, path, error.to_string())
        })?;
    Ok(Some(value.packages))
}

#[derive(Deserialize)]
struct PnpmWorkspace {
    #[serde(default)]
    packages: Vec<String>,
}

async fn read_json(
    ctx: &InferenceContext<'_>,
    authorizing_root: &ProjectRootId,
    read_root: &ProjectRootId,
    path: &str,
) -> Result<Option<Value>, ProjectDiscoveryError> {
    let Some(bytes) =
        read_bytes_for_root(ctx, authorizing_root, read_root, path).await?
    else {
        return Ok(None);
    };
    let value: StrictJson = serde_json::from_slice(&bytes)
        .map_err(|error| malformed(read_root, path, error.to_string()))?;
    Ok(Some(value.into_value()))
}

async fn read_bytes(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    path: &str,
) -> Result<Option<Vec<u8>>, ProjectDiscoveryError> {
    read_bytes_for_root(ctx, root, root, path).await
}

pub(super) async fn read_bytes_for_root(
    ctx: &InferenceContext<'_>,
    authorizing_root: &ProjectRootId,
    _read_root: &ProjectRootId,
    path: &str,
) -> Result<Option<Vec<u8>>, ProjectDiscoveryError> {
    let path = InputPath::parse(path).map_err(|error| {
        malformed(authorizing_root, path, error.to_string())
    })?;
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

fn matches_member(
    patterns: &[String],
    path: &str,
) -> Result<bool, ProjectDiscoveryError> {
    let mut included = false;
    for pattern in patterns {
        let (negated, pattern) = match pattern.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, pattern.as_str()),
        };
        let glob = GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|error| ProjectDiscoveryError {
                kind: ErrorKind::UnsupportedInput,
                message: format!(
                    "invalid workspace pattern `{pattern}`: {error}"
                ),
                root: None,
                path: None,
                detail: None,
                format: None,
                version: None,
            })?;
        if glob.compile_matcher().is_match(path) {
            included = !negated;
        }
    }
    Ok(included)
}

fn malformed(
    root: &ProjectRootId,
    path: &str,
    message: impl Into<String>,
) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: ErrorKind::MalformedInput,
        message: message.into(),
        root: Some(root.clone()),
        path: WorkspacePath::parse(path).ok(),
        detail: None,
        format: None,
        version: None,
    }
}

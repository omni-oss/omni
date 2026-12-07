//! Cargo identity, dependency claims and private edge categories.

use std::collections::{BTreeMap, BTreeSet};

use omni_plugin::{
    Claim, DeclaredRelativePath, DependencyResolution, PackageSystem,
    PackageSystemCore, ProjectDiscoveryError, ProjectRootId,
    RequestedDependency, SourceDescriptor, WorkspacePath,
};
use serde::{Deserialize, Serialize};

use super::manifest::{
    CargoRoot, contains, excluded, read_manifest, workspace_input,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Category {
    Normal,
    Build,
    Dev,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CategoryEntry {
    pub key: String,
    pub category: Category,
}

pub(crate) struct ClaimBuild {
    pub claims: Vec<Claim>,
    pub categories: Vec<CategoryEntry>,
    pub notices: Vec<omni_plugin::Notice>,
}

pub(crate) async fn build(
    ctx: &omni_plugin::InferenceContext<'_>,
    root: &ProjectRootId,
    cargo: &CargoRoot,
) -> Result<ClaimBuild, ProjectDiscoveryError> {
    let mut claims = Vec::new();
    let mut entries: Vec<(String, Category, bool)> = Vec::new();
    let mut notices = Vec::new();
    let mut memberships: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let root_path = WorkspacePath::parse(root.path().as_str())
        .map_err(|error| malformed(root, error.to_string()))?;
    if let Some(package) = &cargo.package {
        claims.push(Claim::PackageIdentity {
            package_system: PackageSystem::Core(PackageSystemCore::Cargo),
            name: package.name.clone(),
            project_root: root_path.clone(),
            version: package.version.clone(),
        });
    }
    if let Some(owner) = &cargo.owner {
        claims.push(super::manifest::workspace_membership(root, owner)?);
        memberships.insert(root.path().as_str().to_owned());
    }
    for (category, table) in dependency_tables(&cargo.manifest) {
        for (name, value) in table {
            let Some((claim, fingerprint)) =
                claim(ctx, root, cargo, &root_path, category, &name, &value)
                    .await?
            else {
                continue;
            };
            if let Claim::PackageDependency {
                resolution: DependencyResolution::Workspace { project_root },
                ..
            } = &claim
                && let Some(owner) = &cargo.owner
                && contains(owner, project_root.as_str())
                && !excluded(
                    cargo.owner_manifest.as_ref(),
                    owner,
                    project_root.as_str(),
                )
                && memberships.insert(project_root.as_str().to_owned())
            {
                let target_root =
                    ProjectRootId::try_from(project_root.as_str().to_owned())
                        .map_err(|error| malformed(root, error.to_string()))?;
                claims.push(super::manifest::workspace_membership(
                    &target_root,
                    owner,
                )?);
            }
            if matches!(
                &claim,
                Claim::PackageDependency {
                    resolution: DependencyResolution::Unresolved { .. },
                    ..
                }
            ) && let Claim::PackageDependency {
                dependency_name, ..
            } = &claim
            {
                notices.push(omni_plugin::Notice {
                    code: "plugin_builtins_unresolved_dependency".to_owned(),
                    severity: omni_plugin::NoticeSeverity::Warning,
                    message: format!(
                        "dependency `{dependency_name}` has no workspace or registry evidence"
                    ),
                    path: Some(root_path.clone()),
                });
            }
            let workspace = matches!(
                &claim,
                Claim::PackageDependency {
                    resolution: DependencyResolution::Workspace { .. },
                    ..
                }
            );
            entries.push((fingerprint, category, workspace));
            claims.push(claim);
        }
    }
    let non_dev: BTreeSet<String> = entries
        .iter()
        .filter(|(_, category, _)| *category != Category::Dev)
        .filter_map(|(key, _, _)| key.split('\0').next().map(str::to_owned))
        .collect();
    let mut merged: BTreeMap<String, (Category, bool)> = BTreeMap::new();
    for (key, category, workspace) in entries {
        match merged.get(&key) {
            Some((Category::Normal | Category::Build, _)) => {}
            Some((Category::Dev, old_workspace)) if *old_workspace => {
                if category != Category::Dev || !workspace {
                    merged.insert(key, (category, workspace));
                }
            }
            _ => {
                merged.insert(key, (category, workspace));
            }
        }
    }
    for (key, (category, workspace)) in &merged {
        if *category == Category::Dev
            && *workspace
            && let Some(name) = key.split('\0').next()
            && !non_dev.contains(name)
        {
            notices.push(omni_plugin::Notice {
                    code: "plugin_builtins_development_only_dependency"
                        .to_owned(),
                    severity: omni_plugin::NoticeSeverity::Info,
                    message: format!(
                        "development-only dependency `{name}` is retained as impact evidence, not a project edge"
                    ),
                path: Some(root_path.clone()),
            });
        }
    }
    let categories = merged
        .into_iter()
        .map(|(key, (category, _))| CategoryEntry { key, category })
        .collect();
    Ok(ClaimBuild {
        claims,
        categories,
        notices,
    })
}

fn dependency_tables(manifest: &toml::Value) -> Vec<(Category, toml::Table)> {
    let mut out = Vec::new();
    for (name, category) in [
        ("dependencies", Category::Normal),
        ("build-dependencies", Category::Build),
        ("dev-dependencies", Category::Dev),
    ] {
        if let Some(table) = manifest.get(name).and_then(toml::Value::as_table)
        {
            out.push((category, table.clone()));
        }
    }
    if let Some(targets) =
        manifest.get("target").and_then(toml::Value::as_table)
    {
        for target in targets.values() {
            let Some(target) = target.as_table() else {
                continue;
            };
            for (name, category) in [
                ("dependencies", Category::Normal),
                ("build-dependencies", Category::Build),
                ("dev-dependencies", Category::Dev),
            ] {
                if let Some(table) =
                    target.get(name).and_then(toml::Value::as_table)
                {
                    out.push((category, table.clone()));
                }
            }
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
async fn claim(
    ctx: &omni_plugin::InferenceContext<'_>,
    root: &ProjectRootId,
    cargo: &CargoRoot,
    root_path: &WorkspacePath,
    category: Category,
    name: &str,
    value: &toml::Value,
) -> Result<Option<(Claim, String)>, ProjectDiscoveryError> {
    let declaration = Declaration::parse(value, name)?;
    let (base, source, requested) = if declaration.workspace {
        let Some(owner) = &cargo.owner else {
            return Ok(Some((
                unresolved(root_path, name, uninherited_requested(name)),
                uninherited_key(name),
            )));
        };
        let Some(owner_manifest) = &cargo.owner_manifest else {
            return Ok(Some((
                unresolved(root_path, name, uninherited_requested(name)),
                uninherited_key(name),
            )));
        };
        let Some(inherited) = owner_manifest
            .get("workspace")
            .and_then(toml::Value::as_table)
            .and_then(|workspace| workspace.get("dependencies"))
            .and_then(toml::Value::as_table)
            .and_then(|dependencies| dependencies.get(name))
        else {
            return Ok(Some((
                unresolved(root_path, name, uninherited_requested(name)),
                uninherited_key(name),
            )));
        };
        let inherited = Declaration::parse(inherited, name)?;
        let source = inherited.descriptor(root, owner)?;
        let requested = inherited.requested(root, name, owner)?;
        (owner.clone(), source, requested)
    } else {
        let base = root.path().as_str().to_owned();
        let source = declaration.descriptor(root, &base)?;
        let requested = declaration.requested(root, name, &base)?;
        (base, source, requested)
    };
    let resolution = if let SourceDescriptor::Path { .. } = &source {
        match join_relative(&base, declaration_path(&source)) {
            None => DependencyResolution::Unresolved {
                reason: Some(
                    "path dependency escapes the workspace root".to_owned(),
                ),
            },
            Some(target) => {
                let target_path = WorkspacePath::parse(&target)
                    .map_err(|error| malformed(root, error.to_string()))?;
                let target_root = ProjectRootId::try_from(target.clone())
                    .map_err(|error| malformed(root, error.to_string()))?;
                let manifest = read_manifest(
                    ctx,
                    root,
                    &target_root,
                    &workspace_input(&target, "Cargo.toml"),
                )
                .await?;
                match &manifest {
                    Some(manifest)
                        if manifest
                            .get("package")
                            .and_then(toml::Value::as_table)
                            .is_some() =>
                    {
                        DependencyResolution::Workspace {
                            project_root: target_path,
                        }
                    }
                    Some(_) => DependencyResolution::Unresolved {
                        reason: Some(format!(
                            "path target `{target}` is not a Cargo package"
                        )),
                    },
                    None => DependencyResolution::Unresolved {
                        reason: Some(format!(
                            "path target `{target}` has no Cargo.toml"
                        )),
                    },
                }
            }
        }
    } else {
        match category {
            Category::Dev => match &source {
                SourceDescriptor::Registry { .. }
                | SourceDescriptor::Git { .. } => {
                    DependencyResolution::External {}
                }
                _ => DependencyResolution::Unresolved {
                    reason: Some(
                        "dev dependency is not a confirmed local path"
                            .to_owned(),
                    ),
                },
            },
            _ => match &source {
                SourceDescriptor::Registry { .. }
                | SourceDescriptor::Git { .. } => {
                    DependencyResolution::External {}
                }
                _ => DependencyResolution::Unresolved {
                    reason: Some(
                        "no confirmed workspace resolution".to_owned(),
                    ),
                },
            },
        }
    };
    let fingerprint = fingerprint(name, &requested);
    Ok(Some((
        Claim::PackageDependency {
            package_system: PackageSystem::Core(PackageSystemCore::Cargo),
            source_root: root_path.clone(),
            dependency_name: name.to_owned(),
            requested,
            resolution,
        },
        fingerprint,
    )))
}

pub(super) fn fingerprint(
    name: &str,
    requested: &RequestedDependency,
) -> String {
    format!(
        "{}\u{0}{}",
        name,
        serde_json::to_string(requested).expect("requested serializes")
    )
}

fn declaration_path(source: &SourceDescriptor) -> &str {
    match source {
        SourceDescriptor::Path { path, .. } => path.as_str(),
        _ => unreachable!("only path sources have a declaration path"),
    }
}

fn unresolved(
    root_path: &WorkspacePath,
    name: &str,
    requested: RequestedDependency,
) -> Claim {
    Claim::PackageDependency {
        package_system: PackageSystem::Core(PackageSystemCore::Cargo),
        source_root: root_path.clone(),
        dependency_name: name.to_owned(),
        requested,
        resolution: DependencyResolution::Unresolved {
            reason: Some("workspace inheritance cannot be resolved".to_owned()),
        },
    }
}

fn uninherited_requested(name: &str) -> RequestedDependency {
    RequestedDependency {
        package_name: Some(name.to_owned()),
        version: None,
        source: None,
    }
}

fn uninherited_key(name: &str) -> String {
    format!("{name}\u{0}{{\"package_name\":\"{name}\"}}")
}

struct Declaration {
    version: Option<String>,
    path: Option<String>,
    git: Option<String>,
    branch: Option<String>,
    rev: Option<String>,
    tag: Option<String>,
    registry: Option<String>,
    package: Option<String>,
    workspace: bool,
}

impl Declaration {
    fn parse(
        value: &toml::Value,
        name: &str,
    ) -> Result<Self, ProjectDiscoveryError> {
        match value {
            toml::Value::String(version) => Ok(Self {
                version: Some(version.clone()),
                ..Self::empty()
            }),
            toml::Value::Table(table) => Ok(Self {
                version: string(table.get("version"))?,
                path: string(table.get("path"))?,
                git: string(table.get("git"))?,
                branch: string(table.get("branch"))?,
                rev: string(table.get("rev"))?,
                tag: string(table.get("tag"))?,
                registry: string(table.get("registry"))?,
                package: string(table.get("package"))?,
                workspace: table
                    .get("workspace")
                    .and_then(toml::Value::as_bool)
                    .unwrap_or(false),
            }),
            _ => Err(ProjectDiscoveryError {
                kind: omni_plugin::ErrorKind::MalformedInput,
                message: format!(
                    "dependency `{name}` must be a string or table"
                ),
                root: None,
                path: None,
                detail: None,
                format: None,
                version: None,
            }),
        }
    }

    fn empty() -> Self {
        Self {
            version: None,
            path: None,
            git: None,
            branch: None,
            rev: None,
            tag: None,
            registry: None,
            package: None,
            workspace: false,
        }
    }

    fn descriptor(
        &self,
        root: &ProjectRootId,
        base: &str,
    ) -> Result<SourceDescriptor, ProjectDiscoveryError> {
        if let Some(path) = &self.path {
            return Ok(SourceDescriptor::Path {
                base: WorkspacePath::parse(base)
                    .map_err(|error| malformed(root, error.to_string()))?,
                path: DeclaredRelativePath::parse(path)
                    .map_err(|error| malformed(root, error.to_string()))?,
            });
        }
        if let Some(url) = &self.git {
            return Ok(SourceDescriptor::Git {
                url: url.clone(),
                rev: self.rev.clone(),
                branch: self.branch.clone(),
                tag: self.tag.clone(),
                subdir: None,
            });
        }
        Ok(SourceDescriptor::Registry {
            registry: self.registry.clone(),
        })
    }

    fn requested(
        &self,
        root: &ProjectRootId,
        name: &str,
        base: &str,
    ) -> Result<RequestedDependency, ProjectDiscoveryError> {
        Ok(RequestedDependency {
            package_name: Some(
                self.package.clone().unwrap_or_else(|| name.to_owned()),
            ),
            version: self.version.clone(),
            source: Some(self.descriptor(root, base)?),
        })
    }
}

fn string(
    value: Option<&toml::Value>,
) -> Result<Option<String>, ProjectDiscoveryError> {
    match value {
        None => Ok(None),
        Some(toml::Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(ProjectDiscoveryError {
            kind: omni_plugin::ErrorKind::MalformedInput,
            message: "dependency fields must be strings".to_owned(),
            root: None,
            path: None,
            detail: None,
            format: None,
            version: None,
        }),
    }
}

fn join_relative(base: &str, path: &str) -> Option<String> {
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

fn malformed(
    root: &ProjectRootId,
    message: impl Into<String>,
) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::MalformedInput,
        message: message.into(),
        root: Some(root.clone()),
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

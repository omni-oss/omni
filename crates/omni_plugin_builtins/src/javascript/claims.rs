//! Package identity and dependency claims for `@omni/javascript`.

use omni_plugin::{
    Claim, DeclaredRelativePath, DependencyResolution, InferenceContext,
    Notice, NoticeSeverity, PackageSystem, PackageSystemCore,
    ProjectDiscoveryError, ProjectRootId, RequestedDependency,
    SourceDescriptor, WorkspacePath,
};

use super::lockfile::LockfileIndex;
use super::workspace::PackageJson;

const MAX_UNRESOLVED_NOTICES: usize = 16;

pub(crate) async fn build(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    package: &PackageJson,
    index: &LockfileIndex,
) -> Result<(Vec<Claim>, Vec<Notice>), ProjectDiscoveryError> {
    let root_path = WorkspacePath::parse(root.path().as_str())
        .map_err(|error| malformed(root, error.to_string()))?;
    let mut claims = Vec::new();
    if let Some(name) = &package.name {
        claims.push(Claim::PackageIdentity {
            package_system: PackageSystem::Core(PackageSystemCore::Npm),
            name: name.clone(),
            project_root: root_path.clone(),
            version: package.version.clone(),
        });
    }
    let mut file_targets = std::collections::BTreeMap::new();
    for dependencies in [
        &package.dependencies,
        &package.dev_dependencies,
        &package.optional_dependencies,
        &package.peer_dependencies,
    ] {
        for (name, spec) in dependencies {
            let Some(rest) = spec
                .strip_prefix("file:")
                .or_else(|| spec.strip_prefix("link:"))
            else {
                continue;
            };
            let Some(target) =
                super::lockfile::join_relative(root_path.as_str(), rest)
            else {
                continue;
            };
            let Ok(target_path) = WorkspacePath::parse(&target) else {
                continue;
            };
            let Ok(target_root) = ProjectRootId::try_from(target.clone())
            else {
                continue;
            };
            let path =
                super::workspace::workspace_input(&target, "package.json");
            if super::workspace::read_package_json(
                ctx,
                root,
                &target_root,
                &path,
                false,
            )
            .await?
            .is_some()
            {
                file_targets
                    .insert((name.clone(), rest.to_owned()), target_path);
            }
        }
    }
    let mut unresolved = Vec::new();
    for (category, dependencies) in [
        (Category::Normal, &package.dependencies),
        (Category::Dev, &package.dev_dependencies),
        (Category::Optional, &package.optional_dependencies),
        (Category::Peer, &package.peer_dependencies),
    ] {
        for (name, spec) in dependencies {
            let claim = claim(
                root,
                &root_path,
                category,
                name,
                spec,
                index,
                &file_targets,
            )?;
            if matches!(
                &claim,
                Claim::PackageDependency {
                    resolution: DependencyResolution::Unresolved { .. },
                    ..
                }
            ) {
                unresolved.push(name.clone());
            }
            claims.push(claim);
        }
    }
    let mut notices = Vec::new();
    for name in unresolved.iter().take(MAX_UNRESOLVED_NOTICES) {
        notices.push(Notice {
            code: "plugin_builtins_unresolved_dependency".to_owned(),
            severity: NoticeSeverity::Warning,
            message: format!(
                "dependency `{name}` has no workspace or registry resolution evidence"
            ),
            path: Some(root_path.clone()),
        });
    }
    if unresolved.len() > MAX_UNRESOLVED_NOTICES {
        notices.push(Notice {
            code: "plugin_builtins_unresolved_dependencies_truncated"
                .to_owned(),
            severity: NoticeSeverity::Warning,
            message: format!(
                "{} unresolved dependencies were omitted from notices",
                unresolved.len() - MAX_UNRESOLVED_NOTICES
            ),
            path: Some(root_path.clone()),
        });
    }
    Ok((claims, notices))
}

#[derive(Debug, Clone, Copy)]
enum Category {
    Normal,
    Dev,
    Optional,
    Peer,
}

fn claim(
    root: &ProjectRootId,
    root_path: &WorkspacePath,
    category: Category,
    name: &str,
    spec: &str,
    index: &LockfileIndex,
    file_targets: &std::collections::BTreeMap<(String, String), WorkspacePath>,
) -> Result<Claim, ProjectDiscoveryError> {
    let file_key = spec
        .strip_prefix("file:")
        .or_else(|| spec.strip_prefix("link:"))
        .map(|rest| (name.to_owned(), rest.to_owned()));
    let (requested, source) =
        if let Some(rest) = spec.strip_prefix("workspace:") {
            (
                RequestedDependency {
                    package_name: None,
                    version: Some(rest.to_owned()),
                    source: Some(SourceDescriptor::Workspace {}),
                },
                SourceDescriptor::Workspace {},
            )
        } else if let Some(rest) = spec
            .strip_prefix("file:")
            .or_else(|| spec.strip_prefix("link:"))
        {
            let path = DeclaredRelativePath::parse(rest)
                .map_err(|error| malformed(root, error.to_string()))?;
            let source = SourceDescriptor::Path {
                base: root_path.clone(),
                path,
            };
            (
                RequestedDependency {
                    package_name: None,
                    version: None,
                    source: Some(source.clone()),
                },
                source,
            )
        } else if let Some(rest) = spec.strip_prefix("npm:") {
            let (package_name, version) = split_npm_alias(rest);
            let source = SourceDescriptor::Registry { registry: None };
            (
                RequestedDependency {
                    package_name: Some(package_name),
                    version,
                    source: Some(source.clone()),
                },
                source,
            )
        } else if spec.starts_with("git+")
            || spec.starts_with("git:")
            || spec.starts_with("https://")
        {
            let source = SourceDescriptor::Git {
                url: spec
                    .trim_start_matches("git+")
                    .split('#')
                    .next()
                    .unwrap_or(spec)
                    .to_owned(),
                rev: None,
                branch: None,
                tag: None,
                subdir: None,
            };
            (
                RequestedDependency {
                    package_name: None,
                    version: None,
                    source: Some(source.clone()),
                },
                source,
            )
        } else {
            let source = SourceDescriptor::Registry { registry: None };
            (
                RequestedDependency {
                    package_name: None,
                    version: Some(spec.to_owned()),
                    source: Some(source.clone()),
                },
                source,
            )
        };

    let resolution = if matches!(source, SourceDescriptor::Workspace {}) {
        match index.workspace_for(name, spec.trim_start_matches("workspace:")) {
            Some(target) => DependencyResolution::Workspace {
                project_root: target.clone(),
            },
            None => DependencyResolution::Unresolved {
                reason: Some(
                    "workspace protocol without a confirmed local link"
                        .to_owned(),
                ),
            },
        }
    } else if matches!(source, SourceDescriptor::Git { .. }) {
        DependencyResolution::Unresolved {
            reason: Some(
                "git declaration has no registry resolution evidence"
                    .to_owned(),
            ),
        }
    } else if matches!(source, SourceDescriptor::Path { .. }) {
        match file_key.as_ref().and_then(|key| file_targets.get(key)) {
            Some(target) => DependencyResolution::Workspace {
                project_root: target.clone(),
            },
            None => DependencyResolution::Unresolved {
                reason: Some("path target is not confirmed".to_owned()),
            },
        }
    } else {
        match category {
            Category::Peer => match index.workspace_for(name, spec) {
                Some(target) => DependencyResolution::Workspace {
                    project_root: target.clone(),
                },
                None if index.is_external_for(name, spec) => {
                    DependencyResolution::External {}
                }
                None => DependencyResolution::Unresolved {
                    reason: Some(
                        "peer has no concrete local supplier evidence"
                            .to_owned(),
                    ),
                },
            },
            _ => match index.workspace_for(name, spec) {
                Some(target) => DependencyResolution::Workspace {
                    project_root: target.clone(),
                },
                None if index.is_external_for(name, spec) => {
                    DependencyResolution::External {}
                }
                None => DependencyResolution::Unresolved {
                    reason: Some(
                        "no registry or workspace resolution evidence"
                            .to_owned(),
                    ),
                },
            },
        }
    };
    Ok(Claim::PackageDependency {
        package_system: PackageSystem::Core(PackageSystemCore::Npm),
        source_root: root_path.clone(),
        dependency_name: name.to_owned(),
        requested,
        resolution,
    })
}

fn split_npm_alias(rest: &str) -> (String, Option<String>) {
    let split = rest
        .rfind('@')
        .filter(|index| *index > 0)
        .unwrap_or(rest.len());
    let (name, version) = rest.split_at(split);
    let version = version.strip_prefix('@').filter(|value| !value.is_empty());
    (name.to_owned(), version.map(str::to_owned))
}

fn malformed(root: &ProjectRootId, message: String) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: omni_plugin::ErrorKind::MalformedInput,
        message,
        root: Some(root.clone()),
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

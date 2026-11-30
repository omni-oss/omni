//! Typed claims and their pure validation/ordering rules.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::limits::{LimitId, LimitProblem, Limits};
use crate::path::{DeclaredRelativePath, ProjectRootId, WorkspacePath};

/// The closed package-system vocabulary of the claim contract.
///
/// This is part of `project-discovery-v0`, not adapter registration: the
/// contract fixes `npm | cargo` and requires unknown values to be rejected.
/// `omni_plugin` stays runtime- and adapter-neutral; it owns the wire
/// vocabulary that claims carry, not the Cargo/npm implementations.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    strum::AsRefStr,
)]
#[serde(rename_all = "kebab-case")]
#[strum(serialize_all = "kebab-case")]
pub enum PackageSystem {
    Npm,
    Cargo,
}

impl PackageSystem {
    pub fn as_str(&self) -> &str {
        self.as_ref()
    }
}

impl PartialOrd for PackageSystem {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PackageSystem {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl From<ClaimKind> for omni_plugin_configurations::ClaimKind {
    fn from(value: ClaimKind) -> Self {
        match value {
            ClaimKind::PackageIdentity => Self::PackageIdentity,
            ClaimKind::WorkspaceMembership => Self::WorkspaceMembership,
            ClaimKind::PackageDependency => Self::PackageDependency,
        }
    }
}

impl From<omni_plugin_configurations::ClaimKind> for ClaimKind {
    fn from(value: omni_plugin_configurations::ClaimKind) -> Self {
        match value {
            omni_plugin_configurations::ClaimKind::PackageIdentity => {
                Self::PackageIdentity
            }
            omni_plugin_configurations::ClaimKind::WorkspaceMembership => {
                Self::WorkspaceMembership
            }
            omni_plugin_configurations::ClaimKind::PackageDependency => {
                Self::PackageDependency
            }
        }
    }
}

#[derive(
    Debug,
    Clone,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    strum::EnumDiscriminants,
)]
#[strum_discriminants(name(ClaimKind))]
#[strum_discriminants(derive(Hash, Serialize, Deserialize))]
#[strum_discriminants(serde(rename_all = "kebab-case"))]
#[serde(tag = "type", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Claim {
    PackageIdentity {
        package_system: PackageSystem,
        name: String,
        project_root: WorkspacePath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
    },
    WorkspaceMembership {
        package_system: PackageSystem,
        workspace_root: WorkspacePath,
        member_root: WorkspacePath,
    },
    PackageDependency {
        package_system: PackageSystem,
        source_root: WorkspacePath,
        dependency_name: String,
        requested: RequestedDependency,
        resolution: DependencyResolution,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestedDependency {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SourceDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum SourceDescriptor {
    Registry {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        registry: Option<String>,
    },
    Path {
        base: WorkspacePath,
        path: DeclaredRelativePath,
    },
    Workspace {},
    Git {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rev: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tag: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subdir: Option<DeclaredRelativePath>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum DependencyResolution {
    Workspace {
        project_root: WorkspacePath,
    },
    External {},
    Unresolved {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClaimError {
    #[error("field `{0}` must not be empty")]
    EmptyField(&'static str),
    #[error(
        "field `{field}` is {len} bytes, over the {max}-byte limit for {limit}"
    )]
    FieldTooLong {
        field: &'static str,
        limit: LimitId,
        len: usize,
        max: usize,
    },
    #[error("a source may set at most one of rev, branch or tag")]
    MultipleGitSelectors,
    #[error("workspace resolution requires project_root")]
    WorkspaceResolutionWithoutRoot,
    #[error("only workspace resolution may carry project_root")]
    NonWorkspaceResolutionCarriesRoot,
    #[error("`{system:?}` sources cannot use `{kind}`")]
    UndeclaredSourceKind {
        system: PackageSystem,
        kind: &'static str,
    },
    #[error("path violates a host limit: {0}")]
    PathLimit(LimitProblem),
    #[error("missing limit `{limit}`")]
    MissingLimit { limit: LimitId },
    #[error("conflicting package identity for {root} in {package_system:?}")]
    ConflictingPackageIdentity {
        root: ProjectRootId,
        package_system: PackageSystem,
    },
}

impl Claim {
    pub fn validate(&self, limits: &Limits) -> Result<(), ClaimError> {
        match self {
            Self::PackageIdentity {
                package_system: _,
                name,
                project_root,
                version,
            } => {
                if name.is_empty() {
                    return Err(ClaimError::EmptyField("name"));
                }
                check_len("name", name, LimitId::MaxPackageNameBytes, limits)?;
                if let Some(version) = version {
                    check_len(
                        "version",
                        version,
                        LimitId::MaxVersionBytes,
                        limits,
                    )?;
                }
                project_root
                    .validate(limits)
                    .map_err(ClaimError::PathLimit)?;
            }
            Self::WorkspaceMembership {
                workspace_root,
                member_root,
                ..
            } => {
                workspace_root
                    .validate(limits)
                    .map_err(ClaimError::PathLimit)?;
                member_root
                    .validate(limits)
                    .map_err(ClaimError::PathLimit)?;
            }
            Self::PackageDependency {
                package_system,
                source_root,
                dependency_name,
                requested,
                resolution,
            } => {
                if dependency_name.is_empty() {
                    return Err(ClaimError::EmptyField("dependency_name"));
                }
                check_len(
                    "dependency_name",
                    dependency_name,
                    LimitId::MaxPackageNameBytes,
                    limits,
                )?;
                source_root
                    .validate(limits)
                    .map_err(ClaimError::PathLimit)?;
                if let Some(source) = &requested.source {
                    source.validate(*package_system, limits)?;
                }
                if let Some(package_name) = &requested.package_name {
                    check_len(
                        "package_name",
                        package_name,
                        LimitId::MaxPackageNameBytes,
                        limits,
                    )?;
                }
                if let Some(version) = &requested.version {
                    check_len(
                        "version",
                        version,
                        LimitId::MaxVersionBytes,
                        limits,
                    )?;
                }
                match resolution {
                    DependencyResolution::Workspace { project_root } => {
                        project_root
                            .validate(limits)
                            .map_err(ClaimError::PathLimit)?;
                    }
                    DependencyResolution::Unresolved { reason } => {
                        if let Some(reason) = reason {
                            check_len(
                                "reason",
                                reason,
                                LimitId::MaxNoticeBytes,
                                limits,
                            )?;
                        }
                    }
                    DependencyResolution::External {} => {}
                }
            }
        }
        Ok(())
    }

    pub fn sort_key(&self) -> ClaimSortKey {
        let opt = |value: &Option<String>| match value {
            None => "\u{0}".to_owned(),
            Some(value) => format!("\u{1}{value}"),
        };
        let (variant, parts) = match self {
            Self::PackageIdentity {
                package_system,
                name,
                project_root,
                version,
            } => (
                0,
                vec![
                    package_system.as_str().to_owned(),
                    project_root.as_str().to_owned(),
                    name.clone(),
                    opt(version),
                ],
            ),
            Self::WorkspaceMembership {
                package_system,
                workspace_root,
                member_root,
            } => (
                1,
                vec![
                    package_system.as_str().to_owned(),
                    workspace_root.as_str().to_owned(),
                    member_root.as_str().to_owned(),
                ],
            ),
            Self::PackageDependency {
                package_system,
                source_root,
                dependency_name,
                requested,
                resolution,
            } => {
                let mut parts = vec![
                    package_system.as_str().to_owned(),
                    source_root.as_str().to_owned(),
                    dependency_name.clone(),
                    opt(&requested.package_name),
                    opt(&requested.version),
                ];
                match &requested.source {
                    None => parts.push(String::new()),
                    Some(SourceDescriptor::Registry { registry }) => {
                        parts.push("0".into());
                        parts.push(opt(registry));
                    }
                    Some(SourceDescriptor::Path { base, path }) => {
                        parts.push("1".into());
                        parts.push(base.as_str().to_owned());
                        parts.push(path.as_str().to_owned());
                    }
                    Some(SourceDescriptor::Workspace {}) => {
                        parts.push("2".into());
                    }
                    Some(SourceDescriptor::Git {
                        url,
                        rev,
                        branch,
                        tag,
                        subdir,
                    }) => {
                        parts.push("3".into());
                        parts.push(url.clone());
                        parts.push(opt(rev));
                        parts.push(opt(branch));
                        parts.push(opt(tag));
                        parts.push(match subdir {
                            None => "\u{0}".to_owned(),
                            Some(path) => format!("\u{1}{}", path.as_str()),
                        });
                    }
                }
                match resolution {
                    DependencyResolution::Workspace { project_root } => {
                        parts.push("0".into());
                        parts.push(project_root.as_str().to_owned());
                    }
                    DependencyResolution::External {} => {
                        parts.push("1".into());
                    }
                    DependencyResolution::Unresolved { reason } => {
                        parts.push("2".into());
                        parts.push(opt(reason));
                    }
                }
                (2, parts)
            }
        };
        ClaimSortKey { variant, parts }
    }
}

fn check_len(
    field: &'static str,
    value: &str,
    limit: LimitId,
    limits: &Limits,
) -> Result<(), ClaimError> {
    let max = limits
        .require(limit)
        .map_err(|_| ClaimError::MissingLimit { limit })?;
    if value.len() as u64 > max {
        Err(ClaimError::FieldTooLong {
            field,
            limit,
            len: value.len(),
            max: max as usize,
        })
    } else {
        Ok(())
    }
}

impl SourceDescriptor {
    pub fn validate(
        &self,
        system: PackageSystem,
        limits: &Limits,
    ) -> Result<(), ClaimError> {
        match self {
            Self::Git {
                url,
                rev,
                branch,
                tag,
                subdir,
            } => {
                if url.is_empty() {
                    return Err(ClaimError::EmptyField("url"));
                }
                let selectors =
                    [rev, branch, tag].iter().filter(|v| v.is_some()).count();
                if selectors > 1 {
                    return Err(ClaimError::MultipleGitSelectors);
                }
                if system == PackageSystem::Cargo && subdir.is_some() {
                    return Err(ClaimError::UndeclaredSourceKind {
                        system,
                        kind: "git_subdir",
                    });
                }
            }
            Self::Path { base, path } => {
                base.validate(limits).map_err(ClaimError::PathLimit)?;
                let max =
                    limits.require(LimitId::MaxPathBytes).map_err(|_| {
                        ClaimError::MissingLimit {
                            limit: LimitId::MaxPathBytes,
                        }
                    })?;
                if path.as_str().len() as u64 > max {
                    return Err(ClaimError::FieldTooLong {
                        field: "path",
                        limit: LimitId::MaxPathBytes,
                        len: path.as_str().len(),
                        max: max as usize,
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ClaimSortKey {
    variant: u8,
    parts: Vec<String>,
}

pub fn validate_claim_owner_set(
    root: &ProjectRootId,
    claims: &[Claim],
) -> Result<(), ClaimError> {
    let mut seen: BTreeMap<(String, String), (&str, Option<&str>)> =
        BTreeMap::new();
    for claim in claims {
        if let Claim::PackageIdentity {
            package_system,
            name,
            project_root,
            version,
        } = claim
        {
            let key = (
                package_system.as_str().to_owned(),
                project_root.as_str().to_owned(),
            );
            let value = (name.as_str(), version.as_deref());
            if let Some(existing) = seen.get(&key) {
                if *existing != value {
                    return Err(ClaimError::ConflictingPackageIdentity {
                        root: root.clone(),
                        package_system: *package_system,
                    });
                }
            } else {
                seen.insert(key, value);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_claim_union() {
        let identity = serde_json::from_str::<Claim>(
            r#"{"type":"package-identity","package_system":"cargo","name":"x","project_root":"p"}"#,
        )
        .unwrap();
        assert!(matches!(identity, Claim::PackageIdentity { .. }));

        let membership = serde_json::from_str::<Claim>(
            r#"{"type":"workspace-membership","package_system":"cargo","workspace_root":"p","member_root":"p"}"#,
        )
        .unwrap();
        assert!(matches!(membership, Claim::WorkspaceMembership { .. }));

        let dependency = serde_json::from_str::<Claim>(
            r#"{"type":"package-dependency","package_system":"cargo","source_root":"p","dependency_name":"d","requested":{},"resolution":{"kind":"external"}}"#,
        )
        .unwrap();
        assert!(matches!(dependency, Claim::PackageDependency { .. }));

        let unknown = serde_json::from_str::<Claim>(
            r#"{"type":"package-identity","package_system":"cargo","name":"x","project_root":"p","bogus":1}"#,
        );
        assert!(unknown.is_err());
        let cross = serde_json::from_str::<Claim>(
            r#"{"type":"workspace-membership","package_system":"cargo","workspace_root":"p","member_root":"p","project_root":"q"}"#,
        );
        assert!(cross.is_err());
        let resolution = serde_json::from_str::<Claim>(
            r#"{"type":"package-dependency","package_system":"cargo","source_root":"p","dependency_name":"d","requested":{},"resolution":{"kind":"external","project_root":"q"}}"#,
        );
        assert!(resolution.is_err());
    }

    fn identity(name: &str, root: &str, version: Option<&str>) -> Claim {
        Claim::PackageIdentity {
            package_system: PackageSystem::Cargo,
            name: name.into(),
            project_root: WorkspacePath::parse(root).unwrap(),
            version: version.map(ToOwned::to_owned),
        }
    }

    #[test]
    fn claim_kinds_match_the_manifest_vocabulary() {
        for kind in [
            ClaimKind::PackageIdentity,
            ClaimKind::WorkspaceMembership,
            ClaimKind::PackageDependency,
        ] {
            let manifest: omni_plugin_configurations::ClaimKind = kind.into();
            assert_eq!(claim_kind_back(manifest), kind);
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                serde_json::to_string(&manifest).unwrap()
            );
        }
    }

    fn claim_kind_back(
        value: omni_plugin_configurations::ClaimKind,
    ) -> ClaimKind {
        value.into()
    }

    #[test]
    fn identity_conflicts_and_limits() {
        let root = ProjectRootId::new(WorkspacePath::parse("p").unwrap());
        assert!(
            validate_claim_owner_set(
                &root,
                &[
                    identity("same", "p", Some("1.0.0")),
                    identity("same", "p", Some("1.0.0")),
                ],
            )
            .is_ok()
        );
        assert!(matches!(
            validate_claim_owner_set(
                &root,
                &[
                    identity("one", "p", Some("1.0.0")),
                    identity("two", "p", Some("1.0.0")),
                ],
            ),
            Err(ClaimError::ConflictingPackageIdentity { .. })
        ));

        let mut limits = Limits::new();
        limits.set(LimitId::MaxPathBytes, 64).unwrap();
        limits.set(LimitId::MaxPackageNameBytes, 3).unwrap();
        limits.set(LimitId::MaxVersionBytes, 2).unwrap();
        assert!(matches!(
            identity("four", "p", None).validate(&limits),
            Err(ClaimError::FieldTooLong {
                field: "name",
                limit: LimitId::MaxPackageNameBytes,
                ..
            })
        ));
        assert!(matches!(
            identity("ok", "p", Some("1.2.3")).validate(&limits),
            Err(ClaimError::FieldTooLong {
                field: "version",
                limit: LimitId::MaxVersionBytes,
                ..
            })
        ));
    }
}

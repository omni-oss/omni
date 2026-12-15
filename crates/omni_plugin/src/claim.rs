//! Typed claims and their pure validation/ordering rules.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::ErrorKind;
use crate::package_system::PackageSystem;
use crate::path::{DeclaredRelativePath, ProjectRootId, WorkspacePath};
use omni_plugin_configurations::PackageSystemId;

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
    #[error("conflicting package identity for {root} in {package_system}")]
    ConflictingPackageIdentity {
        root: ProjectRootId,
        package_system: PackageSystem,
    },
}

/// An output claim's package system violates the module's declaration.
///
/// Both failures are claim-output contract violations, so the host maps them
/// to [`ErrorKind::InvalidOutput`]; this type does not change
/// `ProjectDiscoveryError`'s shape.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClaimPackageSystemError {
    #[error(
        "package system `{system}` is not in the module's `package_systems.publishes`"
    )]
    NotPublished { system: PackageSystem },
    #[error(
        "extension package system `{system}` is not owned by plugin `{plugin}`"
    )]
    NotOwned {
        system: PackageSystem,
        plugin: String,
    },
}

impl ClaimPackageSystemError {
    /// The contract error kind for a claim output violation.
    pub fn error_kind(&self) -> ErrorKind {
        ErrorKind::InvalidOutput
    }
}

impl Claim {
    /// The package system this claim belongs to.
    pub fn package_system(&self) -> &PackageSystem {
        match self {
            Self::PackageIdentity { package_system, .. }
            | Self::WorkspaceMembership { package_system, .. }
            | Self::PackageDependency { package_system, .. } => package_system,
        }
    }

    pub fn validate(&self) -> Result<(), ClaimError> {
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
                let _ = (project_root, version);
            }
            Self::WorkspaceMembership {
                workspace_root,
                member_root,
                ..
            } => {
                let _ = (workspace_root, member_root);
            }
            Self::PackageDependency {
                package_system: _,
                source_root: _,
                dependency_name,
                requested,
                resolution,
            } => {
                if dependency_name.is_empty() {
                    return Err(ClaimError::EmptyField("dependency_name"));
                }
                if let Some(source) = &requested.source {
                    source.validate(self.package_system())?;
                }
                match resolution {
                    DependencyResolution::Workspace { project_root: _ } => {}
                    DependencyResolution::Unresolved { reason: _ } => {}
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

impl SourceDescriptor {
    pub fn validate(&self, system: &PackageSystem) -> Result<(), ClaimError> {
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
                if system.is_core()
                    && system.as_str() == "cargo"
                    && subdir.is_some()
                {
                    return Err(ClaimError::UndeclaredSourceKind {
                        system: system.clone(),
                        kind: "git_subdir",
                    });
                }
            }
            Self::Path { base: _, path: _ } => {}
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
                        package_system: package_system.clone(),
                    });
                }
            } else {
                seen.insert(key, value);
            }
        }
    }
    Ok(())
}

/// Validates an output claim's package system against the emitting module.
///
/// The system must be declared in `publishes`; an extension must also be owned
/// by the plugin's canonical manifest name. Core systems have no owner. The
/// host maps [`ClaimPackageSystemError`] to `invalid_output`.
pub fn validate_claim_package_system(
    claim: &Claim,
    publishes: &[PackageSystemId],
    canonical_name: &str,
) -> Result<(), ClaimPackageSystemError> {
    let system = claim.package_system();
    if !publishes.iter().any(|id| id.as_str() == system.as_str()) {
        return Err(ClaimPackageSystemError::NotPublished {
            system: system.clone(),
        });
    }
    if let Some(owner) = system.owner()
        && owner != canonical_name
    {
        return Err(ClaimPackageSystemError::NotOwned {
            system: system.clone(),
            plugin: canonical_name.to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package_system::PackageSystemCore;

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
            package_system: PackageSystem::Core(PackageSystemCore::Cargo),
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
    fn identity_conflicts() {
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
    }

    fn system(value: &str) -> PackageSystem {
        PackageSystem::from(PackageSystemId::try_from(value).unwrap())
    }

    fn identity_in(package_system: &str, name: &str, root: &str) -> Claim {
        Claim::PackageIdentity {
            package_system: system(package_system),
            name: name.into(),
            project_root: WorkspacePath::parse(root).unwrap(),
            version: None,
        }
    }

    #[test]
    fn output_gate_requires_publish_and_extension_ownership() {
        let publishes = vec![
            PackageSystemId::try_from("cargo").unwrap(),
            PackageSystemId::try_from("@acme/tooling:python").unwrap(),
        ];
        let owned = identity_in("@acme/tooling:python", "pkg", "p");
        validate_claim_package_system(&owned, &publishes, "@acme/tooling")
            .expect("declared and owned");
        validate_claim_package_system(
            &identity_in("cargo", "pkg", "p"),
            &publishes,
            "@acme/tooling",
        )
        .expect("declared core system");

        let undeclared = identity_in("npm", "pkg", "p");
        let err = validate_claim_package_system(
            &undeclared,
            &publishes,
            "@acme/tooling",
        )
        .expect_err("undeclared system");
        assert_eq!(err.error_kind(), ErrorKind::InvalidOutput);

        let unowned = identity_in("@acme/tooling:python", "pkg", "p");
        let err =
            validate_claim_package_system(&unowned, &publishes, "@acme/other")
                .expect_err("owner mismatch");
        assert!(matches!(
            &err,
            ClaimPackageSystemError::NotOwned { plugin, .. }
                if plugin == "@acme/other"
        ));
        assert_eq!(err.error_kind(), ErrorKind::InvalidOutput);
    }
}

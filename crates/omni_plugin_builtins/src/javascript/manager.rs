//! Package-manager selection for `@omni/javascript`.

use omni_plugin::{
    ErrorKind, InferenceContext, ProjectDiscoveryError, ProjectRootId,
};
use serde_json::Value;

use super::options::{JsOptions, PackageManager};
use super::workspace::{
    PackageJson, read_bytes_for_root, read_package_json, workspace_input,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub(crate) enum Manager {
    Npm,
    Yarn,
    Pnpm,
    Bun,
}

impl Manager {
    pub(crate) fn as_str(self) -> &'static str {
        self.into()
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "npm" => Some(Self::Npm),
            "yarn" => Some(Self::Yarn),
            "pnpm" => Some(Self::Pnpm),
            "bun" => Some(Self::Bun),
            _ => None,
        }
    }
}

impl From<PackageManager> for Manager {
    fn from(value: PackageManager) -> Self {
        match value {
            PackageManager::Npm => Self::Npm,
            PackageManager::Yarn => Self::Yarn,
            PackageManager::Pnpm => Self::Pnpm,
            PackageManager::Bun => Self::Bun,
        }
    }
}

/// Lockfile names and the manager they identify.
const LOCKFILES: &[(&str, Manager)] = &[
    ("package-lock.json", Manager::Npm),
    ("pnpm-lock.yaml", Manager::Pnpm),
    ("yarn.lock", Manager::Yarn),
    ("bun.lock", Manager::Bun),
    ("bun.lockb", Manager::Bun),
];

pub(crate) async fn select_manager(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    root_package: &PackageJson,
    owner: Option<&str>,
    options: &JsOptions,
) -> Result<Manager, ProjectDiscoveryError> {
    if let Some(manager) = options.package_manager {
        let manager = Manager::from(manager);
        validate_selected_lockfile(ctx, root, owner, manager).await?;
        return Ok(manager);
    }

    let mut declarations = Vec::new();
    if let Some(declaration) = &root_package.package_manager {
        declarations.push(("package.json".to_owned(), declaration.clone()));
    }
    if let Some(owner) = owner
        && owner != root.path().as_str()
    {
        let owner_root = ProjectRootId::try_from(owner.to_owned())
            .map_err(|error| malformed(root, owner, error.to_string()))?;
        let path = workspace_input(owner, "package.json");
        let package =
            read_package_json(ctx, root, &owner_root, &path, false).await?;
        if let Some(declaration) =
            package.and_then(|package| package.package_manager)
        {
            declarations.push((path, declaration));
        }
    }
    if let Some(manager) = resolve_declarations(root, &declarations)? {
        validate_selected_lockfile(ctx, root, owner, manager).await?;
        return Ok(manager);
    }

    let lockfiles = lockfiles(ctx, root, owner).await?;
    let mut managers: Vec<Manager> =
        lockfiles.iter().map(|evidence| evidence.manager).collect();
    managers.sort_by_key(|manager| manager.as_str());
    managers.dedup();
    match managers.as_slice() {
        [manager] => Ok(*manager),
        [] => Ok(Manager::Npm),
        _ => Err(ProjectDiscoveryError {
            kind: ErrorKind::AmbiguousEvidence,
            message: format!(
                "ambiguous package manager: several lockfiles identify different managers ({}); choose one with `package_manager` or `packageManager`",
                lockfiles
                    .iter()
                    .map(|evidence| format!(
                        "{} ({})",
                        evidence.path,
                        evidence.manager.as_str()
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            root: Some(root.clone()),
            path: None,
            detail: None,
            format: None,
            version: None,
        }),
    }
}

fn resolve_declarations(
    root: &ProjectRootId,
    declarations: &[(String, String)],
) -> Result<Option<Manager>, ProjectDiscoveryError> {
    let mut selected: Option<(String, Manager)> = None;
    for (path, declaration) in declarations {
        let Some((name, version)) = declaration.split_once('@') else {
            return Err(ProjectDiscoveryError {
                kind: ErrorKind::UnsupportedInput,
                message: format!(
                    "invalid `packageManager` declaration `{declaration}` in {path}: expected `<manager>@<version>`"
                ),
                root: Some(root.clone()),
                path: None,
                detail: None,
                format: None,
                version: None,
            });
        };
        if version.is_empty() {
            return Err(ProjectDiscoveryError {
                kind: ErrorKind::UnsupportedInput,
                message: format!(
                    "invalid `packageManager` declaration `{declaration}` in {path}: missing version"
                ),
                root: Some(root.clone()),
                path: None,
                detail: None,
                format: None,
                version: None,
            });
        }
        let Some(manager) = Manager::parse(name) else {
            return Err(ProjectDiscoveryError {
                kind: ErrorKind::UnsupportedInput,
                message: format!(
                    "unsupported package manager `{name}` declared in {path}"
                ),
                root: Some(root.clone()),
                path: None,
                detail: None,
                format: None,
                version: None,
            });
        };
        match &selected {
            None => selected = Some((path.clone(), manager)),
            Some((first_path, first)) if *first != manager => {
                return Err(ProjectDiscoveryError {
                    kind: ErrorKind::AmbiguousEvidence,
                    message: format!(
                        "conflicting `packageManager` declarations: {first_path} selects `{}` but {path} selects `{}`",
                        first.as_str(),
                        manager.as_str()
                    ),
                    root: Some(root.clone()),
                    path: None,
                    detail: None,
                    format: None,
                    version: None,
                });
            }
            Some(_) => {}
        }
    }
    Ok(selected.map(|(_, manager)| manager))
}

struct LockfileEvidence {
    path: String,
    manager: Manager,
}

/// Validate the selected manager's lockfile even when an option or a
/// `packageManager` declaration chose it before lockfile evidence was read.
async fn validate_selected_lockfile(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    owner: Option<&str>,
    selected: Manager,
) -> Result<(), ProjectDiscoveryError> {
    let mut sources: Vec<(bool, Option<&str>)> = vec![(true, None)];
    if let Some(owner) = owner
        && owner != root.path().as_str()
    {
        sources.push((false, Some(owner)));
    }
    for (project, owner) in sources {
        for (file, manager) in LOCKFILES {
            if *manager != selected {
                continue;
            }
            let path = match owner {
                Some(owner) => workspace_input(owner, file),
                None if project => format!("@project/{file}"),
                None => format!("@workspace/{file}"),
            };
            if let Some(bytes) =
                read_bytes_for_root(ctx, root, root, &path).await?
            {
                validate_lockfile(root, &path, file, &bytes)?;
            }
        }
    }
    Ok(())
}

async fn lockfiles(
    ctx: &InferenceContext<'_>,
    root: &ProjectRootId,
    owner: Option<&str>,
) -> Result<Vec<LockfileEvidence>, ProjectDiscoveryError> {
    let mut sources: Vec<(bool, Option<&str>)> = vec![(true, None)];
    if let Some(owner) = owner
        && owner != root.path().as_str()
    {
        sources.push((false, Some(owner)));
    }
    let mut out = Vec::new();
    for (project, owner) in sources {
        for (file, manager) in LOCKFILES {
            let path = match owner {
                Some(owner) => workspace_input(owner, file),
                None if project => format!("@project/{file}"),
                None => format!("@workspace/{file}"),
            };
            let Some(bytes) =
                read_bytes_for_root(ctx, root, root, &path).await?
            else {
                continue;
            };
            validate_lockfile(root, &path, file, &bytes)?;
            out.push(LockfileEvidence {
                path,
                manager: *manager,
            });
        }
    }
    Ok(out)
}

fn validate_lockfile(
    root: &ProjectRootId,
    path: &str,
    file: &str,
    bytes: &[u8],
) -> Result<(), ProjectDiscoveryError> {
    match file {
        "package-lock.json" => {
            let value: omni_plugin::StrictJson = serde_json::from_slice(bytes)
                .map_err(|error| malformed(root, path, error.to_string()))?;
            let value = value.into_value();
            let version = value.get("lockfileVersion").and_then(Value::as_u64);
            if matches!(version, Some(1..=3)) {
                Ok(())
            } else {
                Err(unsupported(
                    root,
                    path,
                    format!(
                        "unsupported package-lock.json lockfileVersion {version:?}"
                    ),
                ))
            }
        }
        "pnpm-lock.yaml" => {
            let config = noyalib::ParserConfig::new()
                .duplicate_key_policy(noyalib::DuplicateKeyPolicy::Error);
            let value: Value = noyalib::from_slice_with_config(bytes, &config)
                .map_err(|error| malformed(root, path, error.to_string()))?;
            let version = value.get("lockfileVersion");
            let accepted = match version {
                Some(Value::Number(number)) => {
                    number.as_f64().is_some_and(|version| {
                        (5.0..6.0).contains(&version)
                            || version == 6.0
                            || version == 9.0
                    })
                }
                Some(Value::String(text)) => text == "6.0" || text == "9.0",
                _ => false,
            };
            if accepted {
                Ok(())
            } else {
                Err(unsupported(
                    root,
                    path,
                    "unsupported pnpm-lock.yaml lockfileVersion",
                ))
            }
        }
        "yarn.lock" => {
            let text = std::str::from_utf8(bytes)
                .map_err(|error| malformed(root, path, error.to_string()))?;
            if text.lines().any(|line| line.trim() == "# yarn lockfile v1")
                || text.lines().any(|line| line.trim() == "__metadata:")
            {
                Ok(())
            } else {
                Err(unsupported(root, path, "unsupported yarn.lock format"))
            }
        }
        "bun.lock" => {
            if bytes.iter().any(|byte| !byte.is_ascii_whitespace()) {
                Ok(())
            } else {
                Err(malformed(root, path, "empty bun.lock"))
            }
        }
        "bun.lockb" => Err(unsupported(
            root,
            path,
            "bun.lockb is not supported; use bun.lock",
        )),
        _ => Ok(()),
    }
}

fn malformed(
    root: &ProjectRootId,
    path: &str,
    message: impl Into<String>,
) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: ErrorKind::MalformedInput,
        message: format!("{} ({path})", message.into()),
        root: Some(root.clone()),
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

fn unsupported(
    root: &ProjectRootId,
    path: &str,
    message: impl Into<String>,
) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: ErrorKind::UnsupportedInput,
        message: format!("{} ({path})", message.into()),
        root: Some(root.clone()),
        path: None,
        detail: None,
        format: None,
        version: None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use async_trait::async_trait;
    use omni_plugin::{
        Budget, BudgetError, ClaimQueries, ClaimQueryRequest,
        ClaimQueryResponse, InferenceContext, LimitId, Limits, ProjectRootId,
        ReadObservation, ReadRequest, StateSnapshot, TrackedInputs,
        WorkspacePath,
    };

    use super::*;
    use crate::javascript::options::{JsOptions, PackageManager};

    struct Inputs {
        files: BTreeMap<String, Vec<u8>>,
    }

    #[async_trait]
    impl TrackedInputs for Inputs {
        async fn read(
            &self,
            request: ReadRequest,
        ) -> Result<ReadObservation, ProjectDiscoveryError> {
            let path = request.path.as_str();
            let path = path.as_str();
            let Some(bytes) = self.files.get(path) else {
                return Ok(ReadObservation::Missing {
                    path: WorkspacePath::parse("missing").unwrap(),
                });
            };
            let suffix = path
                .strip_prefix("@project/")
                .or_else(|| path.strip_prefix("@workspace/"))
                .unwrap_or(path);
            Ok(ReadObservation::Found {
                path: WorkspacePath::parse(suffix).unwrap(),
                bytes: bytes.clone(),
            })
        }

        async fn exists(
            &self,
            _request: omni_plugin::ExistsRequest,
        ) -> Result<bool, ProjectDiscoveryError> {
            Ok(false)
        }
    }

    struct NoClaims;

    #[async_trait]
    impl ClaimQueries for NoClaims {
        async fn claims(
            &self,
            _request: ClaimQueryRequest,
        ) -> Result<ClaimQueryResponse, ProjectDiscoveryError> {
            Ok(ClaimQueryResponse {
                results: Vec::new(),
            })
        }
    }

    struct NoBudget;

    #[async_trait]
    impl Budget for NoBudget {
        async fn remaining(&self, _limit: LimitId) -> Result<u64, BudgetError> {
            Ok(u64::MAX)
        }

        async fn check(
            &self,
            _limit: LimitId,
            _amount: u64,
        ) -> Result<u64, BudgetError> {
            Ok(u64::MAX)
        }
    }

    fn options(manager: Option<PackageManager>) -> JsOptions {
        JsOptions {
            package_manager: manager,
            scripts: None,
            infer_project_edges: None,
        }
    }

    async fn select(
        files: &[(&str, &str)],
        package_manager: Option<&str>,
        options: JsOptions,
    ) -> Result<Manager, ProjectDiscoveryError> {
        let inputs = Inputs {
            files: files
                .iter()
                .map(|(path, body)| {
                    ((*path).to_owned(), body.as_bytes().to_vec())
                })
                .collect(),
        };
        let claims = NoClaims;
        let budget = NoBudget;
        let state = StateSnapshot::default();
        let limits = Limits::new();
        let cancellation = omni_plugin::NeverCancelled;
        let ctx = InferenceContext {
            inputs: &inputs,
            claims: &claims,
            state: &state,
            limits: &limits,
            cancellation: &cancellation,
            budget: &budget,
            owned: None,
        };
        let root = ProjectRootId::try_from("packages/app".to_owned()).unwrap();
        let package = PackageJson {
            name: Some("app".into()),
            version: None,
            workspaces: None,
            package_manager: package_manager.map(str::to_owned),
            ..Default::default()
        };
        select_manager(&ctx, &root, &package, None, &options).await
    }

    #[tokio::test]
    async fn explicit_option_wins() {
        let manager = select(
            &[("@project/pnpm-lock.yaml", "lockfileVersion: '9.0'\n")],
            Some("pnpm@9.1.0"),
            options(Some(PackageManager::Npm)),
        )
        .await
        .unwrap();
        assert_eq!(manager, Manager::Npm);
    }

    #[tokio::test]
    async fn an_explicit_option_still_validates_the_selected_lockfile() {
        let error = select(
            &[("@project/package-lock.json", "{\"lockfileVersion\":4}")],
            None,
            options(Some(PackageManager::Npm)),
        )
        .await
        .expect_err("unsupported package-lock");
        assert!(format!("{error}").contains("lockfileVersion"), "{error}");
    }

    #[tokio::test]
    async fn a_declaration_still_validates_the_selected_lockfile() {
        let error = select(
            &[(
                "@project/pnpm-lock.yaml",
                "lockfileVersion: '7.0'
",
            )],
            Some("pnpm@9.1.0"),
            options(None),
        )
        .await
        .expect_err("unsupported pnpm lock");
        assert!(format!("{error}").contains("pnpm-lock"), "{error}");
    }

    #[tokio::test]
    async fn a_declaration_ignores_other_managers_lockfiles() {
        let manager = select(
            &[(
                "@project/pnpm-lock.yaml",
                "lockfileVersion: '7.0'
",
            )],
            Some("npm@10.0.0"),
            options(None),
        )
        .await
        .unwrap();
        assert_eq!(manager, Manager::Npm);
    }

    #[tokio::test]
    async fn declaration_then_lockfile_then_npm() {
        assert_eq!(
            select(&[], Some("pnpm@9.1.0"), options(None))
                .await
                .unwrap(),
            Manager::Pnpm
        );
        assert_eq!(
            select(
                &[("@project/yarn.lock", "# yarn lockfile v1\n",)],
                None,
                options(None),
            )
            .await
            .unwrap(),
            Manager::Yarn
        );
        assert_eq!(
            select(
                &[("@project/pnpm-lock.yaml", "lockfileVersion: '9.0'\n",)],
                None,
                options(None),
            )
            .await
            .unwrap(),
            Manager::Pnpm
        );
        assert_eq!(
            select(&[("@project/bun.lock", "{\n}\n")], None, options(None),)
                .await
                .unwrap(),
            Manager::Bun
        );
        assert_eq!(
            select(
                &[("@project/package-lock.json", r#"{"lockfileVersion":2}"#,)],
                None,
                options(None),
            )
            .await
            .unwrap(),
            Manager::Npm
        );
        assert_eq!(
            select(&[], None, options(None)).await.unwrap(),
            Manager::Npm
        );
    }

    #[tokio::test]
    async fn an_explicit_option_resolves_lockfile_ambiguity() {
        let manager = select(
            &[
                ("@project/package-lock.json", r#"{"lockfileVersion":3}"#),
                ("@project/pnpm-lock.yaml", "lockfileVersion: 9.0\n"),
            ],
            None,
            options(Some(PackageManager::Pnpm)),
        )
        .await
        .unwrap();
        assert_eq!(manager, Manager::Pnpm);
    }

    #[tokio::test]
    async fn ambiguous_and_invalid_forms_fail() {
        assert!(
            select(
                &[
                    ("@project/package-lock.json", r#"{"lockfileVersion":3}"#),
                    ("@project/pnpm-lock.yaml", "lockfileVersion: 9.0\n"),
                ],
                None,
                options(None),
            )
            .await
            .is_err()
        );
        assert!(
            select(&[], Some("pnpm"), options(None)).await.is_err(),
            "a bare declaration is invalid"
        );
        assert!(
            select(
                &[("@project/package-lock.json", r#"{"lockfileVersion":4}"#,)],
                None,
                options(None),
            )
            .await
            .is_err(),
            "an unsupported lockfile version fails"
        );
        assert!(
            select(&[("@project/bun.lockb", "binary")], None, options(None),)
                .await
                .is_err(),
            "bun.lockb is declared unsupported"
        );
        assert!(
            select(
                &[("@project/yarn.lock", "unknown format")],
                None,
                options(None),
            )
            .await
            .is_err(),
            "an unknown yarn format fails"
        );
        assert!(
            select(
                &[(
                    "@project/package-lock.json",
                    r#"{"lockfileVersion":3,"lockfileVersion":4}"#,
                )],
                None,
                options(None),
            )
            .await
            .is_err(),
            "duplicate JSON keys are malformed"
        );
        assert!(
            select(
                &[("@project/pnpm-lock.yaml", "lockfileVersion: 6.1\n")],
                None,
                options(None),
            )
            .await
            .is_err(),
            "pnpm 6.1 is outside the supported set"
        );
    }

    #[tokio::test]
    async fn conflicting_root_and_owner_declarations_fail() {
        let inputs = Inputs {
            files: BTreeMap::from([(
                "@workspace/packages/package.json".to_owned(),
                br#"{"packageManager":"yarn@4.0.0"}"#.to_vec(),
            )]),
        };
        let claims = NoClaims;
        let budget = NoBudget;
        let state = StateSnapshot::default();
        let limits = Limits::new();
        let cancellation = omni_plugin::NeverCancelled;
        let ctx = InferenceContext {
            inputs: &inputs,
            claims: &claims,
            state: &state,
            limits: &limits,
            cancellation: &cancellation,
            budget: &budget,
            owned: None,
        };
        let root = ProjectRootId::try_from("packages/app".to_owned()).unwrap();
        let package = PackageJson {
            name: Some("app".into()),
            version: None,
            workspaces: None,
            package_manager: Some("pnpm@9.1.0".into()),
            ..Default::default()
        };
        let error = select_manager(
            &ctx,
            &root,
            &package,
            Some("packages"),
            &options(None),
        )
        .await
        .expect_err("conflicting declarations");
        assert!(format!("{error}").contains("conflicting"), "{error}");
    }
}

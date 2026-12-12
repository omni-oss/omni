//! Workspace configuration migration operations (`omni migrate plan` / `apply`).

use std::path::Path;

use omni_config_migration::{
    ApplyResult, ApplyStatus, ConfigMigrationReadSys, ConfigMigrationSys,
    MigrationPlanView, PlanStatus, ProductionCatalog, apply_migration,
    plan_migration, resume_migration,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system_traits::{FsFileLock, FsFileSyncAll};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MigratePlanStatus {
    UpToDate,
    Ready,
    ManualRequired,
    RecoveryRequired,
}

impl From<PlanStatus> for MigratePlanStatus {
    fn from(value: PlanStatus) -> Self {
        match value {
            PlanStatus::UpToDate => Self::UpToDate,
            PlanStatus::Ready => Self::Ready,
            PlanStatus::ManualRequired => Self::ManualRequired,
            PlanStatus::RecoveryRequired => Self::RecoveryRequired,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MigrateFilePlanEntry {
    pub path: String,
    pub before_digest: String,
    pub after_digest: String,
    pub changed: bool,
    pub diff: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MigrateUnsupportedTransform {
    pub path: String,
    pub boundary: String,
    pub upgrade_path: String,
    pub guide: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_automation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MigrateManualStep {
    pub path: String,
    pub description: String,
    pub guide: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MigratePlanResponse {
    pub chain: String,
    pub source_version: u32,
    pub target_version: u32,
    pub status: MigratePlanStatus,
    pub plan_digest: String,
    pub files: Vec<MigrateFilePlanEntry>,
    pub choices: Vec<String>,
    pub unsupported: Vec<MigrateUnsupportedTransform>,
    pub manual_steps: Vec<MigrateManualStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_recovery_digest: Option<String>,
}

impl From<MigrationPlanView> for MigratePlanResponse {
    fn from(view: MigrationPlanView) -> Self {
        Self {
            chain: view.chain,
            source_version: view.source_version,
            target_version: view.target_version,
            status: view.status.into(),
            plan_digest: view.plan_digest,
            files: view
                .files
                .into_iter()
                .map(|f| MigrateFilePlanEntry {
                    path: f.path,
                    before_digest: f.before_digest,
                    after_digest: f.after_digest,
                    changed: f.changed,
                    diff: f.diff,
                })
                .collect(),
            choices: view.choices,
            unsupported: view
                .unsupported
                .into_iter()
                .map(|u| MigrateUnsupportedTransform {
                    path: u.path,
                    boundary: u.boundary,
                    upgrade_path: u.upgrade_path,
                    guide: u.guide,
                    partial_automation: u.partial_automation,
                })
                .collect(),
            manual_steps: view
                .manual_steps
                .into_iter()
                .map(|m| MigrateManualStep {
                    path: m.path,
                    description: m.description,
                    guide: m.guide,
                })
                .collect(),
            pending_recovery_digest: view.pending_recovery_digest,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MigrateApplyRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum MigrateApplyStatus {
    UpToDate,
    Applied,
    Resumed,
}

impl From<ApplyStatus> for MigrateApplyStatus {
    fn from(value: ApplyStatus) -> Self {
        match value {
            ApplyStatus::UpToDate => Self::UpToDate,
            ApplyStatus::Applied => Self::Applied,
            ApplyStatus::Resumed => Self::Resumed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MigrateFileApplyOutcome {
    pub path: String,
    pub changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MigrateApplyResponse {
    pub status: MigrateApplyStatus,
    pub plan_digest: String,
    pub source_version: u32,
    pub target_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
    pub files: Vec<MigrateFileApplyOutcome>,
}

impl From<ApplyResult> for MigrateApplyResponse {
    fn from(res: ApplyResult) -> Self {
        Self {
            status: res.status.into(),
            plan_digest: res.plan_digest,
            source_version: res.source_version,
            target_version: res.target_version,
            backup_dir: res.backup_dir,
            files: res
                .files
                .into_iter()
                .map(|f| MigrateFileApplyOutcome {
                    path: f.path,
                    changed: f.changed,
                    backup_path: f.backup_path,
                })
                .collect(),
        }
    }
}

pub fn handle_migrate_plan<TSys>(
    sys: &TSys,
    root: &Path,
) -> eyre::Result<MigratePlanResponse>
where
    TSys: ConfigMigrationReadSys,
{
    let catalog = ProductionCatalog::new();
    let view = plan_migration(sys, root, &catalog, None, None)?;
    Ok(view.into())
}

pub fn handle_migrate_apply<TSys>(
    sys: &TSys,
    root: &Path,
    req: MigrateApplyRequest,
) -> eyre::Result<MigrateApplyResponse>
where
    TSys: ConfigMigrationSys,
    <TSys as system_traits::BaseFsOpen>::File: FsFileLock + FsFileSyncAll,
{
    let catalog = ProductionCatalog::new();
    match (req.plan, req.resume) {
        (Some(digest), None) => {
            let res =
                apply_migration(sys, root, &catalog, &digest, None, None)?;
            Ok(res.into())
        }
        (None, Some(digest)) => {
            let res = resume_migration(sys, root, &digest)?;
            Ok(res.into())
        }
        (Some(_), Some(_)) => {
            eyre::bail!("specify either `plan` or `resume`, not both")
        }
        (None, None) => {
            eyre::bail!(
                "specify either `--plan <digest>` or `--resume <digest>`"
            )
        }
    }
}

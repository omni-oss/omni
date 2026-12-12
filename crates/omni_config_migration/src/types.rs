//! Structured, serde-serializable planning, apply and journal DTOs.

use serde::{Deserialize, Serialize};

/// High-level status of a migration plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    /// Store is already at the target schema version; no transitions needed.
    UpToDate,
    /// Deterministic plan is ready for explicit `omni migrate apply --plan <digest>`.
    Ready,
    /// One or more steps require manual intervention or refuse automatic conversion.
    ManualRequired,
    /// A pending recovery journal exists from an interrupted multi-file apply.
    RecoveryRequired,
}

/// Preview of one file affected (or inspected) by a migration plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePlanEntry {
    /// Workspace-relative POSIX path.
    pub path: String,
    /// BLAKE3 hex digest of the current on-disk file.
    pub before_digest: String,
    /// BLAKE3 hex digest of the proposed target file.
    pub after_digest: String,
    /// Whether the file content changes.
    pub changed: bool,
    /// Unified-style line diff preview (empty when unchanged).
    pub diff: String,
}

/// Actionable diagnostic for an unsupported automatic transformation (RFC §14.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsupportedTransform {
    /// Workspace-relative file path (or `"*"` for workspace-wide).
    pub path: String,
    /// Boundary that prevented automatic conversion.
    pub boundary: String,
    /// Supported upgrade path.
    pub upgrade_path: String,
    /// Relevant documentation guide path or URL.
    pub guide: String,
    /// Any safe partial automation available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_automation: Option<String>,
}

/// Manual step required from the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualStep {
    pub path: String,
    pub description: String,
    pub guide: String,
}

/// Read-only migration plan returned by `omni migrate plan` and MCP `migrate_plan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrationPlanView {
    pub chain: String,
    pub source_version: u32,
    pub target_version: u32,
    pub status: PlanStatus,
    /// Deterministic fingerprint binding store identity, revision, catalog,
    /// direction, target, policy and per-file before/after digests.
    pub plan_digest: String,
    pub files: Vec<FilePlanEntry>,
    pub choices: Vec<String>,
    pub unsupported: Vec<UnsupportedTransform>,
    pub manual_steps: Vec<ManualStep>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_recovery_digest: Option<String>,
}

/// High-level outcome of `omni migrate apply`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyStatus {
    /// Already at target version; zero writes performed.
    UpToDate,
    /// All planned files were backed up and replaced cleanly.
    Applied,
    /// An interrupted multi-file apply was resumed and completed cleanly.
    Resumed,
}

/// Per-file outcome reported after apply or resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileApplyOutcome {
    pub path: String,
    pub changed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_path: Option<String>,
}

/// Structured result of `omni migrate apply` / `--resume`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyResult {
    pub status: ApplyStatus,
    pub plan_digest: String,
    pub source_version: u32,
    pub target_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
    pub files: Vec<FileApplyOutcome>,
}

/// Persistent recovery journal written before the first file replacement in a
/// multi-file apply (RFC 0024 §14.5 & RFC 0032).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryJournal {
    pub plan_digest: String,
    pub from_version: u32,
    pub to_version: u32,
    pub backup_dir: String,
    pub files: Vec<JournalFileEntry>,
}

/// One file's state tracked in [`RecoveryJournal`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalFileEntry {
    pub path: String,
    pub before_digest: String,
    pub after_digest: String,
    pub backup_path: String,
    pub staged_path: String,
    pub completed: bool,
}

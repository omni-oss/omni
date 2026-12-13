//! Errors for workspace configuration migration.

use std::path::PathBuf;

use thiserror::Error;

/// Errors returned by workspace configuration migration planning, application
/// and recovery.
#[derive(Debug, Error)]
pub enum ConfigMigrationError {
    #[error("no workspace configuration file found in `{}`", root.display())]
    WorkspaceConfigNotFound { root: PathBuf },

    #[error("invalid workspace configuration `{}`: {message}", path.display())]
    InvalidWorkspaceConfig { path: PathBuf, message: String },

    #[error("scoped apply path `{path}` escapes workspace root")]
    EscapingApplyPath { path: String },

    #[error("failed to read `{}`: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("observation did not stabilize after repeated reads")]
    UnstableSnapshot,

    #[error(
        "plan digest `{expected}` is stale (current plan digest is `{actual}`); re-run `omni migrate plan`"
    )]
    StalePlan { expected: String, actual: String },

    #[error(
        "pending recovery journal for plan `{plan_digest}` blocks ordinary apply; run `omni migrate apply --resume {plan_digest}` or restore backups from `{backup_dir}`"
    )]
    RecoveryRequired {
        plan_digest: String,
        backup_dir: String,
    },

    #[error("no recovery journal found to resume")]
    NoRecoveryJournal,

    #[error(
        "recovery journal plan digest mismatch: expected `{expected}`, found `{found}`"
    )]
    RecoveryDigestMismatch { expected: String, found: String },

    #[error("recovery blocked: {reason}")]
    RecoveryBlocked { reason: String },

    #[error("automatic migration refused: {reason}")]
    ManualMigrationRequired { reason: String },

    #[error("migration runner error: {0}")]
    Runner(#[from] omni_migration::Error),

    #[error("serialization error: {0}")]
    Serialization(#[from] serde_json::Error),
}

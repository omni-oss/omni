//! Workspace configuration migration adapter built on `omni_migration`
//! (RFC 0024 §14.5 & RFC 0032).
//!
//! Ships with a zero-step production catalog (`ProductionCatalog`) whose
//! unversioned legacy workspace baseline is `Version(1)`. Multi-step chains,
//! adjacent-version composition, stale-plan detection, backups, interrupted
//! multi-file recovery and manual-refusal paths are implemented on the same
//! engine and exercised by golden tests.

pub mod catalog;
pub mod error;
pub mod store;
pub mod types;

pub use catalog::{
    ConfigCatalog, LEGACY_BASELINE_VERSION, NoStep, ProductionCatalog,
    StepTransformOutcome, WORKSPACE_CONFIG_CHAIN,
};
pub use error::ConfigMigrationError;
pub use store::{
    ConfigMigrationReadSys, ConfigMigrationSys, apply_migration,
    plan_migration, resume_migration,
};
pub use types::{
    ApplyResult, ApplyStatus, FileApplyOutcome, FilePlanEntry,
    JournalFileEntry, ManualStep, MigrationPlanView, PlanStatus,
    RecoveryJournal, UnsupportedTransform,
};

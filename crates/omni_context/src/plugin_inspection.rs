//! Bounded, serializable view of an accepted plugin discovery pass.
//!
//! The data is inspection-only: it never feeds cache keys, hashes or execution.
//! The API layer converts these serde-only types into its schema'd wire mirror.

use std::collections::BTreeMap;

use omni_plugin::InputScope;
use omni_plugin_configurations::ArtifactSourceIdentity;
use serde::{Deserialize, Serialize};

/// The most activations an accepted pass retains for inspection.
pub const MAX_INSPECTION_ACTIVATIONS: usize = 128;
/// The most skipped optional modules retained.
pub const MAX_INSPECTION_SKIPPED_MODULES: usize = 64;
/// The most negotiated features retained.
pub const MAX_INSPECTION_FEATURES: usize = 64;
/// The most artifact module digests retained per activation.
pub const MAX_INSPECTION_ARTIFACT_MODULES: usize = 32;
/// The most dependency slots retained per activation.
pub const MAX_INSPECTION_DEPENDENCIES: usize = 32;
/// The most package systems retained per declaration direction.
pub const MAX_INSPECTION_PACKAGE_SYSTEMS: usize = 32;
/// The most input scopes retained per activation.
pub const MAX_INSPECTION_SCOPES: usize = 8;
/// The most include/exclude patterns retained per scope.
pub const MAX_INSPECTION_SCOPE_PATTERNS: usize = 32;
/// The most roots retained.
pub const MAX_INSPECTION_ROOTS: usize = 256;
/// The most dispositions retained per root.
pub const MAX_INSPECTION_DISPOSITIONS: usize = 128;
/// The most field-provenance records retained per root.
pub const MAX_INSPECTION_PROVENANCE: usize = 64;
/// The most overridden contributors retained per provenance record.
pub const MAX_INSPECTION_OVERRIDDEN: usize = 16;
/// The most claim groups retained.
pub const MAX_INSPECTION_CLAIM_GROUPS: usize = 64;
/// The most sample roots retained per claim group.
pub const MAX_INSPECTION_CLAIM_SAMPLES: usize = 8;
/// The most skipped apply patches retained per root.
pub const MAX_INSPECTION_APPLY_SKIPS: usize = 64;

/// The accepted pass's plugin inspection data.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginInspection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiation: Option<PluginNegotiation>,
    pub activations: Vec<PluginActivation>,
    pub roots: Vec<PluginRoot>,
    pub claims: ClaimSummary,
    pub limits: PluginLimits,
    pub omitted: PluginOmitted,
}

/// The joint negotiation result shared by every activation.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginNegotiation {
    pub envelope: String,
    pub api: String,
    pub features: Vec<String>,
    pub skipped_modules: Vec<SkippedModuleInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkippedModuleInfo {
    pub activation: String,
    pub module: String,
    pub requested: String,
    pub reason: String,
}

/// One enabled activation.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginActivation {
    pub effective_id: String,
    pub canonical_name: String,
    pub version: String,
    pub runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiated_api: Option<String>,
    pub required: bool,
    pub declared_scopes: Vec<InputScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_scopes_error: Option<String>,
    pub declared: ModuleDeclaration,
    pub effective: ModuleDeclaration,
    pub dependencies: Vec<DependencySlotInfo>,
    pub assigned_root_count: u64,
    pub inference_cache: InferenceCacheInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactInfo {
    pub manifest_digest: String,
    pub modules: Vec<ArtifactModuleInfo>,
    pub entry: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactModuleInfo {
    pub name: String,
    pub digest: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModuleDeclaration {
    pub package_systems: PackageSystemsInfo,
    pub claims: ClaimKindsInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PackageSystemsInfo {
    pub publishes: Vec<String>,
    pub consumes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaimKindsInfo {
    pub publishes: Vec<String>,
    pub consumes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DependencySlotInfo {
    pub slot: String,
    pub declared_plugin: String,
    pub producer: String,
    pub declared: ReadGrant,
    pub effective: ReadGrant,
}

#[derive(
    Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq,
)]
pub struct ReadGrant {
    pub claims: bool,
    pub contributions: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InferenceCacheInfo {
    pub eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One classified root with plugin participation.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginRoot {
    pub root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub dispositions: Vec<ActivationDisposition>,
    pub field_provenance: Vec<FieldProvenance>,
    pub apply_skips: Vec<ApplySkipInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivationDisposition {
    pub activation: String,
    pub filter: String,
    pub inference: String,
    pub cache: CacheOutcome,
}

#[derive(
    Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq,
)]
pub struct CacheOutcome {
    pub hits: u64,
    pub misses: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FieldProvenance {
    pub field: String,
    pub tier: String,
    pub winner: String,
    pub overridden: Vec<OverriddenContributorInfo>,
    pub overridden_omitted: u64,
    pub masked_by_explicit: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverriddenContributorInfo {
    pub contributor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApplySkipInfo {
    pub activation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub task: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaimSummary {
    pub groups: Vec<ClaimGroup>,
    pub omitted_groups: u64,
    pub omitted_samples: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClaimGroup {
    pub activation: String,
    pub kind: String,
    pub count: u64,
    pub sample_roots: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginLimits {
    pub effective: BTreeMap<String, u64>,
    pub input: InputLimitsInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InputLimitsInfo {
    pub max_path_bytes: usize,
    pub max_path_depth: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    pub max_tracked_inputs: usize,
    pub max_dir_entries: usize,
    pub max_total_dir_entries: usize,
    pub max_dir_scan_entries: usize,
    pub max_operations: usize,
    pub max_reported_changes: usize,
    pub max_observations_per_path: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginOmitted {
    pub activations: u64,
    pub skipped_modules: u64,
    pub features: u64,
    pub artifact_modules: u64,
    pub dependencies: u64,
    pub scopes: u64,
    pub scope_patterns: u64,
    pub package_systems: u64,
    pub roots: u64,
    pub dispositions: u64,
    pub provenance: u64,
    pub provenance_paths: u64,
    pub overridden: u64,
    pub claim_groups: u64,
    pub claim_samples: u64,
    pub apply_skips: u64,
    pub apply_skip_paths: u64,
}

/// A stable artifact source spelling for inspection.
pub fn artifact_source_label(source: &ArtifactSourceIdentity) -> String {
    match source {
        ArtifactSourceIdentity::Local => "local".to_owned(),
        ArtifactSourceIdentity::Git { pin, .. } => format!("git:{pin}"),
    }
}

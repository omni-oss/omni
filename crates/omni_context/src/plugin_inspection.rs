//! Bounded, serializable view of an accepted plugin discovery pass.
//!
//! The data is inspection-only: it never feeds cache keys, hashes or execution.
//! The API layer converts these serde-only types into its schema'd wire mirror.

use std::collections::BTreeMap;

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

/// A declared input scope in inspection data.
///
/// The live `omni_plugin::InputScope` is a contract type; inspection data is a
/// stable wire view and stays available in builds without the plugin contract.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct InspectedInputScope {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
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
    pub declared_scopes: Vec<InspectedInputScope>,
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

/// Enforce every collection cap and count the overflow.
///
/// The builder already truncates as it pushes; this is the finalguard so an
/// accepted pass can never publish an unbounded report, and the one place the
/// cap contract is tested.
pub fn apply_caps(inspection: &mut PluginInspection) {
    fn cap<T>(items: &mut Vec<T>, max: usize, omitted: &mut u64) {
        if items.len() > max {
            *omitted = omitted.saturating_add((items.len() - max) as u64);
            items.truncate(max);
        }
    }

    cap(
        &mut inspection.activations,
        MAX_INSPECTION_ACTIVATIONS,
        &mut inspection.omitted.activations,
    );
    if let Some(negotiation) = inspection.negotiation.as_mut() {
        cap(
            &mut negotiation.features,
            MAX_INSPECTION_FEATURES,
            &mut inspection.omitted.features,
        );
        cap(
            &mut negotiation.skipped_modules,
            MAX_INSPECTION_SKIPPED_MODULES,
            &mut inspection.omitted.skipped_modules,
        );
    }
    for activation in &mut inspection.activations {
        if let Some(artifact) = activation.artifact.as_mut() {
            cap(
                &mut artifact.modules,
                MAX_INSPECTION_ARTIFACT_MODULES,
                &mut inspection.omitted.artifact_modules,
            );
        }
        cap(
            &mut activation.dependencies,
            MAX_INSPECTION_DEPENDENCIES,
            &mut inspection.omitted.dependencies,
        );
        cap(
            &mut activation.declared_scopes,
            MAX_INSPECTION_SCOPES,
            &mut inspection.omitted.scopes,
        );
        for scope in &mut activation.declared_scopes {
            cap(
                &mut scope.include,
                MAX_INSPECTION_SCOPE_PATTERNS,
                &mut inspection.omitted.scope_patterns,
            );
            cap(
                &mut scope.exclude,
                MAX_INSPECTION_SCOPE_PATTERNS,
                &mut inspection.omitted.scope_patterns,
            );
        }
        cap(
            &mut activation.declared.package_systems.publishes,
            MAX_INSPECTION_PACKAGE_SYSTEMS,
            &mut inspection.omitted.package_systems,
        );
        cap(
            &mut activation.declared.package_systems.consumes,
            MAX_INSPECTION_PACKAGE_SYSTEMS,
            &mut inspection.omitted.package_systems,
        );
        cap(
            &mut activation.effective.package_systems.publishes,
            MAX_INSPECTION_PACKAGE_SYSTEMS,
            &mut inspection.omitted.package_systems,
        );
        cap(
            &mut activation.effective.package_systems.consumes,
            MAX_INSPECTION_PACKAGE_SYSTEMS,
            &mut inspection.omitted.package_systems,
        );
    }
    cap(
        &mut inspection.roots,
        MAX_INSPECTION_ROOTS,
        &mut inspection.omitted.roots,
    );
    for root in &mut inspection.roots {
        cap(
            &mut root.dispositions,
            MAX_INSPECTION_DISPOSITIONS,
            &mut inspection.omitted.dispositions,
        );
        cap(
            &mut root.field_provenance,
            MAX_INSPECTION_PROVENANCE,
            &mut inspection.omitted.provenance,
        );
        for record in &mut root.field_provenance {
            if record.overridden.len() > MAX_INSPECTION_OVERRIDDEN {
                let removed =
                    record.overridden.len() - MAX_INSPECTION_OVERRIDDEN;
                record.overridden_omitted =
                    record.overridden_omitted.saturating_add(removed as u64);
                record.overridden.truncate(MAX_INSPECTION_OVERRIDDEN);
                inspection.omitted.overridden = inspection
                    .omitted
                    .overridden
                    .saturating_add(removed as u64);
            }
        }
        cap(
            &mut root.apply_skips,
            MAX_INSPECTION_APPLY_SKIPS,
            &mut inspection.omitted.apply_skips,
        );
    }
    cap(
        &mut inspection.claims.groups,
        MAX_INSPECTION_CLAIM_GROUPS,
        &mut inspection.omitted.claim_groups,
    );
    for group in &mut inspection.claims.groups {
        cap(
            &mut group.sample_roots,
            MAX_INSPECTION_CLAIM_SAMPLES,
            &mut inspection.omitted.claim_samples,
        );
    }
    inspection.claims.omitted_groups = inspection.omitted.claim_groups;
    inspection.claims.omitted_samples = inspection.omitted.claim_samples;
}

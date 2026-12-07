//! The type-level discovery read-only permission profile.
//!
//! This defines which capability domains a discovery policy may express; it is
//! not an enforcement mechanism. Runtime rule validation (rejecting shared rule
//! fields that would widen discovery authority) and enforcement at the host ABI
//! belong to P06/the runtime crates.

use omni_capabilities::{CapabilityDomain, CapabilityProfile, NoExtra};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The discovery capability profile: reads only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Discovery;

/// `applies_to` selector for a discovery permission entry.
///
/// A rule may be scoped to one activation and/or one pipeline stage. The host
/// supplies the evaluation context; guest code never does.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryScope {
    /// Restrict the rule to one effective activation id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<String>,

    /// Restrict the rule to one pipeline stage. Absent = every stage.
    #[serde(default)]
    pub stage: DiscoveryStage,
}

/// The discovery pipeline stages a permission rule may target.
#[derive(
    Serialize,
    Deserialize,
    JsonSchema,
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
)]
#[serde(rename_all = "kebab-case")]
pub enum DiscoveryStage {
    /// Every stage.
    #[default]
    All,
    Initialization,
    FilterCandidates,
    InferProjects,
    ResolveDependencies,
    Observe,
}

impl CapabilityProfile for Discovery {
    const SUPPORTED: &'static [CapabilityDomain] = &[CapabilityDomain::FsRead];
    const NAME: &'static str = "discovery";

    type AppliesTo = DiscoveryScope;
    type Extra = NoExtra;
    type Context = ();
}

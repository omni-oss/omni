//! The static external plugin manifest (`plugin.omni.*`).
//!
//! Only declarations are modelled here; reading the manifest from a local/git
//! source and negotiating its versions belongs to later packages (P09/P06).

use maps::Map;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    entry::{default_true, is_empty_map, is_true},
    validation::{
        ManifestValidationError, validate_manifest_bindings,
        validate_manifest_declarations,
    },
};

/// An external `plugin.omni.*` manifest.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    /// Canonical plugin name, following the shared `@scope/name` convention.
    pub name: String,

    /// Author metadata version, independent of the effective activation id.
    pub version: String,

    /// Non-empty semver range for the envelope protocol. Not parsed here.
    pub protocol: String,

    /// How the plugin executes.
    pub runtime: PluginRuntime,

    /// Artifact-relative entry path inside the selected plugin directory.
    pub entry: String,

    /// The protocol capabilities this plugin implements.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<PluginCapability>,

    /// Author-declared inference-dependency slots and the producer identity
    /// each slot expects.
    #[serde(default, skip_serializing_if = "is_empty_map")]
    pub inference_dependencies: Map<String, InferenceDependency>,

    /// Static discovery declarations readable without starting the runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<DiscoveryDeclaration>,
}

impl PluginManifest {
    /// Validate the static, source-independent declarations of the manifest.
    pub fn validate(&self) -> Result<(), ManifestValidationError> {
        validate_manifest_declarations(self)
    }

    /// Validate a consuming activation's bindings against this manifest.
    ///
    /// A binding must name a slot this manifest declares in
    /// `inference_dependencies`; the target uses the plugin-name grammar.
    /// Resolving the target to an enabled activation is P09/P06's job.
    pub fn validate_bindings(
        &self,
        bindings: &Map<String, String>,
    ) -> Result<(), ManifestValidationError> {
        validate_manifest_bindings(self, bindings)
    }
}

/// The supported plugin runtimes.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash,
)]
#[serde(rename_all = "kebab-case")]
pub enum PluginRuntime {
    Wasm,
    Native,
}

/// A lifecycle hook a capability implements.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash,
)]
#[serde(rename_all = "kebab-case")]
pub enum PluginHook {
    OnWorkspace,
    FilterCandidates,
    InferRoots,
    ResolveDependencies,
    Observe,
}

/// A typed claim kind exchanged between bound producers and consumers.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash,
)]
#[serde(rename_all = "kebab-case")]
pub enum ClaimKind {
    PackageIdentity,
    WorkspaceMembership,
    PackageDependency,
}

/// Claim types a capability publishes and consumes.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct PluginClaims {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub publishes: Vec<ClaimKind>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumes: Vec<ClaimKind>,
}

impl PluginClaims {
    /// `skip_serializing_if` helper.
    pub fn is_empty(&self) -> bool {
        self.publishes.is_empty() && self.consumes.is_empty()
    }
}

/// How an activation participates in the discovery pipeline.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Participation {
    pub mode: ParticipationMode,

    /// The roots this participation applies to. Required for
    /// `resolution-only`; validated at load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roots: Option<ParticipationRoots>,
}

/// The participation modes. Only explicit resolution-only participation exists
/// today; ordinary inference is expressed by omitting `participation`.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq,
)]
#[serde(rename_all = "kebab-case")]
pub enum ParticipationMode {
    ResolutionOnly,
}

/// Which roots a resolution-only activation may resolve.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq,
)]
#[serde(rename_all = "kebab-case")]
pub enum ParticipationRoots {
    AllApproved,
    Marked,
}

/// One capability declaration.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginCapability {
    /// Canonical protocol identifier, e.g. `project_discovery`.
    pub name: String,

    /// Non-empty semver range for this capability's API. Not parsed here.
    pub api: String,

    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub required: bool,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_features: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<PluginHook>,

    #[serde(default, skip_serializing_if = "PluginClaims::is_empty")]
    pub claims: PluginClaims,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participation: Option<Participation>,
}

/// Declares a producer a consumer slot expects.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InferenceDependency {
    /// The producer's canonical plugin name.
    pub plugin: String,
}

/// Static discovery declarations.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryDeclaration {
    /// Literal marker filenames that select candidate roots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<String>,

    #[serde(default, skip_serializing_if = "DiscoveryInputs::is_empty")]
    pub inputs: DiscoveryInputs,
}

/// Rooted input patterns a plugin may read.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct DiscoveryInputs {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub include: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
}

impl DiscoveryInputs {
    /// `skip_serializing_if` helper.
    pub fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty()
    }
}

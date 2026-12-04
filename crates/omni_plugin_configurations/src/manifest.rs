//! The static external plugin manifest (`plugin.omni.*`).
//!
//! Only declarations are modelled here; reading the manifest from a local/git
//! source and negotiating its versions belongs to later packages (P09/P06).

use maps::Map;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    entry::{default_true, is_empty_map, is_true},
    package_system::PackageSystems,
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

    /// The closed set of protocol modules this plugin implements.
    pub modules: PluginModules,
}

impl PluginManifest {
    /// Validate the static, source-independent declarations of the manifest.
    pub fn validate(&self) -> Result<(), ManifestValidationError> {
        validate_manifest_declarations(self)
    }

    /// Validate a consuming activation's bindings against this manifest.
    ///
    /// A binding must name a slot the `project_discovery` module declares in
    /// `dependencies`; the target uses the plugin-name grammar. Resolving the
    /// target to an enabled activation is P09/P06's job.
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

/// A lifecycle hook a module implements.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash,
)]
#[serde(rename_all = "kebab-case")]
pub enum PluginHook {
    OnWorkspace,
    FilterCandidates,
    InferProjects,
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

/// Claim types a module publishes and consumes.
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

/// The closed set of module declarations a plugin may carry.
///
/// A plugin has at most one entry per module type. Uniqueness is structural:
/// this is a closed struct, not a list or an open map, so an unknown module key
/// is a load error.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct PluginModules {
    /// The `project_discovery` protocol module. The struct key is the module
    /// identity; a module entry has no separate `name` field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_discovery: Option<ProjectDiscoveryModule>,
}

/// One `project_discovery` module declaration.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectDiscoveryModule {
    /// Non-empty semver range for this module's API. Not parsed here.
    pub api: String,

    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub required: bool,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires_features: Vec<String>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<PluginHook>,

    #[serde(default, skip_serializing_if = "PluginClaims::is_empty")]
    pub claims: PluginClaims,

    /// Package systems this module may publish and query. Omitted or empty
    /// means none; core systems are not implicit.
    #[serde(default, skip_serializing_if = "PackageSystems::is_empty")]
    pub package_systems: PackageSystems,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub participation: Option<Participation>,

    /// Static discovery declarations readable without starting the runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery: Option<DiscoveryDeclaration>,

    /// Author-declared dependency slots and what the consumer may read from
    /// the bound producer.
    #[serde(default, skip_serializing_if = "is_empty_map")]
    pub dependencies: Map<String, ModuleDependency>,
}

/// Declares a producer a consumer slot expects and the read grant it requests.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ModuleDependency {
    /// The producer's canonical plugin name.
    pub plugin: String,

    /// What the consumer may read from the bound producer. Omitted means
    /// claims-only; the detailed object defaults both grants to `false`.
    #[serde(
        default = "claims_only_read",
        skip_serializing_if = "DependencyRead::is_claims_only"
    )]
    pub read: DependencyRead,
}

/// A dependency read grant: either `all` or an explicit detailed object.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(untagged)]
pub enum DependencyRead {
    All(DependencyReadKind),
    Detailed(DependencyReadDetail),
}

/// The `all` read-grant spelling.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq,
)]
#[serde(rename_all = "snake_case")]
pub enum DependencyReadKind {
    All,
}

/// An explicit, default-deny read grant.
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
#[serde(deny_unknown_fields)]
pub struct DependencyReadDetail {
    #[serde(default)]
    pub claims: bool,

    #[serde(default)]
    pub contributions: bool,
}

impl DependencyRead {
    /// The resolved `(claims, contributions)` grant. `read: all` and the
    /// equivalent detailed object resolve to the same pair, so they share one
    /// identity.
    pub fn grants(&self) -> (bool, bool) {
        match self {
            Self::All(DependencyReadKind::All) => (true, true),
            Self::Detailed(detail) => (detail.claims, detail.contributions),
        }
    }

    fn is_claims_only(&self) -> bool {
        self.grants() == (true, false)
    }
}

fn claims_only_read() -> DependencyRead {
    DependencyRead::Detailed(DependencyReadDetail {
        claims: true,
        contributions: false,
    })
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

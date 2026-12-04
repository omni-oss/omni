//! Workspace activation entries for `plugins`.
//!
//! An entry is either a compiled `builtin` plugin or an external `local`/`git`
//! source. External sources reuse the shared
//! [`SourceConfig`](omni_source_configurations::SourceConfig) machinery, so the
//! `source`/`path`/`uri`/`rev` wire shape stays identical to generators, tools,
//! projections and packs.

use maps::Map;
use omni_source_configurations::{SourceConfig, SourceConfigProfile};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Serde default for an `enabled` flag that is true when the entry is listed.
pub(crate) fn default_true() -> bool {
    true
}

/// `skip_serializing_if` for a default-true `enabled` flag.
pub(crate) fn is_true(value: &bool) -> bool {
    *value
}

pub(crate) fn is_empty_map<K, V>(map: &Map<K, V>) -> bool {
    map.is_empty()
}

/// The closed set of per-module activation settings.
///
/// An unknown module key is a load error; there is no open module registry in
/// the contract.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct PluginActivationModules {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_discovery: Option<ProjectDiscoveryModuleActivation>,
}

impl PluginActivationModules {
    /// `skip_serializing_if` helper: no module settings means the key is
    /// omitted.
    pub fn is_empty(&self) -> bool {
        self.project_discovery.is_none()
    }
}

/// Activation settings for the `project_discovery` module.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct ProjectDiscoveryModuleActivation {
    /// Plugin-specific options, kept as opaque JSON values by the configuration
    /// layer. Interpretation belongs to the plugin host.
    #[serde(default, skip_serializing_if = "is_empty_map")]
    pub options: Map<String, Value>,

    /// Workspace-selected configuration files applied to this activation's
    /// inference, in application order. Interpretation is P04's concern.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub apply: Vec<String>,

    /// Module activation cache baseline. Its shape and semantics belong to
    /// P04.4; the configuration layer keeps it opaque.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defaults: Option<Value>,

    /// Named dependency slot -> effective activation id.
    #[serde(default, skip_serializing_if = "is_empty_map")]
    pub dependency_bindings: Map<String, String>,
}

/// Fields shared by every activation entry, whatever its source kind.
///
/// `enabled` defaults to `true`: listing an entry is the explicit opt-in. The
/// remaining fields are omitted when empty so a workspace example round-trips
/// without injected defaults.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginEntryBase {
    /// Consumer alias overriding the inferred effective id. Omitted for a
    /// builtin, the canonical name is the effective id; for external sources it
    /// stays unknown until the manifest is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,

    /// Whether this activation participates. Disabled entries are not fetched,
    /// loaded or executed, and reserve no effective id.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub enabled: bool,

    /// Per-module activation settings. Omitted when no module is configured.
    #[serde(
        default,
        skip_serializing_if = "PluginActivationModules::is_empty"
    )]
    pub modules: PluginActivationModules,
}

impl Default for PluginEntryBase {
    fn default() -> Self {
        Self {
            id: None,
            enabled: true,
            modules: PluginActivationModules::default(),
        }
    }
}

impl PluginEntryBase {
    /// Whether this explicitly listed entry participates.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}

/// The single accepted value of a builtin entry's `source` tag.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash,
)]
pub enum BuiltinSourceTag {
    #[serde(rename = "builtin")]
    Builtin,
}

/// A compiled registry entry, addressed by its canonical plugin name.
///
/// `builtin` intentionally stays out of the shared source enum: it resolves
/// against the executing omni build rather than a materialized source.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BuiltinPluginSource {
    pub source: BuiltinSourceTag,

    /// Canonical plugin name, e.g. `@omni/javascript`.
    pub name: String,

    #[serde(flatten)]
    pub base: PluginEntryBase,
}

/// Fields carried only by a `git` plugin source.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default,
)]
#[serde(deny_unknown_fields)]
pub struct PluginGitExtra {
    /// Artifact-relative directory holding the plugin. Defaults to the checkout
    /// root when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subdir: Option<String>,
}

/// The plugin activation profile for the shared [`SourceConfig`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PluginProfile;

impl SourceConfigProfile for PluginProfile {
    type BaseExtra = PluginEntryBase;
    type LocalExtra = ();
    type GitExtra = PluginGitExtra;
    type RegistryExtra = ();

    fn declared_id(source: &SourceConfig<Self>) -> Option<&str> {
        source.base().id.as_deref()
    }
}

/// An external plugin source (`local` or `git`).
pub type PluginExternalSource = SourceConfig<PluginProfile>;

/// One entry in the workspace `plugins` list.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(untagged)]
pub enum PluginSourceConfiguration {
    Builtin(BuiltinPluginSource),
    External(PluginExternalSource),
}

impl PluginSourceConfiguration {
    /// The shared activation fields.
    pub fn base(&self) -> &PluginEntryBase {
        match self {
            Self::Builtin(builtin) => &builtin.base,
            Self::External(source) => source.base(),
        }
    }

    /// Whether this entry resolves against the executing omni build.
    pub fn is_builtin(&self) -> bool {
        matches!(self, Self::Builtin(_))
    }

    /// Whether the entry participates. Disabled entries reserve nothing.
    pub fn is_enabled(&self) -> bool {
        self.base().is_enabled()
    }

    /// The explicit consumer alias, if the entry declares one.
    pub fn declared_id(&self) -> Option<&str> {
        self.base().id.as_deref()
    }

    /// The effective consumer handle when it is statically determinable: an
    /// explicit `id`, otherwise a builtin's canonical name. External inferred
    /// names stay unknown until their manifest is read (P09).
    pub fn effective_id(&self) -> Option<&str> {
        self.declared_id().or(match self {
            Self::Builtin(builtin) => Some(builtin.name.as_str()),
            Self::External(_) => None,
        })
    }

    /// The canonical name for a builtin, or `None` for an external source.
    pub fn canonical_name(&self) -> Option<&str> {
        match self {
            Self::Builtin(builtin) => Some(builtin.name.as_str()),
            Self::External(_) => None,
        }
    }

    /// The declared git `subdir`, if this is a git source.
    pub fn git_subdir(&self) -> Option<&str> {
        match self {
            Self::External(SourceConfig::Git(git)) => {
                git.extra.subdir.as_deref()
            }
            Self::External(SourceConfig::Local(_))
            | Self::External(SourceConfig::Registry(_))
            | Self::Builtin(_) => None,
        }
    }

    /// A human-readable source locator for diagnostics.
    pub fn locator(&self) -> String {
        match self {
            Self::Builtin(builtin) => format!("builtin {}", builtin.name),
            Self::External(SourceConfig::Local(local)) => format!(
                "local {}",
                local.path.iter().next().map(String::as_str).unwrap_or("")
            ),
            Self::External(SourceConfig::Git(git)) => {
                // Diagnostics must not echo credentials; the fetch URL keeps
                // them, only the human-readable locator is sanitized.
                let mut uri = git.uri.clone();
                let _ = uri.set_username("");
                let _ = uri.set_password(None);
                // Query strings and fragments can also carry tokens.
                uri.set_query(None);
                uri.set_fragment(None);
                match &git.extra.subdir {
                    Some(subdir) => format!("git {uri}#{subdir}"),
                    None => format!("git {uri}"),
                }
            }
            Self::External(SourceConfig::Registry(registry)) => {
                format!("registry {}", registry.name)
            }
        }
    }
}

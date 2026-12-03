use std::path::{Path, PathBuf};

use crate::capabilities::Workspace;
use crate::validators::*;
use garde::Validate;
use maps::Map;
use omni_capabilities::CapabilityPolicyConfig;
pub use omni_containment_configurations::{
    ContainedReads, ContainmentConfiguration, FsReadLimits, LimitsError,
};
pub use omni_experimental_features::ExperimentalFeatures;
use omni_glob_config::GlobConfig;
use omni_plugin_configurations::{
    PluginSourceConfiguration, validate_plugin_entries, validate_plugin_sources,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use system_traits::{FsRead, FsReadAsync};

use crate::{
    GeneratorSourceConfiguration, IgnoreConfig, PackSourceConfiguration,
    ProjectionSourceConfiguration, ToolSourceConfiguration, Ui,
    constants::WORKSPACE_NAME_REGEX,
    utils::{self, fs::LoadConfigError},
};

/// # Workspace Configuration
/// This is the configuration file for a workspace.
/// It is used to configure the workspace and its projects.
#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Validate,
)]
#[serde(deny_unknown_fields)]
#[garde(allow_unvalidated)]
pub struct WorkspaceConfiguration {
    #[garde(pattern(*WORKSPACE_NAME_REGEX))]
    pub name: Option<String>,

    /// Globs matched against each discovered project file. One of three
    /// forms: a single pattern, a list of patterns, or an object with
    /// `include` and `exclude` lists. The single and list forms are
    /// include-only. A file is discovered when it matches an `include`
    /// pattern and no `exclude` pattern; `exclude` always wins regardless of
    /// order. A leading `!` is a literal character, so a pattern like
    /// `!keep` matches a file literally named `!keep`.
    pub projects: GlobConfig<String>,

    #[serde(default)]
    pub ui: Ui,

    #[serde(
        default,
        deserialize_with = "validate_generator_sources::deserialize"
    )]
    pub generators: Vec<GeneratorSourceConfiguration>,

    /// Registered sources of tool manifests, mirroring `generators`. Supports
    /// `local` and `git` sources; discovery globs each source for
    /// `tool.omni.{yaml,yml,json,toml}` manifests.
    #[serde(default, deserialize_with = "validate_tool_sources::deserialize")]
    pub tools: Vec<ToolSourceConfiguration>,

    /// Registered projection sources. Each source materializes files from a
    /// `local` or `git` source into workspace destinations per its routing
    /// rules.
    #[serde(
        default,
        deserialize_with = "validate_projection_sources::deserialize"
    )]
    pub projections: Vec<ProjectionSourceConfiguration>,

    /// Registered packs. Each entry is one `local` or `git` source that bundles
    /// generators, tools, and projections behind a single `pack.omni.*`
    /// manifest, registering into all three subsystems at once.
    #[serde(default, deserialize_with = "validate_pack_sources::deserialize")]
    pub packs: Vec<PackSourceConfiguration>,

    /// Registered plugins. Each entry is a compiled `builtin` plugin or an
    /// external `local`/`git` source selected in this workspace. Listed entries
    /// are enabled by default; a disabled entry is not fetched, loaded or
    /// executed and reserves no effective id. Empty by default, so a workspace
    /// that enables no plugin is unchanged.
    #[serde(
        default,
        deserialize_with = "validate_plugin_sources::deserialize"
    )]
    pub plugins: Vec<PluginSourceConfiguration>,

    #[serde(default)]
    pub env: WorkspaceEnvConfiguration,

    /// Opts this workspace into experimental / in-progress features.
    ///
    /// Accepts either a bare boolean (enable or disable *every* experimental
    /// feature) or a per-feature map that toggles features by name:
    ///
    /// ```yaml
    /// enable_experimental: true          # all experimental features
    /// # or
    /// enable_experimental:
    ///   capabilities: true               # just the named feature(s)
    /// ```
    ///
    /// Off by default. Currently the only feature is **capabilities**
    /// (capability-based sandboxing and enforcement of generator scripts): when
    /// disabled, declared capabilities are still parsed and validated but not
    /// enforced, and generator scripts run unconfined; when enabled, the
    /// declared capability policy is enforced.
    #[serde(default)]
    pub enable_experimental: ExperimentalFeatures,

    /// Workspace-level capability floor, applied to every run of each
    /// subsystem. `rules` is a single subsystem-tagged list: each rule's
    /// `applies_to.subsystem` selects which subsystem(s) it governs (defaulting
    /// to `all`). Because evaluation is deny-dominant, a workspace `deny` can
    /// never be re-opened by a generator- or action-level `allow`: lower levels
    /// may only narrow this floor. This is what makes confinement mandatory by
    /// default rather than opt-in per generator. `strictness` sets the baseline
    /// floor-gap stance combined most-severe with each generator/action.
    #[serde(default)]
    pub capabilities: CapabilityPolicyConfig<Workspace>,

    /// How the host bounds what scripts it does not fully trust can read.
    /// Today this holds the file-read budgets under `limits.fs.read`; every key
    /// is optional (absent means the host default) and a value of `0` or above
    /// the host ceiling is a configuration error. Only the workspace file can
    /// set them. They apply only when `enable_experimental.contained_reads`
    /// and capabilities enforcement are both on.
    #[serde(default)]
    pub containment: ContainmentConfiguration,

    /// Configures `omni ignore sync`: the ignore files omni maintains a managed
    /// block in, and which pattern sources contribute to it. Absent behaves as
    /// the full default (`.gitignore`, `.ignore`, `.omniignore`; both sources
    /// on).
    #[serde(default)]
    pub ignore: IgnoreConfig,

    /// Which values are redacted from logs, diagnostics and dry-run output.
    /// Display only: execution and cache keys are unaffected.
    #[serde(default)]
    pub redact: crate::RedactConfiguration,

    /// Remote cache policy that belongs to the repository, such as the keys
    /// whose signatures to trust. Machine-local settings can only tighten it.
    #[serde(default)]
    pub remote_cache: crate::WorkspaceRemoteCacheConfiguration,
}

impl WorkspaceConfiguration {
    /// The contained-reads setting for a run: `Some` with the resolved file-read
    /// limits when `enable_experimental.contained_reads` is on, `None`
    /// otherwise. It only takes effect together with capabilities enforcement.
    /// The limits are validated when the configuration is loaded, so the error
    /// is only reachable for a configuration built in code.
    pub fn contained_reads(
        &self,
    ) -> Result<Option<ContainedReads>, LimitsError> {
        if !self.enable_experimental.contained_reads() {
            return Ok(None);
        }
        Ok(Some(ContainedReads {
            limits: self.containment.fs_read_limits()?,
        }))
    }

    #[allow(clippy::result_large_err)]
    pub async fn load_async<'a>(
        path: impl Into<&'a Path>,
        sys: &(impl FsReadAsync + Send + Sync),
    ) -> Result<Self, LoadConfigError> {
        let path: &'a Path = path.into();
        match utils::fs::load_config_async(path, sys).await {
            Ok(config) => Ok(config),
            Err(error) => {
                if let Ok(format) = omni_file_data_serde::ext_to_format(
                    path.extension().unwrap_or_default(),
                ) && let Ok(content) = sys.fs_read_async(path).await
                    && let Some(plugin_error) =
                        plugin_validation_error(path, &content, format)
                {
                    return Err(plugin_error);
                }
                Err(error)
            }
        }
    }

    #[allow(clippy::result_large_err)]
    pub fn load<'a>(
        path: impl Into<&'a Path>,
        sys: &(impl FsRead + Send + Sync),
    ) -> Result<Self, LoadConfigError> {
        let path: &'a Path = path.into();
        match utils::fs::load_config(path, sys) {
            Ok(config) => Ok(config),
            Err(error) => {
                if let Ok(format) = omni_file_data_serde::ext_to_format(
                    path.extension().unwrap_or_default(),
                ) && let Ok(content) = sys.fs_read(path)
                    && let Some(plugin_error) =
                        plugin_validation_error(path, &content, format)
                {
                    return Err(plugin_error);
                }
                Err(error)
            }
        }
    }
}

/// On a parse failure, recover the actionable plugin validation message from the
/// raw document. The shared file-data summary omits parser text, so this
/// re-reads only the `plugins` list for the duplicate/binding diagnostics.
///
/// The substitution is safe only when the rest of the document is otherwise
/// valid; otherwise an unrelated error (for example a bad `projects` value)
/// would be masked by the plugin message.
fn plugin_validation_error(
    path: &Path,
    content: &[u8],
    format: omni_file_data_serde::Format,
) -> Option<LoadConfigError> {
    let mut raw: serde_json::Value =
        omni_file_data_serde::from_slice(content, format).ok()?;
    let plugins = raw.get("plugins")?.clone();
    let entries: Vec<PluginSourceConfiguration> =
        serde_json::from_value(plugins).ok()?;
    let message = validate_plugin_entries(&entries).err()?;

    // Prove the original failure came from `plugins`: the document without it
    // must deserialize cleanly. Otherwise return the original error.
    raw.as_object_mut()?.remove("plugins");
    serde_json::from_value::<WorkspaceConfiguration>(raw).ok()?;

    Some(utils::fs::plugin_configuration_failed(path, message))
}

#[derive(
    Deserialize, Serialize, JsonSchema, Clone, Debug, PartialEq, Eq, Validate,
)]
#[serde(deny_unknown_fields)]
#[garde(allow_unvalidated)]
pub struct WorkspaceEnvConfiguration {
    #[serde(default = "default_files")]
    pub files: Vec<PathBuf>,

    #[serde(default)]
    pub vars: Map<String, String>,
}

fn default_files() -> Vec<PathBuf> {
    vec![
        PathBuf::from(".env"),
        PathBuf::from(".env.local"),
        PathBuf::from(".env.{ENV}"),
        PathBuf::from(".env.{ENV}.local"),
    ]
}

impl Default for WorkspaceEnvConfiguration {
    fn default() -> Self {
        Self {
            files: default_files(),
            vars: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_workspace_configuration_deserializes_valid() {
        let result = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "env": {"vars": {"A": "b"}}}"#,
        );
        assert!(result.is_ok());
    }

    #[test]
    fn test_workspace_configuration_rejects_unknown_field() {
        let result = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "nope": 1}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_workspace_env_rejects_unknown_field() {
        let result = serde_json::from_str::<WorkspaceEnvConfiguration>(
            r#"{"files": [], "bogus": true}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_capabilities_default_to_empty() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": []}"#,
        )
        .expect("valid");
        assert!(cfg.capabilities.rules.is_empty());
    }

    #[test]
    fn test_subsystem_tagged_capabilities_parse() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "capabilities": {"rules": [{"access": "allow", "domain": "fs.read", "patterns": ["@workspace/**"], "applies_to": {"subsystem": ["generator", "tools"]}}]}}"#,
        )
        .expect("valid");
        assert_eq!(cfg.capabilities.rules.len(), 1);
    }

    #[test]
    fn test_capabilities_reject_unknown_subsystem() {
        // An unknown subsystem name in the tag is rejected.
        let result = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "capabilities": {"rules": [{"access": "allow", "domain": "fs.read", "patterns": ["**"], "applies_to": {"subsystem": ["nope"]}}]}}"#,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_enable_experimental_defaults_to_disabled() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": []}"#,
        )
        .expect("valid");
        assert!(!cfg.enable_experimental.capabilities());
    }

    #[test]
    fn test_enable_experimental_bool_form_toggles_every_feature() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "enable_experimental": true}"#,
        )
        .expect("valid");
        assert!(cfg.enable_experimental.capabilities());
        assert!(cfg.enable_experimental.is_enabled("anything-else"));
    }

    #[test]
    fn test_enable_experimental_per_feature_form() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "enable_experimental": {"capabilities": true}}"#,
        )
        .expect("valid");
        assert!(cfg.enable_experimental.capabilities());
        assert!(!cfg.enable_experimental.is_enabled("other"));
    }

    #[test]
    fn test_enable_experimental_per_feature_false_disables() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "enable_experimental": {"capabilities": false}}"#,
        )
        .expect("valid");
        assert!(!cfg.enable_experimental.capabilities());
    }

    #[test]
    fn test_workspace_strictness_parses_and_defaults() {
        use omni_capabilities::CapabilitiesStrictness;

        let default_cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": []}"#,
        )
        .expect("valid");
        assert_eq!(
            default_cfg.capabilities.strictness,
            CapabilitiesStrictness::Warn
        );

        let strict = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "capabilities": {"strictness": "require-floor"}}"#,
        )
        .expect("valid");
        assert_eq!(
            strict.capabilities.strictness,
            CapabilitiesStrictness::RequireFloor
        );
    }

    #[test]
    fn test_tools_sources_parse_local_and_git() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "tools": [{"source": "local", "path": "./tools"}, {"source": "git", "uri": "https://example.com/a.git", "rev": "main"}]}"#,
        )
        .expect("valid tools sources");
        assert_eq!(cfg.tools.len(), 2);
    }

    #[test]
    fn test_containment_defaults_to_the_host_limits() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": []}"#,
        )
        .expect("valid");
        assert_eq!(
            cfg.containment.fs_read_limits().unwrap(),
            FsReadLimits::DEFAULT
        );
        assert!(!cfg.enable_experimental.contained_reads());
    }

    #[test]
    fn test_containment_limits_parse_and_validate_after_the_parse() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "containment": {"limits": {"fs": {"read": {"max_file_bytes": 1048576}}}}}"#,
        )
        .expect("valid");
        assert_eq!(
            cfg.containment.fs_read_limits().unwrap().max_file_bytes,
            1048576
        );

        // The loader's parse errors name only the key path, so the bounds are
        // checked after the parse (by the context load and `contained_reads`),
        // where the message can name the key and the ceiling.
        for bad in [
            r#"{"max_file_bytes": 0}"#,
            r#"{"max_file_bytes": 67108865, "max_total_bytes": 268435456}"#,
            r#"{"max_file_bytes": 33554432}"#,
        ] {
            let json = format!(
                r#"{{"projects": [], "enable_experimental": true, "containment": {{"limits": {{"fs": {{"read": {bad}}}}}}}}}"#
            );
            let cfg = serde_json::from_str::<WorkspaceConfiguration>(&json)
                .expect("structurally valid");
            let err = cfg.containment.fs_read_limits().unwrap_err().to_string();
            assert!(err.contains("max_"), "{bad}: {err}");
            assert!(cfg.contained_reads().is_err(), "{bad}");
        }
        // unknown keys are structural errors
        assert!(
            serde_json::from_str::<WorkspaceConfiguration>(
                r#"{"projects": [], "containment": {"limits": {"fs": {"read": {"nope": 1}}}}}"#,
            )
            .is_err()
        );
        // not a containment-level key
        assert!(
            serde_json::from_str::<WorkspaceConfiguration>(
                r#"{"projects": [], "containment": {"max_file_bytes": 1}}"#,
            )
            .is_err()
        );
    }

    #[test]
    fn test_contained_reads_is_none_unless_the_feature_is_on() {
        let off = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "enable_experimental": {"capabilities": true}}"#,
        )
        .expect("valid");
        assert_eq!(off.contained_reads().unwrap(), None);
        let on = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "enable_experimental": {"contained_reads": true}, "containment": {"limits": {"fs": {"read": {"max_file_bytes": 4096}}}}}"#,
        )
        .expect("valid");
        assert_eq!(
            on.contained_reads().unwrap().unwrap().limits.max_file_bytes,
            4096
        );
    }

    #[test]
    fn test_containment_schema_has_per_field_bounds() {
        let schema = schemars::schema_for!(WorkspaceConfiguration);
        let value = serde_json::to_value(&schema).unwrap();
        let containment = &value["properties"]["containment"];
        assert!(containment.is_object(), "containment is in the schema");
        let text = value.to_string();
        // Each limit is an optional integer with a 1..=ceiling range.
        let read = &value["$defs"]["FsReadLimitsConfiguration"];
        assert_eq!(read["additionalProperties"], serde_json::json!(false));
        let file = &read["properties"]["max_file_bytes"];
        assert_eq!(file["minimum"], serde_json::json!(1));
        assert_eq!(
            file["maximum"],
            serde_json::json!(FsReadLimits::CEILING.max_file_bytes)
        );
        assert!(text.contains("max_observations_per_path"));
    }

    #[test]
    fn test_tools_defaults_to_empty() {
        let cfg = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": []}"#,
        )
        .expect("valid");
        assert!(cfg.tools.is_empty());
    }

    #[test]
    fn test_tools_rejects_duplicate_git_uri() {
        let result = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "tools": [{"source": "git", "uri": "https://example.com/a.git", "rev": "main"}, {"source": "git", "uri": "https://example.com/a.git", "rev": "dev"}]}"#,
        );
        assert!(result.is_err(), "duplicate git uri must be rejected");
    }

    #[test]
    fn test_source_config_schema_shape_is_unified() {
        let schema = schemars::schema_for!(WorkspaceConfiguration);
        let value = serde_json::to_value(&schema).unwrap();

        // Both `generators` and `tools` resolve to the same unified definition.
        assert_eq!(
            value["properties"]["generators"]["items"]["$ref"],
            "#/$defs/SourceConfig"
        );
        assert_eq!(
            value["properties"]["tools"]["items"]["$ref"],
            "#/$defs/SourceConfig"
        );

        let variants = value["$defs"]["SourceConfig"]["oneOf"]
            .as_array()
            .expect("SourceConfig is a tagged union");
        assert_eq!(variants.len(), 2);

        let by_tag = |tag: &str| {
            variants
                .iter()
                .find(|v| v["properties"]["source"]["const"] == tag)
                .unwrap_or_else(|| panic!("missing `{tag}` variant"))
        };

        let local = by_tag("local");
        assert_eq!(local["additionalProperties"], serde_json::json!(false));
        assert_eq!(local["required"], serde_json::json!(["source", "path"]));

        let git = by_tag("git");
        assert_eq!(git["additionalProperties"], serde_json::json!(false));
        assert_eq!(
            git["required"],
            serde_json::json!(["source", "uri", "rev"])
        );
    }

    #[test]
    fn test_schema_exposes_projection_sources() {
        let schema = schemars::schema_for!(WorkspaceConfiguration);
        let value = serde_json::to_value(&schema).unwrap();

        // `projections` is an array of projection-flavored source configs,
        // distinct from the plain generator/tool `SourceConfig`.
        let items_ref = value["properties"]["projections"]["items"]["$ref"]
            .as_str()
            .expect("projections items is a $ref");
        assert!(
            items_ref.starts_with("#/$defs/SourceConfig"),
            "projections should reference a SourceConfig instantiation, got {items_ref}"
        );
        assert_ne!(
            items_ref, "#/$defs/SourceConfig",
            "the projection source carries an `id`/`routes` extra and must be a distinct def"
        );

        // The strategy-tagged projection routing vocabulary is present: the
        // `Projection` def plus the strongly-typed per-strategy rule defs.
        let defs = &value["$defs"];
        assert!(defs.get("Projection").is_some());
        assert!(defs.get("ExplicitRule").is_some());
        assert!(defs.get("PatternRule").is_some());
        assert!(defs.get("FlattenRule").is_some());

        // `Projection` is a `oneOf` over the five strategies.
        let one_of = defs["Projection"]["oneOf"]
            .as_array()
            .expect("Projection is a oneOf");
        assert_eq!(one_of.len(), 5);

        // Each arm is a self-contained, closed object carrying the shared
        // fields inline, so no arm rejects the sibling `strategy` key.
        for arm in one_of {
            assert_eq!(
                arm["additionalProperties"],
                serde_json::json!(false),
                "each projection arm must be closed to unknown fields"
            );
            assert!(
                arm["properties"]["target"].is_object(),
                "each arm inlines the shared `target` field"
            );
        }
    }

    #[test]
    fn test_generators_rejects_duplicate_git_uri() {
        let result = serde_json::from_str::<WorkspaceConfiguration>(
            r#"{"projects": [], "generators": [{"source": "git", "uri": "https://example.com/a.git", "rev": "main"}, {"source": "git", "uri": "https://example.com/a.git", "rev": "dev"}]}"#,
        );
        assert!(result.is_err(), "duplicate git uri must be rejected");
    }
}

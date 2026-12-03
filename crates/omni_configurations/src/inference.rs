//! Project inference controls (RFC 0024 §7.1).
//!
//! These controls belong to the concrete discovered file and are deliberately
//! not inherited through `extends`: the merged layer keeps only the descendant
//! file's value (including an absent value).

use config_utils::Presence;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How an explicit project file participates in inference.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum InferenceMode {
    /// Inference may contribute to this root.
    #[default]
    Extend,
    /// Fully handwritten: no inference contributes to this root.
    Replace,
}

/// The effective inference controls of a concrete project file.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ProjectInferenceConfiguration {
    #[serde(default)]
    pub mode: InferenceMode,

    /// Optional allowlist of already enabled effective activation ids.
    ///
    /// `None` means every activation is allowed. `Some([])` is an explicit
    /// allowlist with no entries: no activation may infer at this root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<Vec<String>>,
}

impl ProjectInferenceConfiguration {
    /// Whether the serialized form is the default and can be omitted.
    pub fn is_default(&self) -> bool {
        self.mode == InferenceMode::Extend && self.plugins.is_none()
    }
}

/// The raw authored form of the controls on one layer.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema,
)]
#[serde(deny_unknown_fields)]
pub struct ProjectInferenceLayer {
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub mode: Presence<InferenceMode>,

    /// `Absent` inherits nothing (the outer layer replaces it), `Value(None)`
    /// clears the allowlist and `Value(Some(ids))` declares it.
    #[serde(default, skip_serializing_if = "Presence::is_absent")]
    pub plugins: Presence<Option<Vec<String>>>,
}

impl ProjectInferenceLayer {
    /// Finalize this layer's controls, filling defaults.
    pub fn finalize(self) -> ProjectInferenceConfiguration {
        ProjectInferenceConfiguration {
            mode: self.mode.into_value().unwrap_or_default(),
            plugins: self.plugins.into_option().flatten(),
        }
    }

    /// Validate combinations that do not depend on the workspace activation set.
    pub fn validate(&self) -> Result<(), String> {
        let plugins = self.plugins.as_value().and_then(|p| p.as_ref());
        if self.mode == Presence::Value(InferenceMode::Replace)
            && plugins.is_some_and(|p| !p.is_empty())
        {
            return Err(
                "`inference.plugins` is invalid with `inference.mode: replace`"
                    .to_string(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use merge::Merge as _;

    use super::*;
    use crate::{FinalizeError, LoadedLayer, ProjectLayer};

    #[test]
    fn default_is_extend_and_serializes_away() {
        let config = ProjectInferenceConfiguration::default();
        assert_eq!(config.mode, InferenceMode::Extend);
        assert!(config.plugins.is_none());
        assert!(config.is_default());
        assert_eq!(
            serde_json::to_string(&config).unwrap(),
            "{\"mode\":\"extend\"}"
        );
        let empty = ProjectInferenceConfiguration {
            plugins: Some(Vec::new()),
            ..config.clone()
        };
        assert!(!empty.is_default());
        assert_eq!(
            serde_json::to_string(&empty).unwrap(),
            "{\"mode\":\"extend\",\"plugins\":[]}"
        );
    }

    #[test]
    fn replace_with_plugins_is_rejected() {
        let layer = ProjectInferenceLayer {
            mode: Presence::Value(InferenceMode::Replace),
            plugins: Presence::Value(Some(vec!["@omni/javascript".into()])),
        };
        assert!(layer.validate().is_err());
    }

    #[test]
    fn modes_parse_and_default_to_extend() {
        let layer: ProjectLayer = serde_json::from_str(
            r#"{"name":"p","inference":{"mode":"replace"}}"#,
        )
        .unwrap();
        assert_eq!(
            layer.inference.into_value().unwrap().finalize().mode,
            InferenceMode::Replace
        );

        let layer: ProjectLayer =
            serde_json::from_str(r#"{"name":"p","inference":{}}"#).unwrap();
        assert_eq!(
            layer.inference.into_value().unwrap().finalize().mode,
            InferenceMode::Extend
        );
    }

    #[test]
    fn layer_presence_preserves_absent_empty_and_null() {
        let absent: ProjectInferenceLayer = serde_json::from_str("{}").unwrap();
        assert!(absent.plugins.is_absent());
        assert_eq!(absent.finalize().plugins, None);

        let empty: ProjectInferenceLayer =
            serde_json::from_str(r#"{"plugins":[]}"#).unwrap();
        assert!(empty.plugins.is_value());
        assert_eq!(empty.finalize().plugins, Some(Vec::new()));

        let null: ProjectInferenceLayer =
            serde_json::from_str(r#"{"plugins":null}"#).unwrap();
        assert_eq!(null.finalize().plugins, None);
    }

    #[test]
    fn controls_do_not_inherit_from_a_base() {
        let mut base: ProjectLayer = serde_json::from_str(
            r#"{"name":"base","inference":{"mode":"replace"}}"#,
        )
        .unwrap();
        let concrete: ProjectLayer =
            serde_json::from_str(r#"{"name":"app"}"#).unwrap();
        base.merge(concrete);
        assert!(
            base.inference.is_absent(),
            "the concrete layer's absent value must clear the base's controls"
        );
    }

    #[test]
    fn replace_with_a_non_empty_allowlist_fails_when_composed() {
        let layer: ProjectLayer = serde_json::from_str(
            r#"{"name":"p","inference":{"mode":"replace","plugins":["js"]}}"#,
        )
        .unwrap();
        let error = LoadedLayer::unattributed(layer)
            .finalize_composed()
            .unwrap_err();
        assert!(matches!(
            error,
            FinalizeError::InvalidInferenceControls { .. }
        ));
    }

    #[test]
    fn schema_contains_inference_controls() {
        let schema =
            serde_json::to_string(&schemars::schema_for!(ProjectLayer))
                .unwrap();
        assert!(schema.contains("inference"));
        assert!(schema.contains("replace"));
    }

    #[test]
    fn a_default_configuration_serializes_without_the_key() {
        let config: crate::ProjectConfiguration =
            serde_json::from_str(r#"{"name":"p"}"#).unwrap();
        let json = serde_json::to_string(&config).unwrap();
        assert!(!json.contains("inference"), "{json}");
    }
}

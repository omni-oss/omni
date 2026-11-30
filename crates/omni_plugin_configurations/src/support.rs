//! The tiny feature-off diagnostic P14 wires to its cargo features.
//!
//! This crate has no cargo feature of its own: the caller supplies which plugin
//! features the executing build has, so the check stays a pure function.

use crate::entry::PluginSourceConfiguration;

omni_codes::prefixes!("plugin_configuration");

/// The plugin features available in the executing build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginFeatureSupport {
    /// `plugin-native-builtins`: the compiled builtin registry.
    pub native_builtins: bool,
    /// `plugin-wasm-rt`: the external plugin runtime.
    pub wasm: bool,
}

/// A non-empty enabled activation list that the build cannot support.
#[derive(Debug, thiserror::Error, omni_diagnostic::Diagnostic)]
pub enum UnsupportedPluginFeature {
    /// The activation needs a feature this build does not enable.
    #[error(
        "plugin {locator} requires the `{feature}` feature, which this build \
         does not enable"
    )]
    #[diagnostic(
        code = "plugin_configuration.unsupported_feature",
        hint = "rebuild omni with the `{feature}` feature enabled, or disable \
                this activation"
    )]
    Missing {
        feature: &'static str,
        locator: String,
    },
}

impl UnsupportedPluginFeature {
    /// The missing cargo feature name.
    pub fn feature(&self) -> &'static str {
        match self {
            Self::Missing { feature, .. } => feature,
        }
    }

    /// The activation locator the diagnostic refers to.
    pub fn locator(&self) -> &str {
        match self {
            Self::Missing { locator, .. } => locator,
        }
    }
}

/// Checks that every enabled activation has its required build feature.
///
/// Empty and fully disabled lists always pass: a workspace that enables no
/// plugin must not fail to load in a build without plugin features.
pub fn validate_enabled_support(
    entries: &[PluginSourceConfiguration],
    support: PluginFeatureSupport,
) -> Result<(), UnsupportedPluginFeature> {
    for entry in entries {
        if !entry.is_enabled() {
            continue;
        }
        let missing = if entry.is_builtin() {
            (!support.native_builtins).then_some("plugin-native-builtins")
        } else {
            (!support.wasm).then_some("plugin-wasm-rt")
        };
        if let Some(feature) = missing {
            return Err(UnsupportedPluginFeature::Missing {
                feature,
                locator: entry.locator(),
            });
        }
    }
    Ok(())
}

//! Compiled-in declarations and native handlers for the builtin discovery
//! plugins.
//!
//! P05 introduced the static discovery declarations: which literal file names
//! request a candidate root and which are evidence. P10/P11 add the native
//! `@omni/javascript` and `@omni/rust` adapters, their static manifests, host
//! configuration and activation registration behind `plugin-native-builtins`.
//!
//! The marker table remains data-only so `omni_context` can read it without
//! pulling a runtime into the discovery walk. The handler modules and their
//! dependencies are compiled out with the feature.

#![allow(clippy::result_large_err)]

use omni_plugin_configurations::{
    MarkerDeclaration, MarkerKind, PluginSourceConfiguration,
};

#[cfg(feature = "plugin-native-builtins")]
mod javascript;
mod registration;
#[cfg(feature = "plugin-native-builtins")]
mod rust;

pub use registration::{BuiltinError, host_config, registrations};

/// One static marker a builtin declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinMarker {
    /// Literal file name, compared exactly by the shared walk.
    pub file_name: &'static str,
    pub kind: MarkerKind,
}

/// A compiled-in builtin plugin's discovery declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinPlugin {
    /// Canonical plugin name, e.g. `@omni/javascript`.
    pub name: &'static str,
    pub markers: &'static [BuiltinMarker],
}

const JS_MARKERS: &[BuiltinMarker] = &[
    BuiltinMarker {
        file_name: "package.json",
        kind: MarkerKind::Project,
    },
    BuiltinMarker {
        file_name: "pnpm-workspace.yaml",
        kind: MarkerKind::Evidence,
    },
    BuiltinMarker {
        file_name: "pnpm-lock.yaml",
        kind: MarkerKind::Evidence,
    },
    BuiltinMarker {
        file_name: "package-lock.json",
        kind: MarkerKind::Evidence,
    },
    BuiltinMarker {
        file_name: "yarn.lock",
        kind: MarkerKind::Evidence,
    },
    BuiltinMarker {
        file_name: "bun.lock",
        kind: MarkerKind::Evidence,
    },
    BuiltinMarker {
        file_name: "bun.lockb",
        kind: MarkerKind::Evidence,
    },
];

const CARGO_MARKERS: &[BuiltinMarker] = &[
    BuiltinMarker {
        file_name: "Cargo.toml",
        kind: MarkerKind::Project,
    },
    BuiltinMarker {
        file_name: "Cargo.lock",
        kind: MarkerKind::Evidence,
    },
    BuiltinMarker {
        file_name: "rust-toolchain.toml",
        kind: MarkerKind::Evidence,
    },
];

/// The compiled-in builtin registry.
///
/// The order is stable and is used for declaration order in diagnostics.
pub const BUILTINS: &[BuiltinPlugin] = &[
    BuiltinPlugin {
        name: "@omni/javascript",
        markers: JS_MARKERS,
    },
    BuiltinPlugin {
        name: "@omni/rust",
        markers: CARGO_MARKERS,
    },
];

/// The compiled-in builtin registry.
pub fn builtins() -> &'static [BuiltinPlugin] {
    BUILTINS
}

/// Find a builtin by canonical name.
pub fn find(name: &str) -> Option<&'static BuiltinPlugin> {
    BUILTINS.iter().find(|plugin| plugin.name == name)
}

/// Resolve enabled builtin entries to marker declarations.
///
/// Disabled entries reserve nothing. External entries contribute nothing until
/// P09 reads their manifests. An unknown builtin name contributes nothing and
/// emits a warning; registry validation belongs to P10/P11.
pub fn marker_declarations(
    entries: &[PluginSourceConfiguration],
) -> Vec<MarkerDeclaration> {
    let mut declarations = Vec::new();
    for entry in entries {
        if !entry.is_enabled() {
            continue;
        }
        let Some(canonical) = entry.canonical_name() else {
            continue;
        };
        let Some(plugin) = find(canonical) else {
            tracing::warn!(
                plugin = canonical,
                "builtin plugin is not registered; it contributes no markers"
            );
            continue;
        };
        let Some(activation) = entry.effective_id() else {
            continue;
        };
        for marker in plugin.markers {
            declarations.push(MarkerDeclaration::new(
                activation,
                marker.file_name,
                marker.kind,
            ));
        }
    }
    declarations
}

#[cfg(test)]
mod tests {
    use omni_plugin_configurations::PluginSourceConfiguration;
    use serde_json::json;

    use super::*;

    fn entries(value: serde_json::Value) -> Vec<PluginSourceConfiguration> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn registry_has_the_two_initial_builtins() {
        assert!(find("@omni/javascript").is_some());
        assert!(find("@omni/rust").is_some());
        assert!(find("@omni/unknown").is_none());
    }

    #[test]
    fn host_config_is_the_neutral_discovery_baseline() {
        let ours = host_config();
        let neutral = omni_plugin_host::discovery_host_config();
        assert_eq!(ours.limits, neutral.limits);
        assert_eq!(ours.support.envelopes, neutral.support.envelopes);
        assert_eq!(ours.support.modules, neutral.support.modules);
    }

    #[test]
    fn enabled_builtins_contribute_their_markers() {
        let declarations = marker_declarations(&entries(json!([
            {"source": "builtin", "name": "@omni/javascript"}
        ])));
        assert!(declarations.iter().any(|d| {
            d.activation == "@omni/javascript"
                && d.marker == "package.json"
                && d.kind == MarkerKind::Project
        }));
        assert!(declarations.iter().any(|d| {
            d.activation == "@omni/javascript"
                && d.marker == "pnpm-lock.yaml"
                && d.kind == MarkerKind::Evidence
        }));
    }

    #[test]
    fn disabled_entries_contribute_nothing() {
        let declarations = marker_declarations(&entries(json!([
            {"source": "builtin", "name": "@omni/javascript", "enabled": false}
        ])));
        assert!(declarations.is_empty());
    }

    #[test]
    fn external_entries_contribute_nothing_until_p09() {
        let declarations = marker_declarations(&entries(json!([
            {"source": "local", "path": "./plugin"}
        ])));
        assert!(declarations.is_empty());
    }

    #[test]
    fn an_id_alias_is_the_activation() {
        let declarations = marker_declarations(&entries(json!([
            {"source": "builtin", "name": "@omni/javascript", "id": "frontend"}
        ])));
        assert!(declarations.iter().all(|d| d.activation == "frontend"));
    }

    #[test]
    fn the_same_marker_from_two_activations_yields_two_declarations() {
        let declarations = marker_declarations(&entries(json!([
            {"source": "builtin", "name": "@omni/javascript", "id": "a"},
            {"source": "builtin", "name": "@omni/javascript", "id": "b"}
        ])));
        let package_json = declarations
            .iter()
            .filter(|d| d.marker == "package.json")
            .count();
        assert_eq!(package_json, 2);
    }

    #[test]
    fn unknown_builtins_contribute_nothing() {
        let declarations = marker_declarations(&entries(json!([
            {"source": "builtin", "name": "@omni/unknown"}
        ])));
        assert!(declarations.is_empty());
    }

    #[test]
    fn evidence_markers_are_classified_as_evidence() {
        let declarations = marker_declarations(&entries(json!([
            {"source": "builtin", "name": "@omni/rust"}
        ])));
        for declaration in &declarations {
            let expected = match declaration.marker.as_str() {
                "Cargo.toml" => MarkerKind::Project,
                "Cargo.lock" | "rust-toolchain.toml" => MarkerKind::Evidence,
                other => panic!("unexpected marker {other}"),
            };
            assert_eq!(declaration.kind, expected);
        }
    }
}

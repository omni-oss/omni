//! Static manifests, host configuration and activation registration for the
//! builtin adapters.

use omni_plugin_host::{ActivationRegistration, HostConfig};

#[cfg(feature = "plugin-native-builtins")]
use omni_plugin::ModuleRegistry;
#[cfg(feature = "plugin-native-builtins")]
use omni_plugin_configurations::PluginManifest;
#[cfg(feature = "plugin-native-builtins")]
use omni_plugin_host::ArtifactIdentity;
#[cfg(feature = "plugin-native-builtins")]
use serde_json::json;

#[cfg(feature = "plugin-native-builtins")]
use crate::{BuiltinPlugin, builtins};

/// A builtin registration failure. The static manifests are tested, so this is
/// an internal invariant rather than a user-configuration error.
#[derive(Debug, thiserror::Error)]
pub enum BuiltinError {
    #[error("invalid builtin manifest for `{plugin}`: {source}")]
    Manifest {
        plugin: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("builtin registration for `{plugin}` failed: {message}")]
    Registration { plugin: String, message: String },
}

/// The compiled-in activation registrations. With `plugin-native-builtins`
/// disabled this is empty and the composition root attaches an empty runtime.
pub fn registrations() -> Result<Vec<ActivationRegistration>, BuiltinError> {
    #[cfg(not(feature = "plugin-native-builtins"))]
    {
        Ok(Vec::new())
    }
    #[cfg(feature = "plugin-native-builtins")]
    {
        let mut out = Vec::new();
        for plugin in builtins() {
            let manifest = manifest(plugin)?;
            let bytes = serde_json::to_vec(&manifest).map_err(|source| {
                BuiltinError::Manifest {
                    plugin: plugin.name.to_owned(),
                    source,
                }
            })?;
            let handlers = handlers(plugin.name);
            let mut registry = ModuleRegistry::new();
            registry
                .register_project_discovery(manifest, handlers)
                .map_err(|error| BuiltinError::Registration {
                    plugin: plugin.name.to_owned(),
                    message: error.to_string(),
                })?;
            let registered = registry.project_discovery().ok_or_else(|| {
                BuiltinError::Registration {
                    plugin: plugin.name.to_owned(),
                    message: "registration produced no module".to_owned(),
                }
            })?;
            out.push(
                ActivationRegistration::new(registered).with_artifact_identity(
                    ArtifactIdentity::from_captured(
                        &bytes,
                        std::iter::empty(),
                        "native",
                    ),
                ),
            );
        }
        Ok(out)
    }
}

#[cfg(feature = "plugin-native-builtins")]
fn handlers(name: &str) -> omni_plugin::ProjectDiscoveryHandlers {
    match name {
        "@omni/javascript" => javascript::handlers(),
        "@omni/rust" => rust::handlers(),
        other => {
            debug_assert!(false, "unregistered builtin {other}");
            omni_plugin::ProjectDiscoveryHandlers::default()
        }
    }
}

#[cfg(feature = "plugin-native-builtins")]
fn manifest(plugin: &BuiltinPlugin) -> Result<PluginManifest, BuiltinError> {
    let system = match plugin.name {
        "@omni/javascript" => "npm",
        "@omni/rust" => "cargo",
        other => {
            return Err(BuiltinError::Registration {
                plugin: other.to_owned(),
                message: "unknown builtin package system".to_owned(),
            });
        }
    };
    let markers: Vec<&str> = plugin
        .markers
        .iter()
        .map(|marker| marker.file_name)
        .collect();
    let (include, exclude) = input_scopes(plugin.name);
    let value = json!({
        "name": plugin.name,
        "version": env!("CARGO_PKG_VERSION"),
        "protocol": omni_plugin::contract::ENVELOPE_REQ,
        "runtime": "native",
        "entry": "native",
        "modules": {
            "project_discovery": {
                "api": omni_plugin::contract::MODULE_API_REQ,
                "hooks": ["on-workspace", "infer-projects", "resolve-dependencies"],
                "claims": {
                    "publishes": [
                        "package-identity",
                        "workspace-membership",
                        "package-dependency"
                    ]
                },
                "package_systems": {
                    "publishes": [system],
                    "consumes": [system]
                },
                "discovery": {
                    "markers": markers,
                    "inputs": {"include": include, "exclude": exclude}
                }
            }
        }
    });
    serde_json::from_value(value).map_err(|source| BuiltinError::Manifest {
        plugin: plugin.name.to_owned(),
        source,
    })
}

#[cfg(feature = "plugin-native-builtins")]
fn input_scopes(name: &str) -> (Vec<String>, Vec<String>) {
    let files: &[&str] = match name {
        "@omni/javascript" => &[
            "package.json",
            "pnpm-workspace.yaml",
            "package-lock.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "bun.lock",
            "bun.lockb",
        ],
        "@omni/rust" => &["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"],
        _ => &[],
    };
    let mut include = Vec::new();
    for file in files {
        include.push(format!("@project/{file}"));
        include.push(format!("@workspace/{file}"));
        include.push(format!("@workspace/**/{file}"));
    }
    (include, Vec::new())
}

/// The provisional host configuration for the builtin adapters. Delegates to
/// the neutral protocol-wide baseline so a Wasm-only build shares it.
pub fn host_config() -> HostConfig {
    omni_plugin_host::discovery_host_config()
}

#[cfg(feature = "plugin-native-builtins")]
use crate::{javascript, rust};

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "plugin-native-builtins")]
    #[test]
    fn both_builtins_register_and_negotiate() {
        let registrations = registrations().expect("registrations");
        assert_eq!(registrations.len(), 2);
        assert!(registrations.iter().any(|registration| {
            registration.manifest().name == "@omni/javascript"
        }));
        assert!(registrations.iter().any(|registration| {
            registration.manifest().name == "@omni/rust"
        }));
        let mut registry = omni_plugin_host::HostRegistry::new();
        for registration in registrations {
            registry.register(registration);
        }
        omni_plugin_host::Host::start(
            &registry,
            host_config(),
            std::sync::Arc::new(omni_plugin::NeverCancelled),
        )
        .expect("both builtins negotiate");
    }

    #[cfg(not(feature = "plugin-native-builtins"))]
    #[test]
    fn the_feature_off_build_registers_no_handlers() {
        assert!(registrations().expect("registrations").is_empty());
    }

    #[test]
    fn every_limit_the_host_needs_is_present() {
        let config = host_config();
        let neutral = omni_plugin_host::discovery_host_config();
        assert_eq!(config.limits, neutral.limits);
    }
}

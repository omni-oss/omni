//! Verifies that every runtime tier enters through the single `Host::start`
//! negotiation seam (RFC 0024 §14.6: no runtime tier bypasses the compatibility
//! policy).

#![allow(clippy::result_large_err)]

mod support;

use std::sync::Arc;

use omni_plugin::{ModuleRegistry, NeverCancelled};
use omni_plugin_configurations::PluginRuntime;
use omni_plugin_host::{ActivationRegistration, Host, HostRegistry};
use support::*;

#[test]
fn every_runtime_tier_negotiates_through_host_start() {
    let tiers = [PluginRuntime::Native, PluginRuntime::Wasm];

    for tier in tiers {
        // Exhaustive match so adding a new PluginRuntime variant forces a
        // matching negotiation-seam test row.
        let (runtime_label, activation_id) = match tier {
            PluginRuntime::Native => ("native", "tier-native"),
            PluginRuntime::Wasm => ("wasm", "tier-wasm"),
        };

        let mut plugin_manifest = manifest(
            &format!("@test/{activation_id}"),
            module(
                &["infer-projects"],
                &["cargo"],
                &[],
                &["package-identity"],
                &[],
                serde_json::json!({}),
            ),
        );
        plugin_manifest.runtime = tier;

        let mut module_registry = ModuleRegistry::new();
        let handlers =
            Mock::with_infer(Arc::new(|req| Ok(decline_all(req)))).handlers();
        module_registry
            .register_project_discovery_with_runtime(
                plugin_manifest,
                handlers,
                tier,
            )
            .expect("register mock plugin");
        let registered =
            module_registry.project_discovery().expect("registered");
        let reg = ActivationRegistration::with_declared_id(
            registered,
            Some(activation_id),
        );

        let mut registry = HostRegistry::new();
        registry.register(reg);

        let host =
            Host::start(&registry, host_config(), Arc::new(NeverCancelled))
                .unwrap_or_else(|error| {
                    panic!(
                        "tier `{runtime_label}` failed negotiation through Host::start: {error}"
                    )
                });
        assert_eq!(
            host.metrics().negotiations,
            1,
            "tier `{runtime_label}` must run joint negotiation via Host::start"
        );
        assert!(
            host.negotiated().is_some(),
            "tier `{runtime_label}` must bind a negotiated session"
        );

        // Negative case: an incompatible protocol requirement on the same tier
        // must be rejected by Host::start rather than bypassing negotiation.
        let mut incompatible = manifest(
            &format!("@test/{activation_id}-incompat"),
            module(
                &["infer-projects"],
                &["cargo"],
                &[],
                &["package-identity"],
                &[],
                serde_json::json!({}),
            ),
        );
        incompatible.runtime = tier;
        incompatible.protocol = ">=99.0.0, <100.0.0".to_owned();
        let mut bad_mod_reg = ModuleRegistry::new();
        let bad_handlers =
            Mock::with_infer(Arc::new(|req| Ok(decline_all(req)))).handlers();
        bad_mod_reg
            .register_project_discovery_with_runtime(
                incompatible,
                bad_handlers,
                tier,
            )
            .expect("register incompatible mock");
        let bad_reg = ActivationRegistration::with_declared_id(
            bad_mod_reg.project_discovery().expect("registered"),
            Some(&format!("{activation_id}-incompat")),
        );
        let mut bad_host_reg = HostRegistry::new();
        bad_host_reg.register(bad_reg);
        assert!(
            Host::start(&bad_host_reg, host_config(), Arc::new(NeverCancelled))
                .is_err(),
            "tier `{runtime_label}` must fail negotiation on incompatible protocol range"
        );
    }
}

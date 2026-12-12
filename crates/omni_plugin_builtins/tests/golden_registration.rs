//! Golden registration tests for native builtins (RFC 0024 §14.6).
#![cfg(feature = "plugin-native-builtins")]

use omni_plugin::contract::{
    ENVELOPE_REQ, MODULE_API_REQ, PROJECT_DISCOVERY_MODULE, envelope_version,
    module_api_version,
};
use omni_plugin_builtins::{host_config, registrations};
use omni_plugin_configurations::PluginRuntime;
use semver::VersionReq;

#[test]
fn golden_builtin_registrations_match_contract_and_host_support() {
    let config = host_config();
    assert_eq!(config.support.envelopes.len(), 1);
    assert_eq!(config.support.envelopes[0].envelope, envelope_version());
    assert_eq!(
        config.support.envelopes[0].discovery_apis,
        vec![module_api_version()]
    );
    assert_eq!(
        config.support.modules.get(PROJECT_DISCOVERY_MODULE),
        Some(&vec![module_api_version()])
    );

    let regs = registrations().expect("builtin registrations");
    let names: Vec<&str> =
        regs.iter().map(|r| r.manifest().name.as_str()).collect();
    assert_eq!(names, vec!["@omni/javascript", "@omni/rust"]);

    let expected_env = VersionReq::parse(ENVELOPE_REQ).unwrap();
    let expected_api = VersionReq::parse(MODULE_API_REQ).unwrap();

    for reg in &regs {
        let manifest = reg.manifest();
        assert_eq!(manifest.runtime, PluginRuntime::Native);
        assert_eq!(manifest.protocol, ENVELOPE_REQ);
        assert!(expected_env.matches(&envelope_version()));
        let module = manifest
            .modules
            .project_discovery
            .as_ref()
            .expect("project_discovery module");
        assert_eq!(module.api, MODULE_API_REQ);
        let parsed_api = VersionReq::parse(&module.api).expect("valid api req");
        assert_eq!(parsed_api, expected_api);
        assert!(
            parsed_api.matches(&module_api_version()),
            "builtin `{}` must match host module API",
            manifest.name
        );
    }
}

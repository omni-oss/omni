use omni_capabilities::{CapabilityDomain, CapabilityProfile};
use omni_plugin_configurations::{Discovery, DiscoveryScope, DiscoveryStage};

#[test]
fn discovery_profile_supports_only_filesystem_reads() {
    assert_eq!(Discovery::SUPPORTED, &[CapabilityDomain::FsRead]);
    assert!(Discovery::supports(CapabilityDomain::FsRead));
    assert!(!Discovery::supports(CapabilityDomain::FsWrite));
    assert!(!Discovery::supports(CapabilityDomain::Net));
    assert!(!Discovery::supports(CapabilityDomain::Env));
    assert!(!Discovery::supports(CapabilityDomain::Process));
    assert_eq!(Discovery::NAME, "discovery");
}

#[test]
fn discovery_scope_defaults_to_every_stage_and_no_activation() {
    let scope = DiscoveryScope::default();
    assert_eq!(scope.stage, DiscoveryStage::All);
    assert_eq!(scope.activation, None);
}

#[test]
fn discovery_scope_parses_a_stage_and_activation() {
    let scope: DiscoveryScope = serde_json::from_str(
        r#"{"activation":"@omni/rust","stage":"infer-projects"}"#,
    )
    .expect("valid discovery scope");
    assert_eq!(scope.stage, DiscoveryStage::InferProjects);
    assert_eq!(scope.activation.as_deref(), Some("@omni/rust"));
}

use omni_plugin::*;
use omni_plugin_configurations::{PluginClaims, PluginManifest};
use semver::{Version, VersionReq};

fn module(
    name: &str,
    api: &str,
    required: bool,
    features: &[&str],
) -> ModuleRequirement {
    ModuleRequirement {
        name: name.into(),
        api: VersionReq::parse(api).unwrap(),
        required,
        requires_features: features.iter().map(|s| s.to_string()).collect(),
        hooks: vec![],
        claims: PluginClaims::default(),
        participation: None,
    }
}

fn activation(
    id: &str,
    protocol: &str,
    modules: Vec<ModuleRequirement>,
) -> ActivationRequirement {
    ActivationRequirement {
        activation_id: id.into(),
        plugin_name: format!("@test/{id}"),
        protocol: VersionReq::parse(protocol).unwrap(),
        slots: vec![],
        modules,
    }
}

fn host(envelopes: &[(&str, &[&str])], features: &[&[&str]]) -> HostSupport {
    HostSupport {
        envelopes: envelopes
            .iter()
            .map(|(e, apis)| EnvelopeSupport {
                envelope: Version::parse(e).unwrap(),
                discovery_apis: apis
                    .iter()
                    .map(|a| Version::parse(a).unwrap())
                    .collect(),
            })
            .collect(),
        feature_sets: features
            .iter()
            .map(|set| FeatureSet(set.iter().map(|s| s.to_string()).collect()))
            .collect(),
        modules: [(
            "project_discovery".to_string(),
            vec![
                Version::new(0, 1, 0),
                Version::new(0, 2, 0),
                Version::new(1, 0, 0),
                Version::new(2, 0, 0),
            ],
        )]
        .into_iter()
        .collect(),
    }
}

fn request(
    host: HostSupport,
    activations: Vec<ActivationRequirement>,
) -> NegotiationRequest {
    NegotiationRequest {
        activations,
        bindings: vec![],
        host,
    }
}

#[test]
fn manifest_modules_and_read_grants_feed_the_activation_requirement() {
    let manifest: PluginManifest = serde_json::from_str(
        r#"{
          "name": "@test/consumer",
          "version": "0.1.0",
          "protocol": ">=1.0.0, <2.0.0",
          "runtime": "native",
          "entry": "./x",
          "modules": {
            "project_discovery": {
              "api": ">=0.1.0, <0.2.0",
              "hooks": ["infer-projects"],
              "dependencies": {
                "javascript": {"plugin": "@omni/javascript", "read": "all"},
                "python": {"plugin": "@omni/python"}
              }
            }
          }
        }"#,
    )
    .unwrap();

    let requirement =
        ActivationRequirement::from_manifest(&manifest, "consumer".into())
            .unwrap();
    assert_eq!(requirement.modules.len(), 1);
    assert_eq!(requirement.modules[0].name, "project_discovery");
    assert_eq!(
        requirement.modules[0].api,
        VersionReq::parse(">=0.1.0, <0.2.0").unwrap()
    );

    let javascript = requirement
        .slots
        .iter()
        .find(|slot| slot.slot == "javascript")
        .expect("javascript slot");
    assert_eq!(javascript.declared_plugin, "@omni/javascript");
    assert_eq!(javascript.read, (true, true));

    let python = requirement
        .slots
        .iter()
        .find(|slot| slot.slot == "python")
        .expect("python slot");
    assert_eq!(python.read, (true, false));
}

#[test]
fn ranges_select_supported_api() {
    let r = request(
        host(&[("1.0.0", &["0.1.0", "0.2.0"])], &[&[]]),
        vec![activation(
            "a",
            ">=1.0.0, <2.0.0",
            vec![module("project_discovery", ">=0.1.0, <0.2.0", true, &[])],
        )],
    );
    let s = negotiate(&r).unwrap();
    assert_eq!(s.api, Version::new(0, 1, 0));
}

#[test]
fn missing_required_feature_fails() {
    let r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&["base"]]),
        vec![activation(
            "a",
            ">=1.0.0, <2.0.0",
            vec![module("project_discovery", ">=0.1.0", true, &["extra"])],
        )],
    );
    assert!(matches!(
        negotiate(&r),
        Err(NegotiationError::RequiredFeatureUnsupported { .. })
    ));
}

#[test]
fn optional_module_is_skipped() {
    let r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&[]]),
        vec![activation(
            "a",
            ">=1.0.0, <2.0.0",
            vec![
                module("project_discovery", ">=0.1.0", true, &[]),
                module("future_module", ">=9.0.0", false, &[]),
            ],
        )],
    );
    let s = negotiate(&r).unwrap();
    assert_eq!(s.skipped_optional.len(), 1);
    assert_eq!(s.skipped_optional[0].reason, SkipReason::NoSupportedApi);
}

#[test]
fn envelope_fallback() {
    let r = request(
        host(&[("2.0.0", &["2.0.0"]), ("1.0.0", &["1.0.0"])], &[&[]]),
        vec![activation(
            "a",
            ">=1.0.0, <3.0.0",
            vec![module("project_discovery", ">=1.0.0, <2.0.0", true, &[])],
        )],
    );
    let s = negotiate(&r).unwrap();
    assert_eq!(s.envelope, Version::new(1, 0, 0));
}

#[test]
fn disjoint_required_ranges_fail() {
    let r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&[]]),
        vec![
            activation(
                "a",
                ">=1.0.0, <2.0.0",
                vec![module("project_discovery", ">=0.1.0, <0.2.0", true, &[])],
            ),
            activation(
                "b",
                ">=1.0.0, <2.0.0",
                vec![module("project_discovery", ">=0.2.0, <0.3.0", true, &[])],
            ),
        ],
    );
    assert!(negotiate(&r).is_err());
}

#[test]
fn overclaiming_manifest_fails() {
    let r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&[]]),
        vec![activation(
            "a",
            ">=1.0.0, <2.0.0",
            vec![module("project_discovery", ">=0.1.0", true, &["missing"])],
        )],
    );
    assert!(matches!(
        negotiate(&r),
        Err(NegotiationError::RequiredFeatureUnsupported { .. })
    ));
}

#[test]
fn binding_identity_is_checked() {
    let mut a = activation(
        "a",
        ">=1.0.0, <2.0.0",
        vec![module("project_discovery", ">=0.1.0", true, &[])],
    );
    a.slots = vec![SlotRequirement {
        slot: "js".into(),
        declared_plugin: "@test/b".into(),
        read: (true, false),
    }];
    let mut b = activation(
        "b",
        ">=1.0.0, <2.0.0",
        vec![module("project_discovery", ">=0.1.0", true, &[])],
    );
    b.plugin_name = "@test/wrong".into();
    let mut r = request(host(&[("1.0.0", &["0.1.0"])], &[&[]]), vec![a, b]);
    r.bindings = vec![BindingRequirement {
        consumer_activation: "a".into(),
        slot: "js".into(),
        producer_activation: "b".into(),
        producer_name: "@test/wrong".into(),
    }];
    assert!(matches!(
        negotiate(&r),
        Err(NegotiationError::IncompatibleBinding { .. })
    ));
}

#[test]
fn binding_producer_must_select_project_discovery() {
    let mut consumer = activation(
        "a",
        ">=1.0.0, <2.0.0",
        vec![module("project_discovery", ">=0.1.0", true, &[])],
    );
    consumer.slots = vec![SlotRequirement {
        slot: "js".into(),
        declared_plugin: "@test/b".into(),
        read: (true, false),
    }];
    let mut producer = activation("b", ">=1.0.0, <2.0.0", vec![]);
    producer.plugin_name = "@test/b".into();
    let mut r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&[]]),
        vec![consumer, producer],
    );
    r.bindings = vec![BindingRequirement {
        consumer_activation: "a".into(),
        slot: "js".into(),
        producer_activation: "b".into(),
        producer_name: "@test/b".into(),
    }];
    let err = negotiate(&r).unwrap_err();
    assert!(
        matches!(err, NegotiationError::BindingProducerHasNoDiscovery { .. }),
        "{err:?}"
    );
}

#[test]
fn skipped_producer_in_one_feature_set_does_not_abort_others() {
    let mut consumer = activation(
        "a",
        ">=1.0.0, <2.0.0",
        vec![module("project_discovery", ">=0.1.0", true, &[])],
    );
    consumer.slots = vec![SlotRequirement {
        slot: "js".into(),
        declared_plugin: "@test/b".into(),
        read: (true, false),
    }];
    let mut producer = activation(
        "b",
        ">=1.0.0, <2.0.0",
        vec![module("project_discovery", ">=0.1.0", false, &["extra"])],
    );
    producer.plugin_name = "@test/b".into();
    let mut r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&[], &["extra"]]),
        vec![consumer, producer],
    );
    r.bindings = vec![BindingRequirement {
        consumer_activation: "a".into(),
        slot: "js".into(),
        producer_activation: "b".into(),
        producer_name: "@test/b".into(),
    }];
    let session = negotiate(&r).unwrap();
    assert_eq!(session.features, vec!["extra".to_owned()]);
}

#[test]
fn unadvertised_module_name_fails() {
    let r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&[]]),
        vec![activation(
            "a",
            ">=1.0.0, <2.0.0",
            vec![module("project_analysis", ">=0.1.0", true, &[])],
        )],
    );
    assert!(matches!(
        negotiate(&r),
        Err(NegotiationError::RequiredModuleUnsupported { .. })
    ));
}

#[test]
fn all_feature_sets_skipping_the_bound_producer_report_the_binding_error() {
    let mut consumer = activation(
        "a",
        ">=1.0.0, <2.0.0",
        vec![module("project_discovery", ">=0.1.0", true, &[])],
    );
    consumer.slots = vec![SlotRequirement {
        slot: "js".into(),
        declared_plugin: "@test/b".into(),
        read: (true, false),
    }];
    let mut producer = activation(
        "b",
        ">=1.0.0, <2.0.0",
        vec![module("project_discovery", ">=0.1.0", false, &["extra"])],
    );
    producer.plugin_name = "@test/b".into();
    let mut r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&[], &[]]),
        vec![consumer, producer],
    );
    r.bindings = vec![BindingRequirement {
        consumer_activation: "a".into(),
        slot: "js".into(),
        producer_activation: "b".into(),
        producer_name: "@test/b".into(),
    }];
    assert!(matches!(
        negotiate(&r),
        Err(NegotiationError::SkippedProducerStillBound { .. })
    ));
}

#[test]
fn missing_required_feature_names_the_absent_feature() {
    let r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&["a"]]),
        vec![activation(
            "a",
            ">=1.0.0, <2.0.0",
            vec![module("project_discovery", ">=0.1.0", true, &["a", "b"])],
        )],
    );
    match negotiate(&r) {
        Err(NegotiationError::RequiredFeatureUnsupported {
            feature, ..
        }) => {
            assert_eq!(feature, "b");
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn unavailable_feature_combination_is_reported() {
    let r = request(
        host(&[("1.0.0", &["0.1.0"])], &[&["a"], &["b"]]),
        vec![activation(
            "a",
            ">=1.0.0, <2.0.0",
            vec![module("project_discovery", ">=0.1.0", true, &["a", "b"])],
        )],
    );
    match negotiate(&r) {
        Err(NegotiationError::RequiredFeatureCombinationUnsupported {
            requested,
            host_feature_sets,
            ..
        }) => {
            assert_eq!(requested, vec!["a".to_owned(), "b".to_owned()]);
            assert_eq!(
                host_feature_sets,
                vec![vec!["a".to_owned()], vec!["b".to_owned()]]
            );
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

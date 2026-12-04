//! Mock/integration test support.
#![allow(clippy::result_large_err)]
//! Static activation graph tests.

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use omni_plugin_host::{
    ActivationError, ActivationRegistration, build_activation_graph,
};
use serde_json::json;
use support::*;

fn infer_activation(
    name: &str,
    dependencies: serde_json::Value,
) -> ActivationRegistration {
    let module = module(
        &["infer-projects"],
        &["cargo"],
        &[],
        &["package-identity"],
        &[],
        dependencies,
    );
    activation(
        name,
        module,
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    )
}

#[test]
fn canonical_default_binds_and_orders_producer_first() {
    let a = infer_activation(
        "@t/a",
        json!({"b": {"plugin": "@t/b", "read": "all"}}),
    );
    let b = infer_activation("@t/b", json!({}));
    let graph = build_activation_graph(&[a, b]).expect("valid graph");
    assert_eq!(graph.ids(), &["@t/b".to_owned(), "@t/a".to_owned()]);
    let binding = graph.get("@t/a").unwrap().binding("b").expect("binding");
    assert_eq!(binding.producer, "@t/b");
    assert!(binding.read_claims);
    assert!(binding.read_contributions);
}

#[test]
fn explicit_alias_binding_uses_the_effective_id() {
    let a = infer_activation(
        "@t/a",
        json!({"b": {"plugin": "@t/b", "read": {"claims": true}}}),
    )
    .with_dependency_bindings(BTreeMap::from([(
        "b".to_owned(),
        "b-alias".to_owned(),
    )]));
    let b = activation_with_id(
        "@t/b",
        Some("b-alias"),
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    let graph = build_activation_graph(&[a, b]).expect("valid graph");
    assert_eq!(
        graph.get("@t/a").unwrap().binding("b").unwrap().producer,
        "b-alias"
    );
}

#[test]
fn aliased_producers_are_never_guessed_without_an_explicit_binding() {
    let a = infer_activation(
        "@t/a",
        json!({"b": {"plugin": "@t/b", "read": "all"}}),
    );
    let alias = activation_with_id(
        "@t/b",
        Some("b-alias"),
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    let error = match build_activation_graph(&[a, alias]) {
        Ok(_) => panic!("aliased producer was guessed"),
        Err(error) => error,
    };
    assert!(
        matches!(
            error,
            ActivationError::NoDefaultProducer { ref candidates, .. }
                if candidates == &vec!["b-alias".to_owned()]
        ),
        "{error:?}"
    );
}

#[test]
fn canonical_default_wins_over_an_alias() {
    let a = infer_activation(
        "@t/a",
        json!({"b": {"plugin": "@t/b", "read": "all"}}),
    );
    let default = infer_activation("@t/b", json!({}));
    let alias = activation_with_id(
        "@t/b",
        Some("b-alias"),
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    let graph = build_activation_graph(&[a, default, alias]).unwrap();
    assert_eq!(
        graph.get("@t/a").unwrap().binding("b").unwrap().producer,
        "@t/b"
    );
}

#[test]
fn declaration_order_is_retained_separately_from_scheduling_order() {
    let first = infer_activation("@t/a", json!({}));
    let second = infer_activation("@t/b", json!({}));
    let graph = build_activation_graph(&[second, first]).unwrap();
    let declaration: Vec<&str> = graph
        .activation_list()
        .map(|activation| activation.effective_id.as_str())
        .collect();
    assert_eq!(declaration, vec!["@t/b", "@t/a"]);
    assert_eq!(graph.position_in_activation_list("@t/b"), 0);
    assert_eq!(graph.position_in_activation_list("@t/a"), 1);
}

#[test]
fn disabled_entries_are_dropped_before_the_graph() {
    let disabled = infer_activation("@t/a", json!({})).disabled();
    let graph = build_activation_graph(&[disabled]).unwrap();
    assert!(graph.is_empty());
}

#[test]
fn missing_producer_unknown_binding_and_unknown_slot_are_load_errors() {
    let missing = infer_activation(
        "@t/a",
        json!({"b": {"plugin": "@t/missing", "read": "all"}}),
    );
    assert!(matches!(
        build_activation_graph(&[missing]),
        Err(ActivationError::MissingProducer { .. })
    ));

    let unknown = infer_activation(
        "@t/a",
        json!({"b": {"plugin": "@t/b", "read": "all"}}),
    )
    .with_dependency_bindings(BTreeMap::from([(
        "b".to_owned(),
        "nope".to_owned(),
    )]));
    let b = infer_activation("@t/b", json!({}));
    assert!(matches!(
        build_activation_graph(&[unknown, b]),
        Err(ActivationError::UnknownBinding { .. })
    ));

    let bad_slot =
        infer_activation("@t/a", json!({})).with_dependency_bindings(
            BTreeMap::from([("nope".to_owned(), "b".to_owned())]),
        );
    assert!(matches!(
        build_activation_graph(&[bad_slot]),
        Err(ActivationError::UnknownSlot { .. })
    ));
}

#[test]
fn binding_name_mismatch_is_rejected() {
    let a = infer_activation(
        "@t/a",
        json!({"b": {"plugin": "@t/b", "read": "all"}}),
    )
    .with_dependency_bindings(BTreeMap::from([(
        "b".to_owned(),
        "c".to_owned(),
    )]));
    let b = activation_with_id(
        "@t/b",
        Some("b"),
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    let c = activation_with_id(
        "@t/c",
        Some("c"),
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    assert!(matches!(
        build_activation_graph(&[a, b, c]),
        Err(ActivationError::BindingNameMismatch { .. })
    ));
}

#[test]
fn duplicate_effective_id_is_rejected() {
    let a = activation_with_id(
        "@t/a",
        Some("same"),
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    let b = activation_with_id(
        "@t/b",
        Some("same"),
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    assert!(matches!(
        build_activation_graph(&[a, b]),
        Err(ActivationError::DuplicateEffectiveId { .. })
    ));
}

#[test]
fn dependency_cycles_are_rejected() {
    let a = infer_activation(
        "@t/a",
        json!({"b": {"plugin": "@t/b", "read": "all"}}),
    );
    let b = infer_activation(
        "@t/b",
        json!({"a": {"plugin": "@t/a", "read": "all"}}),
    );
    assert!(matches!(
        build_activation_graph(&[a, b]),
        Err(ActivationError::DependencyCycle { .. })
    ));
}

#[test]
fn contribution_grant_requires_a_producing_infer_hook() {
    let consumer = infer_activation(
        "@t/consumer",
        json!({"producer": {"plugin": "@t/producer", "read": {"contributions": true}}}),
    );
    let producer = activation(
        "@t/producer",
        module(&["filter-candidates"], &["cargo"], &[], &[], &[], json!({})),
        Mock::with_filter(Arc::new(keep_all)).handlers(),
    );
    assert!(matches!(
        build_activation_graph(&[consumer, producer]),
        Err(ActivationError::ProducerCannotContribute { .. })
    ));
}

#[test]
fn package_system_ownership_is_checked_at_manifest_load() {
    use omni_plugin_configurations::PluginManifest;
    let value = json!({
        "name": "@t/a",
        "version": "1.0.0",
        "protocol": ">=0.1.0, <0.2.0",
        "runtime": "native",
        "entry": "plugin.wasm",
        "modules": {
            "project_discovery": {
                "api": ">=0.1.0, <0.2.0",
                "hooks": ["infer-projects"],
                "package_systems": {"publishes": ["@t/other:python"]}
            }
        }
    });
    let manifest: PluginManifest = serde_json::from_value(value).unwrap();
    let error = manifest.validate().expect_err("unowned extension");
    assert!(error.to_string().contains("owned by"));
}

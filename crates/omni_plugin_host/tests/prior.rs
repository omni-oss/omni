//! Mock/integration test support.
#![allow(clippy::result_large_err)]
//! Dependency-ordered inference and the prior-contribution view.

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use omni_plugin::{
    LimitId, NeverCancelled, ProducerContribution, ProjectContribution,
};
use omni_plugin_host::{
    ActivationRegistration, AssignedRoot, Assignments, Host, HostRegistry,
    InferenceCacheIdentity, StageError, build_activation_graph, grant_identity,
    materialize_prior_contributions, producer_contribution_identity,
};
use serde_json::json;
use support::*;

fn contribution(name: &str, task: &str) -> ProjectContribution {
    serde_json::from_value(json!({
        "name": name,
        "tasks": {
            task: {"exec": {"kind": "shell", "shell": "echo"}}
        }
    }))
    .expect("valid contribution")
}

fn producer(name: &str) -> ActivationRegistration {
    activation(
        name,
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    )
}

fn consumer(
    name: &str,
    dependencies: serde_json::Value,
) -> ActivationRegistration {
    activation(
        name,
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            dependencies,
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    )
}

#[test]
fn prior_view_is_direct_bound_producers_at_the_same_root() {
    let consumer = consumer(
        "@t/consumer",
        json!({
            "p1": {"plugin": "@t/p1", "read": {"contributions": true}},
            "p2": {"plugin": "@t/p2", "read": {"contributions": true}},
        }),
    );
    let p1 = producer("@t/p1");
    let p2 = producer("@t/p2");
    let p3 = producer("@t/p3");
    let graph = build_activation_graph(&[consumer, p1, p2, p3]).unwrap();
    let consumer = graph.get("@t/consumer").unwrap();
    let target = root("packages/app");
    let mut accepted = BTreeMap::new();
    accepted.insert(
        "@t/p1".to_owned(),
        BTreeMap::from([
            (target.clone(), contribution("one", "build")),
            (root("packages/other"), contribution("other-root", "build")),
        ]),
    );
    accepted.insert(
        "@t/p2".to_owned(),
        BTreeMap::from([(target.clone(), contribution("two", "test"))]),
    );
    accepted.insert(
        "@t/p3".to_owned(),
        BTreeMap::from([(target.clone(), contribution("three", "lint"))]),
    );
    let view = materialize_prior_contributions(
        &graph,
        consumer,
        &target,
        &accepted,
        &BTreeMap::new(),
        &test_limits(),
    )
    .expect("valid prior view");
    assert_eq!(view.len(), 2);
    assert_eq!(view[0].slot, "p1");
    assert_eq!(view[0].activation, "@t/p1");
    assert_eq!(view[1].slot, "p2");
    assert!(
        view.iter()
            .all(|entry| entry.project != contribution("three", "lint")),
        "a non-direct producer is never visible"
    );
}

#[test]
fn declared_contribution_slot_can_be_empty_for_a_declined_root() {
    let consumer = consumer(
        "@t/consumer",
        json!({"p1": {"plugin": "@t/p1", "read": {"contributions": true}}}),
    );
    let p1 = producer("@t/p1");
    let graph = build_activation_graph(&[consumer, p1]).unwrap();
    let consumer = graph.get("@t/consumer").unwrap();
    let target = root("packages/app");
    let declined = BTreeMap::from([(
        "@t/p1".to_owned(),
        BTreeSet::from([target.clone()]),
    )]);
    let view = materialize_prior_contributions(
        &graph,
        consumer,
        &target,
        &BTreeMap::new(),
        &declined,
        &test_limits(),
    )
    .expect("decline is not an error");
    assert!(view.is_empty());
}

#[test]
fn count_and_byte_limits_are_invalid_prior_contribution() {
    let consumer = consumer(
        "@t/consumer",
        json!({
            "p1": {"plugin": "@t/p1", "read": {"contributions": true}},
            "p2": {"plugin": "@t/p2", "read": {"contributions": true}},
        }),
    );
    let p1 = producer("@t/p1");
    let p2 = producer("@t/p2");
    let graph = build_activation_graph(&[consumer, p1, p2]).unwrap();
    let consumer = graph.get("@t/consumer").unwrap();
    let target = root("packages/app");
    let accepted = BTreeMap::from([
        (
            "@t/p1".to_owned(),
            BTreeMap::from([(target.clone(), contribution("one", "build"))]),
        ),
        (
            "@t/p2".to_owned(),
            BTreeMap::from([(target.clone(), contribution("two", "test"))]),
        ),
    ]);

    let mut count_limits = test_limits();
    count_limits
        .set(LimitId::MaxPriorContributionsPerRoot, 1)
        .unwrap();
    assert!(matches!(
        materialize_prior_contributions(
            &graph,
            consumer,
            &target,
            &accepted,
            &BTreeMap::new(),
            &count_limits,
        ),
        Err(StageError::InvalidPriorContribution { .. })
    ));

    let mut byte_limits = test_limits();
    byte_limits
        .set(LimitId::MaxPriorContributionBytes, 8)
        .unwrap();
    assert!(matches!(
        materialize_prior_contributions(
            &graph,
            consumer,
            &target,
            &accepted,
            &BTreeMap::new(),
            &byte_limits,
        ),
        Err(StageError::InvalidPriorContribution { .. })
    ));
}

#[test]
fn invalid_stored_contribution_is_invalid_prior_contribution() {
    let consumer = consumer(
        "@t/consumer",
        json!({"p1": {"plugin": "@t/p1", "read": {"contributions": true}}}),
    );
    let p1 = producer("@t/p1");
    let graph = build_activation_graph(&[consumer, p1]).unwrap();
    let consumer = graph.get("@t/consumer").unwrap();
    let target = root("packages/app");
    let invalid: ProjectContribution =
        serde_json::from_value(json!({"tasks": {"x": {"extends": []}}}))
            .expect("shape decodes before semantic validation");
    let accepted = BTreeMap::from([(
        "@t/p1".to_owned(),
        BTreeMap::from([(target.clone(), invalid)]),
    )]);
    let error = materialize_prior_contributions(
        &graph,
        consumer,
        &target,
        &accepted,
        &BTreeMap::new(),
        &test_limits(),
    )
    .expect_err("invalid producer output is never omitted");
    match error {
        StageError::InvalidPriorContribution {
            slot,
            producer,
            root: error_root,
            ..
        } => {
            assert_eq!(slot, "p1");
            assert_eq!(producer, "@t/p1");
            assert_eq!(error_root, target);
        }
        other => panic!("wrong error: {other:?}"),
    }
}

#[tokio::test]
async fn consumer_receives_the_frozen_producer_view() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_consumer = captured.clone();
    let producer_reg = activation(
        "@t/producer",
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_infer(Arc::new(|req| {
            let results = req
                .roots
                .iter()
                .map(|root| omni_plugin::InferProjectsResult {
                    root: root.root.clone(),
                    outcome: omni_plugin::InferenceOutcome::Accepted {
                        project: Box::new(contribution("shared", "build")),
                    },
                    state: omni_plugin::StateUpdate::Keep {},
                    claims: Vec::new(),
                    notices: Vec::new(),
                })
                .collect();
            Ok(omni_plugin::InferProjectsResponse { results })
        }))
        .handlers(),
    );
    let consumer_reg = activation(
        "@t/consumer",
        module(
            &["infer-projects"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({"producer": {"plugin": "@t/producer", "read": {"contributions": true}}}),
        ),
        Mock::with_infer(Arc::new(move |req| {
            captured_consumer
                .lock()
                .unwrap()
                .push(req.producer_contributions.clone());
            accept_all_empty(req)
        }))
        .handlers(),
    );
    let mut registry = HostRegistry::new();
    registry.extend(vec![producer_reg, consumer_reg]);
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .unwrap();
    let target = root("packages/app");
    let assignments = Assignments::from([
        (
            "@t/producer".to_owned(),
            vec![AssignedRoot {
                root: target.clone(),
                markers: Vec::new(),
            }],
        ),
        (
            "@t/consumer".to_owned(),
            vec![AssignedRoot {
                root: target.clone(),
                markers: Vec::new(),
            }],
        ),
    ]);
    let outcome = host.run_inference_stage(&assignments).await.unwrap();
    assert!(outcome.accepted["@t/consumer"].contains(&target));
    let calls = captured.lock().unwrap();
    let view = &calls[0][&target];
    assert_eq!(view.len(), 1);
    assert_eq!(view[0].slot, "producer");
    assert_eq!(view[0].activation, "@t/producer");
    assert_eq!(view[0].project, contribution("shared", "build"));
}

#[test]
fn grant_set_and_producer_content_are_part_of_cache_identity() {
    let consumer_reg = consumer(
        "@t/consumer",
        json!({"p1": {"plugin": "@t/p1", "read": {"contributions": true}}}),
    );
    let p1 = producer("@t/p1");
    let graph = build_activation_graph(&[consumer_reg, p1]).unwrap();
    let activation = graph.get("@t/consumer").unwrap();
    let grants = grant_identity(&graph, activation);
    let one = ProducerContribution {
        slot: "p1".into(),
        activation: "@t/p1".into(),
        project: contribution("one", "build"),
    };
    let two = ProducerContribution {
        slot: "p1".into(),
        activation: "@t/p1".into(),
        project: contribution("two", "build"),
    };
    let first = InferenceCacheIdentity {
        grants: grants.clone(),
        claim_view: "view-1".into(),
        producer_contributions: producer_contribution_identity(
            std::slice::from_ref(&one),
        ),
    };
    let second = InferenceCacheIdentity {
        grants,
        claim_view: "view-1".into(),
        producer_contributions: producer_contribution_identity(
            std::slice::from_ref(&two),
        ),
    };
    assert_ne!(first.fingerprint(), second.fingerprint());
    assert_eq!(first.fingerprint(), first.fingerprint());
    let ordered = producer_contribution_identity(&[one.clone(), two.clone()]);
    let reordered = producer_contribution_identity(&[two, one]);
    assert_ne!(ordered, reordered, "producer view order is identity");
    let third = InferenceCacheIdentity {
        grants: first.grants.clone(),
        claim_view: "view-2".into(),
        producer_contributions: first.producer_contributions.clone(),
    };
    assert_ne!(first.fingerprint(), third.fingerprint());
}

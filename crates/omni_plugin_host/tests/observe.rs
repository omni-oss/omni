//! Resolution-only participation and observe behavior.

#![allow(clippy::result_large_err)]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;

use omni_plugin::{NeverCancelled, ObserveResponse};
use omni_plugin_host::{
    ActivationRegistration, AssignedRoot, Assignments, Host, HostConfig,
    HostRegistry, StageError,
};
use serde_json::json;
use support::*;

fn registry_host(registrations: Vec<ActivationRegistration>) -> Host {
    host_with(registrations, host_config())
}

fn host_with(
    registrations: Vec<ActivationRegistration>,
    config: HostConfig,
) -> Host {
    let mut registry = HostRegistry::new();
    registry.extend(registrations);
    Host::start(&registry, config, Arc::new(NeverCancelled))
        .expect("host starts")
}

#[tokio::test]
async fn observe_is_read_only_over_frozen_views() {
    let observe = activation(
        "@t/observer",
        module(
            &["observe"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock {
            observe: Some(Arc::new(|_req: &omni_plugin::ObserveRequest| {
                ObserveResponse {
                    notices: vec![notice("observed", "done")],
                    inspection: vec![inspection(
                        "count",
                        omni_plugin::InspectionValue::Int(1),
                    )],
                }
            })),
            ..Mock::default()
        }
        .handlers(),
    );
    let mut host = registry_host(vec![observe]);
    let subjects = BTreeMap::from([(
        "@t/observer".to_owned(),
        root_set(&["packages/app"]),
    )]);
    let outcome = host.run_observe_stage(&subjects).await.unwrap();
    assert_eq!(outcome.notice_count, 1);
    assert_eq!(outcome.inspection_count, 1);
    assert!(host.committed().state.roots.is_empty());
    assert!(host.committed().contributions.is_empty());
    assert!(host.committed().claims.is_empty());
    assert!(host.committed().edges.is_empty());
    assert_eq!(host.committed().notices.len(), 1);
}

#[tokio::test]
async fn resolution_only_participation_never_infers() {
    let mut module = module(
        &["resolve-dependencies"],
        &["cargo"],
        &[],
        &[],
        &[],
        json!({}),
    );
    module["participation"] =
        json!({"mode": "resolution-only", "roots": "all-approved"});
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_handler = seen.clone();
    let registration =
        activation(
            "@t/resolver",
            module,
            Mock {
                resolve: Some(Arc::new(
                    move |req: &omni_plugin::ResolveDependenciesRequest| {
                        seen_handler.lock().unwrap().extend(
                            req.roots.iter().map(|root| root.root.clone()),
                        );
                        omni_plugin::ResolveDependenciesResponse {
                        results: req
                            .roots
                            .iter()
                            .map(|root| omni_plugin::ResolveDependenciesResult {
                                root: root.root.clone(),
                                dependencies: Vec::new(),
                                state: omni_plugin::StateUpdate::Keep {},
                                notices: Vec::new(),
                            })
                            .collect(),
                    }
                    },
                )),
                ..Mock::default()
            }
            .handlers(),
        );
    let mut host = registry_host(vec![registration]);
    let assignments = Assignments::from([(
        "@t/resolver".to_owned(),
        vec![AssignedRoot {
            root: root("packages/app"),
            markers: Vec::new(),
        }],
    )]);
    assert!(matches!(
        host.run_inference_stage(&assignments).await,
        Err(StageError::ResolutionOnlyInference { .. })
    ));
    host.set_explicit_roots(root_set(&["packages/app"]));
    let outcome = host.run_resolution_stage(&assignments).await.unwrap();
    assert_eq!(outcome.notice_count, 0);
    assert_eq!(seen.lock().unwrap().as_slice(), &[root("packages/app")]);
}

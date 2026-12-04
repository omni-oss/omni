//! Mock/integration test support.
#![allow(clippy::result_large_err)]
//! Budgets, split recovery, resolution-only participation and observe.

mod support;

use std::collections::BTreeSet;
use std::sync::Arc;

use omni_plugin::{
    ErrorDetail, ErrorKind, LimitId, LimitScope, LimitUnit, NeverCancelled,
    ObserveResponse, ProjectDiscoveryError,
};
use omni_plugin_host::{
    ActivationRegistration, AssignedRoot, Assignments, Host, HostRegistry,
    StageError,
};
use serde_json::json;
use support::*;

fn registry_host(registrations: Vec<ActivationRegistration>) -> Host {
    let mut registry = HostRegistry::new();
    registry.extend(registrations);
    Host::start(&registry, host_config(), Arc::new(NeverCancelled))
        .expect("host starts")
}

fn transport_overflow() -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind: ErrorKind::LimitExceeded,
        message: "aggregate transport overflow".into(),
        root: None,
        path: None,
        detail: Some(ErrorDetail {
            limit: Some(LimitId::MaxOutputBytes),
            scope: Some(LimitScope::Transport),
            unit: Some(LimitUnit::Bytes),
            configured: Some(10),
            observed: Some(11),
            ..ErrorDetail::default()
        }),
        format: None,
        version: None,
    }
}

fn infer_activation(
    name: &str,
    handler: Arc<InferFn>,
) -> ActivationRegistration {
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
        Mock::with_infer(handler).handlers(),
    )
}

#[tokio::test]
async fn typed_transport_overflow_splits_and_charges_every_attempt() {
    let handler = Arc::new(|req: &omni_plugin::InferProjectsRequest| {
        if req.roots.len() > 1 {
            Err(transport_overflow())
        } else {
            accept_all_empty(req)
        }
    });
    let registration = infer_activation("@t/a", handler);
    let mut host = registry_host(vec![registration]);
    let roots = ["a", "b", "c", "d"];
    let assignments = Assignments::from([(
        "@t/a".to_owned(),
        roots
            .iter()
            .map(|value| AssignedRoot {
                root: root(value),
                markers: Vec::new(),
            })
            .collect(),
    )]);
    let outcome = host
        .run_inference_stage(&assignments)
        .await
        .expect("split succeeds");
    assert_eq!(outcome.accepted["@t/a"].len(), 4);
    // Two 2-root attempts fail, then four 1-root attempts succeed.
    assert_eq!(host.budget().lock().unwrap().attempts(), 6);
}

#[tokio::test]
async fn timeouts_and_traps_are_not_split() {
    for kind in [ErrorKind::Timeout, ErrorKind::Internal] {
        let handler =
            Arc::new(move |req: &omni_plugin::InferProjectsRequest| {
                if req.roots.len() > 1 {
                    Err(error(kind, "terminal"))
                } else {
                    accept_all_empty(req)
                }
            });
        let registration = infer_activation("@t/a", handler);
        let mut host = registry_host(vec![registration]);
        let assignments = Assignments::from([(
            "@t/a".to_owned(),
            ["a", "b"]
                .iter()
                .map(|value| AssignedRoot {
                    root: root(value),
                    markers: Vec::new(),
                })
                .collect(),
        )]);
        let result = host.run_inference_stage(&assignments).await;
        assert!(matches!(result, Err(StageError::Handler { .. })));
        assert_eq!(host.budget().lock().unwrap().attempts(), 1);
    }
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
    let subjects = BTreeSet::from([root("packages/app")]);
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
    let registration =
        activation(
            "@t/resolver",
            module,
            Mock {
                resolve: Some(Arc::new(
                    |req: &omni_plugin::ResolveDependenciesRequest| {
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
    let outcome = host.run_resolution_stage(&assignments).await.unwrap();
    assert_eq!(outcome.notice_count, 0);
}

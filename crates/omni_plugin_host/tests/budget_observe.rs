//! Budgets, split recovery, resolution-only participation and observe.

#![allow(clippy::result_large_err)]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use omni_plugin::{
    ErrorDetail, ErrorKind, LimitId, LimitScope, LimitUnit, NeverCancelled,
    ObserveResponse, ProjectDiscoveryError,
};
use omni_plugin_host::{
    ActivationRegistration, AssignedRoot, Assignments, BudgetConfig, Host,
    HostConfig, HostRegistry, StageError,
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

fn root_assignments(values: &[&str]) -> Assignments {
    Assignments::from([(
        "@t/a".to_owned(),
        values
            .iter()
            .map(|value| AssignedRoot {
                root: root(value),
                markers: Vec::new(),
            })
            .collect(),
    )])
}

fn guest_error(
    kind: ErrorKind,
    limit: LimitId,
    scope: LimitScope,
) -> ProjectDiscoveryError {
    ProjectDiscoveryError {
        kind,
        message: "guest failure".into(),
        root: None,
        path: None,
        detail: (kind == ErrorKind::LimitExceeded).then(|| ErrorDetail {
            limit: Some(limit),
            scope: Some(scope),
            unit: Some(LimitUnit::Bytes),
            configured: Some(10),
            observed: Some(11),
            ..ErrorDetail::default()
        }),
        format: None,
        version: None,
    }
}

#[tokio::test]
async fn host_transport_overflow_splits_and_charges_every_attempt() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_handler = calls.clone();
    let message = "x".repeat(100);
    let registration = infer_activation(
        "@t/a",
        Arc::new(move |req| {
            calls_handler.fetch_add(req.roots.len(), Ordering::SeqCst);
            let results = req
                .roots
                .iter()
                .map(|root| omni_plugin::InferProjectsResult {
                    root: root.root.clone(),
                    outcome: omni_plugin::InferenceOutcome::Accepted {
                        project: Box::new(
                            omni_plugin::ProjectContribution::default(),
                        ),
                    },
                    state: omni_plugin::StateUpdate::Keep {},
                    claims: Vec::new(),
                    notices: vec![notice("bulk", &message)],
                })
                .collect();
            Ok(omni_plugin::InferProjectsResponse { results })
        }),
    );
    let mut config = host_config();
    config.limits.set(LimitId::MaxOutputBytes, 300).unwrap();
    let mut host = host_with(vec![registration], config);
    let outcome = host
        .run_inference_stage(&root_assignments(&["a", "b", "c", "d"]))
        .await
        .expect("split succeeds");
    assert_eq!(outcome.accepted["@t/a"].len(), 4);
    // Two 2-root dispatches each see 2 roots, and the four singleton retries
    // each see 1 root: 8 root invocations, 6 physical attempts.
    assert_eq!(host.budget().lock().unwrap().attempts(), 6);
    assert_eq!(calls.load(Ordering::SeqCst), 8);
}

#[tokio::test]
async fn oversized_singleton_and_max_depth_are_terminal() {
    let registration = infer_activation("@t/a", Arc::new(accept_all_empty));
    let mut singleton_config = host_config();
    singleton_config
        .limits
        .set(LimitId::MaxOutputBytes, 1)
        .unwrap();
    let mut host = host_with(vec![registration.clone()], singleton_config);
    let error = host
        .run_inference_stage(&root_assignments(&["a"]))
        .await
        .expect_err("singleton overflow");
    match error {
        StageError::LimitExceeded {
            split_eligible,
            root,
            ..
        } => {
            assert!(!split_eligible);
            assert_eq!(root, Some(root_of("a")));
        }
        other => panic!("wrong error: {other:?}"),
    }
    assert_eq!(host.budget().lock().unwrap().attempts(), 1);
    assert!(host.committed().state.roots.is_empty());

    let mut depth_config = host_config();
    depth_config
        .limits
        .set(LimitId::MaxOutputBytes, 300)
        .unwrap();
    depth_config.budgets.max_split_depth = 0;
    let message = "x".repeat(100);
    let registration = infer_activation(
        "@t/a",
        Arc::new(move |req| {
            let results = req
                .roots
                .iter()
                .map(|root| omni_plugin::InferProjectsResult {
                    root: root.root.clone(),
                    outcome: omni_plugin::InferenceOutcome::Accepted {
                        project: Box::new(
                            omni_plugin::ProjectContribution::default(),
                        ),
                    },
                    state: omni_plugin::StateUpdate::Keep {},
                    claims: Vec::new(),
                    notices: vec![notice("bulk", &message)],
                })
                .collect();
            Ok(omni_plugin::InferProjectsResponse { results })
        }),
    );
    let mut host = host_with(vec![registration], depth_config);
    assert!(matches!(
        host.run_inference_stage(&root_assignments(&["a", "b"]))
            .await,
        Err(StageError::LimitExceeded {
            split_eligible: false,
            ..
        })
    ));
    assert_eq!(host.budget().lock().unwrap().attempts(), 1);
}

fn root_of(value: &str) -> omni_plugin::ProjectRootId {
    omni_plugin::ProjectRootId::try_from(value.to_owned()).unwrap()
}

#[tokio::test]
async fn guest_limit_errors_and_other_scopes_are_terminal() {
    for (kind, limit, scope) in [
        (
            ErrorKind::LimitExceeded,
            LimitId::MaxOutputBytes,
            LimitScope::Transport,
        ),
        (
            ErrorKind::LimitExceeded,
            LimitId::MaxPageBytes,
            LimitScope::Root,
        ),
        (
            ErrorKind::Timeout,
            LimitId::MaxOutputBytes,
            LimitScope::Transport,
        ),
        (
            ErrorKind::Internal,
            LimitId::MaxOutputBytes,
            LimitScope::Transport,
        ),
    ] {
        let registration = infer_activation(
            "@t/a",
            Arc::new(move |_req| Err(guest_error(kind, limit, scope))),
        );
        let mut host = host_with(vec![registration], host_config());
        assert!(matches!(
            host.run_inference_stage(&root_assignments(&["a", "b"]))
                .await,
            Err(StageError::Handler { .. })
        ));
        assert_eq!(host.budget().lock().unwrap().attempts(), 1);
        assert!(host.committed().state.roots.is_empty());
        assert!(host.committed().claims.is_empty());
    }
}

#[tokio::test]
async fn host_and_plugin_work_budgets_are_enforced() {
    let registration = infer_activation("@t/a", Arc::new(accept_all_empty));
    let mut host_config_value = host_config();
    host_config_value.budgets = BudgetConfig::new(1, 100, 8, 8);
    let mut host = host_with(vec![registration.clone()], host_config_value);
    assert!(matches!(
        host.run_inference_stage(&root_assignments(&["a", "b"]))
            .await,
        Err(StageError::BudgetExhausted { scope: "host", .. })
    ));
    assert!(host.committed().contributions.is_empty());

    let mut host_config_value = host_config();
    host_config_value.budgets = BudgetConfig::new(100, 1, 8, 8);
    let mut host = host_with(vec![registration], host_config_value);
    assert!(matches!(
        host.run_inference_stage(&root_assignments(&["a", "b"]))
            .await,
        Err(StageError::BudgetExhausted {
            scope: "plugin",
            ..
        })
    ));
}

#[tokio::test]
async fn notice_count_is_per_response_not_per_result() {
    let registration = infer_activation(
        "@t/a",
        Arc::new(|req| {
            let results = req
                .roots
                .iter()
                .map(|root| omni_plugin::InferProjectsResult {
                    root: root.root.clone(),
                    outcome: omni_plugin::InferenceOutcome::Accepted {
                        project: Box::new(
                            omni_plugin::ProjectContribution::default(),
                        ),
                    },
                    state: omni_plugin::StateUpdate::Keep {},
                    claims: Vec::new(),
                    notices: vec![notice("one", "x")],
                })
                .collect();
            Ok(omni_plugin::InferProjectsResponse { results })
        }),
    );
    let mut config = host_config();
    config
        .limits
        .set(LimitId::MaxNoticesPerResponse, 1)
        .unwrap();
    let mut host = host_with(vec![registration], config);
    let error = host
        .run_inference_stage(&root_assignments(&["a", "b"]))
        .await
        .expect_err("two results exceed one response-wide notice");
    match error {
        StageError::Output {
            source:
                omni_plugin::OutputError::NoticeCountTooLarge {
                    observed,
                    configured,
                },
            ..
        } => {
            assert_eq!((observed, configured), (2, 1));
        }
        other => panic!("wrong error: {other:?}"),
    }
    assert!(host.committed().notices.is_empty());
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

#[tokio::test]
async fn every_hook_response_is_measured_against_max_output_bytes() {
    let filter = activation(
        "@t/filter",
        module(
            &["filter-candidates"],
            &["cargo"],
            &[],
            &["package-identity"],
            &[],
            json!({}),
        ),
        Mock::with_filter(Arc::new(keep_all)).handlers(),
    );
    let mut config = host_config();
    config.limits.set(LimitId::MaxOutputBytes, 1).unwrap();
    let mut host = host_with(vec![filter], config);
    let assignments = Assignments::from([(
        "@t/filter".to_owned(),
        vec![AssignedRoot {
            root: root("packages/app"),
            markers: Vec::new(),
        }],
    )]);
    assert!(matches!(
        host.run_filter_stage(&assignments).await,
        Err(StageError::LimitExceeded {
            split_eligible: false,
            ..
        })
    ));
    assert!(host.committed().notices.is_empty());
}

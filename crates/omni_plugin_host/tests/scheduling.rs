//! Stage engine: determinism, coverage, rollback and cancellation.

#![allow(clippy::result_large_err)]

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use omni_plugin::{
    ErrorKind, InferProjectsResponse, InferProjectsResult, InferenceOutcome,
    NeverCancelled, ProjectContribution, StateUpdate, StateValue,
};
use omni_plugin_host::{
    ActivationRegistration, AssignedRoot, Assignments, Host, HostRegistry,
    StageError,
};
use serde_json::json;
use support::*;

fn build_host_with_config(
    registrations: Vec<ActivationRegistration>,
    config: omni_plugin_host::HostConfig,
) -> Host {
    let mut registry = HostRegistry::new();
    registry.extend(registrations);
    Host::start(&registry, config, Arc::new(NeverCancelled))
        .expect("host starts")
}

fn build_host(registrations: Vec<ActivationRegistration>) -> Host {
    let mut registry = HostRegistry::new();
    registry.extend(registrations);
    Host::start(&registry, host_config(), Arc::new(NeverCancelled))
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

fn assignments(values: &[(&str, &str)]) -> Assignments {
    let mut assignments: Assignments = BTreeMap::new();
    for (activation, root_value) in values {
        assignments
            .entry((*activation).to_owned())
            .or_default()
            .push(AssignedRoot {
                root: root(root_value),
                markers: vec![path("package.json")],
            });
    }
    assignments
}

#[tokio::test]
async fn shuffled_filter_scheduling_is_identical() {
    let filter = Arc::new(|req: &omni_plugin::FilterCandidatesRequest| {
        let mut results: Vec<_> = req
            .roots
            .iter()
            .rev()
            .map(|root| omni_plugin::FilterCandidatesResult {
                root: root.root.clone(),
                disposition: if root.root.as_str() == "b" {
                    omni_plugin::CandidateDisposition::Declined
                } else {
                    omni_plugin::CandidateDisposition::Kept
                },
                extra_inputs: Vec::new(),
                state: StateUpdate::Keep {},
                notices: Vec::new(),
            })
            .collect();
        results.reverse();
        omni_plugin::FilterCandidatesResponse { results }
    });
    let registration = activation(
        "@t/a",
        module(&["filter-candidates"], &[], &[], &[], &[], json!({})),
        Mock::with_filter(filter).handlers(),
    );

    let mut first = build_host(vec![registration.clone()]);
    let mut second = build_host(vec![registration]);
    let forward = assignments(&[("@t/a", "a"), ("@t/a", "b"), ("@t/a", "c")]);
    let mut reverse = BTreeMap::new();
    for (activation, mut roots) in forward.clone() {
        roots.reverse();
        reverse.insert(activation, roots);
    }
    let a = first
        .run_filter_stage(&forward)
        .await
        .expect("filter stage");
    let b = second
        .run_filter_stage(&reverse)
        .await
        .expect("filter stage");
    assert_eq!(a, b);
    assert!(a.declined["@t/a"].contains(&root("b")));
    assert_eq!(first.committed(), second.committed());
}

#[tokio::test]
async fn inference_atomic_rollback_publishes_nothing() {
    let producer_calls = Arc::new(AtomicUsize::new(0));
    let producer_calls_handler = producer_calls.clone();
    let consumer_calls = Arc::new(AtomicUsize::new(0));
    let consumer_calls_handler = consumer_calls.clone();
    let producer = infer_activation(
        "@t/a",
        Arc::new(move |req| {
            producer_calls_handler.fetch_add(1, Ordering::SeqCst);
            let results = req
                .roots
                .iter()
                .map(|root| InferProjectsResult {
                    root: root.root.clone(),
                    outcome: InferenceOutcome::Accepted {
                        project: Box::new(ProjectContribution::default()),
                    },
                    state: StateUpdate::Replace(StateValue {
                        version: 1,
                        bytes: vec![1, 2, 3],
                    }),
                    claims: vec![identity_claim(
                        core_system("cargo"),
                        "producer",
                        root.root.as_str(),
                    )],
                    notices: vec![notice("producer_notice", "hello")],
                })
                .collect();
            Ok(InferProjectsResponse { results })
        }),
    );
    let consumer = infer_activation(
        "@t/b",
        Arc::new(move |_req| {
            consumer_calls_handler.fetch_add(1, Ordering::SeqCst);
            Err(error(ErrorKind::Internal, "consumer failed"))
        }),
    );
    let mut host = build_host(vec![producer, consumer]);
    let error = host
        .run_inference_stage(&assignments(&[("@t/a", "a"), ("@t/b", "a")]))
        .await
        .expect_err("consumer failure aborts the stage");
    assert_eq!(producer_calls.load(Ordering::SeqCst), 1);
    assert_eq!(consumer_calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        error,
        StageError::Handler {
            ref activation,
            source,
            ..
        } if activation == "@t/b" && source.kind == ErrorKind::Internal
    ));
    assert!(host.committed().state.roots.is_empty());
    assert!(host.committed().contributions.is_empty());
    assert!(host.committed().claims.is_empty());
    assert!(host.committed().notices.is_empty());
    assert!(host.dispositions().accepted.is_empty());
}

fn expect_output_error(
    result: Result<omni_plugin_host::InferenceStageOutcome, StageError>,
    matches: impl Fn(&omni_plugin::OutputError) -> bool,
) {
    match result.expect_err("stage must fail") {
        StageError::Output { source, .. } => assert!(matches(&source)),
        other => panic!("expected output error, got {other:?}"),
    }
}

#[tokio::test]
async fn missing_duplicate_and_unassigned_results_are_rejected() {
    let missing = infer_activation(
        "@t/a",
        Arc::new(|_req| {
            Ok(InferProjectsResponse {
                results: Vec::new(),
            })
        }),
    );
    let mut host = build_host(vec![missing]);
    expect_output_error(
        host.run_inference_stage(&assignments(&[("@t/a", "a")]))
            .await,
        |error| matches!(error, omni_plugin::OutputError::MissingResult { .. }),
    );

    let duplicate = infer_activation(
        "@t/a",
        Arc::new(|req| {
            let root = req.roots[0].root.clone();
            Ok(InferProjectsResponse {
                results: vec![
                    InferProjectsResult {
                        root: root.clone(),
                        outcome: InferenceOutcome::Declined {},
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    },
                    InferProjectsResult {
                        root,
                        outcome: InferenceOutcome::Declined {},
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    },
                ],
            })
        }),
    );
    let mut host = build_host(vec![duplicate]);
    expect_output_error(
        host.run_inference_stage(&assignments(&[("@t/a", "a")]))
            .await,
        |error| {
            matches!(error, omni_plugin::OutputError::DuplicateResult { .. })
        },
    );

    let unassigned = infer_activation(
        "@t/a",
        Arc::new(|req| {
            let mut results: Vec<_> = req
                .roots
                .iter()
                .map(|root| InferProjectsResult {
                    root: root.root.clone(),
                    outcome: InferenceOutcome::Declined {},
                    state: StateUpdate::Keep {},
                    claims: Vec::new(),
                    notices: Vec::new(),
                })
                .collect();
            results.push(InferProjectsResult {
                root: root("other"),
                outcome: InferenceOutcome::Declined {},
                state: StateUpdate::Keep {},
                claims: Vec::new(),
                notices: Vec::new(),
            });
            Ok(InferProjectsResponse { results })
        }),
    );
    let mut host = build_host(vec![unassigned]);
    expect_output_error(
        host.run_inference_stage(&assignments(&[("@t/a", "a")]))
            .await,
        |error| {
            matches!(error, omni_plugin::OutputError::UnassignedResult { .. })
        },
    );
}

#[tokio::test]
async fn cancellation_commits_nothing_and_a_later_run_does_not_duplicate_notices()
 {
    let handler = Arc::new(|req: &omni_plugin::InferProjectsRequest| {
        let results = req
            .roots
            .iter()
            .map(|root| InferProjectsResult {
                root: root.root.clone(),
                outcome: InferenceOutcome::Accepted {
                    project: Box::new(ProjectContribution::default()),
                },
                state: StateUpdate::Keep {},
                claims: Vec::new(),
                notices: vec![notice("once", "one notice")],
            })
            .collect();
        Ok(InferProjectsResponse { results })
    });
    let registration = infer_activation("@t/a", handler);
    let mut registry = HostRegistry::new();
    registry.extend(vec![registration.clone()]);
    let cancellation = Arc::new(ToggleCancellation::new(true));
    let mut host = Host::start(&registry, host_config(), cancellation)
        .expect("host starts");
    assert!(matches!(
        host.run_inference_stage(&assignments(&[("@t/a", "a")]))
            .await,
        Err(StageError::Cancelled)
    ));
    assert!(host.committed().state.roots.is_empty());
    assert!(host.committed().notices.is_empty());

    let mut registry = HostRegistry::new();
    registry.extend(vec![registration]);
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("host starts");
    host.run_inference_stage(&assignments(&[("@t/a", "a")]))
        .await
        .expect("later run");
    assert_eq!(host.committed().notices.len(), 1);
}

#[tokio::test]
async fn no_enabled_plugin_does_no_work() {
    let registry = HostRegistry::new();
    let mut host =
        Host::start(&registry, host_config(), Arc::new(NeverCancelled))
            .expect("idle host");
    assert!(host.is_idle());
    let assignments = assignments(&[("@t/a", "a")]);
    assert_eq!(
        host.run_filter_stage(&assignments).await.unwrap(),
        Default::default()
    );
    assert_eq!(
        host.run_inference_stage(&assignments).await.unwrap(),
        Default::default()
    );
    assert_eq!(host.metrics().graph_builds, 0);
    assert_eq!(host.metrics().negotiations, 0);
    assert_eq!(host.metrics().dispatches, 0);
    assert!(host.committed().state.roots.is_empty());
}

#[tokio::test]
async fn declined_root_claims_are_published_and_package_gates_apply() {
    let declined_claim = infer_activation(
        "@t/a",
        Arc::new(|req| {
            let results = req
                .roots
                .iter()
                .map(|root| InferProjectsResult {
                    root: root.root.clone(),
                    outcome: InferenceOutcome::Declined {},
                    state: StateUpdate::Keep {},
                    claims: vec![identity_claim(
                        core_system("cargo"),
                        "aggregate",
                        root.root.as_str(),
                    )],
                    notices: Vec::new(),
                })
                .collect();
            Ok(InferProjectsResponse { results })
        }),
    );
    let mut host = build_host(vec![declined_claim]);
    let outcome = host
        .run_inference_stage(&assignments(&[("@t/a", "a")]))
        .await
        .unwrap();
    assert!(outcome.declined["@t/a"].contains(&root("a")));
    assert_eq!(host.committed().claims.len(), 1);
    assert!(host.committed().contributions.is_empty());

    let invalid_system = infer_activation(
        "@t/a",
        Arc::new(|req| {
            let results = req
                .roots
                .iter()
                .map(|root| InferProjectsResult {
                    root: root.root.clone(),
                    outcome: InferenceOutcome::Accepted {
                        project: Box::new(ProjectContribution::default()),
                    },
                    state: StateUpdate::Keep {},
                    claims: vec![identity_claim(
                        core_system("npm"),
                        "not-published",
                        root.root.as_str(),
                    )],
                    notices: Vec::new(),
                })
                .collect();
            Ok(InferProjectsResponse { results })
        }),
    );
    let mut host = build_host(vec![invalid_system]);
    assert!(matches!(
        host.run_inference_stage(&assignments(&[("@t/a", "a")]))
            .await,
        Err(StageError::InvalidOutput { .. })
    ));
    assert!(host.committed().claims.is_empty());

    let invalid_kind = infer_activation(
        "@t/a",
        Arc::new(|req| {
            let results = req
                .roots
                .iter()
                .map(|root| InferProjectsResult {
                    root: root.root.clone(),
                    outcome: InferenceOutcome::Accepted {
                        project: Box::new(ProjectContribution::default()),
                    },
                    state: StateUpdate::Keep {},
                    claims: vec![omni_plugin::Claim::WorkspaceMembership {
                        package_system: core_system("cargo"),
                        workspace_root: path("."),
                        member_root: path(root.root.as_str()),
                    }],
                    notices: Vec::new(),
                })
                .collect();
            Ok(InferProjectsResponse { results })
        }),
    );
    let mut host = build_host(vec![invalid_kind]);
    assert!(matches!(
        host.run_inference_stage(&assignments(&[("@t/a", "a")]))
            .await,
        Err(StageError::InvalidOutput { .. })
    ));
}

#[tokio::test]
async fn shuffled_inference_scheduling_is_identical() {
    let handler = Arc::new(|req: &omni_plugin::InferProjectsRequest| {
        let results = req
            .roots
            .iter()
            .rev()
            .map(|root| {
                if root.root.as_str() == "b" {
                    InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Declined {},
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    }
                } else {
                    InferProjectsResult {
                        root: root.root.clone(),
                        outcome: InferenceOutcome::Accepted {
                            project: Box::new(ProjectContribution::default()),
                        },
                        state: StateUpdate::Keep {},
                        claims: Vec::new(),
                        notices: Vec::new(),
                    }
                }
            })
            .collect();
        Ok(InferProjectsResponse { results })
    });
    let registration = infer_activation("@t/a", handler);
    let mut first = build_host(vec![registration.clone()]);
    let mut second = build_host(vec![registration]);
    let forward = Assignments::from([(
        "@t/a".to_owned(),
        vec![
            AssignedRoot {
                root: root("a"),
                markers: Vec::new(),
            },
            AssignedRoot {
                root: root("b"),
                markers: Vec::new(),
            },
        ],
    )]);
    let reverse = Assignments::from([(
        "@t/a".to_owned(),
        vec![
            AssignedRoot {
                root: root("b"),
                markers: Vec::new(),
            },
            AssignedRoot {
                root: root("a"),
                markers: Vec::new(),
            },
        ],
    )]);
    let a = first.run_inference_stage(&forward).await.unwrap();
    let b = second.run_inference_stage(&reverse).await.unwrap();
    assert_eq!(a, b);
    assert!(a.accepted["@t/a"].contains(&root("a")));
    assert!(a.declined["@t/a"].contains(&root("b")));
    assert_eq!(first.committed(), second.committed());
}

#[tokio::test]
async fn inference_stage_runs_once_per_pass() {
    let registration = infer_activation("@t/a", Arc::new(accept_all_empty));
    let mut host = build_host(vec![registration]);
    host.run_inference_stage(&assignments(&[("@t/a", "a")]))
        .await
        .expect("first run");
    assert!(matches!(
        host.run_inference_stage(&assignments(&[("@t/a", "b")]))
            .await,
        Err(StageError::InvalidParticipation { .. })
    ));
    assert!(host.committed().contributions.contains_key(&root("a")));
    assert!(!host.committed().contributions.contains_key(&root("b")));
}

#[tokio::test]
async fn filter_validates_batches_in_stream_order_and_aborts() {
    let filter = Arc::new(|req: &omni_plugin::FilterCandidatesRequest| {
        let results = req
            .roots
            .iter()
            .map(|root| {
                if root.root.as_str() == "a" {
                    omni_plugin::FilterCandidatesResult {
                        root: support::root("unassigned"),
                        disposition: omni_plugin::CandidateDisposition::Kept,
                        extra_inputs: Vec::new(),
                        state: StateUpdate::Keep {},
                        notices: Vec::new(),
                    }
                } else {
                    omni_plugin::FilterCandidatesResult {
                        root: root.root.clone(),
                        disposition: omni_plugin::CandidateDisposition::Kept,
                        extra_inputs: Vec::new(),
                        state: StateUpdate::Keep {},
                        notices: Vec::new(),
                    }
                }
            })
            .collect();
        omni_plugin::FilterCandidatesResponse { results }
    });
    let registration = activation(
        "@t/filter",
        module(&["filter-candidates"], &[], &[], &[], &[], json!({})),
        Mock::with_filter(filter).handlers(),
    );
    let mut config = host_config();
    config.batches.max_roots = 1;
    let mut host = build_host_with_config(vec![registration], config);
    let error = host
        .run_filter_stage(&assignments(&[
            ("@t/filter", "a"),
            ("@t/filter", "b"),
        ]))
        .await
        .expect_err("first batch has invalid coverage");
    assert!(matches!(
        error,
        StageError::Output {
            source: omni_plugin::OutputError::UnassignedResult { .. },
            ..
        }
    ));
    assert!(host.committed().notices.is_empty());
}

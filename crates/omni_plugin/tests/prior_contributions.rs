//! Prior-contribution view and `invalid_prior_contribution` contract tests.

use std::collections::BTreeMap;

use omni_plugin::*;
use serde_json::Value;

const ENVELOPE: &str = r#"{
    "protocol": "0.1.0",
    "module": {"name": "project_discovery", "api": "0.1.0"},
    "hook": "infer-projects",
    "invocation_id": "i",
    "options": {},
    "negotiated_features": [],
    "limits": {}
}"#;

fn request(value: Value) -> InferProjectsRequest {
    serde_json::from_value(value).expect("valid infer-projects request")
}

fn base_request() -> Value {
    serde_json::json!({
        "envelope": serde_json::from_str::<Value>(ENVELOPE).unwrap(),
        "roots": [{"root": "packages/app"}],
    })
}

const FULL_REQUEST: &str = r#"{
    "envelope": {
        "protocol": "0.1.0",
        "module": {"name": "project_discovery", "api": "0.1.0"},
        "hook": "infer-projects",
        "invocation_id": "i",
        "options": {},
        "negotiated_features": [],
        "limits": {}
    },
    "roots": [{"root": "packages/app"}],
    "dependency_handles": {"javascript": "handle-a", "cargo": "handle-b"},
    "producer_contributions": {
        "packages/app": [
            {
                "slot": "javascript",
                "activation": "frontend-a",
                "project": {
                    "name": "shared",
                    "tasks": {
                        "build:frontend": {
                            "exec": {"kind": "argv", "argv": [{"literal": "pnpm"}]}
                        }
                    }
                }
            }
        ]
    }
}"#;

#[test]
fn request_round_trips_with_handles_and_producer_contributions() {
    let parsed: InferProjectsRequest =
        serde_json::from_str(FULL_REQUEST).unwrap();
    assert_eq!(parsed.dependency_handles["javascript"].as_str(), "handle-a");
    let root = ProjectRootId::try_from("packages/app".to_owned()).unwrap();
    let contributions = &parsed.producer_contributions[&root];
    assert_eq!(contributions.len(), 1);
    assert_eq!(contributions[0].slot, "javascript");
    assert_eq!(contributions[0].activation, "frontend-a");

    let encoded = serde_json::to_string(&parsed).unwrap();
    let reparsed: InferProjectsRequest =
        serde_json::from_str(&encoded).unwrap();
    assert_eq!(parsed, reparsed);
}

#[test]
fn absent_views_default_to_empty() {
    let parsed = request(base_request());
    assert!(parsed.dependency_handles.is_empty());
    assert!(
        parsed.producer_contributions.is_empty(),
        "no slot grants contributions"
    );

    let encoded = serde_json::to_value(&parsed).unwrap();
    assert_eq!(encoded["dependency_handles"], serde_json::json!({}));
    assert_eq!(encoded["producer_contributions"], serde_json::json!({}));
}

#[test]
fn duplicate_dynamic_keys_are_rejected() {
    let duplicate_handles = FULL_REQUEST.replace(
        r#""dependency_handles": {"javascript": "handle-a", "cargo": "handle-b"}"#,
        r#""dependency_handles": {"javascript": "handle-a", "javascript": "handle-b"}"#,
    );
    assert!(
        serde_json::from_str::<InferProjectsRequest>(&duplicate_handles)
            .is_err()
    );

    let duplicate_roots = FULL_REQUEST.replace(
        r#""packages/app": ["#,
        r#""packages/app": [], "packages/app": ["#,
    );
    assert!(
        serde_json::from_str::<InferProjectsRequest>(&duplicate_roots).is_err()
    );
}

#[test]
fn unknown_fields_are_rejected() {
    let mut value = base_request();
    value["unknown"] = Value::Bool(true);
    assert!(serde_json::from_value::<InferProjectsRequest>(value).is_err());

    let mut contribution = serde_json::json!({
        "slot": "javascript",
        "activation": "frontend-a",
        "project": {},
        "extra": true,
    });
    contribution["unknown"] = Value::Bool(true);
    assert!(
        serde_json::from_value::<ProducerContribution>(contribution).is_err()
    );
}

#[test]
fn producer_contribution_round_trips_with_local_task_names() {
    let value = serde_json::json!({
        "slot": "javascript",
        "activation": "frontend-a",
        "project": {
            "tasks": {
                "build:frontend": {
                    "exec": {"kind": "shell", "shell": "pnpm run build"}
                },
                "test": {}
            }
        }
    });
    let producer: ProducerContribution = serde_json::from_value(value).unwrap();
    let tasks = producer.project.tasks.as_value().unwrap().as_ref().unwrap();
    assert!(
        tasks.contains_key(&LocalTaskName::parse("build:frontend").unwrap())
    );
    assert!(tasks.contains_key(&LocalTaskName::parse("test").unwrap()));

    let encoded = serde_json::to_string(&producer).unwrap();
    let reparsed: ProducerContribution =
        serde_json::from_str(&encoded).unwrap();
    assert_eq!(producer, reparsed);

    // A project contribution in the view is still the canonical closed record.
    let malformed = serde_json::json!({
        "slot": "javascript",
        "activation": "frontend-a",
        "project": {"append": []},
    });
    assert!(serde_json::from_value::<ProducerContribution>(malformed).is_err());
}

#[test]
fn dependency_handle_keeps_the_newtype_behavior() {
    let handle = DependencyHandle::new("handle-a");
    assert_eq!(handle.as_str(), "handle-a");
    assert_eq!(handle.to_string(), "handle-a");
    assert_eq!(handle, DependencyHandle::from("handle-a".to_owned()));
}

#[test]
fn invalid_prior_contribution_is_host_origin_and_serializes_snake_case() {
    let error = ProjectDiscoveryError {
        kind: ErrorKind::InvalidPriorContribution,
        message: "producer contribution is invalid".into(),
        root: None,
        path: None,
        detail: None,
        format: None,
        version: None,
    };
    let encoded = serde_json::to_value(&error).unwrap();
    assert_eq!(encoded["kind"], "invalid_prior_contribution");
    assert!(error.kind.is_host_origin());
    assert!(!error.kind.is_plugin_origin());
    assert_eq!(
        error.validate_guest(&[], &Limits::new()),
        Err(ErrorValidation::GuestKindIsHostOrigin(
            ErrorKind::InvalidPriorContribution
        ))
    );
    assert!(error.validate_host(&Limits::new()).is_ok());
}

#[test]
fn prior_contribution_limits_have_documented_scope_and_unit() {
    assert_eq!(
        LimitId::MaxPriorContributionsPerRoot.scope(),
        LimitScope::Root
    );
    assert_eq!(
        LimitId::MaxPriorContributionsPerRoot.unit(),
        LimitUnit::Count
    );
    assert_eq!(LimitId::MaxPriorContributionBytes.scope(), LimitScope::Root);
    assert_eq!(LimitId::MaxPriorContributionBytes.unit(), LimitUnit::Bytes);
    assert_eq!(
        LimitId::MaxPriorContributionsPerRoot.as_str(),
        "max_prior_contributions_per_root"
    );

    let mut limits = Limits::new();
    limits
        .set(LimitId::MaxPriorContributionsPerRoot, 2)
        .unwrap();
    limits
        .set(LimitId::MaxPriorContributionBytes, 4096)
        .unwrap();
    assert_eq!(limits.require(LimitId::MaxPriorContributionsPerRoot), Ok(2));
    assert_eq!(limits.require(LimitId::MaxPriorContributionBytes), Ok(4096));

    let detail = LimitViolation {
        limit: LimitId::MaxPriorContributionBytes,
        configured: 4096,
        observed: 4097,
    }
    .to_error_detail();
    assert_eq!(detail.limit, LimitId::MaxPriorContributionBytes);
    assert_eq!(detail.scope, LimitScope::Root);
    assert_eq!(detail.unit, LimitUnit::Bytes);
    assert_eq!(detail.configured, 4096);
    assert_eq!(detail.observed, 4097);
}

#[test]
fn dependency_handles_and_contributions_stay_typed_maps() {
    let mut handles = BTreeMap::new();
    handles.insert("a".to_owned(), DependencyHandle::new("h"));
    let mut contributions = BTreeMap::new();
    contributions.insert(
        ProjectRootId::try_from("packages/app".to_owned()).unwrap(),
        Vec::<ProducerContribution>::new(),
    );
    let parsed = request({
        let mut value = base_request();
        value["dependency_handles"] = serde_json::json!({"a": "h"});
        value["producer_contributions"] = serde_json::json!({
            "packages/app": []
        });
        value
    });
    assert_eq!(parsed.dependency_handles, handles);
    assert_eq!(parsed.producer_contributions, contributions);
}

//! Claim/query authorization, filtering, paging and cursor validity.

#![allow(clippy::result_large_err)]

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use omni_plugin::{
    Claim, ClaimQuery, ClaimScope, ErrorKind, PackageIdentitySelector, Page,
    ProjectRootId, PublisherView, QueryErrorKind, QueryStage, RawClaimRow,
};
use omni_plugin_host::{
    ActivationRegistration, ClaimStage, add_row_subjects,
    build_activation_graph, build_authorization, parse_claim_query,
};
use serde_json::json;
use support::*;

fn producer(name: &str, system: &str) -> ActivationRegistration {
    activation(
        name,
        module(
            &["infer-projects"],
            &[system],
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
            &["cargo", "npm"],
            &["package-identity"],
            &["package-identity"],
            dependencies,
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    )
}

struct Fixture {
    stage: ClaimStage,
}

fn fixture() -> Fixture {
    let consumer = consumer(
        "@t/consumer",
        json!({
            "cargo_slot": {"plugin": "@t/p1", "read": {"claims": true}},
            "npm_slot": {"plugin": "@t/p2", "read": {"claims": true}},
            "contrib_slot": {"plugin": "@t/p3", "read": {"contributions": true}},
        }),
    );
    let p1 = producer("@t/p1", "cargo");
    let p2 = producer("@t/p2", "npm");
    let p3 = producer("@t/p3", "cargo");
    let graph = build_activation_graph(&[consumer, p1, p2, p3]).unwrap();
    let consumer = graph.get("@t/consumer").unwrap();
    let target = root("packages/app");
    let assigned: BTreeMap<String, BTreeSet<ProjectRootId>> = [
        ("@t/consumer".to_owned(), BTreeSet::from([target.clone()])),
        ("@t/p1".to_owned(), BTreeSet::from([target.clone()])),
        ("@t/p2".to_owned(), BTreeSet::from([target.clone()])),
        ("@t/p3".to_owned(), BTreeSet::from([target.clone()])),
    ]
    .into_iter()
    .collect();
    let mut auth = build_authorization(&graph, consumer, &assigned);
    let bindings = BTreeMap::from([
        ("cargo_slot".to_owned(), "@t/p1".to_owned()),
        ("npm_slot".to_owned(), "@t/p2".to_owned()),
    ]);
    let rows = vec![
        raw(
            "@t/consumer",
            identity_claim(core_system("cargo"), "self-pkg", "packages/app"),
        ),
        raw(
            "@t/p1",
            identity_claim(core_system("cargo"), "cargo-pkg", "packages/app"),
        ),
        raw(
            "@t/p2",
            identity_claim(core_system("npm"), "npm-pkg", "packages/app"),
        ),
        raw(
            "@t/p3",
            identity_claim(
                core_system("cargo"),
                "contrib-cargo",
                "packages/app",
            ),
        ),
    ];
    add_row_subjects(&mut auth, "@t/consumer", &bindings, &rows);
    let stage = ClaimStage::new(
        "@t/consumer".into(),
        QueryStage::Inference,
        semver::Version::new(0, 1, 0),
        "snap-1".into(),
        "grants-1".into(),
        bindings,
        auth,
        rows,
        test_limits(),
    );
    Fixture { stage }
}

fn raw(activation: &str, claim: Claim) -> RawClaimRow {
    RawClaimRow {
        publisher_activation: activation.into(),
        publisher_root: root("packages/app"),
        claim,
    }
}

fn identity_query(
    scope: ClaimScope,
    system: Option<&str>,
    limit: u16,
) -> ClaimQuery {
    ClaimQuery::PackageIdentity {
        scope,
        filter: PackageIdentitySelector {
            package_system: system.map(core_system),
            ..PackageIdentitySelector::default()
        },
        page: Page {
            limit,
            cursor: None,
        },
    }
}

fn names(
    stage: &ClaimStage,
    query: ClaimQuery,
) -> Result<Vec<String>, omni_plugin::QueryError> {
    let response = stage.query(omni_plugin::ClaimQueryRequest {
        queries: vec![query],
    })?;
    Ok(response.results[0]
        .items
        .iter()
        .map(|row| match &row.claim {
            Claim::PackageIdentity { name, .. } => name.clone(),
            _ => unreachable!(),
        })
        .collect())
}

#[test]
fn self_and_slot_views_are_authorized_per_pair() {
    let fixture = fixture();
    let stage = &fixture.stage;

    assert_eq!(
        names(
            stage,
            identity_query(ClaimScope::SelfView {}, Some("cargo"), 10)
        )
        .unwrap(),
        vec!["self-pkg"]
    );
    let error = names(
        stage,
        identity_query(ClaimScope::SelfView {}, Some("npm"), 10),
    )
    .unwrap_err();
    assert_eq!(error.kind, QueryErrorKind::ClaimAccessDenied);

    let cargo_slot = ClaimScope::Slot {
        slot: "cargo_slot".into(),
    };
    assert_eq!(
        names(stage, identity_query(cargo_slot.clone(), Some("cargo"), 10))
            .unwrap(),
        vec!["cargo-pkg"]
    );
    assert_eq!(
        names(stage, identity_query(cargo_slot, Some("npm"), 10))
            .unwrap_err()
            .kind,
        QueryErrorKind::ClaimAccessDenied
    );

    let npm_slot = ClaimScope::Slot {
        slot: "npm_slot".into(),
    };
    assert_eq!(
        names(stage, identity_query(npm_slot, Some("npm"), 10)).unwrap(),
        vec!["npm-pkg"]
    );
}

#[test]
fn contribution_only_and_false_slots_read_no_claims() {
    let fixture = fixture();
    let stage = &fixture.stage;
    let contribution_slot = ClaimScope::Slot {
        slot: "contrib_slot".into(),
    };
    assert_eq!(
        names(stage, identity_query(contribution_slot, None, 10))
            .unwrap_err()
            .kind,
        QueryErrorKind::ClaimAccessDenied
    );
    let unbound = ClaimScope::Slot {
        slot: "unbound".into(),
    };
    assert_eq!(
        names(stage, identity_query(unbound, None, 10))
            .unwrap_err()
            .kind,
        QueryErrorKind::ClaimAccessDenied
    );
}

#[test]
fn all_is_the_union_filtered_by_each_rows_own_view() {
    let fixture = fixture();
    let stage = &fixture.stage;
    let all =
        names(stage, identity_query(ClaimScope::All {}, None, 10)).unwrap();
    assert!(all.contains(&"self-pkg".to_owned()));
    assert!(all.contains(&"cargo-pkg".to_owned()));
    assert!(all.contains(&"npm-pkg".to_owned()));
    assert!(
        !all.contains(&"contrib-cargo".to_owned()),
        "a contribution-only slot contributes no claim view"
    );

    let cargo =
        names(stage, identity_query(ClaimScope::All {}, Some("cargo"), 10))
            .unwrap();
    assert!(cargo.contains(&"self-pkg".to_owned()));
    assert!(cargo.contains(&"cargo-pkg".to_owned()));
    assert!(!cargo.contains(&"npm-pkg".to_owned()));
}

#[test]
fn all_without_a_type_authorized_package_system_pair_is_denied() {
    let consumer = activation(
        "@t/empty",
        module(
            &["infer-projects"],
            &[],
            &["cargo"],
            &["package-identity"],
            &["package-identity"],
            json!({"npm_producer": {"plugin": "@t/p4", "read": {"claims": true}}}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    let p4 = producer("@t/p4", "npm");
    let graph = build_activation_graph(&[consumer, p4]).unwrap();
    let consumer = graph.get("@t/empty").unwrap();
    let target = root("packages/app");
    let assigned: BTreeMap<String, BTreeSet<ProjectRootId>> = [
        ("@t/empty".to_owned(), BTreeSet::from([target.clone()])),
        ("@t/p4".to_owned(), BTreeSet::from([target.clone()])),
    ]
    .into_iter()
    .collect();
    let auth = build_authorization(&graph, consumer, &assigned);
    assert!(auth.authorized_views.is_empty());
    let stage = ClaimStage::new(
        "@t/empty".into(),
        QueryStage::Inference,
        semver::Version::new(0, 1, 0),
        "s".into(),
        "g".into(),
        BTreeMap::from([("npm_producer".to_owned(), "@t/p4".to_owned())]),
        auth,
        vec![raw(
            "@t/p4",
            identity_claim(core_system("npm"), "npm-pkg", "packages/app"),
        )],
        test_limits(),
    );
    assert_eq!(
        names(&stage, identity_query(ClaimScope::All {}, None, 10))
            .unwrap_err()
            .kind,
        QueryErrorKind::ClaimAccessDenied
    );
}

#[test]
fn malformed_and_unknown_systems_are_invalid_query() {
    for value in [
        json!({"type": "package-identity", "where": {"package_system": "python"}, "page": {"limit": 10}}),
        json!({"type": "package-identity", "where": {"package_system": "@acme//python"}, "page": {"limit": 10}}),
    ] {
        assert_eq!(
            parse_claim_query(value).unwrap_err().kind,
            QueryErrorKind::InvalidQuery
        );
    }
}

#[test]
fn empty_success_and_page_limits_are_distinct() {
    let fixture = fixture();
    let stage = &fixture.stage;

    let mut empty = identity_query(ClaimScope::All {}, None, 10);
    if let ClaimQuery::PackageIdentity { filter, .. } = &mut empty {
        filter.name = Some("missing".into());
    }
    let response = stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![empty],
        })
        .unwrap();
    assert!(response.results[0].items.is_empty());

    let over_limit = identity_query(ClaimScope::All {}, None, 1000);
    assert_eq!(
        stage
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![over_limit],
            })
            .unwrap_err()
            .kind,
        QueryErrorKind::InvalidQuery
    );

    let too_many = omni_plugin::ClaimQueryRequest {
        queries: (0..17)
            .map(|_| identity_query(ClaimScope::All {}, None, 1))
            .collect(),
    };
    assert_eq!(
        stage.query(too_many).unwrap_err().kind,
        QueryErrorKind::LimitExceeded
    );

    let mut small = stage.clone();
    small
        .limits
        .set(omni_plugin::LimitId::MaxPageBytes, 1)
        .unwrap();
    assert_eq!(
        small
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![identity_query(ClaimScope::All {}, None, 10)],
            })
            .unwrap_err()
            .kind,
        QueryErrorKind::LimitExceeded
    );
}

#[test]
fn slot_kinds_must_be_published_by_the_producer() {
    let consumer = activation(
        "@t/kinds",
        module(
            &["infer-projects"],
            &["cargo"],
            &["cargo"],
            &["package-identity"],
            &["workspace-membership"],
            json!({"p": {"plugin": "@t/p5", "read": {"claims": true}}}),
        ),
        Mock::with_infer(Arc::new(accept_all_empty)).handlers(),
    );
    let p5 = producer("@t/p5", "cargo");
    let graph = build_activation_graph(&[consumer, p5]).unwrap();
    let consumer = graph.get("@t/kinds").unwrap();
    let target = root("packages/app");
    let assigned: BTreeMap<String, BTreeSet<ProjectRootId>> = [
        ("@t/kinds".to_owned(), BTreeSet::from([target.clone()])),
        ("@t/p5".to_owned(), BTreeSet::from([target.clone()])),
    ]
    .into_iter()
    .collect();
    let auth = build_authorization(&graph, consumer, &assigned);
    let stage = ClaimStage::new(
        "@t/kinds".into(),
        QueryStage::Inference,
        semver::Version::new(0, 1, 0),
        "s".into(),
        "g".into(),
        BTreeMap::from([("p".to_owned(), "@t/p5".to_owned())]),
        auth,
        Vec::new(),
        test_limits(),
    );
    let query = ClaimQuery::WorkspaceMembership {
        scope: ClaimScope::All {},
        filter: omni_plugin::WorkspaceMembershipSelector::default(),
        page: Page {
            limit: 1,
            cursor: None,
        },
    };
    assert_eq!(
        stage
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![query],
            })
            .unwrap_err()
            .kind,
        QueryErrorKind::ClaimAccessDenied
    );
}

#[test]
fn paging_is_scoped_and_bounded() {
    let fixture = fixture();
    let stage = &fixture.stage;
    let response = stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![identity_query(ClaimScope::All {}, None, 2)],
        })
        .unwrap();
    let page = &response.results[0];
    assert_eq!(page.items.len(), 2);
    let cursor = page.next.clone().expect("next page");
    let mut second = identity_query(ClaimScope::All {}, None, 2);
    if let ClaimQuery::PackageIdentity { page, .. } = &mut second {
        page.cursor = Some(cursor.clone());
    }
    let response = stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![second],
        })
        .unwrap();
    assert!(!response.results[0].items.is_empty());
    assert!(response.results[0].next.is_none());

    // A changed snapshot invalidates the cursor.
    let mut changed = stage.clone();
    changed.snapshot_id = "snap-2".into();
    let mut stale = identity_query(ClaimScope::All {}, None, 2);
    if let ClaimQuery::PackageIdentity { page, .. } = &mut stale {
        page.cursor = Some(cursor);
    }
    assert_eq!(
        changed
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![stale],
            })
            .unwrap_err()
            .kind,
        QueryErrorKind::InvalidCursor
    );
}

#[test]
fn all_renders_each_row_through_its_own_view() {
    let fixture = fixture();
    let response = fixture
        .stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![identity_query(
                ClaimScope::All {},
                Some("cargo"),
                10,
            )],
        })
        .unwrap();
    let views: Vec<&PublisherView> = response.results[0]
        .items
        .iter()
        .map(|row| &row.publisher.view)
        .collect();
    assert!(
        views
            .iter()
            .any(|view| matches!(view, PublisherView::SelfView {}))
    );
    assert!(views.iter().any(|view| matches!(view, PublisherView::Slot { slot } if slot == "cargo_slot")));
}

#[test]
fn snapshot_fingerprint_is_a_fixed_size_digest() {
    let fixture = fixture();
    let digest = ClaimStage::snapshot_fingerprint(&fixture.stage.rows);
    assert_eq!(digest.len(), 64);
    assert!(digest.chars().all(|ch| ch.is_ascii_hexdigit()));
    let other = ClaimStage::new(
        "@t/other".into(),
        QueryStage::Inference,
        semver::Version::new(0, 1, 0),
        "s".into(),
        "g".into(),
        BTreeMap::new(),
        omni_plugin::ClaimQueryAuthorization::default(),
        Vec::new(),
        test_limits(),
    );
    assert_ne!(digest, ClaimStage::snapshot_fingerprint(&other.rows));
}

#[test]
fn cursors_are_scoped_to_one_host_invocation() {
    let fixture = fixture();
    let response = fixture
        .stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![identity_query(ClaimScope::All {}, None, 2)],
        })
        .unwrap();
    let token = response.results[0].next.clone().expect("next page");
    let fresh = fixture.stage.fresh_invocation();
    let mut query = identity_query(ClaimScope::All {}, None, 2);
    if let ClaimQuery::PackageIdentity { page, .. } = &mut query {
        page.cursor = Some(token);
    }
    assert_eq!(
        fresh
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![query],
            })
            .unwrap_err()
            .kind,
        QueryErrorKind::InvalidCursor
    );
}

#[tokio::test]
async fn fatal_query_errors_are_recorded_and_subject_detail_is_preserved() {
    use omni_plugin::ClaimQueries;
    let fixture = fixture();
    let mut query = identity_query(ClaimScope::All {}, None, 2);
    if let ClaimQuery::PackageIdentity { filter, .. } = &mut query {
        filter.project_root = Some(path("packages/outside"));
    }
    let error = fixture
        .stage
        .claims(omni_plugin::ClaimQueryRequest {
            queries: vec![query],
        })
        .await
        .expect_err("explicit subject outside the view");
    assert_eq!(error.kind, ErrorKind::ClaimAccessDenied);
    assert_eq!(
        error
            .detail
            .as_ref()
            .and_then(|detail| detail.subject.as_deref()),
        Some("packages/outside")
    );
    assert!(fixture.stage.first_error().is_some());
}

#[tokio::test]
async fn query_work_is_charged_to_the_command_ledger() {
    use omni_plugin_host::{BudgetConfig, BudgetLedger};
    use std::sync::{Arc, Mutex};
    let fixture = fixture();
    let ledger = Arc::new(Mutex::new(BudgetLedger::new(BudgetConfig::new(
        100, 100, 8, 0,
    ))));
    let stage = fixture.stage.with_budget(ledger.clone());
    stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![
                identity_query(ClaimScope::All {}, None, 2),
                identity_query(ClaimScope::All {}, None, 2),
            ],
        })
        .expect("scan work fits");
    assert_eq!(ledger.lock().unwrap().host_used(), 8);
}

#[test]
fn invalid_page_shape_wins_over_cursor_validation() {
    let fixture = fixture();
    let mut query = identity_query(ClaimScope::All {}, None, 10);
    if let ClaimQuery::PackageIdentity { page, .. } = &mut query {
        page.limit = 0;
        page.cursor =
            Some(omni_plugin::Cursor::new(b"not-a-host-cursor".to_vec()));
    }
    assert_eq!(
        fixture
            .stage
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![query],
            })
            .unwrap_err()
            .kind,
        QueryErrorKind::InvalidQuery
    );
}

#[tokio::test]
async fn large_nonmatching_snapshot_fails_scan_reservation() {
    use omni_plugin_host::{BudgetConfig, BudgetLedger};
    use std::sync::{Arc, Mutex};
    let fixture = fixture();
    let mut stage = fixture.stage.clone();
    stage.rows = (0..100)
        .map(|index| {
            raw(
                "@t/consumer",
                identity_claim(
                    core_system("cargo"),
                    &format!("pkg-{index}"),
                    "packages/app",
                ),
            )
        })
        .collect();
    let ledger = Arc::new(Mutex::new(BudgetLedger::new(BudgetConfig::new(
        1, 100, 8, 0,
    ))));
    let stage = stage.with_budget(ledger.clone());
    let mut query = identity_query(ClaimScope::All {}, None, 10);
    if let ClaimQuery::PackageIdentity { filter, .. } = &mut query {
        filter.name = Some("does-not-match".into());
    }
    let error = stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![query],
        })
        .unwrap_err();
    assert_eq!(error.kind, QueryErrorKind::LimitExceeded);
    let detail = error.detail.expect("budget detail");
    assert_eq!(detail.scope, Some(omni_plugin::LimitScope::Command));
    assert_eq!(detail.configured, Some(1));
    assert_eq!(detail.observed, Some(100));
    assert_eq!(ledger.lock().unwrap().host_used(), 0);
}

#[tokio::test]
async fn invalid_cursor_still_charges_scan_work() {
    use omni_plugin_host::{BudgetConfig, BudgetLedger};
    use std::sync::{Arc, Mutex};
    let fixture = fixture();
    let mut stage = fixture.stage.clone();
    stage.rows = (0..100)
        .map(|index| {
            raw(
                "@t/consumer",
                identity_claim(
                    core_system("cargo"),
                    &format!("pkg-{index}"),
                    "packages/app",
                ),
            )
        })
        .collect();
    let ledger = Arc::new(Mutex::new(BudgetLedger::new(BudgetConfig::new(
        10_000, 10_000, 8, 0,
    ))));
    let stage = stage.with_budget(ledger.clone());
    let mut query = identity_query(ClaimScope::All {}, None, 10);
    if let ClaimQuery::PackageIdentity { page, .. } = &mut query {
        page.cursor = Some(omni_plugin::Cursor::new(b"bad".to_vec()));
    }
    assert_eq!(
        stage
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![query],
            })
            .unwrap_err()
            .kind,
        QueryErrorKind::InvalidCursor
    );
    assert_eq!(ledger.lock().unwrap().host_used(), 100);
}

#[test]
fn two_queries_issue_distinct_cursors_in_one_invocation() {
    let fixture = fixture();
    let first = identity_query(ClaimScope::All {}, None, 1);
    let second = identity_query(ClaimScope::All {}, Some("cargo"), 1);
    let first_page = fixture
        .stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![first.clone()],
        })
        .unwrap();
    let second_page = fixture
        .stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![second.clone()],
        })
        .unwrap();
    let first_cursor =
        first_page.results[0].next.clone().expect("first cursor");
    let second_cursor =
        second_page.results[0].next.clone().expect("second cursor");
    assert_ne!(first_cursor, second_cursor);

    for (mut query, cursor) in [(first, first_cursor), (second, second_cursor)]
    {
        if let ClaimQuery::PackageIdentity { page, .. } = &mut query {
            page.cursor = Some(cursor);
        }
        fixture
            .stage
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![query],
            })
            .expect("each cursor remains valid");
    }
}

#[tokio::test]
async fn invalid_cursor_charges_only_the_scanned_queries() {
    use omni_plugin_host::{BudgetConfig, BudgetLedger};
    use std::sync::{Arc, Mutex};
    let fixture = fixture();
    let mut stage = fixture.stage.clone();
    stage.rows = (0..100)
        .map(|index| {
            raw(
                "@t/consumer",
                identity_claim(
                    core_system("cargo"),
                    &format!("pkg-{index}"),
                    "packages/app",
                ),
            )
        })
        .collect();
    let ledger = Arc::new(Mutex::new(BudgetLedger::new(BudgetConfig::new(
        10_000, 10_000, 8, 0,
    ))));
    let stage = stage.with_budget(ledger.clone());
    let mut bad = identity_query(ClaimScope::All {}, None, 10);
    if let ClaimQuery::PackageIdentity { page, .. } = &mut bad {
        page.cursor = Some(omni_plugin::Cursor::new(b"bad".to_vec()));
    }
    let later = identity_query(ClaimScope::All {}, Some("cargo"), 10);
    assert_eq!(
        stage
            .query(omni_plugin::ClaimQueryRequest {
                queries: vec![bad, later],
            })
            .unwrap_err()
            .kind,
        QueryErrorKind::InvalidCursor
    );
    assert_eq!(ledger.lock().unwrap().host_used(), 100);
}

#[tokio::test]
async fn failed_scan_reservation_admits_no_work() {
    use omni_plugin_host::{BudgetConfig, BudgetLedger};
    use std::sync::{Arc, Mutex};
    let fixture = fixture();
    let mut stage = fixture.stage.clone();
    stage.rows = (0..100)
        .map(|index| {
            raw(
                "@t/consumer",
                identity_claim(
                    core_system("cargo"),
                    &format!("pkg-{index}"),
                    "packages/app",
                ),
            )
        })
        .collect();
    let ledger = Arc::new(Mutex::new(BudgetLedger::new(BudgetConfig::new(
        1, 10_000, 8, 0,
    ))));
    let stage = stage.with_budget(ledger.clone());
    let error = stage
        .query(omni_plugin::ClaimQueryRequest {
            queries: vec![
                identity_query(ClaimScope::All {}, None, 10),
                identity_query(ClaimScope::All {}, Some("cargo"), 10),
            ],
        })
        .unwrap_err();
    assert_eq!(error.kind, QueryErrorKind::LimitExceeded);
    assert_eq!(
        error.detail.as_ref().and_then(|detail| detail.observed),
        Some(100)
    );
    let ledger = ledger.lock().unwrap();
    assert_eq!(ledger.host_used(), 0);
    assert_eq!(ledger.plugin_used("@t/consumer"), 0);
}

//! Package-system contract, output gate and per-pair query authorization.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;

use omni_plugin::{
    AuthorizedView, Claim, ClaimKind, ClaimPackageSystemError, ClaimQuery,
    ClaimQueryAuthorization, ClaimQueryContext, ClaimQueryRequest, ClaimScope,
    LimitId, LimitScope, LimitUnit, Limits, PackageIdentitySelector,
    PackageSystem, PackageSystemCore, Page, ProjectRootId, PublisherView,
    RawClaimRow, WorkspacePath, claim_pipeline, classify_claim_request,
    validate_claim_package_system,
};
use omni_plugin_configurations::PackageSystemId;

fn system(value: &str) -> PackageSystem {
    PackageSystem::from(PackageSystemId::try_from(value).unwrap())
}

fn npm() -> PackageSystem {
    system("npm")
}

fn cargo() -> PackageSystem {
    system("cargo")
}

fn root(value: &str) -> ProjectRootId {
    ProjectRootId::try_from(value.to_owned()).unwrap()
}

fn identity(package_system: PackageSystem, name: &str, at: &str) -> Claim {
    Claim::PackageIdentity {
        package_system,
        name: name.into(),
        project_root: WorkspacePath::parse(at).unwrap(),
        version: None,
    }
}

fn view(
    claim: ClaimKind,
    package_system: PackageSystem,
    view: PublisherView,
) -> AuthorizedView {
    AuthorizedView {
        claim,
        package_system,
        view,
    }
}

fn slot(slot: &str) -> PublisherView {
    PublisherView::Slot { slot: slot.into() }
}

fn limits() -> Limits {
    let mut limits = Limits::new();
    limits.set(LimitId::MaxQueriesPerCall, 10).unwrap();
    limits.set(LimitId::MaxPageSize, 100).unwrap();
    limits.set(LimitId::MaxPackageSystemBytes, 1024).unwrap();
    limits
}

fn query(
    scope: ClaimScope,
    package_system: Option<PackageSystem>,
    limit: u16,
) -> ClaimQuery {
    ClaimQuery::PackageIdentity {
        scope,
        filter: PackageIdentitySelector {
            package_system,
            ..PackageIdentitySelector::default()
        },
        page: Page {
            limit,
            cursor: None,
        },
    }
}

fn classify(
    auth: &ClaimQueryAuthorization,
    limits: &Limits,
    query: ClaimQuery,
) -> Result<(), omni_plugin::QueryError> {
    let empty = [];
    let counts = [0usize];
    let ctx = ClaimQueryContext {
        auth,
        limits,
        presented_cursors: &empty,
        result_counts: &counts,
    };
    classify_claim_request(
        &ClaimQueryRequest {
            queries: vec![query],
        },
        &ctx,
    )
}

fn row(activation: &str, claim: Claim) -> RawClaimRow {
    RawClaimRow {
        publisher_activation: activation.into(),
        publisher_root: root("."),
        claim,
    }
}

#[test]
fn package_system_round_trips_and_rejects_unknowns() {
    for value in ["npm", "cargo", "@acme/python", "@acme/tooling:python"] {
        let system = system(value);
        assert_eq!(system.as_str(), value);
        let encoded = serde_json::to_string(&system).unwrap();
        assert_eq!(encoded, format!("\"{value}\""));
        assert_eq!(
            serde_json::from_str::<PackageSystem>(&encoded).unwrap(),
            system
        );
    }
    assert!(matches!(
        system("cargo"),
        PackageSystem::Core(PackageSystemCore::Cargo)
    ));
    assert!(serde_json::from_str::<PackageSystem>(r#""python""#).is_err());
    assert!(
        serde_json::from_str::<PackageSystem>(r#""@acme//python""#).is_err()
    );
    assert!(
        serde_json::from_str::<PackageSystem>(
            r#""@acme/tooling:python:extra""#
        )
        .is_err()
    );
    let extension = omni_plugin::ExtensionPackageSystem::try_from(
        PackageSystemId::try_from("@acme/tooling:python").unwrap(),
    )
    .unwrap();
    assert_eq!(extension.owner(), "@acme/tooling");
}

#[test]
fn malformed_query_system_is_a_deserialization_failure() {
    for json in [
        r#"{"type":"package-identity","where":{"package_system":"python"},"page":{"limit":10}}"#,
        r#"{"type":"package-identity","where":{"package_system":"@acme//python"},"page":{"limit":10}}"#,
    ] {
        assert!(serde_json::from_str::<ClaimQuery>(json).is_err(), "{json}");
    }
}

#[test]
fn over_limit_query_system_reports_the_bytes_limit_at_activation_scope() {
    let long = "@acme/abcdefghij";
    let mut limits = Limits::new();
    limits.set(LimitId::MaxQueriesPerCall, 10).unwrap();
    limits.set(LimitId::MaxPageSize, 100).unwrap();
    limits.set(LimitId::MaxPackageSystemBytes, 8).unwrap();
    let auth = ClaimQueryAuthorization::default();
    let err = classify(
        &auth,
        &limits,
        query(ClaimScope::All {}, Some(system(long)), 10),
    )
    .expect_err("over-limit system");
    assert_eq!(err.kind, omni_plugin::QueryErrorKind::LimitExceeded);
    let detail = err.detail.expect("limit detail");
    assert_eq!(detail.limit, Some(LimitId::MaxPackageSystemBytes));
    assert_eq!(detail.scope, Some(LimitScope::Activation));
    assert_eq!(detail.unit, Some(LimitUnit::Bytes));
    assert_eq!(detail.configured, Some(8));
    assert_eq!(detail.observed, Some(long.len() as u64));
}

#[test]
fn explicit_self_outside_publishes_is_denied() {
    let limits = limits();
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        cargo(),
        PublisherView::SelfView {},
    ));

    let err = classify(
        &auth,
        &limits,
        query(ClaimScope::SelfView {}, Some(npm()), 10),
    )
    .expect_err("npm is not a published self system");
    assert_eq!(err.kind, omni_plugin::QueryErrorKind::ClaimAccessDenied);

    classify(
        &auth,
        &limits,
        query(ClaimScope::SelfView {}, Some(cargo()), 10),
    )
    .expect("cargo is published");
}

#[test]
fn explicit_slot_outside_the_pair_is_denied() {
    let limits = limits();
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.bound_slots.insert("javascript".into());
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        npm(),
        slot("javascript"),
    ));

    let err = classify(
        &auth,
        &limits,
        query(
            ClaimScope::Slot {
                slot: "javascript".into(),
            },
            Some(cargo()),
            10,
        ),
    )
    .expect_err("the consumer/producer pair does not include cargo");
    assert_eq!(err.kind, omni_plugin::QueryErrorKind::ClaimAccessDenied);

    classify(
        &auth,
        &limits,
        query(
            ClaimScope::Slot {
                slot: "javascript".into(),
            },
            Some(npm()),
            10,
        ),
    )
    .expect("npm is in the pair");

    let err = classify(
        &auth,
        &limits,
        query(
            ClaimScope::Slot {
                slot: "unbound".into(),
            },
            Some(npm()),
            10,
        ),
    )
    .expect_err("unbound slot");
    assert_eq!(err.kind, omni_plugin::QueryErrorKind::ClaimAccessDenied);
}

#[test]
fn all_with_a_declared_type_but_no_package_system_pair_is_denied() {
    let limits = limits();
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.bound_slots.insert("javascript".into());
    // Only a different claim type has an authorized pair, so the package
    // systems intersection for `package-identity` is empty.
    auth.authorized_views.insert(view(
        ClaimKind::PackageDependency,
        npm(),
        slot("javascript"),
    ));

    let err = classify(&auth, &limits, query(ClaimScope::All {}, None, 10))
        .expect_err("no `(view, system)` pair exists for package-identity");
    assert_eq!(err.kind, omni_plugin::QueryErrorKind::ClaimAccessDenied);
}

#[test]
fn all_with_a_matching_pair_and_no_rows_is_a_successful_empty_page() {
    let limits = limits();
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        cargo(),
        PublisherView::SelfView {},
    ));

    classify(&auth, &limits, query(ClaimScope::All {}, None, 10))
        .expect("a pair exists, so all is authorized");
    let rows = claim_pipeline(
        Vec::new(),
        &BTreeMap::new(),
        &auth,
        "consumer",
        &ClaimScope::All {},
    );
    assert!(rows.is_empty());
}

#[test]
fn all_filters_rows_by_their_own_pair_and_renders_the_smallest_slot() {
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        cargo(),
        slot("b"),
    ));
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        cargo(),
        slot("a"),
    ));
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        npm(),
        slot("c"),
    ));
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        npm(),
        slot("z"),
    ));

    let bindings = BTreeMap::from([
        ("a".to_owned(), "producer".to_owned()),
        ("b".to_owned(), "producer".to_owned()),
        ("c".to_owned(), "producer".to_owned()),
        ("z".to_owned(), "other".to_owned()),
    ]);
    let rows = claim_pipeline(
        vec![
            row("producer", identity(cargo(), "cargo-pkg", "p")),
            row("producer", identity(npm(), "npm-pkg", "p")),
            row("other", identity(npm(), "other-npm", "p")),
            // `other` exposes only npm through slot z.
            row("other", identity(cargo(), "other-cargo-denied", "p")),
        ],
        &bindings,
        &auth,
        "consumer",
        &ClaimScope::All {},
    );

    let rendered: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| {
            let name = match &row.claim {
                Claim::PackageIdentity { name, .. } => name.as_str(),
                _ => unreachable!(),
            };
            let view = match &row.publisher.view {
                PublisherView::Slot { slot } => slot.as_str(),
                PublisherView::SelfView {} => "self",
            };
            (name, view)
        })
        .collect();
    assert_eq!(
        rendered,
        vec![("cargo-pkg", "a"), ("npm-pkg", "c"), ("other-npm", "z")]
    );
}

#[test]
fn all_filters_a_system_that_matches_nothing_but_a_pair_exists() {
    let limits = limits();
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        cargo(),
        PublisherView::SelfView {},
    ));

    classify(&auth, &limits, query(ClaimScope::All {}, Some(npm()), 10))
        .expect(
            "all filters systems, so a non-matching system is an empty page",
        );
    let rows = claim_pipeline(
        vec![row("consumer", identity(cargo(), "cargo-pkg", "p"))],
        &BTreeMap::new(),
        &auth,
        "consumer",
        &ClaimScope::All {},
    );
    // The pipeline itself does not apply `where` filters; the host does. The
    // authorization point is that the pair exists and the query is not denied.
    assert_eq!(rows.len(), 1);
}

#[test]
fn explicit_subject_authorization_includes_the_package_system() {
    let limits = limits();
    let subject = root("apps/a");
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.authorized_views.insert(view(
        ClaimKind::PackageIdentity,
        cargo(),
        PublisherView::SelfView {},
    ));
    auth.view_subjects.insert((
        ClaimKind::PackageIdentity,
        cargo(),
        PublisherView::SelfView {},
        subject.clone(),
    ));

    let mut cargo_query = query(ClaimScope::All {}, Some(cargo()), 10);
    if let ClaimQuery::PackageIdentity { filter, .. } = &mut cargo_query {
        filter.project_root = Some(WorkspacePath::parse("apps/a").unwrap());
    }
    classify(&auth, &limits, cargo_query).expect("cargo subject is authorized");

    let mut npm_query = query(ClaimScope::All {}, Some(npm()), 10);
    if let ClaimQuery::PackageIdentity { filter, .. } = &mut npm_query {
        filter.project_root = Some(WorkspacePath::parse("apps/a").unwrap());
    }
    let err = classify(&auth, &limits, npm_query)
        .expect_err("the subject view authorizes cargo only");
    assert_eq!(err.kind, omni_plugin::QueryErrorKind::ClaimAccessDenied);
}

#[test]
fn output_gate_maps_to_invalid_output() {
    let publishes = vec![
        PackageSystemId::try_from("cargo").unwrap(),
        PackageSystemId::try_from("@acme/tooling:python").unwrap(),
    ];
    validate_claim_package_system(
        &identity(cargo(), "pkg", "p"),
        &publishes,
        "@acme/tooling",
    )
    .expect("declared core system");
    validate_claim_package_system(
        &identity(system("@acme/tooling:python"), "pkg", "p"),
        &publishes,
        "@acme/tooling",
    )
    .expect("declared and owned extension");

    let undeclared = validate_claim_package_system(
        &identity(npm(), "pkg", "p"),
        &publishes,
        "@acme/tooling",
    )
    .expect_err("undeclared system");
    assert!(matches!(
        &undeclared,
        ClaimPackageSystemError::NotPublished { .. }
    ));
    assert_eq!(
        undeclared.error_kind(),
        omni_plugin::ErrorKind::InvalidOutput
    );

    let unowned = validate_claim_package_system(
        &identity(system("@acme/tooling:python"), "pkg", "p"),
        &publishes,
        "@acme/frontend",
    )
    .expect_err("owner mismatch");
    assert!(matches!(&unowned, ClaimPackageSystemError::NotOwned { .. }));
    assert_eq!(unowned.error_kind(), omni_plugin::ErrorKind::InvalidOutput);
}

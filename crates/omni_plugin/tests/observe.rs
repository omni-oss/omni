//! Public observe path: subject filtering must be reachable by the host crate.

use std::collections::BTreeMap;

use omni_plugin::{
    AuthorizedView, Claim, ClaimKind, ClaimQueryAuthorization, ClaimScope,
    PackageSystem, PackageSystemCore, ProjectRootId, PublisherView,
    RawClaimRow, WorkspacePath, observe_claim_pipeline, observe_subject,
};

fn root(value: &str) -> ProjectRootId {
    ProjectRootId::try_from(value.to_owned()).unwrap()
}

fn row(activation: &str, subject: &str) -> RawClaimRow {
    RawClaimRow {
        publisher_activation: activation.to_owned(),
        publisher_root: root("."),
        claim: Claim::PackageIdentity {
            package_system: PackageSystem::Core(PackageSystemCore::Cargo),
            name: "pkg".into(),
            project_root: WorkspacePath::parse(subject).unwrap(),
            version: None,
        },
    }
}

#[test]
fn public_observe_pipeline_filters_denied_subjects() {
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.authorized_views.insert(AuthorizedView {
        claim: ClaimKind::PackageIdentity,
        package_system: PackageSystem::Core(PackageSystemCore::Cargo),
        view: PublisherView::SelfView {},
    });
    auth.observation_subjects.insert(root("apps/visible"));

    let rows = observe_claim_pipeline(
        vec![row("act", "apps/visible"), row("act", "apps/denied")],
        &BTreeMap::new(),
        &auth,
        "act",
        &ClaimScope::SelfView {},
    );

    assert_eq!(rows.len(), 1);
    assert_eq!(
        observe_subject(&rows[0].claim).unwrap().as_str(),
        "apps/visible"
    );
}

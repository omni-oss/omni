//! Conformance tests driven by the merged contract fixtures.

use std::collections::BTreeMap;

use omni_plugin::*;
use serde_json::Value;

fn fixture(family: &str, id: &str) -> Value {
    omni_plugin::test_support::load_fixture(family, id)
}

fn h(id: &str) -> Value {
    fixture("h", id)
}

#[test]
fn h01_h02_h03_inference_outcome() {
    for id in ["H01", "H02"] {
        let f = h(id);
        for case in f["input"]["cases"].as_array().unwrap() {
            let result = case["result"].clone();
            let parsed: Result<InferProjectsResult, _> =
                serde_json::from_value(result);
            assert!(parsed.is_ok(), "{id}: {parsed:?}");
        }
    }
    let f = h("H03");
    for case in f["input"]["cases"].as_array().unwrap() {
        let result = case["result"].clone();
        let parsed: Result<InferProjectsResult, _> =
            serde_json::from_value(result);
        assert!(parsed.is_err(), "H03 case should reject: {case}");
    }
}

#[test]
fn h04_root_coverage() {
    let f = h("H04");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let assigned: Vec<ProjectRootId> = case["assigned_roots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                ProjectRootId::try_from(v.as_str().unwrap().to_owned()).unwrap()
            })
            .collect();
        let reported: Vec<ProjectRootId> = case["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                ProjectRootId::try_from(v.as_str().unwrap().to_owned()).unwrap()
            })
            .collect();
        let expected = &f["expected"]["cases"][index];
        let valid = validate_root_coverage(&assigned, &reported).is_ok();
        assert_eq!(
            valid,
            expected["classification"] == "valid",
            "H04 case {index}"
        );
    }
}

#[test]
fn h05_h06_workspace_paths() {
    let f = h("H05");
    let max = f["input"]["max_path_bytes"].as_u64().unwrap() as usize;
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let value = case["value"].as_str().unwrap();
        let got = WorkspacePath::parse_with_max_len(value, max);
        let expected = &f["expected"]["cases"][index];
        assert_eq!(
            got.is_ok(),
            expected["accept"].as_bool().unwrap(),
            "H05 {value:?}: {got:?}"
        );
        if let Ok(path) = got {
            assert_eq!(path.as_str(), expected["normalized"].as_str().unwrap());
        } else if let Err(err) = got {
            assert_eq!(
                path_reason(err.kind),
                expected["reason"].as_str().unwrap(),
                "H05 {value:?}"
            );
        }
    }

    let f = h("H06");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let root = case["workspace_root"].as_str().unwrap();
        let native = case["native"].as_str().unwrap();
        let got = if root.contains('\\') {
            WorkspacePath::from_windows_path(root, native)
        } else {
            WorkspacePath::from_unix_path(root, native)
        };
        let expected = &f["expected"]["cases"][index];
        assert_eq!(
            got.is_ok(),
            expected["accept"].as_bool().unwrap(),
            "H06 {native:?}: {got:?}"
        );
        if let Ok(path) = got {
            assert_eq!(path.as_str(), expected["normalized"].as_str().unwrap());
        } else if let Err(err) = got {
            assert_eq!(
                path_reason(err.kind),
                expected["reason"].as_str().unwrap(),
                "H06 {native:?}"
            );
        }
    }
}

#[test]
fn h07_declared_relative() {
    let f = h("H07");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let value = case["value"].as_str().unwrap();
        let got = DeclaredRelativePath::parse(value);
        let expected = &f["expected"]["cases"][index];
        assert_eq!(
            got.is_ok(),
            expected["accept"].as_bool().unwrap(),
            "H07 {value:?}: {got:?}"
        );
        if let Ok(path) = got {
            assert_eq!(path.as_str(), expected["normalized"].as_str().unwrap());
        } else if let Err(err) = got {
            assert_eq!(
                path_reason(err.kind),
                expected["reason"].as_str().unwrap(),
                "H07 {value:?}"
            );
        }
    }
}

#[test]
fn h08_h23_closed_records() {
    for id in ["H08", "H23"] {
        let f = h(id);
        for (index, case) in
            f["input"]["cases"].as_array().unwrap().iter().enumerate()
        {
            let mut object = serde_json::Map::new();
            for field in case["present"].as_array().unwrap() {
                let field = field.as_str().unwrap();
                let value = match field {
                    "base" => Value::Bool(true),
                    "exec" | "command" | "retry_exec" => {
                        serde_json::json!({
                            "kind": "argv",
                            "argv": [{"literal": "x"}],
                        })
                    }
                    "args" | "meta" => Value::Object(Default::default()),
                    "dependencies" | "with" => serde_json::json!([]),
                    "description" => Value::String("x".into()),
                    "enabled" | "if" => Value::Bool(false),
                    "interactive" | "persistent" => Value::Bool(false),
                    "extends" => serde_json::json!([]),
                    "env" => serde_json::json!({"vars": {}}),
                    "cache" => serde_json::json!({}),
                    "output_logs" => serde_json::json!({"new": "failed"}),
                    "retry" => serde_json::json!({}),
                    "max_retries" => Value::from(1),
                    "retry_interval" => Value::String("1s".into()),
                    "redact" => serde_json::json!({}),
                    _ => Value::Null,
                };
                object.insert(field.to_owned(), value);
            }
            if let Some(keys) = case["dynamic_keys"].as_array() {
                for key in keys {
                    let field = key["field"].as_str().unwrap();
                    let name = key["key"].as_str().unwrap();
                    let value = key["value"].clone();
                    if field == "env" {
                        object.insert(
                            field.to_owned(),
                            serde_json::json!({"vars": {name: value}}),
                        );
                    } else {
                        object.insert(
                            field.to_owned(),
                            serde_json::json!({name: value}),
                        );
                    }
                }
            }
            let parsed: Result<TaskContribution, _> =
                serde_json::from_value(Value::Object(object));
            let expected = &f["expected"]["cases"][index];
            let expected_valid = expected["classification"] == "valid";
            assert_eq!(
                parsed.is_ok(),
                expected_valid,
                "{id} case {index}: {parsed:?}"
            );
        }
    }
}

fn path_reason(kind: PathErrorKind) -> &'static str {
    match kind {
        PathErrorKind::Empty => "empty",
        PathErrorKind::TooLong => "max_path_bytes",
        PathErrorKind::Nul => "nul",
        PathErrorKind::Backslash => "backslash",
        PathErrorKind::DrivePrefix => "drive_prefix",
        PathErrorKind::SchemePrefix => "scheme_prefix",
        PathErrorKind::LeadingSeparator => "leading_separator",
        PathErrorKind::TrailingSeparator => "trailing_separator",
        PathErrorKind::EmptySegment => "empty_segment",
        PathErrorKind::DotSegment => "dot_segment",
        PathErrorKind::ParentSegment => "parent_segment",
        PathErrorKind::EscapesRoot => "escapes_root",
        PathErrorKind::NotUtf8 => "not_utf8",
        PathErrorKind::InvalidPattern => "invalid_pattern",
    }
}

fn project_root(value: &str) -> ProjectRootId {
    ProjectRootId::try_from(value.to_owned()).unwrap()
}

fn claim_query_package_identity(scope: ClaimScope, limit: u16) -> ClaimQuery {
    ClaimQuery::PackageIdentity {
        scope,
        filter: PackageIdentitySelector::default(),
        page: Page {
            limit,
            cursor: None,
        },
    }
}

fn auth() -> ClaimQueryAuthorization {
    ClaimQueryAuthorization::default()
}

#[test]
fn h10_h21_query_access() {
    let limits = {
        let mut l = Limits::new();
        l.set(LimitId::MaxQueriesPerCall, 10).unwrap();
        l.set(LimitId::MaxPageSize, 100).unwrap();
        l
    };
    let empty = [];
    let counts = [0usize];

    let h21 = h("H21");
    let cases = h21["input"]["cases"].as_array().unwrap();
    let expected = h21["expected"]["cases"].as_array().unwrap();
    assert_eq!(cases.len(), expected.len());
    for (case, expected) in cases.iter().zip(expected) {
        let mut auth = ClaimQueryAuthorization::default();
        if case["type_declared"].as_bool().unwrap_or(false) {
            auth.declared_claims.insert(ClaimKind::PackageIdentity);
        }
        if case["authorized_views"].as_u64().unwrap_or(0) > 0 {
            auth.authorized_views.insert(AuthorizedView {
                claim: ClaimKind::PackageIdentity,
                package_system: PackageSystem::Core(PackageSystemCore::Cargo),
                view: PublisherView::SelfView {},
            });
        }
        let ctx = ClaimQueryContext {
            auth: &auth,
            limits: &limits,
            presented_cursors: &empty,
            result_counts: &counts,
        };
        let request = ClaimQueryRequest {
            queries: vec![claim_query_package_identity(
                ClaimScope::All {},
                case["page_limit"].as_u64().unwrap() as u16,
            )],
        };
        let got = classify_claim_request(&request, &ctx);
        let expected = expected["classification"].as_str().unwrap();
        match expected {
            "ok" => assert!(got.is_ok(), "H21: {got:?}"),
            "claim_access_denied" => assert_eq!(
                got.unwrap_err().kind,
                QueryErrorKind::ClaimAccessDenied,
                "H21"
            ),
            other => panic!("unexpected H21 classification {other}"),
        }
    }
}

#[test]
fn h11_query_shape() {
    let limits = {
        let mut l = Limits::new();
        l.set(LimitId::MaxQueriesPerCall, 10).unwrap();
        l.set(LimitId::MaxPageSize, 100).unwrap();
        l
    };
    let mut a = ClaimQueryAuthorization::default();
    a.declared_claims.insert(ClaimKind::PackageIdentity);
    a.authorized_views.insert(AuthorizedView {
        claim: ClaimKind::PackageIdentity,
        package_system: PackageSystem::Core(PackageSystemCore::Cargo),
        view: PublisherView::SelfView {},
    });
    let empty = [];
    let counts = [0usize];
    let ctx = ClaimQueryContext {
        auth: &a,
        limits: &limits,
        presented_cursors: &empty,
        result_counts: &counts,
    };
    let zero = ClaimQueryRequest {
        queries: vec![claim_query_package_identity(ClaimScope::SelfView {}, 0)],
    };
    assert_eq!(
        classify_claim_request(&zero, &ctx).unwrap_err().kind,
        QueryErrorKind::InvalidQuery
    );
    let over = ClaimQueryRequest {
        queries: vec![claim_query_package_identity(
            ClaimScope::SelfView {},
            101,
        )],
    };
    assert_eq!(
        classify_claim_request(&over, &ctx).unwrap_err().kind,
        QueryErrorKind::InvalidQuery
    );
    assert!(serde_json::from_str::<ClaimQuery>(
        r#"{"type":"package-identity","where":{"unknown":true},"page":{"limit":10}}"#
    )
    .is_err());
}

#[test]
fn h11_malformed_scope_shapes() {
    assert!(
        serde_json::from_str::<ClaimQuery>(
            r#"{"type":"package-identity","scope":{"kind":"self","slot":"x"},"page":{"limit":10}}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<ClaimQuery>(
            r#"{"type":"package-identity","scope":{"kind":"all","junk":1},"page":{"limit":10}}"#
        )
        .is_err()
    );
}

#[test]
fn h12_cursor_binding() {
    let f = h("H12");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let cursor = &case["cursor"];
        let binding = &case["cursor_binding"];
        let make = |v: &Value| {
            CursorBinding::for_request(
                v["activation"].as_str().unwrap(),
                QueryStage::Resolution,
                semver::Version::new(0, 1, 0),
                None,
                v["snapshot"].as_str().unwrap(),
                "g",
                v["predicate"].as_str().unwrap(),
                v["limit"].as_u64().unwrap() as u16,
                0,
            )
        };
        let state = CursorState {
            cursor: Cursor::new(vec![]),
            binding: make(cursor),
        };
        let presented = PresentedCursor {
            state,
            expected: make(binding),
        };
        let expected = &f["expected"]["cases"][index];
        assert_eq!(
            presented.is_valid(),
            expected["classification"] == "ok",
            "H12 case {index}"
        );
    }
}

fn raw_rows(f: &Value) -> Vec<RawClaimRow> {
    f["input"]["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| RawClaimRow {
            publisher_activation: c["publisher_activation"]
                .as_str()
                .unwrap()
                .to_owned(),
            publisher_root: project_root(c["publisher_root"].as_str().unwrap()),
            claim: serde_json::from_value(c["payload"].clone()).unwrap(),
        })
        .collect()
}

fn bindings(f: &Value) -> BTreeMap<String, String> {
    f["input"]["bindings"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
        .collect()
}

#[test]
fn h13_h14_claim_pipeline() {
    for id in ["H13", "H14"] {
        let f = h(id);
        let slots = bindings(&f);
        let mut authorized = auth();
        authorized.bound_slots = slots.keys().cloned().collect();
        authorized
            .declared_claims
            .insert(ClaimKind::PackageIdentity);
        for slot in slots.keys() {
            authorized.authorized_views.insert(AuthorizedView {
                claim: ClaimKind::PackageIdentity,
                package_system: PackageSystem::Core(PackageSystemCore::Cargo),
                view: PublisherView::Slot { slot: slot.clone() },
            });
        }
        let rows = claim_pipeline(
            raw_rows(&f),
            &slots,
            &authorized,
            "consumer",
            &ClaimScope::All {},
        );
        let expected = f["expected"]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), expected.len(), "{id}");
        for (row, want) in rows.iter().zip(expected) {
            assert_eq!(
                row.publisher.root.as_str(),
                want["root"].as_str().unwrap(),
                "{id}"
            );
            match &row.publisher.view {
                PublisherView::Slot { slot } => {
                    assert_eq!(slot, want["view"].as_str().unwrap(), "{id}")
                }
                PublisherView::SelfView {} => {
                    assert_eq!(want["view"].as_str().unwrap(), "self")
                }
            }
            let want_claim: Claim =
                serde_json::from_value(want["payload"].clone()).unwrap();
            assert_eq!(row.claim, want_claim, "{id}");
        }
        if id == "H13" {
            let slot = f["expected"]["slot_scoped"]["slot"].as_str().unwrap();
            let expected =
                f["expected"]["slot_scoped"]["rows"].as_array().unwrap();
            let rows = claim_pipeline(
                raw_rows(&f),
                &slots,
                &authorized,
                "consumer",
                &ClaimScope::Slot {
                    slot: slot.to_owned(),
                },
            );
            assert_eq!(rows.len(), expected.len(), "H13 slot");
            for (row, want) in rows.iter().zip(expected) {
                assert_eq!(
                    row.publisher.root.as_str(),
                    want["root"].as_str().unwrap()
                );
                match &row.publisher.view {
                    PublisherView::Slot { slot: actual } => {
                        assert_eq!(actual, want["view"].as_str().unwrap())
                    }
                    PublisherView::SelfView {} => panic!("expected slot view"),
                }
                let want_claim: Claim =
                    serde_json::from_value(want["payload"].clone()).unwrap();
                assert_eq!(row.claim, want_claim);
            }
        }
    }
    assert_eq!(h("H14")["expected"]["local_edge_inferred"], false);
}

#[test]
fn h19_h20_tracked_reads() {
    let f = h("H19");
    let mut observed = TrackedObservation::Missing;
    assert_eq!(revalidate(&observed, None), Revalidation::Unchanged);
    assert_eq!(revalidate(&observed, Some("d")), Revalidation::Created);
    observed = TrackedObservation::Found { digest: "d".into() };
    assert_eq!(revalidate(&observed, Some("d")), Revalidation::Unchanged);
    assert_eq!(revalidate(&observed, Some("e")), Revalidation::Changed);
    assert_eq!(revalidate(&observed, None), Revalidation::Deleted);
    assert_eq!(f["expected"]["reuse_valid_after"][2], true);

    assert_eq!(
        classify_read(false, true, Some(ReadKind::File), false, false, 0, 0),
        ReadClassification::Denied
    );
    assert_eq!(
        classify_read(true, true, Some(ReadKind::File), true, false, 0, 0),
        ReadClassification::Unavailable
    );
    assert_eq!(
        classify_read(true, true, Some(ReadKind::Fifo), false, false, 0, 0),
        ReadClassification::Unavailable
    );
    assert_eq!(
        classify_read(true, true, Some(ReadKind::Device), false, false, 0, 0),
        ReadClassification::Unavailable
    );
    assert_eq!(
        classify_read(
            true,
            true,
            Some(ReadKind::File),
            false,
            false,
            4096,
            1024
        ),
        ReadClassification::LimitExceeded
    );
    assert_eq!(
        classify_read(
            true,
            true,
            Some(ReadKind::File),
            false,
            false,
            1024,
            1024
        ),
        ReadClassification::Found
    );
}

#[test]
fn h22_split_classification() {
    let f = h("H22");
    let detail = LimitExceededDetail {
        limit: LimitId::MaxOutputBytes,
        scope: LimitScope::Transport,
        unit: LimitUnit::Bytes,
        configured: 10,
        observed: 11,
        attempt: None,
    };
    let reports = [
        TransportFailure::HostAggregateOverflow { detail },
        TransportFailure::GuestReported {
            kind: ErrorKind::LimitExceeded,
            message: "x".into(),
        },
        TransportFailure::GuestReported {
            kind: ErrorKind::Internal,
            message: "x".into(),
        },
        TransportFailure::HostLimitExceeded(detail),
    ];
    let expected = f["expected"]["split_permitted"].as_array().unwrap();
    assert_eq!(reports.len(), expected.len());
    for (report, expected) in reports.iter().zip(expected) {
        assert_eq!(report.permits_split(), expected.as_bool().unwrap());
        assert!(!report.publishes_partial());
    }
}

#[test]
fn h24_paging() {
    let f = h("H24");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let sizes: Vec<usize> = case["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["size"].as_u64().unwrap() as usize)
            .collect();
        let packed = pack_page_by_size(
            &sizes,
            case["limit"].as_u64().unwrap() as u16,
            case["page_byte_cap"].as_u64().unwrap(),
            0,
        );
        let expected = &f["expected"]["cases"][index];
        assert_eq!(
            packed.count,
            expected["count"].as_u64().unwrap() as usize,
            "H24 {index}"
        );
        assert_eq!(
            packed.next,
            expected["next"].as_bool().unwrap(),
            "H24 {index}"
        );
        assert_eq!(
            packed.error.is_some(),
            expected["error"].is_string(),
            "H24 {index}"
        );
    }
}

#[test]
fn js05_cg04_literal_argv() {
    for (family, id) in [("javascript", "JS05"), ("cargo", "CG04")] {
        let f = fixture(family, id);
        for (index, case) in
            f["input"]["cases"].as_array().unwrap().iter().enumerate()
        {
            let argv = case["argv"].clone();
            // The fixture lists the operands; the canonical wire value wraps
            // them in a tagged argv command.
            let parsed: Result<Command, _> = serde_json::from_value(
                serde_json::json!({"kind": "argv", "argv": argv}),
            );
            let expected_valid =
                f["expected"]["cases"][index]["classification"] == "valid";
            if id == "JS05" && index == 4 {
                let command = parsed.unwrap();
                assert!(command.validate_literal_argv().is_err());
            } else {
                assert_eq!(
                    parsed.is_ok(),
                    expected_valid,
                    "{id} case {index}: {parsed:?}"
                );
                if let Ok(command) = parsed {
                    assert!(
                        command.validate_literal_argv().is_ok(),
                        "{id} case {index}"
                    );
                }
            }
        }
    }
}

#[test]
fn h09_claim_view_isolation() {
    let f = h("H09");
    for (index, case) in
        f["input"]["cases"].as_array().unwrap().iter().enumerate()
    {
        let set = |key: &str| -> std::collections::HashSet<String> {
            case[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect()
        };
        let view = ClaimView {
            scope: ClaimScope::SelfView {},
            stage_start_committed: set("stage_start_committed"),
            current_batch: set("current_batch_publications"),
        };
        let mut authorized = set("authorized");
        authorized.extend(set("current_batch_publications"));
        let expected: Vec<String> = f["expected"]["cases"][index]["visible"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        assert_eq!(view.visible_ids(&authorized), expected, "H09 case {index}");
    }
}

#[test]
fn h18_observe_subject() {
    let f = h("H18");
    let subject = project_root("apps/denied");
    let mut auth = auth();
    auth.observation_subjects
        .insert(project_root("apps/visible"));
    let empty = [];
    let counts = [0usize];
    let ctx = ClaimQueryContext {
        auth: &auth,
        limits: &{
            let mut l = Limits::new();
            l.set(LimitId::MaxQueriesPerCall, 10).unwrap();
            l.set(LimitId::MaxPageSize, 100).unwrap();
            l
        },
        presented_cursors: &empty,
        result_counts: &counts,
    };
    assert_eq!(
        classify_observe_subject(Some(&subject), &ctx)
            .unwrap_err()
            .kind,
        QueryErrorKind::ClaimAccessDenied
    );
    assert!(
        classify_observe_subject(Some(&project_root("apps/visible")), &ctx)
            .is_ok()
    );
    assert_eq!(
        f["expected"]["cases"][0]["classification"],
        "claim_access_denied"
    );
    assert_eq!(f["expected"]["cases"][1]["classification"], "ok");
}

#[test]
fn h11_all_cases() {
    let f = h("H11");
    let cases = f["input"]["cases"].as_array().unwrap();
    let expected = f["expected"]["cases"].as_array().unwrap();
    assert_eq!(cases.len(), expected.len());
    let empty = [];
    let counts = [0usize];
    for (index, (case, expected)) in cases.iter().zip(expected).enumerate() {
        let limit = case["page_limit"].as_u64().unwrap();
        let json = if case.get("unknown_selector").is_some() {
            format!(
                r#"{{"type":"package-identity","where":{{"unknown":true}},"page":{{"limit":{limit}}}}}"#
            )
        } else if case.get("malformed_scope").is_some() {
            format!(
                r#"{{"type":"package-identity","scope":"self","page":{{"limit":{limit}}}}}"#
            )
        } else if case.get("unknown_selector_kind").is_some() {
            format!(
                r#"{{"type":"package-identity","where":{{"resolution":{{"kind":"bogus"}}}},"page":{{"limit":{limit}}}}}"#
            )
        } else if case.get("type_supported") == Some(&Value::Bool(false)) {
            format!(r#"{{"type":"unknown-claim","page":{{"limit":{limit}}}}}"#)
        } else if case.get("selector_conflict").is_some() {
            format!(
                r#"{{"type":"package-dependency","where":{{"resolution":{{"kind":"external","project_root":"p"}}}},"page":{{"limit":{limit}}}}}"#
            )
        } else {
            format!(
                r#"{{"type":"package-identity","page":{{"limit":{limit}}}}}"#
            )
        };
        let mut limits = Limits::new();
        limits.set(LimitId::MaxQueriesPerCall, 10).unwrap();
        limits
            .set(
                LimitId::MaxPageSize,
                case["max_page_size"].as_u64().unwrap_or(100),
            )
            .unwrap();
        let mut auth = ClaimQueryAuthorization::default();
        auth.declared_claims.insert(ClaimKind::PackageIdentity);
        auth.declared_claims.insert(ClaimKind::PackageDependency);
        auth.authorized_views.insert(AuthorizedView {
            claim: ClaimKind::PackageIdentity,
            package_system: PackageSystem::Core(PackageSystemCore::Cargo),
            view: PublisherView::SelfView {},
        });
        auth.authorized_views.insert(AuthorizedView {
            claim: ClaimKind::PackageDependency,
            package_system: PackageSystem::Core(PackageSystemCore::Cargo),
            view: PublisherView::SelfView {},
        });
        let ctx = ClaimQueryContext {
            auth: &auth,
            limits: &limits,
            presented_cursors: &empty,
            result_counts: &counts,
        };
        let got = serde_json::from_str::<ClaimQuery>(&json)
            .map_err(|_| QueryErrorKind::InvalidQuery)
            .and_then(|query| {
                classify_claim_request(
                    &ClaimQueryRequest {
                        queries: vec![query],
                    },
                    &ctx,
                )
                .map_err(|error| error.kind)
            });
        let expected = expected["classification"].as_str().unwrap();
        match expected {
            "invalid_query" => assert_eq!(
                got.unwrap_err(),
                QueryErrorKind::InvalidQuery,
                "H11 case {index}: {json}"
            ),
            "ok" => assert!(got.is_ok(), "H11 case {index}: {got:?}"),
            other => panic!("unexpected H11 classification {other}"),
        }
    }
}

#[test]
fn h19_h20_fixture_cases() {
    let h19 = h("H19");
    for case in h19["input"]["cases"].as_array().unwrap() {
        let previous = TrackedObservation::Missing;
        let current = case["exists"].as_bool().unwrap().then_some("digest");
        let expected = match case["phase"].as_str().unwrap() {
            "initial" => Revalidation::Unchanged,
            "revalidate" if current.is_some() => Revalidation::Created,
            _ => Revalidation::Unchanged,
        };
        assert_eq!(revalidate(&previous, current), expected);
    }
    let h20 = h("H20");
    let cases = h20["input"]["cases"].as_array().unwrap();
    let expected = h20["expected"]["cases"].as_array().unwrap();
    assert_eq!(cases.len(), expected.len());
    for (case, expected) in cases.iter().zip(expected) {
        let expected = match expected["classification"].as_str().unwrap() {
            "read_denied" => ReadClassification::Denied,
            "input_unavailable" => ReadClassification::Unavailable,
            "limit_exceeded" => ReadClassification::LimitExceeded,
            "found" => ReadClassification::Found,
            other => panic!("unexpected H20 classification {other}"),
        };
        let kind = match case.get("kind").and_then(Value::as_str) {
            Some("file") => Some(ReadKind::File),
            Some("fifo") => Some(ReadKind::Fifo),
            Some("device") => Some(ReadKind::Device),
            _ => None,
        };
        let got = classify_read(
            case["authorized"].as_bool().unwrap(),
            case["exists"].as_bool().unwrap(),
            kind,
            case.get("unreadable").is_some(),
            false,
            case["bytes"].as_u64().unwrap_or(0),
            case["budget_remaining"].as_u64().unwrap_or(u64::MAX),
        );
        assert_eq!(got, expected);
    }
}

#[test]
fn h25_package_system_grammar() {
    use omni_plugin_configurations::PackageSystemId;

    let f = h("H25");
    let cases = f["input"]["cases"].as_array().unwrap();
    let expected = f["expected"]["cases"].as_array().unwrap();
    for (case, expected) in cases.iter().zip(expected) {
        let value = case["value"].as_str().unwrap();
        let valid = PackageSystemId::try_from(value.to_owned()).is_ok();
        assert_eq!(
            valid,
            expected["classification"] == "valid",
            "H25 {value:?}"
        );
    }
}

#[test]
fn shared_classifier_matches_the_native_fixtures() {
    use omni_plugin::test_support::{HClassification, classify_h};
    for id in ["H01", "H02", "H03", "H04", "H08", "H23", "H25"] {
        let fixture = h(id);
        let classification =
            classify_h(id, &fixture).unwrap_or_else(|error| panic!("{error}"));
        assert!(
            matches!(
                classification,
                HClassification::Valid
                    | HClassification::Invalid
                    | HClassification::HostService
            ),
            "{id}: {classification:?}"
        );
    }
}

/// Who owns each of the 47 contract fixtures. Every id has exactly one
/// owner; H ids are owned by the conformance driver (with a case kind from
/// `test_support::CASE_KINDS`), JS05/CG04 by the native literal-argv
/// validator, and the remaining JS/CG ids by the adapter conformance test in
/// `omni_context/tests/conformance_adapters.rs`.
fn fixture_owner(id: &str) -> Option<&'static str> {
    if id.starts_with('H') {
        return omni_plugin::test_support::case_kind(id)
            .map(|_| "conformance-driver");
    }
    match id {
        "JS05" | "CG04" => Some("native-literal-argv"),
        "JS01" | "JS02" | "JS03" | "JS04" | "JS06" | "JS07" | "JS08"
        | "JS09" | "JS10" | "JS11" | "JS12" | "CG01" | "CG02" | "CG03"
        | "CG05" | "CG06" | "CG07" | "CG08" | "CG09" | "CG10" => {
            Some("adapter-conformance")
        }
        _ => None,
    }
}

#[test]
fn fixture_ownership_guard() {
    let root = omni_plugin::test_support::fixture_root();
    let mut ids = Vec::new();
    for family in ["h", "javascript", "cargo"] {
        let dir = root.join(family);
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                let value: Value = serde_json::from_str(
                    &std::fs::read_to_string(path).unwrap(),
                )
                .unwrap();
                ids.push(value["id"].as_str().unwrap().to_owned());
            }
        }
    }
    assert_eq!(ids.len(), 47);
    let unique: std::collections::HashSet<&str> =
        ids.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), ids.len(), "duplicate fixture ids: {ids:?}");
    for id in &ids {
        assert!(fixture_owner(id).is_some(), "unowned fixture {id}");
    }
    let by_owner = |owner: &str| {
        ids.iter()
            .filter(|id| fixture_owner(id) == Some(owner))
            .count()
    };
    assert_eq!(by_owner("conformance-driver"), 25);
    assert_eq!(by_owner("native-literal-argv"), 2);
    assert_eq!(by_owner("adapter-conformance"), 20);
}

struct NativeTier;

impl omni_plugin::test_support::ConformanceTier for NativeTier {
    fn name(&self) -> &str {
        "native"
    }

    fn identity(&self) -> omni_plugin::test_support::RuntimeIdentity {
        omni_plugin::test_support::RuntimeIdentity {
            build_identity: Some(format!(
                "omni_plugin {}",
                env!("CARGO_PKG_VERSION")
            )),
            ..Default::default()
        }
    }

    fn transport(
        &mut self,
        _id: &str,
        _case_index: usize,
        candidate: &str,
    ) -> Result<String, String> {
        Ok(candidate.to_owned())
    }

    fn guest_policy(
        &mut self,
        root: &str,
        declined: bool,
    ) -> Result<Value, String> {
        Ok(omni_plugin::test_support::expected_guest_policy(
            root, declined,
        ))
    }
}

#[test]
fn native_tier_runs_every_h_case() {
    use omni_plugin::test_support::{CASE_KINDS, run_tier};
    let report = run_tier(&mut NativeTier).expect("native tier conformance");
    for (id, _) in CASE_KINDS {
        assert!(report.cases.contains_key(*id), "{id} was not run");
    }
    assert_eq!(report.cases.len(), CASE_KINDS.len() + 2);
}

#[test]
fn h10_real_cases() {
    let limits = {
        let mut l = Limits::new();
        l.set(LimitId::MaxQueriesPerCall, 10).unwrap();
        l.set(LimitId::MaxPageSize, 100).unwrap();
        l
    };
    let empty = [];
    let counts = [0usize];
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.authorized_views.insert(AuthorizedView {
        claim: ClaimKind::PackageIdentity,
        package_system: PackageSystem::Core(PackageSystemCore::Cargo),
        view: PublisherView::SelfView {},
    });
    let ctx = ClaimQueryContext {
        auth: &auth,
        limits: &limits,
        presented_cursors: &empty,
        result_counts: &counts,
    };
    // H10 case 0: type not declared.
    let mut undeclared = ClaimQueryAuthorization::default();
    undeclared.authorized_views.insert(AuthorizedView {
        claim: ClaimKind::PackageIdentity,
        package_system: PackageSystem::Core(PackageSystemCore::Cargo),
        view: PublisherView::SelfView {},
    });
    let ctx_undeclared = ClaimQueryContext {
        auth: &undeclared,
        limits: &limits,
        presented_cursors: &empty,
        result_counts: &counts,
    };
    let request = ClaimQueryRequest {
        queries: vec![claim_query_package_identity(
            ClaimScope::SelfView {},
            10,
        )],
    };
    assert_eq!(
        classify_claim_request(&request, &ctx_undeclared)
            .unwrap_err()
            .kind,
        QueryErrorKind::ClaimAccessDenied
    );
    // H10 case 1: slot not bound.
    let slot = ClaimQueryRequest {
        queries: vec![claim_query_package_identity(
            ClaimScope::Slot {
                slot: "javascript".into(),
            },
            10,
        )],
    };
    assert_eq!(
        classify_claim_request(&slot, &ctx).unwrap_err().kind,
        QueryErrorKind::ClaimAccessDenied
    );
    // H10 case 3: catalog with an authorized view is ok.
    let mut catalog_ctx = ClaimQueryContext {
        auth: &auth,
        limits: &limits,
        presented_cursors: &empty,
        result_counts: &counts,
    };
    catalog_ctx.auth = &auth;
    assert!(
        classify_catalog_query(
            &Page {
                limit: 10,
                cursor: None
            },
            0,
            &catalog_ctx
        )
        .is_ok()
    );
}

#[test]
fn h11_real_classification() {
    let limits = {
        let mut l = Limits::new();
        l.set(LimitId::MaxQueriesPerCall, 10).unwrap();
        l.set(LimitId::MaxPageSize, 100).unwrap();
        l
    };
    let empty = [];
    let counts = [0usize];
    let mut auth = ClaimQueryAuthorization::default();
    auth.declared_claims.insert(ClaimKind::PackageIdentity);
    auth.authorized_views.insert(AuthorizedView {
        claim: ClaimKind::PackageIdentity,
        package_system: PackageSystem::Core(PackageSystemCore::Cargo),
        view: PublisherView::SelfView {},
    });
    let ctx = ClaimQueryContext {
        auth: &auth,
        limits: &limits,
        presented_cursors: &empty,
        result_counts: &counts,
    };
    // Unknown selector, malformed scope, unknown selector kind, unsupported type.
    for json in [
        r#"{"type":"package-identity","where":{"unknown":true},"page":{"limit":10}}"#,
        r#"{"type":"package-identity","scope":"self","page":{"limit":10}}"#,
        r#"{"type":"package-identity","where":{"resolution":{"kind":"bogus"}},"page":{"limit":10}}"#,
        r#"{"type":"unknown-claim","page":{"limit":10}}"#,
    ] {
        assert!(serde_json::from_str::<ClaimQuery>(json).is_err(), "{json}");
    }
    // Selector conflict and valid request.
    let conflict: ClaimQuery = serde_json::from_str(
        r#"{"type":"package-dependency","where":{"resolution":{"kind":"external","project_root":"p"}},"page":{"limit":10}}"#,
    )
    .unwrap();
    let conflict_req = ClaimQueryRequest {
        queries: vec![conflict],
    };
    assert_eq!(
        classify_claim_request(&conflict_req, &ctx)
            .unwrap_err()
            .kind,
        QueryErrorKind::InvalidQuery
    );
    let valid_req = ClaimQueryRequest {
        queries: vec![claim_query_package_identity(
            ClaimScope::SelfView {},
            10,
        )],
    };
    assert!(classify_claim_request(&valid_req, &ctx).is_ok());
}

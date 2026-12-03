use omni_plugin::*;

fn round_trip<T>(json: &str)
where
    T: serde::de::DeserializeOwned
        + serde::Serialize
        + PartialEq
        + std::fmt::Debug,
{
    let first: T = serde_json::from_str(json)
        .unwrap_or_else(|e| panic!("{}: {e}", std::any::type_name::<T>()));
    let encoded = serde_json::to_string(&first).unwrap();
    let second: T = serde_json::from_str(&encoded).unwrap_or_else(|e| {
        panic!("{} encoded {encoded}: {e}", std::any::type_name::<T>())
    });
    assert_eq!(first, second);
}

#[test]
fn logical_types_round_trip() {
    round_trip::<Claim>(
        r#"{"type":"workspace-membership","package_system":"cargo","workspace_root":"p","member_root":"p/crates/core"}"#,
    );
    round_trip::<InferenceOutcome>(r#"{"accepted":{"project":{}}}"#);
    round_trip::<InferenceOutcome>(r#"{"declined":{}}"#);
    round_trip::<Notice>(
        r#"{"code":"aggregate_workspace_root","severity":"info","message":"ok","path":"p"}"#,
    );
    round_trip::<InspectionEntry>(r#"{"root":"p","key":"k","value":1}"#);
    round_trip::<StateUpdate>(r#"{"replace":{"version":1,"bytes":""}}"#);
    round_trip::<Envelope>(
        r#"{"protocol":"0.1.0","capability":{"name":"project_discovery","api":"0.1.0"},"hook":"observe","invocation_id":"i","options":{},"negotiated_features":[],"limits":{}}"#,
    );
}

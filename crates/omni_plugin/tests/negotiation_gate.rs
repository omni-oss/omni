//! Release-gate negotiation and compatibility-matrix tests (RFC 0024 §14.6).
//!
//! Complements `tests/negotiation.rs` (ranges, missing features, optional
//! skips, envelope fallback, overclaiming manifests, binding identity) with
//! incompatible module/envelope pairs, no silent downgrade, unknown-hook
//! strictness and compatibility-matrix consistency.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use omni_plugin::contract::{
    ENVELOPE_STR, MODULE_API_STR, PROJECT_DISCOVERY_MODULE,
};
use omni_plugin::{
    ActivationRequirement, EnvelopeSupport, FeatureSet, HostSupport,
    ModuleRequirement, NegotiationError, NegotiationRequest, negotiate,
};
use omni_plugin_configurations::{PluginClaims, PluginHook};
use semver::{Version, VersionReq};
use serde::Deserialize;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn discovery_module(api: &str, required: bool) -> ModuleRequirement {
    ModuleRequirement {
        name: PROJECT_DISCOVERY_MODULE.into(),
        api: VersionReq::parse(api).expect("api req"),
        required,
        requires_features: Vec::new(),
        hooks: vec![PluginHook::InferProjects],
        claims: PluginClaims::default(),
        participation: None,
    }
}

#[test]
fn incompatible_module_and_envelope_pair_fails_cleanly() {
    // Host supports envelope 1.0 with discovery API 1.0, and envelope 2.0 with
    // discovery API 2.0. Plugin demands envelope >=2.0 AND discovery API 1.x —
    // each exists on the host individually, but not as a compatible pair.
    let host = HostSupport {
        envelopes: vec![
            EnvelopeSupport {
                envelope: Version::new(1, 0, 0),
                discovery_apis: vec![Version::new(1, 0, 0)],
            },
            EnvelopeSupport {
                envelope: Version::new(2, 0, 0),
                discovery_apis: vec![Version::new(2, 0, 0)],
            },
        ],
        feature_sets: vec![FeatureSet(Vec::new())],
        modules: BTreeMap::from([(
            PROJECT_DISCOVERY_MODULE.into(),
            vec![Version::new(1, 0, 0), Version::new(2, 0, 0)],
        )]),
    };

    let req = NegotiationRequest {
        host,
        activations: vec![ActivationRequirement {
            activation_id: "pair-mismatch".into(),
            plugin_name: "@test/pair-mismatch".into(),
            protocol: VersionReq::parse(">=2.0.0, <3.0.0").unwrap(),
            slots: Vec::new(),
            modules: vec![discovery_module(">=1.0.0, <2.0.0", true)],
        }],
        bindings: Vec::new(),
    };

    let error = negotiate(&req)
        .expect_err("incompatible envelope/module pair must fail");
    assert!(
        matches!(
            error,
            NegotiationError::RequiredModuleUnsupported {
                ref activation,
                ref module,
                ..
            } if activation == "pair-mismatch" && module == PROJECT_DISCOVERY_MODULE
        ),
        "expected RequiredModuleUnsupported, got {error:?}"
    );
}

#[test]
fn required_module_never_silently_downgrades_or_skips() {
    let host = HostSupport {
        envelopes: vec![EnvelopeSupport {
            envelope: Version::new(1, 0, 0),
            discovery_apis: vec![Version::new(1, 0, 0)],
        }],
        feature_sets: vec![FeatureSet(Vec::new())],
        modules: BTreeMap::from([(
            PROJECT_DISCOVERY_MODULE.into(),
            vec![Version::new(1, 0, 0)],
        )]),
    };

    let req = NegotiationRequest {
        host,
        activations: vec![ActivationRequirement {
            activation_id: "needs-v2".into(),
            plugin_name: "@test/needs-v2".into(),
            protocol: VersionReq::parse(">=1.0.0, <2.0.0").unwrap(),
            slots: Vec::new(),
            modules: vec![discovery_module(">=2.0.0, <3.0.0", true)],
        }],
        bindings: Vec::new(),
    };

    let error = negotiate(&req).expect_err("required v2 must not downgrade");
    assert!(
        matches!(
            error,
            NegotiationError::RequiredModuleUnsupported {
                ref activation,
                ref module,
                ..
            } if activation == "needs-v2" && module == PROJECT_DISCOVERY_MODULE
        ),
        "expected RequiredModuleUnsupported, got {error:?}"
    );
}

#[test]
fn unknown_hook_name_is_rejected_strictly_within_negotiated_version() {
    let parsed: Result<PluginHook, _> =
        serde_json::from_str(r#""future-unknown-hook""#);
    assert!(
        parsed.is_err(),
        "unknown hook names must be rejected strictly, not ignored"
    );

    // Manifest-level strictness: an unknown hook inside a project_discovery
    // manifest's hooks list must fail PluginManifest parsing.
    let manifest_json = serde_json::json!({
        "name": "@test/unknown-hook",
        "version": "0.1.0",
        "protocol": ">=0.1.0, <0.2.0",
        "runtime": "native",
        "entry": "native",
        "modules": {
            "project_discovery": {
                "api": ">=0.1.0, <0.2.0",
                "hooks": ["infer-projects", "future-unknown-hook"],
                "discovery": { "markers": ["package.json"] }
            }
        }
    });
    let parsed_manifest: Result<omni_plugin_configurations::PluginManifest, _> =
        serde_json::from_value(manifest_json);
    assert!(
        parsed_manifest.is_err(),
        "manifest declaring an unknown hook must fail closed"
    );
}

#[derive(Deserialize)]
struct CompatMatrix {
    status: String,
    rust_authoring_sdk: String,
    supported_contracts: Vec<MatrixRow>,
}

#[derive(Deserialize)]
struct MatrixRow {
    envelope: String,
    module_api: String,
    wit_package: String,
}

#[test]
fn published_compat_matrix_agrees_with_contract_constants_and_docs() {
    let root = repo_root();
    let matrix_path = root.join(
        "docs/rfc/0024-tiered-project-discovery-plugins/contract/compat-matrix.json",
    );
    let matrix: CompatMatrix = serde_json::from_str(
        &std::fs::read_to_string(&matrix_path)
            .expect("read compat-matrix.json"),
    )
    .expect("parse compat-matrix.json");

    assert_eq!(matrix.status, "pre-v1-experimental");
    assert_eq!(matrix.rust_authoring_sdk, "none");
    assert!(
        matrix.supported_contracts.iter().any(|row| {
            row.envelope == ENVELOPE_STR
                && row.module_api == MODULE_API_STR
                && row.wit_package
                    == format!("omni:project-discovery@{MODULE_API_STR}")
        }),
        "compat-matrix.json must include current contract ({ENVELOPE_STR}/{MODULE_API_STR})"
    );

    let guide_path =
        root.join("apps/site/content/docs/guides/plugin-compatibility.mdx");
    let guide = std::fs::read_to_string(&guide_path)
        .expect("read plugin-compatibility.mdx");
    assert!(
        guide.contains(ENVELOPE_STR) && guide.contains(MODULE_API_STR),
        "plugin-compatibility.mdx must document current version {ENVELOPE_STR}"
    );
    assert!(
        guide.contains("omni:project-discovery@0.1.0"),
        "plugin-compatibility.mdx must name the current WIT package"
    );
}

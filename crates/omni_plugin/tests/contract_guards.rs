//! Contract version consistency and pinned-artifact digest guards (RFC 0024 P16).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use omni_plugin::contract::{
    ENVELOPE_REQ, ENVELOPE_STR, MODULE_API_REQ, MODULE_API_STR,
    PROJECT_DISCOVERY_MODULE, envelope_version, module_api_version,
};
use semver::VersionReq;
use sha2::{Digest, Sha256};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn verify_digest_manifest(
    root: &Path,
    manifest: &str,
) -> Result<BTreeSet<String>, Vec<String>> {
    let mut errors = Vec::new();
    let mut seen = BTreeSet::new();

    for (line_no, raw) in manifest.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((expected, rel)) = line.split_once("  ") else {
            errors.push(format!(
                "line {}: expected `<sha256>  <path>`, got `{line}`",
                line_no + 1
            ));
            continue;
        };
        if !seen.insert(rel.to_owned()) {
            errors.push(format!("duplicate manifest entry `{rel}`"));
            continue;
        }
        let path = root.join(rel);
        match std::fs::read(&path) {
            Ok(bytes) => {
                let actual = sha256_hex(&bytes);
                if actual != expected {
                    errors.push(format!(
                        "digest mismatch for `{rel}`: expected {expected}, got {actual}"
                    ));
                }
            }
            Err(error) => {
                errors.push(format!("failed to read `{rel}`: {error}"));
            }
        }
    }

    if errors.is_empty() {
        Ok(seen)
    } else {
        Err(errors)
    }
}

#[test]
fn contract_constants_are_consistent() {
    assert_eq!(PROJECT_DISCOVERY_MODULE, "project_discovery");
    assert_eq!(envelope_version().to_string(), ENVELOPE_STR);
    assert_eq!(module_api_version().to_string(), MODULE_API_STR);

    let env_req = VersionReq::parse(ENVELOPE_REQ).expect("valid envelope req");
    let api_req = VersionReq::parse(MODULE_API_REQ).expect("valid api req");
    assert!(
        env_req.matches(&envelope_version()),
        "ENVELOPE_REQ `{ENVELOPE_REQ}` must match `{ENVELOPE_STR}`"
    );
    assert!(
        api_req.matches(&module_api_version()),
        "MODULE_API_REQ `{MODULE_API_REQ}` must match `{MODULE_API_STR}`"
    );
}

#[test]
fn contract_0_1_digests_match_committed_files() {
    let root = repo_root();
    let manifest_path = root.join(
        "docs/rfc/0024-tiered-project-discovery-plugins/contract/contract-0.1.sha256",
    );
    let manifest =
        std::fs::read_to_string(&manifest_path).expect("read digest manifest");
    let seen =
        verify_digest_manifest(&root, &manifest).unwrap_or_else(|errs| {
            panic!("contract digest guard failed:\n{}", errs.join("\n"))
        });

    // Ensure the WIT package, normative contract and every JSON fixture are covered.
    assert!(
        seen.contains(
            "crates/omni_plugin_runtime_wasm/wit/project-discovery/project-discovery.wit"
        ),
        "WIT file must be pinned in contract-0.1.sha256"
    );
    assert!(
        seen.contains(
            "docs/rfc/0024-tiered-project-discovery-plugins/contract/project-discovery-v0.md"
        ),
        "normative contract doc must be pinned in contract-0.1.sha256"
    );

    let fixtures_dir = root.join(
        "docs/rfc/0024-tiered-project-discovery-plugins/contract/fixtures",
    );
    for sub in ["h", "javascript", "cargo"] {
        for entry in
            std::fs::read_dir(fixtures_dir.join(sub)).expect("read fixture dir")
        {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                let rel = path
                    .strip_prefix(&root)
                    .expect("relative path")
                    .to_string_lossy()
                    .replace('\\', "/");
                assert!(
                    seen.contains(&rel),
                    "fixture `{rel}` is missing from contract-0.1.sha256"
                );
            }
        }
    }
}

#[test]
fn tampered_contract_digest_is_detected() {
    let root = repo_root();
    let bogus = format!(
        "{}  crates/omni_plugin_runtime_wasm/wit/project-discovery/project-discovery.wit\n",
        "0".repeat(64)
    );
    let errs = verify_digest_manifest(&root, &bogus)
        .expect_err("tampered digest must fail verification");
    assert_eq!(errs.len(), 1);
    assert!(
        errs[0].contains("digest mismatch"),
        "expected digest mismatch error, got: {}",
        errs[0]
    );
}

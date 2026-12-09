//! Test fixture for the RFC 0024 Wasm adapter.
//!
//! The production world is a typed component whose payloads are JSON strings.
//! This guest exercises the enforcement hooks and a small deterministic
//! discovery policy used by the parity tests.

wit_bindgen::generate!({
    path: "../../wit/project-discovery",
    world: "project-discovery",
});

use exports::omni::project_discovery::hooks::{Guest, GuestError};

struct Fixture;

impl Guest for Fixture {
    fn on_workspace(_request: String) -> Result<String, GuestError> {
        Ok("{}".into())
    }

    fn filter_candidates(_request: String) -> Result<String, GuestError> {
        Ok(r#"{"results":[]}"#.into())
    }

    fn infer_projects(request: String) -> Result<String, GuestError> {
        let _ = omni::project_discovery::host::read(
            r#"{"root":".","path":"@project/package.json"}"#,
        );
        if request.contains("EXISTS") {
            let _ = omni::project_discovery::host::exists(
                r#"{"root":".","path":"@project/package.json"}"#,
            );
        }
        if request.contains("READ_RESULT") {
            let outcome = omni::project_discovery::host::read(
                r#"{"root":".","path":"@project/package.json"}"#,
            );
            return Ok(match outcome {
                Ok(found) => {
                    format!(r#"{{"results":[],"notices":[],"read":{found}}}"#)
                }
                Err(error) => format!(
                    r#"{{"results":[],"notices":[],"read_error":{{"kind":"{}","message":"{}"}}}}"#,
                    error.kind, error.message
                ),
            });
        }
        if request.contains("READ_FLOOD") {
            for _ in 0..100_000 {
                if let Err(error) = omni::project_discovery::host::read(
                    r#"{"root":".","path":"@project/package.json"}"#,
                ) {
                    return Err(GuestError {
                        kind: error.kind,
                        message: error.message,
                    });
                }
            }
        }
        if request.contains("SPIN") {
            loop {
                std::hint::black_box(0u64);
            }
        }
        if request.contains("GROW") {
            let mut blocks = Vec::new();
            for _ in 0..4096 {
                blocks.push(vec![7u8; 1024 * 1024]);
            }
            std::hint::black_box(blocks);
        }
        if request.contains("TRAP") {
            panic!("fixture trap");
        }
        if request.contains("FLOOD") {
            return Ok("x".repeat(4096));
        }
        if request.contains("EMPTY") {
            return Ok(
                r#"{"results":[{"root":".","outcome":{"accepted":{"project":{}}}}]}"#
                    .into(),
            );
        }
        if request.contains("CLAIMS") {
            return Ok(r#"{"results":[{"root":".","outcome":{"declined":{}},"claims":[{"type":"workspace-membership","package_system":"cargo","workspace_root":".","member_root":"crates/core"}],"state":{"replace":{"version":1,"bytes":""}},"notices":[{"code":"test.notice","severity":"info","message":"fixture notice","path":null}]}]}"#.into());
        }
        let root = request
            .split("\"root\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or(".");
        if request.contains("DECLINE") {
            return Ok(format!(
                r#"{{"results":[{{"root":"{root}","outcome":{{"declined":{{}}}}}}]}}"#
            ));
        }
        let project = format!(
            r#"{{"results":[{{"root":"{root}","outcome":{{"accepted":{{"project":{{"name":"fixture","tasks":{{"build":{{"exec":{{"kind":"argv","argv":[{{"literal":"echo"}},{{"literal":"build"}}]}}}}}}}}}}}}}}]}}"#
        );
        Ok(project)
    }

    fn resolve_dependencies(_request: String) -> Result<String, GuestError> {
        Ok(r#"{"results":[]}"#.into())
    }

    fn observe(_request: String) -> Result<String, GuestError> {
        Ok(r#"{"notices":[],"inspection":[]}"#.into())
    }
}

export!(Fixture);

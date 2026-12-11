//! Test-only guest for the RFC 0024 H-case driver.
//!
//! It returns raw JSON candidates for wire-shape cases; the host validates
//! them with the same `omni_plugin` validators used for native plugins. It is
//! rejected by the production loader by world/export name.

wit_bindgen::generate!({ path: "wit", world: "conformance" });

struct Fixture;

impl exports::omni::conformance::case_runner::Guest for Fixture {
    fn run_case(case: String) -> String {
        // The host sends a fixture candidate as `echo:<json>`; the guest returns
        // the bytes unchanged so the host's decode and validators judge them.
        if let Some(candidate) = case.strip_prefix("echo:") {
            return candidate.to_owned();
        }
        match case.as_str() {
            "H03-declined-project" => {
                r#"{"root":"p","outcome":{"declined":{"project":{}}}}"#.into()
            }
            "H03-sibling-project" => {
                r#"{"root":"p","outcome":{"declined":{}},"project":{"name":"p"}}"#.into()
            }
            "H03-double-tag" => {
                r#"{"root":"p","outcome":{"accepted":{"project":{}},"declined":{}}}"#.into()
            }
            "H23-base-command" => {
                r#"{"base":true,"command":{"kind":"argv","argv":[{"literal":"x"}]}}"#.into()
            }
            "H08-command-alias" => {
                r#"{"command":{"kind":"argv","argv":[{"literal":"x"}]}}"#.into()
            }
            other => format!(r#"{{"case":"{other}"}}"#),
        }
    }
}

export!(Fixture);

use std::process::Command;

fn wit(path: &str) -> String {
    let output = Command::new("wasm-tools")
        .args(["component", "wit", path])
        .output()
        .expect("wasm-tools is required for the WIT check");
    assert!(
        output.status.success(),
        "wasm-tools failed for {path}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("WIT output is UTF-8")
}

#[test]
fn production_world_is_plain_and_has_no_wasm_ambient_imports() {
    let text = wit("wit/project-discovery");
    assert!(text.contains("world project-discovery"));
    assert!(text.contains("import host;"));
    assert!(text.contains("export hooks;"));
    for forbidden in ["wasi:", "async func", "stream<", "future<"] {
        assert!(
            !text.contains(forbidden),
            "production WIT contains forbidden `{forbidden}`: {text}"
        );
    }
}

#[test]
fn conformance_package_is_a_separate_test_only_package() {
    let text = wit("tests/fixtures/conformance-wit");
    assert!(text.contains("package omni:conformance@0.1.0"));
    assert!(text.contains("world conformance"));
    assert!(!text.contains("omni:project-discovery"));
}

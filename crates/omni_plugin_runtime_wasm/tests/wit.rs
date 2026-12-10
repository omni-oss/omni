use std::process::Command;

fn wit(path: &str) -> Option<String> {
    let output = match Command::new("wasm-tools")
        .args(["component", "wit", path])
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if std::env::var_os("CI").is_some() && !cfg!(windows) {
                panic!("wasm-tools 1.263.0 is required in CI");
            }
            eprintln!("skipping WIT check: wasm-tools is not installed");
            return None;
        }
        Err(error) => panic!("wasm-tools failed to start: {error}"),
    };
    assert!(
        output.status.success(),
        "wasm-tools failed for {path}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Some(String::from_utf8(output.stdout).expect("WIT output is UTF-8"))
}

#[test]
fn production_world_is_plain_and_has_no_wasm_ambient_imports() {
    let Some(text) = wit("wit/project-discovery") else {
        return;
    };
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
    let Some(text) = wit("tests/fixtures/conformance-wit") else {
        return;
    };
    assert!(text.contains("package omni:conformance@0.1.0"));
    assert!(text.contains("world conformance"));
    assert!(!text.contains("omni:project-discovery"));
}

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

#[cfg(feature = "plugin")]
#[test]
fn wit_package_and_interfaces_agree_with_contract_constants() {
    use omni_plugin::contract::MODULE_API_STR;
    use omni_plugin_runtime_wasm::discovery::{
        HOOKS_INTERFACE, HOST_INTERFACE, WIT_PACKAGE_VERSION,
    };

    assert_eq!(WIT_PACKAGE_VERSION, MODULE_API_STR);
    assert_eq!(
        HOST_INTERFACE,
        format!("omni:project-discovery/host@{MODULE_API_STR}")
    );
    assert_eq!(
        HOOKS_INTERFACE,
        format!("omni:project-discovery/hooks@{MODULE_API_STR}")
    );

    let wit_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("wit/project-discovery/project-discovery.wit");
    let wit_source =
        std::fs::read_to_string(&wit_path).expect("read production WIT");
    let expected_header =
        format!("package omni:project-discovery@{MODULE_API_STR};");
    assert_eq!(
        wit_source.lines().next(),
        Some(expected_header.as_str()),
        "WIT header must match contract constant `{expected_header}`"
    );
}

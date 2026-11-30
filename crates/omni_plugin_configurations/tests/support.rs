use omni_diagnostic::Diagnostic;
use omni_plugin_configurations::{
    PluginFeatureSupport, PluginHook, PluginRuntime, PluginSourceConfiguration,
    UnsupportedPluginFeature, validate_enabled_support,
};

fn parse(json: &str) -> PluginSourceConfiguration {
    serde_json::from_str(json).expect("valid activation entry")
}

const BUILTIN: &str = r#"{"source":"builtin","name":"@omni/javascript"}"#;
const LOCAL: &str = r#"{"source":"local","path":"./omni/plugins/company"}"#;

#[test]
fn empty_and_disabled_lists_need_no_features() {
    let none = PluginFeatureSupport {
        native_builtins: false,
        wasm: false,
    };
    validate_enabled_support(&[], none).expect("empty list passes");

    let disabled = parse(
        r#"{"source":"builtin","name":"@omni/javascript","enabled":false}"#,
    );
    validate_enabled_support(&[disabled], none)
        .expect("disabled entries need no feature");
}

#[test]
fn an_enabled_builtin_requires_the_native_builtins_feature() {
    let support = PluginFeatureSupport {
        native_builtins: false,
        wasm: true,
    };
    let error = validate_enabled_support(&[parse(BUILTIN)], support)
        .expect_err("an enabled builtin needs the native builtins feature");
    assert_eq!(error.feature(), "plugin-native-builtins");
    let text = error.to_string();
    assert!(text.contains("plugin-native-builtins"), "{text}");
    assert_eq!(error.code(), "plugin_configuration.unsupported_feature");
}

#[test]
fn an_enabled_external_plugin_requires_the_wasm_feature() {
    let support = PluginFeatureSupport {
        native_builtins: true,
        wasm: false,
    };
    let error = validate_enabled_support(&[parse(LOCAL)], support)
        .expect_err("an enabled external plugin needs the wasm runtime");
    assert_eq!(error.feature(), "plugin-wasm-rt");
    assert!(error.to_string().contains("plugin-wasm-rt"));
}

#[test]
fn full_feature_support_accepts_enabled_entries() {
    let support = PluginFeatureSupport {
        native_builtins: true,
        wasm: true,
    };
    validate_enabled_support(&[parse(BUILTIN), parse(LOCAL)], support)
        .expect("all required features are available");
}

#[test]
fn the_unsupported_feature_code_is_registered() {
    assert!(
        omni_codes::get("plugin_configuration.unsupported_feature").is_some(),
        "the diagnostic code must be registered"
    );
    let _ = UnsupportedPluginFeature::Missing {
        feature: "plugin-wasm-rt",
        locator: "local ./p".to_string(),
    };
    omni_codes::validate().expect("registry is valid");
}

#[test]
fn runtime_and_hook_wire_names_are_closed() {
    assert_eq!(
        serde_json::to_string(&PluginRuntime::Wasm).unwrap(),
        "\"wasm\""
    );
    assert_eq!(
        serde_json::to_string(&PluginHook::ResolveDependencies).unwrap(),
        "\"resolve_dependencies\""
    );
    assert!(serde_json::from_str::<PluginRuntime>("\"python\"").is_err());
    assert!(serde_json::from_str::<PluginHook>("\"explode\"").is_err());
}

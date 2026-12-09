//! RFC 0024 P14.2: the composition root's feature-support diagnostics.
//!
//! The file compiles in every feature configuration; each test is selected by
//! the features the executing build actually has.
#![allow(clippy::result_large_err)]

use std::path::Path;

use omni_context::{Context, ContextError};
use omni_diagnostic::Diagnostic as _;
use omni_tracing_subscriber::TracingConfig;
use system_traits::impls::RealSys;

fn context(
    root: &Path,
    plugins: &str,
) -> Result<Context<RealSys>, ContextError> {
    std::fs::write(
        root.join("workspace.omni.yaml"),
        format!("projects:\n  - nothing\nplugins:\n{plugins}"),
    )
    .expect("workspace");
    Context::new(
        RealSys,
        "dev",
        root,
        false,
        ".omni",
        None,
        &TracingConfig::disabled(),
    )
    .and_then(|context| context.with_builtin_plugin_discovery())
}

fn builtin(root: &Path) -> Result<Context<RealSys>, ContextError> {
    context(root, "  - source: builtin\n    name: \"@omni/rust\"\n")
}

fn external(root: &Path) -> Result<Context<RealSys>, ContextError> {
    context(root, "  - source: local\n    path: ./plugin\n")
}

#[allow(dead_code)]
fn assert_unsupported(error: ContextError, feature: &str) {
    assert_eq!(
        error.code(),
        "plugin_configuration.unsupported_feature",
        "{error}"
    );
    assert!(error.to_string().contains(feature), "{error}");
}

#[test]
#[cfg(all(feature = "plugin-native-builtins", feature = "plugin-wasm-rt"))]
fn default_accepts_builtin_and_external_activations() {
    let tmp = tempfile::tempdir().unwrap();
    builtin(tmp.path()).expect("builtin supported in the default build");
    external(tmp.path()).expect("external supported in the default build");
}

#[test]
#[cfg(all(
    feature = "plugin-native-builtins",
    not(feature = "plugin-wasm-rt")
))]
fn native_only_runs_native_and_rejects_external() {
    let tmp = tempfile::tempdir().unwrap();
    builtin(tmp.path()).expect("native builtin supported");
    let error = external(tmp.path()).expect_err("external rejected");
    assert_unsupported(error, "plugin-wasm-rt");
}

#[test]
#[cfg(all(
    feature = "plugin-wasm-rt",
    not(feature = "plugin-native-builtins")
))]
fn wasm_only_runs_external_and_rejects_builtin() {
    let tmp = tempfile::tempdir().unwrap();
    external(tmp.path()).expect("external supported");
    let error = builtin(tmp.path()).expect_err("builtin rejected");
    assert_unsupported(error, "plugin-native-builtins");
}

#[test]
#[cfg(not(any(
    feature = "plugin-native-builtins",
    feature = "plugin-wasm-rt"
)))]
fn minimal_rejects_builtin_and_external() {
    let tmp = tempfile::tempdir().unwrap();
    let builtin_error = builtin(tmp.path()).expect_err("builtin rejected");
    assert_unsupported(builtin_error, "plugin-native-builtins");
    let external_error = external(tmp.path()).expect_err("external rejected");
    assert_unsupported(external_error, "plugin-wasm-rt");
}

#[test]
#[cfg(not(feature = "plugin-host"))]
fn minimal_empty_plugins_attach_no_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("workspace.omni.yaml"),
        "projects:\n  - nothing\nplugins: []\n",
    )
    .expect("workspace");
    let context = Context::new(
        RealSys,
        "dev",
        tmp.path(),
        false,
        ".omni",
        None,
        &TracingConfig::disabled(),
    )
    .and_then(|context| context.with_builtin_plugin_discovery())
    .expect("empty plugin list accepted");
    assert!(!context.has_plugin_discovery());
}

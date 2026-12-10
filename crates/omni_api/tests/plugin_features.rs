//! P14.2: the P12 inspection surface survives without the plugin host.
//!
//! In a minimal build the command and API still exist and report `no-runtime`
//! instead of removing a merged surface.

#![cfg(not(feature = "plugin-host"))]

use omni_api::PluginAvailability;
use omni_context::Context;
use omni_tracing_subscriber::TracingConfig;
use system_traits::impls::RealSys;

#[test]
fn minimal_plugin_inspection_reports_no_runtime() {
    let response =
        omni_api::operations::plugin::PluginInspectionResponse::no_runtime();
    assert_eq!(response.availability, PluginAvailability::NoRuntime);
    assert!(response.inspection.is_none());
    assert!(response.task_cache.is_none());
    assert!(response.notices.is_empty());
}

#[tokio::test]
async fn minimal_handlers_report_no_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("workspace.omni.yaml"),
        "projects: []\nplugins: []\n",
    )
    .unwrap();
    let loaded = Context::new(
        RealSys,
        "dev",
        tmp.path(),
        false,
        ".omni",
        None,
        &TracingConfig::disabled(),
    )
    .unwrap()
    .with_builtin_plugin_discovery()
    .unwrap()
    .into_loaded()
    .await
    .unwrap();
    let inspect = omni_api::operations::plugin::handle_plugin_inspect(
        &loaded,
        omni_api::operations::plugin::PluginInspectRequest::default(),
    )
    .unwrap();
    assert_eq!(inspect.availability, PluginAvailability::NoRuntime);
    let list = omni_api::operations::plugin::handle_plugin_list(
        &loaded,
        omni_api::operations::plugin::PluginListRequest::default(),
    )
    .unwrap();
    assert_eq!(list.availability, PluginAvailability::NoRuntime);
}

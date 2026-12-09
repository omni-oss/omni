//! P14.2: the P12 inspection surface survives without the plugin host.
//!
//! In a minimal build the command and API still exist and report `no-runtime`
//! instead of removing a merged surface.

#![cfg(not(feature = "plugin-host"))]

use omni_api::PluginAvailability;

#[test]
fn minimal_plugin_inspection_reports_no_runtime() {
    let response =
        omni_api::operations::plugin::PluginInspectionResponse::no_runtime();
    assert_eq!(response.availability, PluginAvailability::NoRuntime);
    assert!(response.inspection.is_none());
    assert!(response.task_cache.is_none());
    assert!(response.notices.is_empty());
}

//! P12 plugin inspection API operations.

use omni_configurations::RedactCategory;
use omni_context::LoadedContext;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Why inspection data is or is not available.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum PluginAvailability {
    NoRuntime,
    NotPublished,
    Available,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PluginListRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginListEntry {
    pub effective_id: String,
    pub canonical_name: String,
    pub version: String,
    pub runtime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_manifest_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negotiated_api: Option<String>,
    pub inference_cache_eligible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inference_cache_reason: Option<String>,
    pub root_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginListResponse {
    pub availability: PluginAvailability,
    pub plugins: Vec<PluginListEntry>,
    pub omitted: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PluginInspectRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct PluginMetricsView {
    pub graph_builds: u64,
    pub negotiations: u64,
    pub dispatches: u64,
    pub inference_lookups: u64,
    pub inference_hits: u64,
    pub inference_misses: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginNoticeView {
    pub code: String,
    pub severity: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hook: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct PluginInspectionResponse {
    pub availability: PluginAvailability,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<serde_json::Value>")]
    pub inspection: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<serde_json::Value>")]
    pub task_cache: Option<serde_json::Value>,
    pub metrics: PluginMetricsView,
    pub notices: Vec<PluginNoticeView>,
    pub notices_omitted: u64,
}

/// Build the inspection report for a loaded context.
pub fn handle_plugin_inspect<TSys>(
    ctx: &LoadedContext<TSys>,
    req: PluginInspectRequest,
) -> eyre::Result<PluginInspectionResponse>
where
    TSys:
        omni_context::ContextSys + omni_task_executor::TaskExecutorSys + Clone,
{
    let availability = availability(ctx);
    let task_cache = if availability == PluginAvailability::Available {
        let config = omni_task_executor::ExecutionConfigBuilder::default()
            .call(omni_execution_plan::Call::all_tasks())
            .build()?;
        Some(serde_json::to_value(
            omni_task_executor::inspect_cache_eligibility(ctx, &config)?,
        )?)
    } else {
        None
    };
    let retained = ctx.retained_discovery();
    let metrics =
        retained.map_or_else(PluginMetricsView::default, |retained| {
            PluginMetricsView {
                graph_builds: retained.metrics.graph_builds,
                negotiations: retained.metrics.negotiations,
                dispatches: retained.metrics.dispatches,
                inference_lookups: retained.metrics.inference_lookups,
                inference_hits: retained.metrics.inference_hits,
                inference_misses: retained.metrics.inference_misses,
            }
        });
    let notices = retained.map_or_else(Vec::new, |retained| {
        retained
            .diagnostics
            .items
            .iter()
            .filter(|notice| {
                req.activation.as_deref().is_none_or(|activation| {
                    notice.activation.as_deref() == Some(activation)
                        || notice.activation.is_none()
                })
            })
            .map(|notice| PluginNoticeView {
                code: notice.code.clone(),
                severity: format!("{:?}", notice.severity).to_lowercase(),
                message: notice.message.clone(),
                activation: notice.activation.clone(),
                hook: notice.hook.clone(),
                root: notice
                    .root
                    .as_ref()
                    .map(|root| root.path().as_str().to_owned()),
                path: notice.path.as_ref().map(|path| path.as_str().to_owned()),
                count: notice.count,
            })
            .collect()
    });
    let mut inspection = match (availability, ctx.plugin_inspection()) {
        (PluginAvailability::Available, Some(inspection)) => {
            Some(serde_json::to_value(inspection)?)
        }
        _ => None,
    };
    if let Some(activation) = req.activation.as_deref()
        && let Some(value) = inspection.as_mut()
    {
        let mut matched = false;
        if let Some(activations) =
            value.get_mut("activations").and_then(|v| v.as_array_mut())
        {
            activations.retain(|value| {
                value.get("effective_id").and_then(|v| v.as_str())
                    == Some(activation)
            });
            matched = !activations.is_empty();
        }
        if let Some(roots) =
            value.get_mut("roots").and_then(|v| v.as_array_mut())
        {
            roots.retain_mut(|root| {
                if let Some(rows) =
                    root.get_mut("dispositions").and_then(|v| v.as_array_mut())
                {
                    rows.retain(|row| {
                        row.get("activation").and_then(|v| v.as_str())
                            == Some(activation)
                    });
                }
                if let Some(records) = root
                    .get_mut("field_provenance")
                    .and_then(|v| v.as_array_mut())
                {
                    records.retain(|record| {
                        record.get("winner").and_then(|v| v.as_str())
                            == Some(activation)
                            || record
                                .get("overridden")
                                .and_then(|v| v.as_array())
                                .is_some_and(|items| {
                                    items.iter().any(|item| {
                                        item.get("contributor")
                                            .and_then(|v| v.as_str())
                                            == Some(activation)
                                    })
                                })
                    });
                }
                if let Some(skips) =
                    root.get_mut("apply_skips").and_then(|v| v.as_array_mut())
                {
                    skips.retain(|skip| {
                        skip.get("activation").and_then(|v| v.as_str())
                            == Some(activation)
                    });
                }
                root.get("dispositions")
                    .and_then(|v| v.as_array())
                    .is_some_and(|rows| !rows.is_empty())
                    || root
                        .get("field_provenance")
                        .and_then(|v| v.as_array())
                        .is_some_and(|records| !records.is_empty())
                    || root
                        .get("apply_skips")
                        .and_then(|v| v.as_array())
                        .is_some_and(|skips| !skips.is_empty())
            });
        }
        if let Some(groups) = value
            .get_mut("claims")
            .and_then(|claims| claims.get_mut("groups"))
            .and_then(|v| v.as_array_mut())
        {
            groups.retain(|group| {
                group.get("activation").and_then(|v| v.as_str())
                    == Some(activation)
            });
        }
        if let Some(skipped) = value
            .get_mut("negotiation")
            .and_then(|negotiation| negotiation.get_mut("skipped_modules"))
            .and_then(|v| v.as_array_mut())
        {
            skipped.retain(|module| {
                module.get("activation").and_then(|v| v.as_str())
                    == Some(activation)
            });
        }
        if !matched {
            eyre::bail!(
                "unknown plugin activation `{activation}` ({} activation(s) omitted by the retained cap)",
                ctx.plugin_inspection()
                    .map_or(0, |inspection| inspection.omitted.activations)
            );
        }
    }
    let redactor = report_redactor(ctx)?;
    if let Some(value) = inspection.as_mut() {
        redact_inspection_value(value, &redactor);
    }
    let mut task_cache = task_cache;
    if let Some(value) = task_cache.as_mut() {
        redact_inspection_value(value, &redactor);
        bound_task_cache(value);
    }
    let mut notices = notices;
    for notice in &mut notices {
        notice.message = redact_locator(&notice.message, &redactor);
        if let Some(path) = notice.path.as_mut() {
            *path = redact_locator(path, &redactor);
        }
    }
    Ok(PluginInspectionResponse {
        availability,
        inspection,
        task_cache,
        metrics,
        notices,
        notices_omitted: retained
            .map_or(0, |retained| retained.diagnostics.omitted),
    })
}

/// Build an inspection response from entries + retained discovery, without
/// a full `LoadedContext` (used by `project print-config --plugins`).
pub fn handle_plugin_inspect_retained<TSys: omni_context::ContextSys>(
    ctx: &omni_context::Context<TSys>,
    retained: Option<&omni_context::plugin_discovery::RetainedDiscovery>,
) -> eyre::Result<PluginInspectionResponse> {
    let availability = if !ctx.has_plugin_discovery() {
        PluginAvailability::NoRuntime
    } else if retained.is_none() {
        PluginAvailability::NotPublished
    } else {
        PluginAvailability::Available
    };
    let redactor = report_redactor_for(ctx.workspace_configuration())?;
    let metrics =
        retained.map_or_else(PluginMetricsView::default, |retained| {
            PluginMetricsView {
                graph_builds: retained.metrics.graph_builds,
                negotiations: retained.metrics.negotiations,
                dispatches: retained.metrics.dispatches,
                inference_lookups: retained.metrics.inference_lookups,
                inference_hits: retained.metrics.inference_hits,
                inference_misses: retained.metrics.inference_misses,
            }
        });
    let notices = retained.map_or_else(Vec::new, |retained| {
        retained
            .diagnostics
            .items
            .iter()
            .map(|notice| PluginNoticeView {
                code: notice.code.clone(),
                severity: format!("{:?}", notice.severity).to_lowercase(),
                message: redact_locator(&notice.message, &redactor),
                activation: notice.activation.clone(),
                hook: notice.hook.clone(),
                root: notice
                    .root
                    .as_ref()
                    .map(|root| root.path().as_str().to_owned()),
                path: notice
                    .path
                    .as_ref()
                    .map(|path| redact_locator(path.as_str(), &redactor)),
                count: notice.count,
            })
            .collect()
    });
    let mut inspection = match (availability, retained) {
        (PluginAvailability::Available, Some(retained)) => {
            Some(serde_json::to_value(retained.inspection.as_ref())?)
        }
        _ => None,
    };
    if let Some(value) = inspection.as_mut() {
        redact_inspection_value(value, &redactor);
    }
    Ok(PluginInspectionResponse {
        availability,
        inspection,
        task_cache: None,
        metrics,
        notices,
        notices_omitted: retained
            .map_or(0, |retained| retained.diagnostics.omitted),
    })
}

/// Build the activation list.
pub fn handle_plugin_list<TSys: omni_context::ContextSys>(
    ctx: &LoadedContext<TSys>,
    _req: PluginListRequest,
) -> eyre::Result<PluginListResponse> {
    let availability = availability(ctx);
    let Some(inspection) = ctx.plugin_inspection() else {
        return Ok(PluginListResponse {
            availability,
            plugins: Vec::new(),
            omitted: 0,
        });
    };
    let redactor = report_redactor(ctx)?;
    let plugins = inspection
        .activations
        .iter()
        .map(|activation| PluginListEntry {
            effective_id: activation.effective_id.clone(),
            canonical_name: activation.canonical_name.clone(),
            version: activation.version.clone(),
            runtime: activation.runtime.clone(),
            artifact_entry: activation
                .artifact
                .as_ref()
                .map(|artifact| redact_locator(&artifact.entry, &redactor)),
            artifact_manifest_digest: activation
                .artifact
                .as_ref()
                .map(|artifact| artifact.manifest_digest.clone()),
            negotiated_api: activation.negotiated_api.clone(),
            inference_cache_eligible: activation.inference_cache.eligible,
            inference_cache_reason: activation.inference_cache.reason.clone(),
            root_count: activation.assigned_root_count,
        })
        .collect();
    Ok(PluginListResponse {
        availability,
        plugins,
        omitted: inspection.omitted.activations,
    })
}

fn availability<TSys: omni_context::ContextSys>(
    ctx: &LoadedContext<TSys>,
) -> PluginAvailability {
    if !ctx.has_plugin_discovery() {
        return PluginAvailability::NoRuntime;
    }
    if ctx.retained_discovery().is_none() {
        return PluginAvailability::NotPublished;
    }
    PluginAvailability::Available
}

fn report_redactor<TSys: omni_context::ContextSys>(
    ctx: &LoadedContext<TSys>,
) -> eyre::Result<omni_redact::Redactor> {
    report_redactor_for(ctx.workspace_configuration())
}

fn report_redactor_for(
    workspace: &omni_configurations::WorkspaceConfiguration,
) -> eyre::Result<omni_redact::Redactor> {
    let policy =
        omni_configurations::RedactPolicy::resolve(&[&workspace.redact]);
    let entries: Vec<(String, serde_json::Value)> = workspace
        .plugins
        .iter()
        .filter_map(|entry| entry.base().modules.project_discovery.as_ref())
        .flat_map(|module| {
            module
                .options
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
        })
        .collect();
    let refs: Vec<(&str, &serde_json::Value)> = entries
        .iter()
        .map(|(name, value)| (name.as_str(), value))
        .collect();
    Ok(policy.redactor_for_json(RedactCategory::Inputs, refs))
}

fn redact_locator(value: &str, redactor: &omni_redact::Redactor) -> String {
    let value = omni_redact::redact_url_userinfo(value).into_owned();
    redactor.redact(value).into_owned()
}

fn bound_task_cache(value: &mut serde_json::Value) {
    let mut omitted = serde_json::json!({
        "tasks": 0,
        "contradictions": 0,
        "unevaluated_conditions": 0,
        "paths": 0,
    });
    if let Some(tasks) = value.get_mut("tasks").and_then(|v| v.as_array_mut()) {
        if tasks.len() > 256 {
            omitted["tasks"] = serde_json::json!(tasks.len() - 256);
            tasks.truncate(256);
        }
        for task in tasks {
            if let Some(provenance) = task
                .get_mut("cache_enabled_provenance")
                .and_then(|v| v.as_object_mut())
            {
                let omitted_count = provenance
                    .get_mut("overridden")
                    .and_then(|v| v.as_array_mut())
                    .map(|overridden| {
                        let omitted_count = overridden.len().saturating_sub(16);
                        if omitted_count > 0 {
                            overridden.truncate(16);
                        }
                        normalize_paths(overridden, "file", &mut omitted);
                        omitted_count
                    })
                    .unwrap_or(0);
                if omitted_count > 0 {
                    provenance.insert(
                        "overridden_omitted".into(),
                        serde_json::json!(omitted_count),
                    );
                }
                normalize_path_object(provenance, "file", &mut omitted);
            }
        }
    }
    for key in ["contradictions", "unevaluated_conditions"] {
        if let Some(items) = value.get_mut(key).and_then(|v| v.as_array_mut()) {
            if items.len() > 64 {
                omitted[key] = serde_json::json!(items.len() - 64);
                items.truncate(64);
            }
            for item in items {
                if key == "contradictions"
                    && let Some(object) = item.as_object_mut()
                {
                    normalize_path_object(
                        object,
                        "dependent_file",
                        &mut omitted,
                    );
                    normalize_path_object(
                        object,
                        "dependency_file",
                        &mut omitted,
                    );
                }
            }
        }
    }
    if let Some(object) = value.as_object_mut() {
        object.insert("omitted".into(), omitted);
    }
}

fn normalize_path_object(
    object: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    omitted: &mut serde_json::Value,
) {
    if let Some(serde_json::Value::String(path)) = object.get_mut(key) {
        let normalized = path.replace('\\', "/");
        if normalized != *path {
            *path = normalized;
        }
    }
    // A path that is still absolute is omitted and counted.
    if let Some(serde_json::Value::String(path)) = object.get_mut(key)
        && path.starts_with('/')
        && !path.starts_with("//")
    {
        *object.get_mut(key).unwrap() = serde_json::Value::Null;
        omitted["paths"] =
            serde_json::json!(omitted["paths"].as_u64().unwrap_or(0) + 1);
    }
}

fn normalize_paths(
    items: &mut [serde_json::Value],
    key: &str,
    omitted: &mut serde_json::Value,
) {
    for item in items {
        if let Some(object) = item.as_object_mut() {
            normalize_path_object(object, key, omitted);
        }
    }
}

fn redact_inspection_value(
    value: &mut serde_json::Value,
    redactor: &omni_redact::Redactor,
) {
    fn field_is_user_text(key: &str) -> bool {
        matches!(
            key,
            "message"
                | "path"
                | "file"
                | "reference"
                | "entry"
                | "declared_scopes_error"
                | "dependent_file"
                | "dependency_file"
        )
    }
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                redact_inspection_value(item, redactor);
            }
        }
        serde_json::Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                if field_is_user_text(key)
                    && let Some(text) = value.as_str()
                {
                    let redacted = redact_locator(text, redactor);
                    *value = serde_json::Value::String(redacted);
                    continue;
                }
                redact_inspection_value(value, redactor);
            }
        }
        _ => {}
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use omni_context::{Context, ContextSys};
    use omni_tracing_subscriber::TracingConfig;

    use super::*;

    fn write(root: &std::path::Path, path: &str, contents: &str) {
        let path = root.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }

    async fn loaded<TSys: ContextSys>(
        sys: TSys,
        root: &std::path::Path,
    ) -> omni_context::LoadedContext<TSys> {
        Context::new(
            sys,
            "dev",
            root,
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap()
        .into_loaded_definitions_only_publishing()
        .await
        .unwrap()
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn list_and_inspect_report_the_builtin_activation() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);

        let loaded = loaded(system_traits::impls::RealSys, tmp.path()).await;
        let list =
            handle_plugin_list(&loaded, PluginListRequest::default()).unwrap();
        assert_eq!(list.availability, PluginAvailability::Available);
        let entry = list
            .plugins
            .iter()
            .find(|entry| entry.effective_id == "@omni/javascript")
            .expect("javascript activation");
        assert_eq!(entry.canonical_name, "@omni/javascript");
        assert!(entry.artifact_manifest_digest.is_some());
        assert_eq!(entry.negotiated_api.as_deref(), Some("0.1.0"));

        let response =
            handle_plugin_inspect(&loaded, PluginInspectRequest::default())
                .unwrap();
        assert_eq!(response.availability, PluginAvailability::Available);
        let inspection = response.inspection.expect("inspection");
        assert!(
            inspection["activations"]
                .as_array()
                .is_some_and(|activations| !activations.is_empty())
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn project_config_includes_plugins_only_when_requested() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
        let ctx = Context::new(
            system_traits::impls::RealSys,
            "dev",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_builtin_plugin_discovery()
        .unwrap();
        let plain =
            crate::operations::project::handle_project_config_with_plugins(
                &ctx,
                crate::operations::project::ProjectSelector::Name("app".into()),
                false,
            )
            .await
            .unwrap();
        assert!(plain.plugins.is_none());
        let inspected =
            crate::operations::project::handle_project_config_with_plugins(
                &ctx,
                crate::operations::project::ProjectSelector::Name("app".into()),
                true,
            )
            .await
            .unwrap();
        let plugins = inspected.plugins.expect("plugin report");
        assert_eq!(plugins.availability, PluginAvailability::Available);
    }

    #[tokio::test]
    async fn repeated_inspection_loads_use_a_fresh_input_budget() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"app"}"#);
        let registrations = omni_plugin_builtins::registrations().unwrap();
        let ctx = Context::new(
            system_traits::impls::RealSys,
            "dev",
            tmp.path(),
            false,
            "workspace.omni.yaml",
            None,
            &TracingConfig::disabled(),
        )
        .unwrap()
        .with_plugin_discovery(
            registrations,
            omni_plugin_builtins::host_config(),
            omni_context::plugin_discovery::DiscoveryOptions {
                enable_inference_cache: true,
                input_limits: Some(omni_input_view::InputLimits {
                    max_operations: 50,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let api =
            crate::OmniApi::new_with_sys(ctx, omni_messages::NoopSubscriber);
        for _ in 0..3 {
            let response = api.plugin_list().await.unwrap();
            assert_eq!(response.availability, PluginAvailability::Available);
        }
    }

    #[tokio::test]
    async fn a_redacted_option_value_is_not_printed() {
        let tmp = tempfile::tempdir().unwrap();
        write(
            tmp.path(),
            "workspace.omni.yaml",
            "projects:\n  - packages/*\nredact:\n  inputs:\n    only: [scripts]\nplugins:\n  - source: builtin\n    name: \"@omni/javascript\"\n    modules:\n      project_discovery:\n        options:\n          scripts:\n            exclude:\n              append: [s3]\n",
        );
        write(
            tmp.path(),
            "package.json",
            r#"{"workspaces":["packages/*"],"packageManager":"pnpm@9.1.0"}"#,
        );
        write(tmp.path(), "packages/app/package.json", r#"{"name":"s3"}"#);

        let loaded = loaded(system_traits::impls::RealSys, tmp.path()).await;
        let redactor = report_redactor(&loaded).unwrap();
        assert_eq!(redactor.redact("s3"), "<redacted>");
        assert_eq!(redactor.redact("available"), "available");
    }
}

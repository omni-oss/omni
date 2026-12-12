pub mod cache;
pub mod code;
pub mod generator;
pub mod hash;
pub mod ignore;
pub mod migrate;
pub mod plugin;
pub mod project;
pub mod projection;
pub mod remote_source;
pub mod task;
pub mod tool;
pub mod workspace;

use crate::model::*;

pub fn tool_list() -> Vec<rmcp::model::Tool> {
    tool_list_for_mode(false)
}

pub fn tool_list_for_mode(shared: bool) -> Vec<rmcp::model::Tool> {
    let schemas = ToolSchemas { shared };
    vec![
        schemas.noargs(
            "workspace_info",
            "Return workspace root, cache dir and env vars",
            true,
        ),
        schemas.typed::<ProjectListParams>(
            "project_list",
            "List runnable projects in the workspace; optionally include base templates and extends-only configs",
            true,
        ),
        schemas.typed::<ProjectConfigParams>(
            "project_config",
            "Return full configuration for a project, selected by name or by config file path, including its tasks",
            true,
        ),
        schemas.typed::<PluginListParams>(
            "plugin_list",
            "List enabled plugin activations from the accepted discovery pass; the read-only load may publish accepted inference records",
            true,
        ),
        schemas.typed::<PluginInspectParams>(
            "plugin_inspect",
            "Inspect the accepted plugin discovery pass, optionally one activation; the read-only load may publish accepted inference records",
            true,
        ),
        schemas.typed::<MigratePlanParams>(
            "migrate_plan",
            "Plan workspace configuration migrations without modifying any files; returns source/target schema versions, affected files, diffs and plan digest",
            true,
        ),
        schemas.noargs(
            "generator_list",
            "List all available generators in the workspace",
            true,
        ),
        schemas.typed::<GeneratorInspectParams>(
            "generator_inspect",
            "Inspect a generator's full input schema, options, validators and targets",
            true,
        ),
        schemas.typed::<GeneratorRunParams>(
            "generator_run",
            "Scaffold files using a generator. Concurrent runs within the same workspace are automatically serialized to prevent race conditions on shared files. Run generators sequentially rather than in parallel.",
            false,
        ),
        schemas.typed::<GeneratorValidateInputParams>(
            "generator_validate_input",
            "Validate input values against a generator's schema without running it",
            true,
        ),
        schemas.noargs(
            "hash_workspace",
            "Compute a content hash for the entire workspace",
            true,
        ),
        schemas.typed::<HashProjectParams>(
            "hash_project",
            "Compute a content hash for a single project (optionally scoped to tasks)",
            true,
        ),
        schemas.typed::<CacheStatsParams>(
            "cache_stats",
            "Return cache hit/miss/size statistics per project and task",
            true,
        ),
        schemas.typed::<CacheEligibilityParams>(
            "cache_eligibility",
            "Report each selected task's cache status (eligible, disabled, persistent, no-command, demoted) with the deciding tier, and list explicit cache.enabled contradictions with their declaring files. Reads configuration only; runs nothing",
            true,
        ),
        schemas.typed::<CachePruneParams>(
            "cache_prune",
            "Prune stale cache entries. dry_run=true (default) shows what would be deleted without deleting",
            false,
        ),
        schemas.typed::<TaskRunParams>(
            "task_run",
            "Execute named tasks with optional project/dir/dry_run filters",
            false,
        ),
        schemas.typed::<ExecCommandParams>(
            "exec_command",
            "Run an arbitrary command across projects",
            false,
        ),
        schemas.noargs(
            "tool_list",
            "List all available tools in the workspace",
            true,
        ),
        schemas.typed::<ToolInspectParams>(
            "tool_inspect",
            "Inspect a tool's input schema derived from its own inputs",
            true,
        ),
        if shared {
            schemas.typed::<SharedToolRunParams>(
                "tool_run",
                "Run a workspace tool by name with JSON input values and return its captured value",
                false,
            )
        } else { schemas.typed::<ToolRunParams>(
            "tool_run",
            "Run a workspace tool by name with JSON input values and return its captured value",
            false,
        ) },
        schemas.typed::<ProjectionSyncParams>(
            "projection_sync",
            "Materialize configured projections into the workspace via links, persisting the ledger. Idempotent; not read-only.",
            false,
        ),
        schemas.typed::<ProjectionStatusParams>(
            "projection_status",
            "Report the state of every recorded projection link (ok/missing/broken/drifted)",
            true,
        ),
        schemas.typed::<ProjectionUnlinkParams>(
            "projection_unlink",
            "Tear down the links recorded for a single projection source id",
            false,
        ),
        schemas.typed::<ProjectionPruneParams>(
            "projection_prune",
            "Remove ledger-recorded links whose destinations have become dangling",
            false,
        ),
        schemas.typed::<RemoteSourcesInstallParams>(
            "remote_sources_install",
            "Prefetch and pin every remote source declared in the workspace across the selected subsystems, including enabled plugin sources",
            false,
        ),
        schemas.typed::<IgnoreSyncParams>(
            "ignore_sync",
            "Maintain omni's managed block in the configured ignore files. dry_run previews the block; check reports staleness. Not read-only.",
            false,
        ),
        schemas.typed::<IgnoreCleanParams>(
            "ignore_clean",
            "Remove omni's managed block from every configured ignore file",
            false,
        ),
        schemas.typed::<CodeListParams>(
            "code_list",
            "List every error and notice code, optionally only one kind. Each entry has the same fields as code_explain",
            true,
        ),
        schemas.typed::<CodeExplainParams>(
            "code_explain",
            "Explain an error or notice code: kind, summary, explanation, level or audience, stability and related codes",
            true,
        ),
    ]
}

struct ToolSchemas {
    shared: bool,
}

impl ToolSchemas {
    fn typed<P: schemars::JsonSchema>(
        &self,
        name: &'static str,
        description: &'static str,
        read_only: bool,
    ) -> rmcp::model::Tool {
        if self.shared {
            tool_typed::<WorkspaceParams<P>>(name, description, read_only)
        } else {
            tool_typed::<P>(name, description, read_only)
        }
    }

    fn noargs(
        &self,
        name: &'static str,
        description: &'static str,
        read_only: bool,
    ) -> rmcp::model::Tool {
        if self.shared {
            self.typed::<EmptyParams>(name, description, read_only)
        } else {
            tool_noargs(name, description, read_only)
        }
    }
}

fn tool_noargs(
    name: &'static str,
    description: &'static str,
    read_only: bool,
) -> rmcp::model::Tool {
    use rmcp::model::{Tool, ToolAnnotations};
    use std::sync::Arc;
    let schema = Arc::new(
        serde_json::json!({"type": "object", "properties": {}})
            .as_object()
            .unwrap()
            .clone(),
    );
    let tool = Tool::new_with_raw(name, Some(description.into()), schema);
    tool.with_annotations(ToolAnnotations::new().read_only(read_only))
}

fn tool_typed<P: schemars::JsonSchema>(
    name: &'static str,
    description: &'static str,
    read_only: bool,
) -> rmcp::model::Tool {
    use rmcp::model::{Tool, ToolAnnotations};
    let schema_root = schemars::schema_for!(P);
    let schema_value = serde_json::to_value(&schema_root).unwrap();
    let schema_obj = schema_value.as_object().unwrap().clone();
    let schema = std::sync::Arc::new(schema_obj);
    let tool = Tool::new_with_raw(name, Some(description.into()), schema);
    tool.with_annotations(ToolAnnotations::new().read_only(read_only))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shared_schema_requires_one_string_directory() {
        let bound = tool_list();
        let shared = tool_list_for_mode(true);
        assert_eq!(bound.len(), shared.len());
        for (bound, shared) in bound.iter().zip(&shared) {
            assert_eq!(bound.name, shared.name);
            let required = shared.input_schema["required"].as_array().unwrap();
            assert_eq!(
                required.iter().filter(|v| *v == "working_dir").count(),
                1
            );
            assert_eq!(
                shared.input_schema["properties"]["working_dir"]["type"],
                "string"
            );
            if let Some(properties) = bound
                .input_schema
                .get("properties")
                .and_then(serde_json::Value::as_object)
            {
                for (key, value) in properties {
                    if key != "working_dir" {
                        assert_eq!(
                            &shared.input_schema["properties"][key],
                            value
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cache_eligibility_is_listed_and_read_only() {
        let tool = tool_list()
            .into_iter()
            .find(|t| t.name == "cache_eligibility")
            .expect("cache_eligibility is listed");
        assert_eq!(
            tool.annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(true)
        );
    }

    #[test]
    fn exposes_exactly_three_fixed_tool_entries() {
        let names: Vec<String> =
            tool_list().iter().map(|t| t.name.to_string()).collect();
        for expected in ["tool_list", "tool_inspect", "tool_run"] {
            assert!(
                names.iter().any(|n| n == expected),
                "missing MCP tool entry `{expected}`; got {names:?}"
            );
        }
        // Exactly three tool-subsystem entries, never one per workspace tool.
        let tool_entries =
            names.iter().filter(|n| n.starts_with("tool_")).count();
        assert_eq!(tool_entries, 3, "got {names:?}");
    }

    #[test]
    fn tool_run_is_not_read_only_but_list_and_inspect_are() {
        let by_name = |name: &str| {
            tool_list()
                .into_iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        let read_only = |t: &rmcp::model::Tool| {
            t.annotations.as_ref().and_then(|a| a.read_only_hint)
        };
        assert_eq!(read_only(&by_name("tool_list")), Some(true));
        assert_eq!(read_only(&by_name("tool_inspect")), Some(true));
        assert_eq!(read_only(&by_name("tool_run")), Some(false));
    }

    #[test]
    fn exposes_projection_tools_with_correct_read_only_flags() {
        let by_name = |name: &str| {
            tool_list()
                .into_iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("missing MCP tool entry `{name}`"))
        };
        let read_only = |t: &rmcp::model::Tool| {
            t.annotations.as_ref().and_then(|a| a.read_only_hint)
        };
        // Only status is read-only; sync/unlink/prune mutate the workspace.
        assert_eq!(read_only(&by_name("projection_status")), Some(true));
        assert_eq!(read_only(&by_name("projection_sync")), Some(false));
        assert_eq!(read_only(&by_name("projection_unlink")), Some(false));
        assert_eq!(read_only(&by_name("projection_prune")), Some(false));
    }

    #[test]
    fn exposes_ignore_tools_that_are_not_read_only() {
        let by_name = |name: &str| {
            tool_list()
                .into_iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("missing MCP tool entry `{name}`"))
        };
        let read_only = |t: &rmcp::model::Tool| {
            t.annotations.as_ref().and_then(|a| a.read_only_hint)
        };
        assert_eq!(read_only(&by_name("ignore_sync")), Some(false));
        assert_eq!(read_only(&by_name("ignore_clean")), Some(false));
    }

    #[test]
    fn migrate_plan_is_listed_and_read_only_and_apply_is_cli_only() {
        let tools = tool_list();
        let plan = tools
            .iter()
            .find(|t| t.name == "migrate_plan")
            .expect("migrate_plan is listed");
        assert_eq!(
            plan.annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(true)
        );
        assert!(
            !tools.iter().any(|t| t.name == "migrate_apply"),
            "migrate_apply must remain CLI-only"
        );
    }

    #[test]
    fn remote_sources_install_lists_plugins_and_is_not_read_only() {
        let tool = tool_list()
            .into_iter()
            .find(|t| t.name == "remote_sources_install")
            .expect("remote_sources_install is listed");
        assert_eq!(
            tool.annotations.as_ref().and_then(|a| a.read_only_hint),
            Some(false)
        );
        let plugins = &tool.input_schema["$defs"]["SubsystemSelection"]["properties"]
            ["plugins"];
        assert_eq!(plugins["type"], "boolean");
        let required =
            tool.input_schema["$defs"]["SubsystemSelection"]["required"]
                .as_array();
        assert!(
            required.is_none_or(|required| !required
                .iter()
                .any(|v| v == "plugins")),
            "plugins must be optional: {required:?}"
        );
    }

    #[test]
    fn project_tools_expose_selection_params() {
        let tools = tool_list();
        let properties = |name: &str| {
            let tool = tools
                .iter()
                .find(|t| t.name == name)
                .unwrap_or_else(|| panic!("missing MCP tool entry `{name}`"));
            assert_eq!(
                tool.annotations.as_ref().and_then(|a| a.read_only_hint),
                Some(true),
                "{name} must be read-only"
            );
            let mut keys = tool.input_schema["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("{name} has no properties"))
                .keys()
                .cloned()
                .collect::<Vec<_>>();
            keys.sort();
            let required = tool.input_schema.get("required").cloned();
            (keys, required)
        };

        let (list_keys, list_required) = properties("project_list");
        assert_eq!(list_keys, ["all", "include_base", "include_extended"]);
        assert_eq!(list_required, None);

        let (config_keys, config_required) = properties("project_config");
        assert_eq!(config_keys, ["include_plugins", "name", "path"]);
        assert_eq!(config_required, None);
    }
}

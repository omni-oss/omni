use clap::{Args, Subcommand};
use omni_api::{
    OmniApi, PluginInspectRequest, PluginInspectionResponse, PluginListResponse,
};
use omni_context::Context;
use omni_messages::NoopSubscriber;

#[derive(Args, Debug)]
pub struct PluginCommand {
    #[command(subcommand)]
    pub subcommand: PluginSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum PluginSubcommand {
    List(PluginListArgs),
    Inspect(PluginInspectArgs),
}

#[derive(Args, Debug)]
pub struct PluginListArgs {
    #[arg(long, help = "Print the result as JSON")]
    json: bool,
    #[arg(long, short, help = "Suppress load logs")]
    raw: bool,
}

#[derive(Args, Debug)]
pub struct PluginInspectArgs {
    #[arg(help = "Only inspect this effective activation id")]
    activation: Option<String>,
    #[arg(long, help = "Print the result as JSON")]
    json: bool,
    #[arg(long, short, help = "Suppress load logs")]
    raw: bool,
}

pub async fn run(command: &PluginCommand, ctx: &Context) -> eyre::Result<()> {
    let api = OmniApi::new_with_sys(ctx.clone(), NoopSubscriber);
    match &command.subcommand {
        PluginSubcommand::List(args) => {
            let _ = args.raw;
            let response = api.plugin_list().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&response)?);
            } else {
                print_list(&response);
            }
        }
        PluginSubcommand::Inspect(args) => {
            let _ = args.raw;
            let response = api
                .plugin_inspect(PluginInspectRequest {
                    activation: args.activation.clone(),
                })
                .await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&response)?);
            } else {
                print_inspect(&response);
            }
        }
    }
    Ok(())
}

fn print_list(response: &PluginListResponse) {
    if response.plugins.is_empty() {
        println!("no enabled plugins");
    }
    for plugin in &response.plugins {
        println!(
            "{}  {}@{}  {}  {}  {}",
            plugin.effective_id,
            plugin.canonical_name,
            plugin.version,
            plugin.runtime,
            plugin.negotiated_api.as_deref().unwrap_or("-"),
            if plugin.inference_cache_eligible {
                "ready".to_owned()
            } else {
                format!(
                    "reason:{}",
                    plugin.inference_cache_reason.as_deref().unwrap_or("-")
                )
            }
        );
    }
    if response.omitted > 0 {
        println!("{} more activation(s)", response.omitted);
    }
}

fn print_inspect(response: &PluginInspectionResponse) {
    if let Some(inspection) = &response.inspection {
        if let Some(activations) =
            inspection.get("activations").and_then(|v| v.as_array())
        {
            for activation in activations {
                println!(
                    "activation {} ({} {}, {})",
                    text(activation, "effective_id"),
                    text(activation, "canonical_name"),
                    text(activation, "version"),
                    text(activation, "runtime")
                );
                println!(
                    "  negotiated api: {}  cache: {}{}",
                    text(activation, "negotiated_api"),
                    if activation
                        .get("inference_cache")
                        .and_then(|v| v.get("eligible"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                    {
                        "ready"
                    } else {
                        "blocked"
                    },
                    activation
                        .get("inference_cache")
                        .and_then(|v| v.get("reason"))
                        .and_then(|v| v.as_str())
                        .map(|reason| format!(" ({reason})"))
                        .unwrap_or_default()
                );
                if let Some(slots) =
                    activation.get("dependencies").and_then(|v| v.as_array())
                {
                    for slot in slots {
                        let (declared_claims, declared_contributions) =
                            grant(slot, "declared");
                        let (effective_claims, effective_contributions) =
                            grant(slot, "effective");
                        println!(
                            "  slot {} -> {} (declared claims {}, contributions {}; effective claims {}, contributions {})",
                            text(slot, "slot"),
                            text(slot, "producer"),
                            declared_claims,
                            declared_contributions,
                            effective_claims,
                            effective_contributions
                        );
                    }
                }
                if let Some(scopes) =
                    activation.get("declared_scopes").and_then(|v| v.as_array())
                {
                    for scope in scopes {
                        println!(
                            "  scope include: {:?} exclude: {:?}",
                            scope
                                .get("include")
                                .unwrap_or(&serde_json::Value::Null),
                            scope
                                .get("exclude")
                                .unwrap_or(&serde_json::Value::Null)
                        );
                    }
                }
            }
        }
        if let Some(roots) = inspection.get("roots").and_then(|v| v.as_array())
        {
            for root in roots {
                println!(
                    "root {} ({})",
                    text(root, "root"),
                    root.get("project_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("-")
                );
                if let Some(rows) =
                    root.get("dispositions").and_then(|v| v.as_array())
                {
                    for row in rows {
                        let cache = row.get("cache");
                        println!(
                            "  {} filter:{} inference:{} cache:{}h/{}m",
                            text(row, "activation"),
                            text(row, "filter"),
                            text(row, "inference"),
                            cache
                                .and_then(|v| v.get("hits"))
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0),
                            cache
                                .and_then(|v| v.get("misses"))
                                .and_then(|v| v.as_u64())
                                .unwrap_or(0)
                        );
                    }
                }
                if let Some(records) =
                    root.get("field_provenance").and_then(|v| v.as_array())
                {
                    for record in records {
                        let overridden = record
                            .get("overridden")
                            .and_then(|v| v.as_array())
                            .map(|items| {
                                items
                                    .iter()
                                    .filter_map(|item| {
                                        item.get("contributor")
                                            .and_then(|v| v.as_str())
                                    })
                                    .collect::<Vec<_>>()
                                    .join(",")
                            })
                            .unwrap_or_default();
                        println!(
                            "  provenance {} {}: winner {} overridden [{}]{}",
                            text(record, "field"),
                            text(record, "tier"),
                            text(record, "winner"),
                            overridden,
                            if record
                                .get("masked_by_explicit")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false)
                            {
                                " masked"
                            } else {
                                ""
                            }
                        );
                    }
                }
                if let Some(skips) =
                    root.get("apply_skips").and_then(|v| v.as_array())
                {
                    for skip in skips {
                        println!(
                            "  skipped apply {} ({}): {}",
                            text(skip, "task"),
                            text(skip, "reason"),
                            text(skip, "activation")
                        );
                    }
                }
            }
        }
    }
    if let Some(task_cache) = &response.task_cache
        && let Some(tasks) = task_cache.get("tasks").and_then(|v| v.as_array())
    {
        let contradictions = task_cache
            .get("contradictions")
            .and_then(|v| v.as_array())
            .map_or(0, Vec::len);
        let contradictions_omitted = task_cache
            .get("omitted")
            .and_then(|v| v.get("contradictions"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        println!(
            "task cache: {contradictions} contradiction(s), {contradictions_omitted} omitted"
        );
        for task in tasks {
            println!(
                "  {} {} ({})",
                text(task, "task"),
                text(task, "status"),
                text(task, "cache_enabled_source")
            );
            if task
                .get("condition_unevaluated")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                println!("    condition not evaluated");
            }
            if let Some(provenance) = task.get("cache_enabled_provenance") {
                let file = provenance
                    .get("file")
                    .and_then(|v| v.as_str())
                    .unwrap_or("-");
                let declared_by = provenance
                    .get("declared_by")
                    .and_then(|v| v.as_str())
                    .unwrap_or("-");
                let scope = provenance
                    .get("scope")
                    .and_then(|v| v.as_str())
                    .unwrap_or("-");
                let overridden = provenance
                    .get("overridden")
                    .and_then(|v| v.as_array())
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|item| {
                                item.get("contributor").and_then(|v| v.as_str())
                            })
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    .unwrap_or_default();
                println!(
                    "    cache.enabled scope {scope}, declared by {declared_by}, file {file}, overridden [{overridden}]"
                );
            }
            if text(task, "status") == "demoted" {
                println!(
                    "    demoted via {} caused by {}",
                    text(task, "direct_dependency"),
                    text(task, "root_cause")
                );
            }
        }
    }
    for notice in &response.notices {
        println!("{}[{}] {}", notice.severity, notice.code, notice.message);
    }
    if response.notices_omitted > 0 {
        println!("{} more notice(s)", response.notices_omitted);
    }
}

fn text<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value.get(key).and_then(|v| v.as_str()).unwrap_or("-")
}

fn grant(value: &serde_json::Value, key: &str) -> (bool, bool) {
    let grant = value.get(key);
    (
        grant
            .and_then(|v| v.get("claims"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        grant
            .and_then(|v| v.get("contributions"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    )
}

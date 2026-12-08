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
                    activation
                        .get("effective_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("-"),
                    activation
                        .get("canonical_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("-"),
                    activation
                        .get("version")
                        .and_then(|v| v.as_str())
                        .unwrap_or("-"),
                    activation
                        .get("runtime")
                        .and_then(|v| v.as_str())
                        .unwrap_or("-")
                );
                println!(
                    "  negotiated api: {}",
                    activation
                        .get("negotiated_api")
                        .and_then(|v| v.as_str())
                        .unwrap_or("-")
                );
            }
        }
        if let Some(roots) = inspection.get("roots").and_then(|v| v.as_array())
        {
            for root in roots {
                println!(
                    "root {}",
                    root.get("root").and_then(|v| v.as_str()).unwrap_or("-")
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

use clap::{ArgGroup, Args, Subcommand};
use omni_api::{
    MigrateApplyRequest, MigrateApplyResponse, MigrateApplyStatus,
    MigratePlanResponse, MigratePlanStatus, OmniApi,
};
use omni_context::Context;
use omni_messages::NoopSubscriber;

#[derive(Args, Debug)]
pub struct MigrateCommand {
    #[command(subcommand)]
    pub subcommand: MigrateSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum MigrateSubcommand {
    #[command(
        about = "Plan workspace configuration migrations without modifying files"
    )]
    Plan(MigratePlanArgs),
    #[command(
        about = "Apply a planned workspace configuration migration or resume an interrupted run"
    )]
    Apply(MigrateApplyArgs),
}

#[derive(Args, Debug)]
pub struct MigratePlanArgs {
    #[arg(long, help = "Print the result as JSON")]
    pub json: bool,
}

#[derive(Args, Debug)]
#[command(group(
    ArgGroup::new("mode")
        .required(true)
        .args(["plan", "resume"]),
))]
pub struct MigrateApplyArgs {
    #[arg(
        long,
        value_name = "DIGEST",
        help = "Plan digest from `omni migrate plan` to apply"
    )]
    pub plan: Option<String>,
    #[arg(
        long,
        value_name = "DIGEST",
        help = "Plan digest of an interrupted migration journal to resume"
    )]
    pub resume: Option<String>,
    #[arg(long, help = "Print the result as JSON")]
    pub json: bool,
}

pub async fn run(command: &MigrateCommand, ctx: &Context) -> eyre::Result<()> {
    let api = OmniApi::new_with_sys(ctx.clone(), NoopSubscriber);
    match &command.subcommand {
        MigrateSubcommand::Plan(args) => {
            let response = api.migrate_plan().await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&response)?);
            } else {
                print_plan(&response);
            }
        }
        MigrateSubcommand::Apply(args) => {
            let response = api
                .migrate_apply(MigrateApplyRequest {
                    plan: args.plan.clone(),
                    resume: args.resume.clone(),
                })
                .await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&response)?);
            } else {
                print_apply(&response);
            }
        }
    }
    Ok(())
}

fn print_plan(plan: &MigratePlanResponse) {
    println!(
        "chain: {} (v{} -> v{})",
        plan.chain, plan.source_version, plan.target_version
    );
    println!("plan digest: {}", plan.plan_digest);
    match plan.status {
        MigratePlanStatus::UpToDate => {
            println!(
                "status: up to date (no transitions are defined for this release)"
            );
        }
        MigratePlanStatus::Ready => {
            println!(
                "status: ready (apply with `omni migrate apply --plan {}`)",
                plan.plan_digest
            );
        }
        MigratePlanStatus::ManualRequired => {
            println!("status: manual migration required");
        }
        MigratePlanStatus::RecoveryRequired => {
            println!(
                "status: recovery required (resume with `omni migrate apply --resume {}`)",
                plan.pending_recovery_digest
                    .as_deref()
                    .unwrap_or(&plan.plan_digest)
            );
        }
    }
    for file in &plan.files {
        let marker = if file.changed {
            "modified"
        } else {
            "unchanged"
        };
        println!("  [{marker}] {}", file.path);
        if !file.diff.is_empty() {
            println!("{}", file.diff);
        }
    }
    for item in &plan.unsupported {
        println!(
            "  [unsupported] {}: {} -> {} (guide: {})",
            item.path, item.boundary, item.upgrade_path, item.guide
        );
    }
    for step in &plan.manual_steps {
        println!(
            "  [manual] {}: {} (guide: {})",
            step.path, step.description, step.guide
        );
    }
}

fn print_apply(res: &MigrateApplyResponse) {
    let label = match res.status {
        MigrateApplyStatus::UpToDate => "up to date (zero writes)",
        MigrateApplyStatus::Applied => "applied",
        MigrateApplyStatus::Resumed => "resumed",
    };
    println!(
        "status: {label} (v{} -> v{}, plan {})",
        res.source_version, res.target_version, res.plan_digest
    );
    if let Some(backup) = &res.backup_dir {
        println!("backups: {backup}");
    }
    for file in &res.files {
        let marker = if file.changed { "updated" } else { "unchanged" };
        println!("  [{marker}] {}", file.path);
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::*;
    use crate::commands::{Cli, CliSubcommands};

    #[test]
    fn parses_migrate_plan_and_apply_flags() {
        let cli = Cli::try_parse_from(["omni", "migrate", "plan", "--json"])
            .expect("plan parses");
        match cli.subcommand {
            CliSubcommands::Migrate(MigrateCommand {
                subcommand: MigrateSubcommand::Plan(args),
            }) => assert!(args.json),
            _ => panic!("unexpected subcommand"),
        }

        let cli = Cli::try_parse_from([
            "omni", "migrate", "apply", "--plan", "abc123", "--json",
        ])
        .expect("apply --plan parses");
        match cli.subcommand {
            CliSubcommands::Migrate(MigrateCommand {
                subcommand: MigrateSubcommand::Apply(args),
            }) => {
                assert_eq!(args.plan.as_deref(), Some("abc123"));
                assert_eq!(args.resume, None);
                assert!(args.json);
            }
            _ => panic!("unexpected subcommand"),
        }

        let cli = Cli::try_parse_from([
            "omni", "migrate", "apply", "--resume", "def456",
        ])
        .expect("apply --resume parses");
        match cli.subcommand {
            CliSubcommands::Migrate(MigrateCommand {
                subcommand: MigrateSubcommand::Apply(args),
            }) => {
                assert_eq!(args.plan, None);
                assert_eq!(args.resume.as_deref(), Some("def456"));
                assert!(!args.json);
            }
            _ => panic!("unexpected subcommand"),
        }

        assert!(
            Cli::try_parse_from(["omni", "migrate", "apply"]).is_err(),
            "apply requires --plan or --resume"
        );
        assert!(
            Cli::try_parse_from([
                "omni", "migrate", "apply", "--plan", "a", "--resume", "b"
            ])
            .is_err(),
            "apply rejects both --plan and --resume"
        );
    }
}

use eyre::WrapErr as _;
use std::{collections::HashMap, time::Duration};

use base64::Engine;
use bytesize::ByteSize;
use clap::Subcommand;
use omni_api::{
    CachePruneRequest, CacheRemoteSetupRequest, CacheStatsRequest, OmniApi,
};
use omni_cache::PrunedCacheEntry;
use omni_context::Context;
use omni_messages::NoopSubscriber;
use owo_colors::OwoColorize;

#[derive(clap::Args)]
#[command(author, version, about = "Cache management commands")]
pub struct CacheCommand {
    #[command(subcommand)]
    subcommand: CacheSubcommands,
}

#[derive(Subcommand)]
pub enum CacheSubcommands {
    #[command(about = "Print the cache directory")]
    Dir,
    #[command(about = "Show statistics about the cache")]
    Stats {
        #[command(flatten)]
        args: StatsArgs,
    },
    #[command(
        about = "Show each selected task's cache eligibility and explicit cache.enabled contradictions, without running anything"
    )]
    Eligibility {
        #[command(flatten)]
        args: EligibilityArgs,
    },
    #[command(about = "Prune the local cache")]
    Prune {
        #[command(flatten)]
        args: PruneArgs,
    },
    #[command(
        about = "Generate an Ed25519 key pair for signing shared remote cache entries",
        long_about = "Generate an Ed25519 key pair for signing shared remote cache entries.\n\nThe private key is printed to standard output once and is never stored by omni. Run this where the output is not logged, and keep the key in the publishing job's secret store, never in the repository."
    )]
    Keygen,
    #[command(about = "Remote cache related commands")]
    Remote {
        // Boxed: the setup flags make this variant much larger than the others.
        #[command(flatten)]
        args: Box<RemoteArgs>,
    },
}

#[derive(clap::Args)]
pub struct StatsArgs {
    #[arg(
        long,
        short,
        help = "Filter the cache entries by exact project name. Glob characters are literal; use --project-pattern to match by glob"
    )]
    project: Vec<String>,

    #[arg(
        long,
        value_name = "GLOB",
        help = "Filter the cache entries by project names matching this glob. Repeatable, and may be combined with --project"
    )]
    project_pattern: Vec<String>,

    #[arg(
        long,
        short,
        help = "Filter the cache entries by exact stored (canonical) task name; an alias is not expanded, and a hint suggests the canonical name when one matches. Glob characters are literal; use --task-pattern to match by glob"
    )]
    task: Vec<String>,

    #[arg(
        long,
        value_name = "GLOB",
        help = "Filter the cache entries by task names matching this glob. Repeatable, and may be combined with --task"
    )]
    task_pattern: Vec<String>,

    #[arg(
        long,
        help = "Filter the cache entries by the directory the owning project resides in, accepts glob patterns. Only matches tasks present in the current workspace"
    )]
    dir: Vec<String>,

    #[arg(
        long,
        short,
        help = "Filter the cache entries by the task meta configuration, accepts CEL syntax. Only matches tasks present in the current workspace"
    )]
    meta: Option<String>,
}

#[derive(clap::Args, Debug)]
pub struct EligibilityArgs {
    #[arg(
        long,
        short,
        help = "Select the task with this exact name (a task or an alias, optionally `project#task`), for example `-t build`. At least one of --task or --task-pattern is required. Glob characters are literal; use --task-pattern to match by glob"
    )]
    task: Vec<String>,

    #[arg(
        long,
        value_name = "GLOB",
        help = "Select tasks whose name matches this glob. At least one of --task or --task-pattern is required. Repeatable, and may be combined with --task"
    )]
    task_pattern: Vec<String>,

    #[arg(
        long,
        short,
        help = "Filter to the project with this exact name. Glob characters are literal; use --project-pattern to match by glob"
    )]
    project: Vec<String>,

    #[arg(
        long,
        value_name = "GLOB",
        help = "Filter to projects whose name matches this glob. Repeatable, and may be combined with --project"
    )]
    project_pattern: Vec<String>,

    #[arg(long, help = "Filter to projects in directories matching this glob")]
    dir: Vec<String>,

    #[arg(
        long,
        short,
        help = "Filter the tasks based on the meta configuration, accepts CEL syntax"
    )]
    meta: Option<String>,

    #[arg(
        long,
        help = "Only inspect the selected tasks, not the tasks they depend on"
    )]
    ignore_dependencies: bool,

    #[arg(long, help = "Print the result as JSON")]
    json: bool,
}

#[derive(clap::Args, Debug)]
pub struct PruneArgs {
    #[arg(
        long,
        short,
        help = "Only prune entries whose task is still defined but whose digest is no longer current in any cache-sharing worktree. Fails if loading environment values would run a command substitution"
    )]
    stale: bool,

    #[arg(long, conflicts_with_all = ["stale", "dir", "meta"], help = "Only prune entries for tasks no longer defined in any cache-sharing worktree")]
    orphan: bool,

    #[arg(long, short, help = "Only prune entries older than this duration", value_parser = humantime::parse_duration)]
    older_than: Option<Duration>,

    #[arg(
        long,
        short,
        help = "Add filter to clear only cache entries that are larger than the given size"
    )]
    larger_than: Option<ByteSize>,

    #[arg(
        long,
        short,
        help = "Only prune entries belonging to a project with this exact name. Glob characters are literal; use --project-pattern to match by glob."
    )]
    project: Vec<String>,

    #[arg(
        long,
        value_name = "GLOB",
        help = "Add filter to clear only cache entries belonging to projects whose name matches this glob. Repeatable, and may be combined with --project"
    )]
    project_pattern: Vec<String>,

    #[arg(
        long,
        short,
        help = "Only prune entries belonging to a task with this exact stored (canonical) name; an alias is not expanded, and a hint suggests the canonical name when one matches. Glob characters are literal; use --task-pattern to match by glob."
    )]
    task: Vec<String>,

    #[arg(
        long,
        value_name = "GLOB",
        help = "Add filter to clear only cache entries belonging to tasks whose name matches this glob. Repeatable, and may be combined with --task"
    )]
    task_pattern: Vec<String>,

    #[arg(
        long,
        short,
        help = "Add filter to clear only cache entries whose task meta configuration matches the given expression, accepts CEL syntax. Only matches tasks present in the current workspace"
    )]
    meta: Option<String>,

    #[arg(
        long,
        help = "Add filter to clear only cache entries of projects residing in the given directory, accepts glob patterns"
    )]
    dir: Vec<String>,

    #[arg(long, short, action = clap::ArgAction::SetTrue, help = "Prune the cache without prompting for confirmation")]
    yes: bool,

    #[arg(long, short, action = clap::ArgAction::SetTrue, default_value_t = false, help = "Show the cache entries that would be deleted", conflicts_with = "yes")]
    dry_run: bool,
}

#[derive(clap::Args, Debug)]
pub struct RemoteArgs {
    #[clap(subcommand)]
    subcommand: RemoteSubcommands,
}

#[derive(Subcommand, Debug)]
pub enum RemoteSubcommands {
    #[command(about = "Setup remote caching")]
    Setup {
        #[command(flatten)]
        args: SetupArgs,
    },
}

#[derive(clap::Args, Debug)]
#[command(group = clap::ArgGroup::new("signing_key_source").multiple(false))]
pub struct SetupArgs {
    #[arg(
        long,
        short = 'b',
        help = "The endpoint base URL of the remote cache server"
    )]
    pub api_base_url: String,

    #[arg(long, short, help = "The API key of the remote cache server")]
    pub api_key: String,

    #[arg(long, short, help = "The tenant code of the remote cache server")]
    pub tenant: String,

    #[arg(
        long,
        short,
        help = "The organization code of the remote cache server"
    )]
    pub org: String,

    #[arg(long, short, help = "The workspace code of the remote cache server")]
    pub ws: String,

    #[arg(
        long,
        short,
        help = "The environment code of the remote cache server"
    )]
    pub env: Option<String>,

    #[arg(
        long,
        short,
        help = "Encrypt the remote cache configuration file",
        default_value_t = false
    )]
    pub secure: bool,

    #[arg(
        long,
        help = "Upload successful results to the remote cache (off by default)",
        default_value_t = false
    )]
    pub push: bool,

    #[arg(
        long,
        value_parser = ["isolated", "shared"],
        default_value = "isolated",
        help = "Where uploads go. `shared` needs the publish:artifacts scope"
    )]
    pub target: String,

    #[arg(
        long,
        default_value = "auto",
        value_parser = parse_scope,
        help = "The isolated scope label: `auto` (from the CI environment), `run` (the CI run id) or a literal such as `release`"
    )]
    pub scope: omni_configurations::ScopeConfig,

    #[arg(
        long,
        value_parser = clap::value_parser!(u64).range(1..),
        help = "Largest artifact to upload or download, in bytes. The server's own limit can only lower it"
    )]
    pub max_artifact_size: Option<u64>,

    #[arg(
        long,
        requires = "signing_key_source",
        help = "The id of this machine's signing key (see `omni cache keygen`); publishers only"
    )]
    pub signing_key_id: Option<String>,

    #[arg(
        long,
        group = "signing_key_source",
        requires = "signing_key_id",
        help = "The environment variable that holds the base64 private signing key. Needs `--signing-key-id`"
    )]
    pub signing_key_env: Option<String>,

    #[arg(
        long,
        group = "signing_key_source",
        requires = "signing_key_id",
        help = "A file that holds the base64 private signing key. Needs `--signing-key-id`"
    )]
    pub signing_key_file: Option<std::path::PathBuf>,

    #[arg(
        long,
        value_parser = ["auto", "off", "warn", "require"],
        help = "Verify signatures of shared entries; can only tighten the workspace's setting"
    )]
    pub verify: Option<String>,

    #[arg(
        long = "trusted-key",
        help = "Trust only this key id (repeatable); it must be one the workspace trusts"
    )]
    pub trusted_key: Vec<String>,
}

fn parse_scope(text: &str) -> Result<omni_configurations::ScopeConfig, String> {
    omni_configurations::ScopeConfig::parse(text)
}

pub async fn run(command: &CacheCommand, ctx: &Context) -> eyre::Result<()> {
    let api = OmniApi::new_with_sys(ctx.clone(), NoopSubscriber);

    match &command.subcommand {
        CacheSubcommands::Dir => {
            println!("{}", api.cache_dir().await.display());
        }

        CacheSubcommands::Keygen => {
            let pair = omni_remote_cache_client::generate_keypair()?;
            // The private key is shown once and never stored by omni: keep it in
            // the publisher's secret store, never in the repository.
            println!("Key id: {}", pair.id);
            println!();
            println!("Public key (commit this in workspace.omni.yaml):");
            println!("remote_cache:");
            println!("  signing:");
            println!("    trusted_keys:");
            println!("      - id: {}", pair.id);
            println!("        public_key: \"{}\"", pair.public_key);
            println!();
            println!(
                "Private key (secret; shown once; for the publishing job only):"
            );
            println!("{}", pair.private_key.as_str());
        }

        CacheSubcommands::Stats { args } => {
            let response = api
                .cache_stats(CacheStatsRequest {
                    project: args.project.clone(),
                    project_pattern: args.project_pattern.clone(),
                    task: args.task.clone(),
                    task_pattern: args.task_pattern.clone(),
                    dir: args.dir.clone(),
                    meta: args.meta.clone(),
                })
                .await?;
            let stats = &response.stats;
            for (i, project) in stats.projects.iter().enumerate() {
                println!("Project: {}", project.project_name);
                println!("  Tasks:");
                if project.tasks.is_empty() {
                    println!("    (No tasks)");
                } else {
                    for task in &project.tasks {
                        println!("    - Task: {}", task.task_name);
                        println!(
                                "      Created: {}",
                                task.created_timestamp
                                    .format(&time::format_description::well_known::Rfc3339)
                                    .unwrap()
                            );
                        if let Some(last_used) = task.last_used_timestamp {
                            println!(
                                    "      Last Used: {}",
                                    last_used
                                        .format(&time::format_description::well_known::Rfc3339)
                                        .unwrap()
                                );
                        } else {
                            println!("      Last Used: N/A");
                        }
                        println!("      File Sizes: {}", task.total_size);
                        if let Some(log_file) = &task.log_file {
                            println!("        Log: {}", log_file.size);
                        } else {
                            println!("        Log: N/A");
                        }
                        println!("        Meta: {}", task.meta_file.size);
                        if task.cached_files.is_empty() {
                            println!("        Cached Files: N/A");
                        } else {
                            println!(
                                "        Cached Files: {}",
                                task.cached_files_total_size
                            );
                        }
                    }
                }
                if i != stats.projects.len() - 1 {
                    println!();
                }
            }
            print_alias_hints(&response.hints);
        }

        CacheSubcommands::Eligibility { args } => {
            eligibility(&api, args).await?;
        }

        CacheSubcommands::Prune { args } => {
            prune(&api, args).await?;
        }

        CacheSubcommands::Remote { args } => match args.subcommand {
            RemoteSubcommands::Setup { ref args } => {
                api.cache_remote_setup(CacheRemoteSetupRequest {
                    api_base_url: args.api_base_url.clone(),
                    api_key: args.api_key.clone(),
                    tenant: args.tenant.clone(),
                    org: args.org.clone(),
                    ws: args.ws.clone(),
                    env: args.env.clone(),
                    secure: args.secure,
                    push: args.push,
                    target: if args.target == "shared" {
                        omni_configurations::RemoteTarget::Shared
                    } else {
                        omni_configurations::RemoteTarget::Isolated
                    },
                    scope: args.scope.clone(),
                    max_artifact_size: args.max_artifact_size,
                    signing_key: args.signing_key_id.clone().map(|id| {
                        omni_configurations::SigningKeyConfiguration {
                            id,
                            private_key_env: args.signing_key_env.clone(),
                            private_key_file: args.signing_key_file.clone(),
                        }
                    }),
                    verify: args.verify.as_deref().map(|v| match v {
                        "off" => omni_configurations::VerifyMode::Off,
                        "warn" => omni_configurations::VerifyMode::Warn,
                        "require" => omni_configurations::VerifyMode::Require,
                        _ => omni_configurations::VerifyMode::Auto,
                    }),
                    trusted_keys: (!args.trusted_key.is_empty())
                        .then(|| args.trusted_key.clone()),
                })
                .await
                .wrap_err(
                    "Failed to setup remote caching. Please check your credentials and try again.",
                )?;
            }
        },
    }

    Ok(())
}

/// Print advisory alias suggestions. They never change what is selected.
fn print_alias_hints(hints: &[omni_api::CacheAliasHint]) {
    for hint in hints {
        println!(
            "Hint: no cache entries are stored under `{}`; it is an alias of task `{}` in project `{}`. Stored entries use the canonical name: try `--project {} --task {}`",
            hint.selector,
            hint.canonical,
            hint.project,
            quote_shell_arg(&hint.project),
            quote_shell_arg(&hint.canonical)
        );
    }
}

fn is_plain_arg(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '/' | ':' | '@' | '+' | ',')
        })
}

/// POSIX shells: single quotes, with embedded `'` written as `'\''`.
fn quote_posix_arg(value: &str) -> String {
    if is_plain_arg(value) {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Windows `CreateProcess` / `CommandLineToArgvW` argument quoting: double
/// quotes, with embedded `"` escaped as `\"` and backslashes before a quote
/// (or the closing quote) doubled. This is advisory text only. It is not safe
/// for every shell: PowerShell still expands `$` and treats `,` and a leading
/// `@` specially, and `cmd.exe` expands `%VAR%` and treats `&`, `|`, `<`, `>`
/// outside this quoting. Paste unusual names with care.
fn quote_windows_arg(value: &str) -> String {
    if is_plain_arg(value) {
        return value.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in value.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Quote a raw name for the current platform's shell. Ordinary names are
/// printed unchanged.
fn quote_shell_arg(value: &str) -> String {
    if cfg!(windows) {
        quote_windows_arg(value)
    } else {
        quote_posix_arg(value)
    }
}

#[cfg(test)]
mod quote_tests {
    use super::*;

    #[test]
    fn ordinary_names_are_unchanged() {
        for n in ["web", "build-native", "a/b:c@1.0+x,y_z"] {
            assert_eq!(quote_posix_arg(n), n);
            assert_eq!(quote_windows_arg(n), n);
        }
    }

    #[test]
    fn posix_quotes_backslash_space_and_quote() {
        assert_eq!(quote_posix_arg("a\\b c"), "'a\\b c'");
        assert_eq!(quote_posix_arg("it's #1"), "'it'\\''s #1'");
        assert_eq!(quote_posix_arg("*"), "'*'");
        assert_eq!(quote_posix_arg(""), "''");
    }

    #[test]
    fn windows_quotes_backslash_space_and_quote() {
        assert_eq!(quote_windows_arg("a\\b c"), "\"a\\b c\"");
        assert_eq!(quote_windows_arg("a b\\"), "\"a b\\\\\"");
        assert_eq!(quote_windows_arg("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_windows_arg(""), "\"\"");
        assert_eq!(quote_windows_arg("a\\\"b"), "\"a\\\\\\\"b\"");
    }
}

async fn prune(
    api: &OmniApi<system_traits::impls::RealSys, omni_messages::NoopSubscriber>,
    args: &PruneArgs,
) -> eyre::Result<()> {
    tracing::debug!(?args, "prune");

    // Step 1: get the candidate list (always dry-run first).
    let request = CachePruneRequest {
        stale: args.stale,
        orphan: args.orphan,
        older_than: args.older_than,
        larger_than: args.larger_than,
        project: args.project.clone(),
        project_pattern: args.project_pattern.clone(),
        task: args.task.clone(),
        task_pattern: args.task_pattern.clone(),
        meta: args.meta.clone(),
        dir: args.dir.clone(),
        dry_run: true,
    };
    let prune_result = api.cache_prune(request.clone()).await?;
    print_alias_hints(&prune_result.hints);

    let pruned = prune_result.entries;

    if pruned.is_empty() {
        println!("No cache entries matched the given filters");
        return Ok(());
    }

    // Display the entries.
    if !args.dry_run {
        println!("--- Cache Entries ---");
    }
    display_pruned_entries(&pruned);

    let pruned_count = pruned.len();
    let project_count = pruned
        .iter()
        .map(|e| e.project_name.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();

    if args.dry_run {
        println!(
            "Dry mode enabled, would prune {} cache entries from {} projects",
            pruned_count, project_count,
        );
        return Ok(());
    }

    // Step 2: confirm and actually prune.
    if !args.yes {
        println!(
            "Are you sure you want to prune the cache ({} entries from {} projects)? [y/N]",
            pruned_count, project_count
        );
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        if input.trim() != "y" {
            println!("Aborting");
            return Ok(());
        }
        println!("Proceeding to prune the cache");
    }

    let (pruned_count, project_count) = if args.stale || args.orphan {
        let confirmed = api.cache_confirm_prune(request, pruned).await?;
        let projects = confirmed
            .entries
            .iter()
            .map(|entry| entry.project_name.as_str())
            .collect::<std::collections::HashSet<_>>();
        (confirmed.entries.len(), projects.len())
    } else {
        api.cache_force_prune(pruned).await?;
        (pruned_count, project_count)
    };
    println!(
        "{}",
        format!(
            "Pruned {} cache entries from {} projects",
            pruned_count, project_count
        )
        .red()
    );

    Ok(())
}

/// Group entries by project and then by the raw task name. Task names are not
/// rejoined with the project or split on `#`, so a task such as `b#c` keeps its
/// whole spelling.
fn group_pruned_entries(
    pruned: &[PrunedCacheEntry],
) -> HashMap<&str, HashMap<&str, Vec<&PrunedCacheEntry>>> {
    let mut grouped: HashMap<&str, HashMap<&str, Vec<&PrunedCacheEntry>>> =
        HashMap::new();
    for entry in pruned {
        grouped
            .entry(entry.project_name.as_str())
            .or_default()
            .entry(entry.task_name.as_str())
            .or_default()
            .push(entry);
    }
    grouped
}

fn display_pruned_entries(pruned: &[PrunedCacheEntry]) {
    let grouped = group_pruned_entries(pruned);

    for (project_name, entries) in grouped {
        println!("Project: {}", project_name);
        for (task_name, entries) in entries {
            println!("  Task: {}", task_name);
            for entry in entries {
                let hash = base64::engine::general_purpose::STANDARD
                    .encode(entry.digest.as_ref());
                println!(
                    "   {} {}({})",
                    hash,
                    match entry.stale {
                        omni_cache::StaleStatus::Unknown => "",
                        omni_cache::StaleStatus::Stale => "(stale) ",
                        omni_cache::StaleStatus::Fresh => "(fresh) ",
                    },
                    entry.size
                );
            }
        }
        println!();
    }
}

/// One task's text line: status, deciding tier, then the `cache.enabled`
/// provenance (`scope`, `declared by`, `file`, `overridden`). Names,
/// workspace-relative paths and ids only; nothing is printed for a part that
/// is unknown.
pub(crate) fn task_line(
    task: &omni_task_executor::InspectedTask,
    status: &str,
) -> String {
    let mut line = format!(
        "{}: {status} (tier: {})",
        task.task, task.cache_enabled_source
    );
    if let omni_task_executor::CacheStatus::Demoted {
        direct_dependency,
        root_cause,
    } = &task.status
    {
        line.push_str(&format!(
            " (dependency {direct_dependency}, root cause {root_cause})"
        ));
    }
    if task.condition_unevaluated {
        line.push_str(" [enabled condition not evaluated]");
    }
    let provenance = &task.cache_enabled_provenance;
    let mut parts = Vec::new();
    if let Some(scope) = &provenance.scope {
        parts.push(format!("scope: {scope}"));
    }
    if let Some(declared_by) = &provenance.declared_by {
        parts.push(format!("declared by: {declared_by}"));
    }
    if let Some(file) = &provenance.file {
        parts.push(format!("file: {}", file.display()));
    }
    if !provenance.overridden.is_empty() {
        let lost = provenance
            .overridden
            .iter()
            .map(|overridden| match &overridden.file {
                Some(file) => {
                    format!("{} ({})", overridden.contributor, file.display())
                }
                None => overridden.contributor.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("overridden: {lost}"));
    }
    if !parts.is_empty() {
        line.push_str(&format!(" [{}]", parts.join(", ")));
    }
    line
}

async fn eligibility(
    api: &OmniApi<system_traits::impls::RealSys, omni_messages::NoopSubscriber>,
    args: &EligibilityArgs,
) -> eyre::Result<()> {
    if args.task.is_empty() && args.task_pattern.is_empty() {
        eyre::bail!("select at least one task with --task or --task-pattern");
    }
    let response = api
        .task_cache_inspect(omni_api::TaskRunRequest {
            tasks: args.task_pattern.clone(),
            exact_tasks: args.task.clone(),
            ignore_dependencies: args.ignore_dependencies,
            filters: omni_api::TaskRunFilters {
                meta: args.meta.clone(),
                project: args.project.clone(),
                project_pattern: args.project_pattern.clone(),
                dir: args.dir.clone(),
                ..Default::default()
            },
            ..Default::default()
        })
        .await?;
    let inspection = response.inspection;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&inspection)?);
        return Ok(());
    }

    for task in &inspection.tasks {
        let status = serde_json::to_value(&task.status)?["status"]
            .as_str()
            .map_or_else(|| "unknown".to_owned(), |status| status.to_owned());
        println!("{}", task_line(task, &status));
    }
    if !inspection.contradictions.is_empty() {
        println!();
        println!("Contradictions:");
        for c in &inspection.contradictions {
            println!("  {}", c.message);
            for (task, file) in [
                (&c.dependent, &c.dependent_file),
                (&c.dependency, &c.dependency_file),
            ] {
                if let Some(file) = file {
                    println!("    {task}: {}", file.display());
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod signing_flag_tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        args: SetupArgs,
    }

    fn parse(extra: &[&str]) -> Result<Cli, clap::Error> {
        let mut argv = vec![
            "t", "-b", "http://h", "-a", "k", "-t", "t", "-o", "o", "-w", "w",
        ];
        argv.extend_from_slice(extra);
        Cli::try_parse_from(argv)
    }

    #[test]
    fn a_signing_key_needs_an_id_and_exactly_one_source() {
        let id = "0123456789abcdef";
        assert!(parse(&[]).is_ok());
        assert!(
            parse(&["--signing-key-id", id, "--signing-key-env", "K"]).is_ok()
        );
        assert!(
            parse(&["--signing-key-id", id, "--signing-key-file", "k"]).is_ok()
        );
        assert!(parse(&["--signing-key-id", id]).is_err());
        assert!(parse(&["--signing-key-env", "K"]).is_err());
        assert!(parse(&["--signing-key-file", "k"]).is_err());
        assert!(
            parse(&[
                "--signing-key-id",
                id,
                "--signing-key-env",
                "K",
                "--signing-key-file",
                "k",
            ])
            .is_err()
        );
        assert!(parse(&["--verify", "strict"]).is_err());
        assert!(
            parse(&[
                "--verify",
                "require",
                "--trusted-key",
                id,
                "--trusted-key",
                "ab"
            ])
            .is_ok()
        );
    }
}

#[cfg(test)]
mod pruned_display_tests {
    use bytesize::ByteSize;
    use omni_cache::{PrunedCacheEntry, StaleStatus};

    use super::group_pruned_entries;

    fn entry(project: &str, task: &str) -> PrunedCacheEntry {
        PrunedCacheEntry::new(
            project.to_string(),
            task.to_string(),
            [0; 32],
            ByteSize::b(1),
            std::path::PathBuf::from("/x"),
            StaleStatus::Unknown,
        )
    }

    #[test]
    fn a_task_name_containing_a_hash_keeps_its_whole_spelling() {
        let entries = [entry("a", "b#c"), entry("a#b", "c"), entry("a", "d")];
        let grouped = group_pruned_entries(&entries);
        assert_eq!(grouped["a"]["b#c"].len(), 1);
        assert_eq!(grouped["a"]["d"].len(), 1);
        assert_eq!(grouped["a#b"]["c"].len(), 1);
        assert!(!grouped["a"].contains_key("b"));
    }
}

#[cfg(test)]
mod provenance_text_tests {
    use omni_task_executor::{
        CacheEnabledProvenance, CacheStatus, InspectedTask,
        OverriddenContributor,
    };

    use super::task_line;

    fn task(tier: &str, provenance: CacheEnabledProvenance) -> InspectedTask {
        InspectedTask {
            task: "app#build".to_owned(),
            status: CacheStatus::Eligible,
            cache_enabled_source: tier.to_owned(),
            condition_unevaluated: false,
            cache_enabled_provenance: provenance,
        }
    }

    fn file(name: &str) -> std::path::PathBuf {
        std::iter::once("app")
            .chain(std::iter::once(name))
            .collect()
    }

    #[test]
    fn a_decided_task_names_scope_declarer_file_and_overridden() {
        let line = task_line(
            &task(
                "plugin",
                CacheEnabledProvenance {
                    scope: Some("task".to_owned()),
                    declared_by: Some("native".to_owned()),
                    file: Some(file("task.omni.yaml")),
                    overridden: vec![OverriddenContributor {
                        contributor: "frontend".to_owned(),
                        file: Some(file("frontend.omni.yaml")),
                    }],
                },
            ),
            "eligible",
        );
        assert_eq!(
            line,
            format!(
                "app#build: eligible (tier: plugin) [scope: task, declared by: native, file: {}, overridden: frontend ({})]",
                file("task.omni.yaml").display(),
                file("frontend.omni.yaml").display()
            )
        );
    }

    #[test]
    fn a_fallback_task_prints_only_its_status_and_tier() {
        let line = task_line(
            &task("host-fallback", CacheEnabledProvenance::default()),
            "eligible",
        );
        assert_eq!(line, "app#build: eligible (tier: host-fallback)");
    }

    /// The text line, the CLI `--json` shape and the MCP result carry the same
    /// provenance for every decision kind, with the decision's own tier, and
    /// never a value.
    #[test]
    fn text_json_and_mcp_share_the_provenance_fields() {
        let overridden_file = file("frontend.omni.yaml");
        let cases = [
            (
                "inherited",
                "project-explicit",
                CacheEnabledProvenance {
                    scope: Some("project".to_owned()),
                    file: Some(file("project.omni.yaml")),
                    ..Default::default()
                },
                serde_json::json!({
                    "scope": "project",
                    "declared_by": null,
                    "file": file("project.omni.yaml").display().to_string(),
                    "overridden": []
                }),
            ),
            (
                "overridden",
                "plugin",
                CacheEnabledProvenance {
                    scope: Some("task".to_owned()),
                    declared_by: Some("native".to_owned()),
                    overridden: vec![
                        OverriddenContributor {
                            contributor: "frontend".to_owned(),
                            file: Some(overridden_file.clone()),
                        },
                        OverriddenContributor {
                            contributor: "legacy".to_owned(),
                            file: None,
                        },
                    ],
                    ..Default::default()
                },
                serde_json::json!({
                    "scope": "task",
                    "declared_by": "native",
                    "file": null,
                    "overridden": [
                        {
                            "contributor": "frontend",
                            "file": overridden_file.display().to_string()
                        },
                        { "contributor": "legacy", "file": null }
                    ]
                }),
            ),
            (
                "fallback",
                "host-fallback",
                CacheEnabledProvenance::default(),
                serde_json::json!({
                    "scope": null,
                    "declared_by": null,
                    "file": null,
                    "overridden": []
                }),
            ),
            (
                "fileless",
                "task-explicit",
                CacheEnabledProvenance {
                    scope: Some("task".to_owned()),
                    ..Default::default()
                },
                serde_json::json!({
                    "scope": "task",
                    "declared_by": null,
                    "file": null,
                    "overridden": []
                }),
            ),
        ];
        for (case, tier, provenance, expected) in cases {
            let mut task = task("plugin", provenance.clone());
            task.cache_enabled_source = tier.to_owned();
            let text = task_line(&task, "eligible");
            let json = serde_json::to_value(&task).unwrap();
            let mcp = serde_json::to_value(
                omni_mcp_core::model::CacheEligibilityResult {
                    tasks: vec![task.clone()],
                    contradictions: Vec::new(),
                    unevaluated_conditions: Vec::new(),
                },
            )
            .unwrap();
            let from_json = &json["cache_enabled_provenance"];
            let from_mcp = &mcp["tasks"][0]["cache_enabled_provenance"];
            assert_eq!(from_json, from_mcp, "{case}");
            assert_eq!(from_json, &expected, "{case}");
            assert_eq!(
                from_json.as_object().unwrap().len(),
                4,
                "{case}: exactly the four documented fields"
            );
            for key in ["scope", "declared_by", "file", "overridden"] {
                assert!(from_json.get(key).is_some(), "{case}: {key}");
            }
            assert!(text.contains(tier), "{case}");
            if let Some(declared_by) = &provenance.declared_by {
                assert!(
                    text.contains(&format!("declared by: {declared_by}")),
                    "{case}"
                );
            }
            if let Some(file) = &provenance.file {
                assert!(text.contains(&file.display().to_string()), "{case}");
            }
            for lost in &provenance.overridden {
                assert!(text.contains(&lost.contributor), "{case}");
                if let Some(file) = &lost.file {
                    assert!(
                        text.contains(&file.display().to_string()),
                        "{case}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_fileless_override_prints_its_id_alone() {
        let line = task_line(
            &task(
                "plugin",
                CacheEnabledProvenance {
                    overridden: vec![OverriddenContributor {
                        contributor: "frontend".to_owned(),
                        file: None,
                    }],
                    ..Default::default()
                },
            ),
            "disabled",
        );
        assert_eq!(
            line,
            "app#build: disabled (tier: plugin) [overridden: frontend]"
        );
    }
}

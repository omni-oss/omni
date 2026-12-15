use std::path::PathBuf;

use clap::Args;
use eyre::Ok;
use maps::{map, unordered_map};
use omni_generator::RunConfig;
use omni_prompt::CliInputProvider;
use system_traits::{EnvCurrentDirAsync, impls::RealSys};
use tempfile::tempdir;
use value_bag::ValueBag;

use crate::commands::{
    generator_common_args::GeneratorRunCommonArgs,
    generator_utils::get_input_values,
};

#[derive(Args, Debug)]
pub struct InitCommand {
    #[command(flatten)]
    pub args: InitArgs,
}

#[derive(Args, Debug)]
pub struct InitArgs {
    #[arg(
        group = "source",
        short,
        long,
        help = "The git repository URL to clone for initializing the workspace"
    )]
    git: Option<String>,

    #[arg(
        long,
        help = "The git revision to use when cloning the repository (e.g., branch, tag, or commit hash"
    )]
    git_rev: Option<String>,

    #[arg(
        short,
        long,
        help = "The output directory for the initialized workspace"
    )]
    output: Option<PathBuf>,

    #[command(flatten)]
    common: GeneratorRunCommonArgs,
}

pub async fn run(command: &InitCommand) -> eyre::Result<()> {
    let dir = tempdir()?;
    let sys = RealSys;
    let current_dir = sys.env_current_dir_async().await?;
    let output_dir = command.args.output.as_deref().unwrap_or(&current_dir);

    if command.args.git_rev.is_some() && command.args.git.is_none() {
        eyre::bail!(
            "Git revision specified without a git repository URL. Provide a git repository using the --git option when specifying a git revision."
        );
    }

    if let Some(url) = &command.args.git {
        eprintln!(
            "Cloning repository from {}...",
            omni_redact::redact_url_userinfo(url)
        );
        omni_git_utils::clone_repo(
            &sys,
            url,
            command.args.git_rev.as_deref(),
            dir.path(),
        )
        .await?;
        eprintln!("Repository cloned successfully.");
    } else {
        eyre::bail!(
            "No source provided for initialization. Please provide a git repository using the --git option."
        );
    }

    let primary_generator =
        omni_generator::discover_one_in_dir(dir.path(), &sys).await?;

    let generator = if let Some(generator) = primary_generator {
        generator
    } else {
        eyre::bail!(
            "No primary generator is found, generators used as initializer must have one generator config in the root of the source folder"
        );
    };

    let all_generators =
        omni_generator::discover(dir.path(), &["**"], &sys).await?;

    eprintln!("Found {} generator(s) in the source.", all_generators.len());

    let pre_exec_values = get_input_values(&command.args.common.value);

    let context_values = unordered_map! {
        "output_dir".to_string() => ValueBag::from_serde1(&output_dir.to_string_lossy()).to_owned(),
        "current_dir".to_string() => ValueBag::from_serde1(&current_dir).to_owned(),
    };

    let input_provider = CliInputProvider::default();
    let target_overrides = unordered_map!();
    let env = map!();
    let run_config = RunConfig::builder()
        .available_generators(all_generators.as_slice())
        .output_dir(output_dir)
        .workspace_dir(output_dir)
        .target_overrides(&target_overrides)
        .current_dir(&current_dir)
        .context_values(&context_values)
        .env(&env)
        .use_input_defaults(command.args.common.use_defaults)
        .input_values(&pre_exec_values)
        .input_provider(&input_provider)
        .subscriber(&omni_messages::NoopSubscriber)
        .contained_reads(false)
        .build();

    omni_generator::run(&generator, &run_config, &sys).await?;

    Ok(())
}

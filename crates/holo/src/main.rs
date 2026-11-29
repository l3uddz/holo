//! `holo`: an extensible server management CLI.
//!
//! Built-in subcommands are compiled in. Any other subcommand `holo <name>`
//! runs an external plugin, `holo-<name>`: the one installed with
//! `holo plugin add`, or else the one found on `PATH`.

mod plugin;

use std::ffi::OsString;
use std::io::{self, IsTerminal as _};
use std::process::ExitCode;

use anyhow::Result;
use clap::{CommandFactory as _, Parser, Subcommand};
use clap_verbosity_flag::{InfoLevel, Verbosity};
use holo_config::Config;
use tracing::error;
use tracing::level_filters::LevelFilter;

#[derive(Debug, Parser)]
#[command(
    name = "holo",
    version,
    about = "Extensible server management CLI",
    after_help = "Other commands run the `holo-<name>` plugin, e.g. `holo foo` runs `holo-foo`: the one installed with `holo plugin add`, or else the one on PATH."
)]
struct Cli {
    #[command(flatten)]
    verbosity: Verbosity<InfoLevel>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show or change host preferences exported as HOLO_* variables
    Config(holo_config::ConfigArgs),

    /// Manage a Docker Compose stack of core/* and app/* services
    Docker(holo_docker::DockerArgs),

    /// Store key settings for stacks, such as tokens, passed on as variables
    Env(holo_config::EnvArgs),

    /// Install, list and remove plugins from GitHub releases
    Plugin(holo_update::PluginArgs),

    /// Register Docker stacks so commands can target them by name
    Stack(holo_docker::StackArgs),

    /// Update holo and its plugins to their latest releases
    Update(holo_update::UpdateArgs),

    #[command(external_subcommand)]
    External(Vec<OsString>),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let level = cli.verbosity.tracing_level_filter();
    init_logging(level);
    run(cli.command, level).unwrap_or_else(|err| {
        error!("{err:#}");
        ExitCode::FAILURE
    })
}

fn run(command: Command, level: LevelFilter) -> Result<ExitCode> {
    let config = Config::load()?;
    match command {
        Command::Config(args) => holo_config::run(&args, config)?,
        Command::Docker(args) => holo_docker::run(&args, &config)?,
        Command::Env(args) => holo_config::run_env(&args, config)?,
        Command::Plugin(args) => {
            holo_update::run_plugin(&args, &config, env!("CARGO_PKG_VERSION"), &builtins())?;
        }
        Command::Stack(args) => holo_docker::run_stack(&args, config)?,
        Command::Update(args) => {
            return holo_update::run_update(&args, &config, env!("CARGO_PKG_VERSION"));
        }
        Command::External(command_line) => return plugin::run(&command_line, &config, level),
    }
    Ok(ExitCode::SUCCESS)
}

/// The names of the built-in commands, including clap's `help`, which a
/// plugin may not take.
fn builtins() -> Vec<String> {
    let mut command = Cli::command();
    command.build();
    command
        .get_subcommands()
        .map(|subcommand| subcommand.get_name().to_owned())
        .collect()
}

/// Logs go to stderr so stdout stays clean for command output. Timestamps
/// and targets are shown only at debug and trace.
fn init_logging(level: LevelFilter) {
    let detailed = level >= LevelFilter::DEBUG;
    let builder = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(io::stderr)
        .with_ansi(io::stderr().is_terminal())
        .with_target(detailed);
    if detailed {
        builder.init();
    } else {
        builder.without_time().init();
    }
}

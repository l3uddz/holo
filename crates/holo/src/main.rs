//! `holo`: an extensible server management CLI.
//!
//! Built-in subcommands are compiled in. Any other subcommand `holo <name>`
//! runs an external plugin, `holo-<name>`: the one installed with
//! `holo plugin add`, or else the one found on `PATH`.

mod plugin;

use std::ffi::OsString;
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
    /// Back up host preferences, stacks and app data
    Backup(holo_backup::BackupArgs),

    #[command(name = "__helper", hide = true)]
    Helper(holo_backup::HelperArgs),

    /// Show or change host preferences exported as HOLO_* variables
    Config(holo_config::ConfigArgs),

    /// Manage Docker Compose services in registered stacks
    Docker(holo_docker::DockerArgs),

    /// Store key settings for stacks, such as tokens, passed on as variables
    Env(holo_config::EnvArgs),

    /// Install, list and remove plugins from GitHub releases
    Plugin(holo_update::PluginArgs),

    /// Restore data from a backup run
    Restore(holo_backup::RestoreArgs),

    /// Register Docker stacks so commands can target them by name
    Stack(holo_docker::StackArgs),

    /// Check the host, such as the btrfs filesystem of `data_dir`
    System(holo_system::SystemArgs),

    /// View stacks and run holo commands in a terminal UI
    Tui,

    /// Update holo and its plugins to their latest releases
    Update(holo_update::UpdateArgs),

    #[command(external_subcommand)]
    External(Vec<OsString>),
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => return parse_error(&err),
    };
    let level = cli.verbosity.tracing_level_filter();
    holo_log::init(level);
    run(cli.command, level).unwrap_or_else(|err| {
        if let Some(interrupted) = err.downcast_ref::<holo_docker::Interrupted>() {
            error!("{interrupted}");
            return interrupted.exit_code();
        }
        if let Some(interrupted) = err.downcast_ref::<holo_backup::Interrupted>() {
            return backup_interrupted(interrupted);
        }
        if let Some(skipped) = err.downcast_ref::<holo_backup::Skipped>() {
            tracing::warn!("{skipped}");
            return ExitCode::FAILURE;
        }
        error!("{err:#}");
        ExitCode::FAILURE
    })
}

/// Prints clap's error and returns its exit code, except for `holo env
/// set`, whose arguments may be secrets: clap's text can repeat one, so a
/// fixed message replaces it.
fn parse_error(err: &clap::Error) -> ExitCode {
    if err.use_stderr() && is_env_set(std::env::args_os().skip(1)) {
        eprintln!(
            "error: holo env set could not read its arguments; put a value that starts \
             with `-` after `--`, as in `holo env set NAME -- VALUE`, or leave the value \
             out to give it on stdin"
        );
        return ExitCode::from(2);
    }
    let _ = err.print();
    ExitCode::from(u8::try_from(err.exit_code()).unwrap_or(2))
}

/// Whether the first two arguments that are not options are `env` and
/// `set`.
fn is_env_set(args: impl Iterator<Item = OsString>) -> bool {
    let mut words = args.filter(|arg| !arg.as_encoded_bytes().starts_with(b"-"));
    words.next().is_some_and(|word| word == "env") && words.next().is_some_and(|word| word == "set")
}

fn backup_interrupted(interrupted: &holo_backup::Interrupted) -> ExitCode {
    if let Some(failure) = interrupted.failure() {
        error!("{failure:#}");
    }
    if interrupted.after_backup() {
        tracing::warn!("{interrupted}");
    } else {
        holo_log::note!("{interrupted}");
    }
    ExitCode::from(130)
}

fn run(command: Command, level: LevelFilter) -> Result<ExitCode> {
    if let Command::Helper(args) = command {
        return holo_backup::run_helper(args);
    }
    let config = Config::load()?;
    let success = |()| ExitCode::SUCCESS;
    match command {
        Command::Backup(args) => holo_backup::run_backup(&args, &config, env!("CARGO_PKG_VERSION")),
        Command::Helper(_) => Ok(ExitCode::FAILURE),
        Command::Config(args) => holo_config::run(&args, config).map(success),
        Command::Docker(args) => holo_docker::run(&args, config).map(success),
        Command::Env(args) => holo_config::run_env(&args, config).map(success),
        Command::Plugin(args) => {
            holo_update::run_plugin(&args, &config, env!("CARGO_PKG_VERSION"), &builtins())
                .map(success)
        }
        Command::Restore(args) => holo_backup::run_restore(&args, &config),
        Command::Stack(args) => holo_docker::run_stack(&args, config).map(success),
        Command::System(args) => holo_system::run(&args, &config).map(success),
        Command::Tui => holo_tui::run(command_tree()).map(success),
        Command::Update(args) => holo_update::run_update(&args, &config, env!("CARGO_PKG_VERSION")),
        Command::External(command_line) => plugin::run(&command_line, &config, level),
    }
}

fn command_tree() -> clap::Command {
    let mut command = Cli::command();
    command.build();
    command
}

/// The names of the built-in commands, including clap's `help`, which a
/// plugin may not take.
fn builtins() -> Vec<String> {
    command_tree()
        .get_subcommands()
        .map(|subcommand| subcommand.get_name().to_owned())
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn palette_covers_the_cli() {
        let errors = holo_tui::check(&super::command_tree());
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }
}

//! `holo`: an extensible server management CLI.
//!
//! Built-in subcommands are compiled in. Any other subcommand `holo <name>`
//! runs an external plugin, `holo-<name>`: the one installed with
//! `holo plugin add`, or else the one found on `PATH`.

mod plugin;

use std::ffi::OsString;
use std::io::Write as _;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use clap::error::ErrorKind;
use clap::{CommandFactory as _, Parser, Subcommand};
use clap_complete::Shell;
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
    /// Print instructions for coding agents that work with holo
    Agent(holo_agent::AgentArgs),

    /// Back up host preferences, stacks and app data
    Backup(holo_backup::BackupArgs),

    #[command(name = "__helper", hide = true)]
    Helper(holo_backup::HelperArgs),

    /// Generate shell completion scripts for bash, zsh, fish, elvish, or PowerShell
    Completions {
        /// Shell to generate completions for
        #[arg(value_enum)]
        shell: Shell,
    },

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

/// Prints clap's error and returns its exit code. clap's text can repeat an
/// argument, so a fixed message replaces it where one may be a secret: for
/// `holo env set`, and for a command with `--set <question>=<answer>`, unless
/// clap's text names only options.
fn parse_error(err: &clap::Error) -> ExitCode {
    if err.use_stderr() && is_env_set(std::env::args_os().skip(1)) {
        eprintln!(
            "error: holo env set could not read its arguments; put a value that starts \
             with `-` after `--`, as in `holo env set NAME -- VALUE`, or leave the value \
             out to give it on stdin"
        );
        return ExitCode::from(2);
    }
    let names_only_options = matches!(
        err.kind(),
        ErrorKind::ArgumentConflict | ErrorKind::MissingRequiredArgument
    );
    if err.use_stderr() && !names_only_options && has_set(std::env::args_os().skip(1)) {
        eprintln!(
            "error: holo could not read an argument; write each answer as `--set \
             <question>=<answer>`, without a space around `=`, and check the other options with \
             `--help`"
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

/// Whether an argument is `--set`, also with its value after `=`.
fn has_set(mut args: impl Iterator<Item = OsString>) -> bool {
    args.any(|arg| arg == "--set" || arg.as_encoded_bytes().starts_with(b"--set="))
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

fn with_config(run: impl FnOnce(Config) -> Result<ExitCode>) -> Result<ExitCode> {
    run(Config::load()?)
}

fn run(command: Command, level: LevelFilter) -> Result<ExitCode> {
    let success = |()| ExitCode::SUCCESS;
    match command {
        Command::Helper(args) => holo_backup::run_helper(args),
        Command::Completions { shell } => write_completions(shell).map(success),
        Command::Agent(args) => {
            with_config(|config| holo_agent::run(&args, &config, env!("CARGO_PKG_VERSION")))
        }
        Command::Backup(args) => {
            with_config(|config| holo_backup::run_backup(&args, &config, env!("CARGO_PKG_VERSION")))
        }
        Command::Config(args) => with_config(|config| holo_config::run(&args, config).map(success)),
        Command::Docker(args) => with_config(|config| holo_docker::run(&args, config)),
        Command::Env(args) => {
            with_config(|config| holo_config::run_env(&args, config).map(success))
        }
        Command::Plugin(args) => with_config(|config| {
            holo_update::run_plugin(&args, &config, env!("CARGO_PKG_VERSION"), &builtins())
                .map(success)
        }),
        Command::Restore(args) => with_config(|config| holo_backup::run_restore(&args, &config)),
        Command::Stack(args) => {
            with_config(|config| holo_docker::run_stack(&args, config).map(success))
        }
        Command::System(args) => with_config(|config| holo_system::run(&args, &config)),
        Command::Tui => with_config(|_| holo_tui::run(command_tree()).map(success)),
        Command::Update(args) => {
            with_config(|config| holo_update::run_update(&args, &config, env!("CARGO_PKG_VERSION")))
        }
        Command::External(command_line) => {
            with_config(|config| plugin::run(&command_line, &config, level))
        }
    }
}

fn command_tree() -> clap::Command {
    let mut command = Cli::command();
    command.build();
    command
}

fn write_completions(shell: Shell) -> Result<()> {
    let mut buf = Vec::new();
    let mut command = without_hidden(&Cli::command());
    command.build();
    clap_complete::generate(shell, &mut command, "holo", &mut buf);
    holo_log::stdout()
        .write_all(&buf)
        .context("failed to write completions to stdout")
}

/// Rebuilds `source` without hidden subcommands (such as `__helper`) or hidden
/// arguments so AOT shell completion scripts never expose internal items.
fn without_hidden(source: &clap::Command) -> clap::Command {
    let args: Vec<_> = source
        .get_arguments()
        .filter(|arg| !arg.is_hide_set())
        .cloned()
        .collect();
    let visible: std::collections::HashSet<_> = args.iter().map(clap::Arg::get_id).collect();
    let groups: Vec<_> = source
        .get_groups()
        .filter_map(|group| filter_group(group, &visible))
        .collect();
    let mut cmd = clap::Command::new(source.get_name().to_owned())
        .aliases(
            source
                .get_visible_aliases()
                .map(str::to_owned)
                .collect::<Vec<_>>(),
        )
        .args(args)
        .groups(groups)
        .subcommands(
            source
                .get_subcommands()
                .filter(|sub| !sub.is_hide_set())
                .map(without_hidden),
        )
        .disable_help_subcommand(source.is_disable_help_subcommand_set())
        .disable_help_flag(source.is_disable_help_flag_set())
        .disable_version_flag(source.is_disable_version_flag_set())
        .args_conflicts_with_subcommands(source.is_args_conflicts_with_subcommands_set())
        .subcommand_required(source.is_subcommand_required_set())
        .allow_external_subcommands(source.is_allow_external_subcommands_set())
        .propagate_version(source.is_propagate_version_set());
    if let Some(about) = source.get_about() {
        cmd = cmd.about(about.clone());
    }
    if let Some(long_about) = source.get_long_about() {
        cmd = cmd.long_about(long_about.clone());
    }
    if let Some(version) = source.get_version() {
        cmd = cmd.version(version.to_owned());
    }
    cmd
}

fn filter_group(
    group: &clap::ArgGroup,
    visible: &std::collections::HashSet<&clap::Id>,
) -> Option<clap::ArgGroup> {
    let args: Vec<_> = group
        .get_args()
        .filter(|id| visible.contains(id))
        .cloned()
        .collect();
    if args.is_empty() {
        return None;
    }
    let mut copy = group.clone();
    Some(
        clap::ArgGroup::new(group.get_id().clone())
            .args(args)
            .multiple(copy.is_multiple())
            .required(group.is_required_set()),
    )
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
    use clap::Parser as _;

    /// The inline code spans outside fenced blocks of a Markdown text.
    fn code_spans(text: &str) -> Vec<&str> {
        let mut fenced = false;
        let mut spans = Vec::new();
        for line in text.lines() {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
            } else if !fenced {
                spans.extend(line.split('`').skip(1).step_by(2));
            }
        }
        spans
    }

    /// Fills each `<placeholder>` of a command with a value the CLI takes.
    fn fill(word: &str) -> String {
        let mut filled = String::new();
        let mut rest = word;
        while let Some((before, after)) = rest.split_once('<') {
            let (name, tail) = after.split_once('>').unwrap();
            filled.push_str(before);
            filled.push_str(match name {
                "key" => "data_dir",
                "topic" => "services",
                "template" => "caddy",
                other => other,
            });
            rest = tail;
        }
        filled.push_str(rest);
        filled
    }

    proptest::proptest! {
        #[test]
        fn proptest_interleaved_flags_preserve_env_set_detection(
            before in proptest::collection::vec("-[vq]{1,3}", 0..4),
            between in proptest::collection::vec("-[vq]{1,3}", 0..4),
            name in "[A-Z]{1,16}",
        ) {
            let words = before.into_iter().chain(["env".into()]).chain(between);
            let matches = |verb: &str| {
                let args = words.clone().chain([verb.to_owned(), name.clone()]);
                super::is_env_set(args.map(Into::into))
            };
            assert!(matches("set"));
            assert!(!matches("get"));
        }

        #[test]
        fn proptest_inline_answers_are_sensitive_even_with_non_utf8_bytes(
            bytes in proptest::collection::vec(1u8..=255, 0..64),
        ) {
            use std::os::unix::ffi::OsStringExt as _;

            let value = super::OsString::from_vec(bytes);
            let matches = |prefix: &str| {
                let mut answer = super::OsString::from(prefix);
                answer.push(&value);
                super::has_set(["docker".into(), "new".into(), answer].into_iter())
            };
            assert!(matches("--set=password="));
            assert!(!matches("--settings="));
        }
    }

    #[test]
    fn every_holo_command_in_the_agent_texts_parses() {
        let commands = holo_agent::texts()
            .flat_map(code_spans)
            .filter(|span| span.starts_with("holo "))
            .collect::<Vec<_>>();
        assert!(commands.len() > 20, "{commands:?}");
        for command in commands {
            let args = command.split_whitespace().map(fill);
            match super::Cli::try_parse_from(args) {
                Ok(cli) => assert!(
                    !matches!(cli.command, super::Command::External(_)),
                    "`{command}` names no built-in command"
                ),
                Err(err) => assert!(
                    matches!(err.kind(), clap::error::ErrorKind::DisplayHelp),
                    "`{command}` does not parse: {err}"
                ),
            }
        }
    }

    #[test]
    fn palette_covers_the_cli() {
        let errors = holo_tui::check(&super::command_tree());
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }

    #[test]
    fn without_hidden_keeps_visible_arg_groups_and_drops_hidden_only_groups() {
        let source = clap::Command::new("demo")
            .arg(clap::Arg::new("visible").long("visible"))
            .arg(clap::Arg::new("secret").long("secret").hide(true))
            .group(
                clap::ArgGroup::new("mixed")
                    .args(["visible", "secret"])
                    .multiple(true)
                    .required(true),
            )
            .group(clap::ArgGroup::new("hidden_only").args(["secret"]));

        let filtered = super::without_hidden(&source);
        let groups: Vec<_> = filtered.get_groups().collect();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].get_id(), "mixed");
        let group_args: Vec<_> = groups[0].get_args().map(clap::Id::as_str).collect();
        assert_eq!(group_args, ["visible"]);
        assert!(groups[0].is_required_set());
        assert!(groups[0].clone().is_multiple());
        assert!(filtered.clone().try_get_matches_from(["demo"]).is_err());
        assert!(
            filtered
                .try_get_matches_from(["demo", "--visible", "ok"])
                .is_ok()
        );
    }
}

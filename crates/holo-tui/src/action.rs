use std::fmt;
use std::process::Command;

use anyhow::Result;

pub(crate) use holo_backup::overview::{EXPECTED_TARGET_ENV, ExpectedBackupTarget as BackupTarget};

/// Configures [`EXPECTED_TARGET_ENV`] on a child `holo` command: always clears
/// any inherited value first, and sets the encoded bound target when present.
pub(crate) fn apply_backup_target_env(
    command: &mut Command,
    target: Option<&BackupTarget>,
) -> Result<()> {
    command.env_remove(EXPECTED_TARGET_ENV);
    if let Some(target) = target {
        command.env(EXPECTED_TARGET_ENV, target.encode()?);
    }
    Ok(())
}

const PANE_COMMANDS: &[&str] = &[
    "agent",
    "agent init",
    "completions",
    "config list",
    "config get",
    "config set",
    "config unset",
    "config path",
    "env list",
    "env unset",
    "env path",
    "stack ls",
    "stack add",
    "stack new",
    "stack rm",
    "stack enable",
    "stack disable",
    "docker up",
    "docker down",
    "docker config",
    "docker ls",
    "docker ps",
    "docker restart",
    "docker enable",
    "docker disable",
    "docker new",
    "docker templates",
    "docker templates check",
    "docker templates render",
    "backup ls",
    "backup show",
    "backup rm",
    "backup schedule show",
    "backup verify",
    "plugin ls",
    "plugin add",
    "plugin rm",
    "system btrfs status",
    "system doctor",
];

const TERMINAL_COMMANDS: &[&str] = &[
    "env get",
    "env set",
    "docker logs",
    "docker exec",
    "docker configure",
    "docker override",
    "backup create",
    "backup upload",
    "backup prune",
    "backup schedule daily",
    "backup schedule weekly",
    "backup schedule off",
    "restore",
    "system btrfs nocow",
];

const CONFIRM_COMMANDS: &[&str] = &[
    "docker up",
    "docker down",
    "docker restart",
    "stack rm",
    "plugin rm",
    "env unset",
    "backup rm",
    "backup upload",
    "backup schedule off",
];

const UPDATE: &str = "update";
pub(crate) const CHECK_ID: &str = "check";
const CHECK: &str = "--check";
const DRY_RUN: &str = "--dry-run";
/// A template can ask questions, so `docker new` needs the terminal then.
const NEW: &str = "docker new";
const TEMPLATE: &str = "--template";
const DRY_RUN_COMMANDS: &[&str] = &[
    "backup create",
    "backup prune",
    "restore",
    "system btrfs nocow",
];

pub(crate) fn routed_paths() -> impl Iterator<Item = &'static str> {
    PANE_COMMANDS
        .iter()
        .chain(TERMINAL_COMMANDS)
        .chain(std::iter::once(&UPDATE))
        .copied()
}

pub(crate) fn command_paths() -> impl Iterator<Item = &'static str> {
    routed_paths().chain(CONFIRM_COMMANDS.iter().copied())
}

pub(crate) fn policy_flags() -> impl Iterator<Item = (&'static str, &'static str, &'static str)> {
    DRY_RUN_COMMANDS
        .iter()
        .map(|&path| (path, "dry_run", DRY_RUN))
        .chain([(UPDATE, CHECK_ID, CHECK)])
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Destination {
    Pane,
    Terminal,
    Restart,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Action {
    pub(crate) args: Vec<String>,
    pub(crate) destination: Destination,
    pub(crate) confirm: bool,
    /// Index in `args` from which words are replaced with `<command>` in the
    /// terminal banner (used for `docker exec` so command arguments stay out
    /// of terminal scrollback).
    pub(crate) redact_from: Option<usize>,
    /// Backup repository identity bound at menu/shortcut creation time.
    pub(crate) backup_target: Option<BackupTarget>,
}

impl Action {
    pub(crate) fn builtin(path: &str, options: Vec<String>, positionals: Vec<String>) -> Self {
        let checks_update = path == UPDATE && has_flag(&options, CHECK);
        let destination = match path {
            UPDATE if !checks_update => Destination::Restart,
            NEW if has_option(&options, TEMPLATE) => Destination::Terminal,
            _ if checks_update || PANE_COMMANDS.contains(&path) => Destination::Pane,
            _ => Destination::Terminal,
        };
        let confirm = destination == Destination::Restart
            || CONFIRM_COMMANDS.contains(&path)
            || (DRY_RUN_COMMANDS.contains(&path) && !has_flag(&options, DRY_RUN));

        let mut args: Vec<_> = path.split_whitespace().map(str::to_owned).collect();
        args.extend(options);
        if positionals.iter().any(|word| word.starts_with('-')) {
            args.push("--".into());
        }
        let redact_from = (path == "docker exec" && positionals.len() > 1).then(|| args.len() + 1);
        args.extend(positionals);
        Self {
            args,
            destination,
            confirm,
            redact_from,
            backup_target: None,
        }
    }

    pub(crate) fn with_backup_target(mut self, target: BackupTarget) -> Self {
        self.backup_target = Some(target);
        self
    }

    pub(crate) fn plugin(args: Vec<String>) -> Self {
        Self {
            args,
            destination: Destination::Terminal,
            confirm: false,
            redact_from: None,
            backup_target: None,
        }
    }

    /// The command line shown on the terminal before running this action.
    /// Redacts `docker exec` command arguments so secrets stay out of
    /// scrollback while keeping `self.args` unchanged for execution.
    pub(crate) fn banner(&self) -> String {
        let Some(index) = self.redact_from else {
            return self.to_string();
        };
        let prefix = &self.args[..index.min(self.args.len())];
        let mut out = format_words(prefix);
        if !prefix.iter().any(|word| word == "--") {
            out.push_str(" --");
        }
        out.push_str(" <command>");
        out
    }
}

fn format_words(words: &[String]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("holo");
    for word in words {
        if word.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
            let _ = write!(out, " {word:?}");
        } else {
            let _ = write!(out, " {word}");
        }
    }
    out
}

fn has_flag(options: &[String], flag: &str) -> bool {
    options.iter().any(|word| word == flag)
}

/// Whether `options` sets `option`, as `--option value` or `--option=value`.
fn has_option(options: &[String], option: &str) -> bool {
    options.iter().any(|word| {
        word.strip_prefix(option)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&format_words(&self.args))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_commands_and_confirms_only_when_required() {
        use Destination::{Pane, Restart, Terminal};
        for (path, options, destination, confirm) in [
            ("agent", &[][..], Pane, false),
            ("agent init", &[], Pane, false),
            ("completions", &[], Pane, false),
            ("docker up", &[], Pane, true),
            ("docker down", &[], Pane, true),
            ("docker config", &[], Pane, false),
            ("docker ps", &[], Pane, false),
            ("docker restart", &[], Pane, true),
            ("docker logs", &[], Terminal, false),
            ("docker exec", &[], Terminal, false),
            ("stack rm", &[], Pane, true),
            ("plugin rm", &[], Pane, true),
            ("env unset", &[], Pane, true),
            ("env get", &[], Terminal, false),
            ("env set", &[], Terminal, false),
            ("docker override", &[], Terminal, false),
            ("docker templates check", &[], Pane, false),
            ("docker templates render", &[], Pane, false),
            ("docker configure", &[], Terminal, false),
            ("docker new", &["--image=nginx:1.27"], Pane, false),
            ("docker new", &["--template=plex"], Terminal, false),
            ("docker new", &["--template", "plex"], Terminal, false),
            ("backup create", &[], Terminal, true),
            ("backup create", &["--dry-run"], Terminal, false),
            ("backup upload", &[], Terminal, true),
            ("backup prune", &[], Terminal, true),
            ("backup prune", &["--dry-run"], Terminal, false),
            ("backup ls", &["--remote"], Pane, false),
            ("backup ls", &["--all"], Pane, false),
            ("backup show", &[], Pane, false),
            ("backup verify", &[], Pane, false),
            ("backup rm", &[], Pane, true),
            ("backup schedule daily", &["--at=02:30"], Terminal, false),
            ("backup schedule weekly", &["--day=sat"], Terminal, false),
            ("backup schedule off", &[], Terminal, true),
            ("backup schedule show", &[], Pane, false),
            ("system btrfs status", &[], Pane, false),
            ("system btrfs nocow", &[], Terminal, true),
            ("system btrfs nocow", &["--dry-run"], Terminal, false),
            ("system doctor", &[], Pane, false),
            ("restore", &[], Terminal, true),
            ("restore", &["--dry-run"], Terminal, false),
            ("update", &[], Restart, true),
            ("update", &["--check"], Pane, false),
            ("future command", &[], Terminal, false),
        ] {
            // Even a positional named like a policy flag must not skip confirmation.
            let action = Action::builtin(
                path,
                options.iter().map(|word| (*word).into()).collect(),
                vec!["--dry-run".into()],
            );
            assert_eq!(
                (action.destination, action.confirm),
                (destination, confirm),
                "{path} {options:?}"
            );
        }
    }

    #[test]
    fn redacts_exec_command_words_in_terminal_banner_without_changing_args() {
        let plain = Action::builtin(
            "docker exec",
            vec!["--user=root".into()],
            vec!["apps/web".into(), "env-check".into(), "secret-val".into()],
        );
        assert_eq!(
            plain.args,
            [
                "docker",
                "exec",
                "--user=root",
                "apps/web",
                "env-check",
                "secret-val"
            ]
        );
        assert_eq!(
            plain.banner(),
            "holo docker exec --user=root apps/web -- <command>"
        );
        assert!(!plain.banner().contains("secret-val"));

        let with_flag = Action::builtin(
            "docker exec",
            vec![],
            vec!["apps/web".into(), "sh".into(), "-c".into(), "secret".into()],
        );
        assert_eq!(
            with_flag.args,
            ["docker", "exec", "--", "apps/web", "sh", "-c", "secret"]
        );
        assert_eq!(with_flag.banner(), "holo docker exec -- apps/web <command>");
        assert!(!with_flag.banner().contains("secret"));

        let logs = Action::builtin(
            "docker logs",
            vec!["--follow".into()],
            vec!["apps/web".into()],
        );
        assert_eq!(logs.banner(), "holo docker logs --follow apps/web");
    }

    #[test]
    fn builtin_redacts_only_docker_exec_with_command_words() {
        let exec_single = Action::builtin("docker exec", vec![], vec!["apps/web".into()]);
        assert_eq!(exec_single.redact_from, None);
        assert_eq!(exec_single.banner(), "holo docker exec apps/web");

        let logs_two = Action::builtin(
            "docker logs",
            vec![],
            vec!["apps/web".into(), "extra".into()],
        );
        assert_eq!(logs_two.redact_from, None);
        assert_eq!(logs_two.banner(), "holo docker logs apps/web extra");
    }
}

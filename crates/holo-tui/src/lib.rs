//! The interactive terminal screen for `holo tui`.

mod action;
mod app;
mod backups;
mod backups_view;
mod dialogs;
mod form;
mod input;
mod menu;
mod output;
mod palette;
mod refresh;
mod runner;
mod screen;
mod services_view;
mod shortcuts;
mod terminal;
mod theme;

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use crossterm::event::Event;
use holo_config::Config;
use tracing::subscriber::{NoSubscriber, set_default};

use crate::action::Action;
use crate::app::{App, Effect, REPO_CHANGED};
use crate::output::Status;
use crate::refresh::Refresh;
use crate::runner::Runner;
use crate::terminal::{BinaryId, Screen, SessionSignals};
use crate::theme::Theme;

/// Reports CLI entries, fields, or policy tables that the TUI cannot use.
///
/// Pass a built clap command tree.
#[must_use]
pub fn check(command: &clap::Command) -> Vec<String> {
    palette::check(command)
}

/// Opens the terminal UI with a built clap tree and restores the terminal on exit.
///
/// # Errors
///
/// Returns an error when either stream is not a terminal, or when terminal
/// setup, drawing, input, or restoration fails.
pub fn run(command: clap::Command) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "holo tui requires a terminal on stdin and stdout"
    );
    let program = std::env::current_exe().context("failed to find the holo executable")?;
    let started_binary = BinaryId::current_exe();
    let _quiet = set_default(NoSubscriber::default());
    let signals = terminal::register_signals()?;
    let catalog = palette::Catalog::new(&command);
    drop(command);
    terminal::with_screen(|terminal| {
        interact(terminal, &program, started_binary, catalog, &signals)
    })
}

fn interact(
    terminal: &mut Screen,
    program: &Path,
    started_binary: Option<BinaryId>,
    catalog: palette::Catalog,
    signals: &SessionSignals,
) -> Result<()> {
    let mut refresh = Refresh::start()?;
    let theme = Theme::terminal();
    let mut app = App {
        catalog,
        ..App::default()
    };
    let mut runner = None;
    loop {
        for view in refresh.drain() {
            app.apply_refresh(view);
        }
        if should_refresh_after_remote_poll(app.poll_remote(), app.show_backups) {
            refresh.request();
        }
        let more_pending = poll_runner(&mut runner, &mut app, &refresh)?;
        terminal
            .draw(|frame| screen::draw(frame, &mut app, theme))
            .context("failed to draw the terminal screen")?;
        let wait = if more_pending {
            Duration::from_millis(1)
        } else {
            terminal::EVENT_WAIT
        };
        match next_effect(&mut app, signals, wait)? {
            Effect::Quit => return Ok(()),
            Effect::Refresh => refresh.request(),
            Effect::BackupsToggled => refresh.set_backups(app.show_backups),
            Effect::Run(action) => {
                if verify_live_backup_target(&action, &mut app, &refresh) {
                    runner = start_runner(program, action, &mut app, &refresh);
                }
            }
            Effect::Handoff(action) => {
                if verify_live_backup_target(&action, &mut app, &refresh) {
                    refresh.pause();
                    terminal::handoff(terminal, program, started_binary, &action, signals, || {
                        refresh.stop();
                        app.backups.stop();
                    })?;
                    refresh.resume();
                    refresh_after_command(&mut app, &refresh);
                }
            }
            Effect::Interrupt => {
                if let Some(runner) = &mut runner {
                    app.hint = Some(match runner.interrupt() {
                        Ok(hint) => hint.into(),
                        Err(error) => format!("{error:#}"),
                    });
                }
            }
            Effect::None => {}
        }
    }
}

fn start_runner(
    program: &Path,
    action: Action,
    app: &mut App,
    refresh: &Refresh,
) -> Option<Runner> {
    let started = Runner::start(program, &action.args, action.backup_target.as_ref());
    app.output.start(action);
    match started {
        Ok(runner) => Some(runner),
        Err(error) => {
            app.output.status = Some(Status::StartFailed);
            app.output.push(&format!("{error:#}"));
            refresh.request();
            None
        }
    }
}

fn poll_runner(runner: &mut Option<Runner>, app: &mut App, refresh: &Refresh) -> Result<bool> {
    let Some(active) = runner else {
        return Ok(false);
    };
    let polled = active.poll(|line| app.output.push(&line))?;
    if let Some(outcome) = polled.outcome {
        app.output.status = Some(Status::Finished(outcome));
        app.hint = None;
        *runner = None;
        refresh_after_command(app, refresh);
        return Ok(false);
    }
    Ok(polled.more_pending)
}

fn should_refresh_after_remote_poll(mismatched: bool, show_backups: bool) -> bool {
    mismatched && show_backups
}

fn refresh_after_command(app: &mut App, refresh: &Refresh) {
    refresh.request();
    app.backups.after_command(app.show_backups);
}

fn verify_live_backup_target(action: &Action, app: &mut App, refresh: &Refresh) -> bool {
    let Some(expected) = &action.backup_target else {
        return true;
    };
    let hint = match Config::load() {
        Ok(config) if expected.matches_config(&config) => return true,
        Ok(_) => REPO_CHANGED,
        Err(_) => "Could not read configuration; action cancelled.",
    };
    app.hint = Some(hint.into());
    refresh.request();
    if app.show_backups {
        app.backups.request_remote();
    }
    false
}

fn next_effect(app: &mut App, signals: &SessionSignals, wait: Duration) -> Result<Effect> {
    match terminal::next_event(signals, wait)? {
        Some(Event::Key(key)) => Ok(input::key(app, key)),
        Some(Event::Mouse(mouse)) => Ok(input::mouse(app, mouse)),
        _ => Ok(Effect::None),
    }
}

#[cfg(test)]
mod tests {
    use holo_backup::overview::{effective_host, local_repo_dir, remote_location};

    use super::*;
    use crate::action::BackupTarget;

    #[test]
    fn live_backup_target_rejects_changed_remote_host_or_local_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        std::fs::write(
            &path,
            "hostname = \"host-a\"\nbackup_remote = \"r2:bucket-a\"\nbackup_dir = \"/srv/a\"\n",
        )
        .unwrap();
        let cfg_a = Config::load_from(path.clone(), |_| None).unwrap();
        let remote_a = BackupTarget::Remote(remote_location(&cfg_a));
        let local_a = BackupTarget::Local {
            folder: local_repo_dir(&cfg_a),
            host: effective_host(&cfg_a),
        };
        assert!(remote_a.matches_config(&cfg_a));
        assert!(local_a.matches_config(&cfg_a));

        std::fs::write(
            &path,
            "hostname = \"host-a\"\nbackup_remote = \"r2:bucket-b\"\nbackup_dir = \"/srv/b\"\n",
        )
        .unwrap();
        let cfg_b = Config::load_from(path.clone(), |_| None).unwrap();
        assert!(!remote_a.matches_config(&cfg_b));
        assert!(!local_a.matches_config(&cfg_b));

        std::fs::write(
            &path,
            "hostname = \"host-b\"\nbackup_remote = \"r2:bucket-a\"\nbackup_dir = \"/srv/a\"\n",
        )
        .unwrap();
        let cfg_host = Config::load_from(path.clone(), |_| None).unwrap();
        assert!(!remote_a.matches_config(&cfg_host));
        assert!(!local_a.matches_config(&cfg_host));

        // Disabling local retention redirects unflagged `backup rm` to remote,
        // so a local-bound target must be rejected while remote-bound stays valid.
        std::fs::write(
            &path,
            "hostname = \"host-a\"\nbackup_remote = \"r2:bucket-a\"\nbackup_dir = \"/srv/a\"\nbackup_keep_local = 0\n",
        )
        .unwrap();
        let cfg_direct = Config::load_from(path, |_| None).unwrap();
        assert!(remote_a.matches_config(&cfg_direct));
        assert!(!local_a.matches_config(&cfg_direct));
    }

    #[test]
    fn check_reports_unclassified_commands_and_remote_poll_gate_checks_both_flags() {
        let bad = clap::Command::new("holo").subcommand(clap::Command::new("mystery"));
        assert!(
            check(&bad)
                .iter()
                .any(|err| err == "Unclassified command: mystery")
        );

        assert!(should_refresh_after_remote_poll(true, true));
        assert!(!should_refresh_after_remote_poll(false, true));
        assert!(!should_refresh_after_remote_poll(true, false));
    }

    #[test]
    fn refresh_after_command_and_verify_live_backup_target_enforce_live_config() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::path::PathBuf;
        use std::process::Command;

        const CONF_ENV: &str = "HOLO_TEST_TUI_LIB_CONF";
        const BIN_ENV: &str = "HOLO_TEST_TUI_LIB_BIN";
        const TEST: &str =
            "tests::refresh_after_command_and_verify_live_backup_target_enforce_live_config";
        let Some(conf_dir) = std::env::var_os(CONF_ENV) else {
            let exe = std::env::current_exe().unwrap();
            let tmp = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
            let bin = tmp.path().join("bin");
            let conf = tmp.path().join("config");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(conf.join("holo")).unwrap();
            let home = tmp.path().join("home");
            std::fs::create_dir_all(&home).unwrap();
            let output = Command::new(&exe)
                .args(["--exact", TEST, "--test-threads=1"])
                .env_clear()
                .env(CONF_ENV, &conf)
                .env(BIN_ENV, &bin)
                .env("HOME", &home)
                .env("XDG_CONFIG_HOME", &conf)
                .env("PATH", &bin)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "lib verify probe failed: {stdout}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };

        let docker = PathBuf::from(std::env::var_os(BIN_ENV).unwrap()).join("docker");
        std::fs::write(&docker, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cfg_path = PathBuf::from(conf_dir).join("holo/config.toml");
        std::fs::write(
            &cfg_path,
            "hostname = \"host-a\"\nbackup_remote = \"r2:bucket-a\"\nbackup_dir = \"/srv/a\"\n",
        )
        .unwrap();

        let refresh = Refresh::start().unwrap();
        let mut app = App {
            backups: backups::Backups::new(|| Ok(None)),
            show_backups: true,
            ..App::default()
        };
        refresh_after_command(&mut app, &refresh);
        assert!(app.backups.listing());
        app.backups.stop();

        let live_cfg = Config::load().unwrap();
        let target = BackupTarget::Remote(remote_location(&live_cfg));
        let action =
            Action::builtin("backup show", vec![], vec!["r1".into()]).with_backup_target(target);
        assert!(verify_live_backup_target(&action, &mut app, &refresh));

        std::fs::write(
            &cfg_path,
            "hostname = \"host-b\"\nbackup_remote = \"r2:bucket-b\"\nbackup_dir = \"/srv/b\"\n",
        )
        .unwrap();
        assert!(!verify_live_backup_target(&action, &mut app, &refresh));
        assert_eq!(app.hint.as_deref(), Some(REPO_CHANGED));
        app.backups.stop();

        std::fs::write(&cfg_path, "not valid toml = [\n").unwrap();
        assert!(!verify_live_backup_target(&action, &mut app, &refresh));
        assert!(
            app.hint
                .as_deref()
                .is_some_and(|hint| hint.contains("Could not read configuration"))
        );
        app.backups.stop();
    }
}

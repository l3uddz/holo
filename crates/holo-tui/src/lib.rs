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
use tracing::subscriber::{NoSubscriber, set_default};

use crate::app::{App, Effect};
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
        if app.poll_remote() && app.show_backups {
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
            Effect::Run(action) => runner = start_runner(program, action, &mut app, &refresh),
            Effect::Handoff(action) => {
                refresh.pause();
                terminal::handoff(terminal, program, started_binary, &action, signals, || {
                    refresh.stop();
                    app.backups.stop();
                })?;
                refresh.resume();
                refresh_after_command(&mut app, &refresh);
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
    action: action::Action,
    app: &mut App,
    refresh: &Refresh,
) -> Option<Runner> {
    let started = Runner::start(program, &action.args);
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

fn refresh_after_command(app: &mut App, refresh: &Refresh) {
    refresh.request();
    app.backups.after_command(app.show_backups);
}

fn next_effect(app: &mut App, signals: &SessionSignals, wait: Duration) -> Result<Effect> {
    match terminal::next_event(signals, wait)? {
        Some(Event::Key(key)) => Ok(input::key(app, key)),
        Some(Event::Mouse(mouse)) => Ok(input::mouse(app, mouse)),
        _ => Ok(Effect::None),
    }
}

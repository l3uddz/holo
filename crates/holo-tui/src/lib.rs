//! The interactive terminal screen for `holo tui`.

mod action;
mod output;
mod refresh;
mod runner;
mod screen;
mod state;
mod theme;

use std::io::{self, IsTerminal as _};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event};
use tracing::subscriber::{NoSubscriber, set_default};

use crate::output::Status;
use crate::refresh::Refresh;
use crate::runner::Runner;
use crate::state::{App, Effect};
use crate::theme::Theme;

const EVENT_WAIT: Duration = Duration::from_millis(100);

/// Opens the terminal UI and restores the terminal when it closes.
///
/// # Errors
///
/// Returns an error when either stream is not a terminal, or when terminal
/// setup, drawing, input, or restoration fails.
pub fn run() -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stdout().is_terminal(),
        "holo tui requires a terminal on stdin and stdout"
    );
    let program = std::env::current_exe().context("failed to find the holo executable")?;
    let _quiet = set_default(NoSubscriber::default());
    let screen = ratatui::try_init()
        .context("failed to open the terminal screen")
        .and_then(|mut terminal| interact(&mut terminal, &program));
    // Initialization can fail after enabling raw mode or entering the screen.
    let restore = ratatui::try_restore().context("failed to restore the terminal");
    screen.and(restore)
}

fn interact(terminal: &mut DefaultTerminal, program: &Path) -> Result<()> {
    let refresh = Refresh::start()?;
    let theme = Theme::terminal();
    let mut app = App::default();
    let mut runner = None;
    loop {
        for view in refresh.views.try_iter() {
            app.refresh(view);
        }
        poll_runner(&mut runner, &mut app, &refresh)?;
        terminal
            .draw(|frame| screen::draw(frame, &mut app, theme))
            .context("failed to draw the terminal screen")?;
        match next_effect(&mut app)? {
            Effect::Quit => return Ok(()),
            Effect::Refresh => refresh.request(),
            Effect::Run(action) => {
                let started = Runner::start(program, &action.args());
                app.output.start(action);
                runner = match started {
                    Ok(runner) => Some(runner),
                    Err(error) => {
                        app.output.status = Some(Status::StartFailed);
                        app.output.push(&format!("{error:#}"));
                        refresh.request();
                        None
                    }
                };
            }
            Effect::Interrupt => {
                if let Some(runner) = &mut runner {
                    app.hint = Some(match runner.interrupt() {
                        Ok(()) => "Interrupt sent. Press Ctrl-C again to stop it at once.".into(),
                        Err(error) => format!("{error:#}"),
                    });
                }
            }
            Effect::None => {}
        }
    }
}

fn poll_runner(runner: &mut Option<Runner>, app: &mut App, refresh: &Refresh) -> Result<()> {
    let Some(active) = runner else {
        return Ok(());
    };
    if let Some(outcome) = active.poll(|line| app.output.push(&line))? {
        app.output.status = Some(Status::Finished(outcome));
        app.hint = None;
        *runner = None;
        refresh.request();
    }
    Ok(())
}

fn next_effect(app: &mut App) -> Result<Effect> {
    if !event::poll(EVENT_WAIT).context("failed to poll the terminal")? {
        return Ok(Effect::None);
    }
    match event::read().context("failed to read from the terminal")? {
        Event::Key(key) => Ok(state::key(app, key)),
        _ => Ok(Effect::None),
    }
}

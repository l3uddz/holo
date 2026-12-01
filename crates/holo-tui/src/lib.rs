//! The interactive terminal screen for `holo tui`.

mod refresh;
mod screen;
mod state;
mod theme;

use std::io::{self, IsTerminal as _};

use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event};
use tracing::subscriber::{NoSubscriber, set_default};

use crate::refresh::Refresh;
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
    let _quiet = set_default(NoSubscriber::default());
    let screen = ratatui::try_init()
        .context("failed to open the terminal screen")
        .and_then(|mut terminal| interact(&mut terminal));
    // Initialization can fail after enabling raw mode or entering the screen.
    let restore = ratatui::try_restore().context("failed to restore the terminal");
    screen.and(restore)
}

fn interact(terminal: &mut DefaultTerminal) -> Result<()> {
    let refresh = Refresh::start()?;
    let theme = Theme::terminal();
    let mut app = App::default();
    loop {
        for view in refresh.views.try_iter() {
            app.refresh(view);
        }
        terminal
            .draw(|frame| screen::draw(frame, &mut app, theme))
            .context("failed to draw the terminal screen")?;
        match next_effect(&mut app)? {
            Effect::Quit => return Ok(()),
            Effect::Refresh => refresh.request(),
            Effect::None => {}
        }
    }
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

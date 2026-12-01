//! The interactive terminal screen for `holo tui`.

use std::io::{self, IsTerminal as _};

use anyhow::{Context as _, Result, ensure};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};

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
    let screen = ratatui::try_init()
        .context("failed to open the terminal screen")
        .and_then(|mut terminal| interact(&mut terminal));
    // Initialization can fail after enabling raw mode or entering the screen.
    let restore = ratatui::try_restore().context("failed to restore the terminal");
    screen.and(restore)
}

fn interact(terminal: &mut DefaultTerminal) -> Result<()> {
    terminal
        .draw(|_| {})
        .context("failed to draw the terminal screen")?;
    loop {
        match event::read().context("failed to read from the terminal")? {
            Event::Key(key)
                if key.kind == KeyEventKind::Press && key.code == KeyCode::Char('q') =>
            {
                return Ok(());
            }
            _ => {}
        }
    }
}

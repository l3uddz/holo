use std::io::{self, Write as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result};
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{EnterAlternateScreen, disable_raw_mode, enable_raw_mode};
use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};
use signal_hook::consts::{SIGINT, SIGQUIT};

use crate::action::{Action, Destination};

pub(crate) fn open_screen() -> Result<DefaultTerminal> {
    let mut terminal = ratatui::try_init().context("failed to open the terminal screen")?;
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_mouse_capture();
        hook(info);
    }));
    enable_mouse_capture(&mut terminal)?;
    Ok(terminal)
}

fn enable_mouse_capture(terminal: &mut DefaultTerminal) -> Result<()> {
    execute!(terminal.backend_mut(), EnableMouseCapture).context("failed to enable mouse capture")
}

fn disable_mouse_capture() -> io::Result<()> {
    execute!(io::stdout(), DisableMouseCapture)
}

pub(crate) fn leave_screen() -> Result<()> {
    let mouse = disable_mouse_capture().context("failed to disable mouse capture");
    let restore = ratatui::try_restore().context("failed to restore the terminal");
    mouse.and(restore)
}

pub(crate) fn register_signals() -> Result<Arc<AtomicBool>> {
    let default_signals = Arc::new(AtomicBool::new(true));
    for signal in [SIGINT, SIGQUIT] {
        signal_hook::flag::register_conditional_default(signal, Arc::clone(&default_signals))
            .context("failed to register terminal signal handler")?;
    }
    Ok(default_signals)
}

pub(crate) fn handoff(
    terminal: &mut DefaultTerminal,
    program: &Path,
    action: &Action,
    default_signals: &AtomicBool,
) -> Result<()> {
    terminal
        .show_cursor()
        .context("failed to show the terminal cursor")?;
    leave_screen()?;
    let result = run_in_terminal(program, action, default_signals);
    default_signals.store(true, Ordering::SeqCst);
    let restart = result?;

    wait_for_enter().context("failed to read the return key")?;
    if restart {
        return restart_tui(program);
    }
    execute!(terminal.backend_mut(), EnterAlternateScreen)
        .context("failed to return to the terminal screen")?;
    terminal
        .clear()
        .context("failed to clear the terminal screen")?;
    enable_mouse_capture(terminal)
}

fn run_in_terminal(program: &Path, action: &Action, default_signals: &AtomicBool) -> Result<bool> {
    let stdin = io::stdin();
    let settings = tcgetattr(&stdin).context("failed to save terminal settings")?;
    writeln!(io::stdout(), "{action}").context("failed to print the command")?;
    // The child keeps the terminal's foreground process group for job control.
    default_signals.store(false, Ordering::SeqCst);
    let status = Command::new(program).args(&action.args).status();
    tcsetattr(&stdin, OptionalActions::Flush, &settings)
        .context("failed to restore terminal settings")?;
    print_result(&status).context("failed to print the command result")?;
    enable_raw_mode().context("failed to resume raw terminal input")?;
    Ok(action.destination == Destination::Restart && status.is_ok_and(|status| status.success()))
}

fn print_result(status: &io::Result<ExitStatus>) -> io::Result<()> {
    let mut out = io::stdout().lock();
    match status {
        Ok(status) if status.success() => writeln!(out, "✓ done")?,
        Ok(status) if interrupted(*status) => writeln!(out, "✗ interrupted")?,
        Ok(status) => {
            let code = status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or_default());
            writeln!(out, "✗ failed (exit {code})")?;
        }
        Err(error) => writeln!(out, "✗ failed to start: {error}")?,
    }
    writeln!(out, "Press Enter to return to holo tui")?;
    out.flush()
}

fn interrupted(status: ExitStatus) -> bool {
    matches!(status.signal(), Some(SIGINT | SIGQUIT)) || status.code() == Some(130)
}

fn wait_for_enter() -> io::Result<()> {
    while event::poll(Duration::ZERO)? {
        event::read()?;
    }
    loop {
        if let Event::Key(key) = event::read()?
            && key.code == KeyCode::Enter
            && key.kind == KeyEventKind::Press
        {
            return Ok(());
        }
    }
}

fn restart_tui(program: &Path) -> Result<()> {
    // Capture is still off from the hand-off.
    disable_raw_mode().context("failed to restore the terminal before restart")?;
    Err(Command::new(program).arg("tui").exec()).context("failed to start the updated holo tui")
}

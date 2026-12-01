use std::io::{self, Write};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::retry_on_intr;
use rustix::termios::{OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};

use crate::action::{Action, Destination};

pub(crate) const EVENT_WAIT: Duration = Duration::from_millis(100);
pub(crate) type Screen = Terminal<CrosstermBackend<Box<dyn Write>>>;

pub(crate) struct SessionSignals {
    default_interrupts: Arc<AtomicBool>,
    /// Set by SIGHUP: the terminal hung up.
    hangup: Arc<AtomicBool>,
    /// Set by SIGTERM: something asked holo to stop while the terminal may still be open.
    terminated: Arc<AtomicBool>,
}

pub(crate) fn with_screen(interact: impl FnOnce(&mut Screen) -> Result<()>) -> Result<()> {
    let screen = open_screen().and_then(|mut terminal| {
        let session = interact(&mut terminal);
        let cursor = terminal
            .show_cursor()
            .context("failed to show the terminal cursor");
        if cursor.is_err() {
            // The screen retries on drop and prints to stderr, which can also be closed.
            *terminal.backend_mut() = CrosstermBackend::new(Box::new(io::sink()));
        }
        session.and(cursor)
    });
    // Opening the screen can fail after changing the terminal modes.
    let restore = leave_screen();
    screen.and(restore)
}

fn open_screen() -> Result<Screen> {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = execute!(io::stdout(), Show);
        let _ = leave_screen();
        hook(info);
    }));
    enable_event_input()?;
    execute!(io::stdout(), EnterAlternateScreen).context("failed to enter the alternate screen")?;
    let mut terminal = Screen::new(CrosstermBackend::new(Box::new(io::stdout())))
        .context("failed to open the terminal screen")?;
    enable_mouse_capture(&mut terminal)?;
    Ok(terminal)
}

fn enable_mouse_capture(terminal: &mut Screen) -> Result<()> {
    execute!(terminal.backend_mut(), EnableMouseCapture).context("failed to enable mouse capture")
}

fn disable_mouse_capture() -> io::Result<()> {
    execute!(io::stdout(), DisableMouseCapture)
}

fn leave_screen() -> Result<()> {
    let mouse = disable_mouse_capture().context("failed to disable mouse capture");
    let raw = disable_raw_mode().context("failed to restore terminal input settings");
    let screen = execute!(io::stdout(), LeaveAlternateScreen)
        .context("failed to leave the alternate screen");
    mouse.and(raw).and(screen)
}

fn enable_event_input() -> Result<()> {
    enable_raw_mode().context("failed to enable raw terminal input")?;
    let stdin = io::stdin();
    let mut settings = tcgetattr(&stdin).context("failed to read raw terminal settings")?;
    // Crossterm can read again after a partial key sequence without polling first.
    settings.special_codes[SpecialCodeIndex::VMIN] = 0;
    tcsetattr(&stdin, OptionalActions::Now, &settings)
        .context("failed to configure terminal event reads")
}

pub(crate) fn register_signals() -> Result<SessionSignals> {
    let signals = SessionSignals {
        default_interrupts: Arc::new(AtomicBool::new(true)),
        hangup: Arc::new(AtomicBool::new(false)),
        terminated: Arc::new(AtomicBool::new(false)),
    };
    for signal in [SIGINT, SIGQUIT] {
        signal_hook::flag::register_conditional_default(
            signal,
            Arc::clone(&signals.default_interrupts),
        )
        .context("failed to register terminal interrupt handler")?;
    }
    for (signal, flag) in [(SIGHUP, &signals.hangup), (SIGTERM, &signals.terminated)] {
        signal_hook::flag::register(signal, Arc::clone(flag))
            .context("failed to register terminal shutdown handler")?;
    }
    Ok(signals)
}

fn check_session(signals: &SessionSignals) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    // poll reports hangup and error even with no interest in input or output.
    let mut fds = [
        PollFd::new(&stdin, PollFlags::empty()),
        PollFd::new(&stdout, PollFlags::empty()),
    ];
    retry_on_intr(|| poll(&mut fds, Some(&Timespec::default())))
        .context("failed to check the terminal connection")?;
    // A hangup explains a SIGTERM that comes with it, so it is named first.
    if signals.hangup.load(Ordering::SeqCst) || fds.iter().any(|fd| !fd.revents().is_empty()) {
        bail!("terminal session ended");
    }
    if signals.terminated.load(Ordering::SeqCst) {
        bail!("received SIGTERM");
    }
    Ok(())
}

pub(crate) fn next_event(signals: &SessionSignals, timeout: Duration) -> Result<Option<Event>> {
    check_session(signals)?;
    let ready = event::poll(timeout).context("failed to poll the terminal")?;
    check_session(signals)?;
    if ready {
        // A successful poll has already buffered the event for read().
        return event::read()
            .map(Some)
            .context("failed to read from the terminal");
    }
    Ok(None)
}

pub(crate) fn handoff(
    terminal: &mut Screen,
    program: &Path,
    action: &Action,
    signals: &SessionSignals,
) -> Result<()> {
    terminal
        .show_cursor()
        .context("failed to show the terminal cursor")?;
    leave_screen()?;
    let status = run_in_terminal(program, action, &signals.default_interrupts)?;
    check_session(signals)?;
    enable_event_input()?;
    discard_pending_events(signals)?;
    print_result(io::stdout().lock(), &status).context("failed to print the command result")?;
    wait_for_enter(signals)?;

    if action.destination == Destination::Restart && status.is_ok_and(|status| status.success()) {
        return restart_tui(program);
    }
    execute!(terminal.backend_mut(), EnterAlternateScreen)
        .context("failed to return to the terminal screen")?;
    terminal
        .clear()
        .context("failed to clear the terminal screen")?;
    enable_mouse_capture(terminal)
}

fn run_in_terminal(
    program: &Path,
    action: &Action,
    default_interrupts: &AtomicBool,
) -> Result<io::Result<ExitStatus>> {
    let stdin = io::stdin();
    let settings = tcgetattr(&stdin).context("failed to save terminal settings")?;
    writeln!(io::stdout(), "{action}").context("failed to print the command")?;
    // The child keeps the terminal's foreground process group for job control.
    default_interrupts.store(false, Ordering::SeqCst);
    let status = Command::new(program).args(&action.args).status();
    default_interrupts.store(true, Ordering::SeqCst);
    tcsetattr(&stdin, OptionalActions::Flush, &settings)
        .context("failed to restore terminal settings")?;
    Ok(status)
}

fn print_result(mut out: impl Write, status: &io::Result<ExitStatus>) -> io::Result<()> {
    // Raw mode does not translate line feeds to carriage returns and line feeds.
    write!(out, "\r")?;
    match status {
        Ok(status) if status.success() => writeln!(out, "✓ done\r")?,
        Ok(status) if interrupted(*status) => writeln!(out, "✗ interrupted\r")?,
        Ok(status) => {
            let code = status
                .code()
                .unwrap_or_else(|| 128 + status.signal().unwrap_or_default());
            writeln!(out, "✗ failed (exit {code})\r")?;
        }
        Err(error) => writeln!(out, "✗ failed to start: {error}\r")?,
    }
    writeln!(out, "Press Enter to return to holo tui\r")?;
    out.flush()
}

fn interrupted(status: ExitStatus) -> bool {
    matches!(status.signal(), Some(SIGINT | SIGQUIT)) || status.code() == Some(130)
}

fn discard_pending_events(signals: &SessionSignals) -> Result<()> {
    // The poll-based backend needs a nonzero timeout to check for buffered events.
    while next_event(signals, Duration::from_millis(1))?.is_some() {}
    Ok(())
}

fn wait_for_enter(signals: &SessionSignals) -> Result<()> {
    loop {
        if let Some(Event::Key(KeyEvent {
            code: KeyCode::Enter,
            kind: KeyEventKind::Press,
            ..
        })) = next_event(signals, EVENT_WAIT)?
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_and_prompt_start_at_column_zero_in_raw_mode() {
        let mut output = Vec::new();
        print_result(&mut output, &Ok(ExitStatus::from_raw(0))).unwrap();
        assert_eq!(
            output,
            "\r✓ done\r\nPress Enter to return to holo tui\r\n".as_bytes()
        );
    }
}

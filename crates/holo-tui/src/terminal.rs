use std::io::{self, Write};
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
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
use holo_sys::signals::{ConditionalDefaults, SignalFilter, unignored};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::retry_on_intr;
use rustix::termios::{OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};
use signal_hook::SigId;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};

use crate::action::{Action, Destination, EXPECTED_TARGET_ENV, apply_backup_target_env};

pub(crate) const EVENT_WAIT: Duration = Duration::from_millis(100);
pub(crate) type Screen = Terminal<CrosstermBackend<Box<dyn Write>>>;

const SESSION_SIGNALS: [i32; 4] = [SIGHUP, SIGTERM, SIGINT, SIGQUIT];

static SCREEN_ACTIVE: AtomicBool = AtomicBool::new(false);
static PANIC_HOOK: Once = Once::new();

/// Identity of the `holo` executable on disk (`dev`, `ino`) so `handoff()`
/// restarts into an updated binary even when a post-self-update step fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BinaryId {
    dev: u64,
    ino: u64,
}

impl BinaryId {
    pub(crate) fn current_exe() -> Option<Self> {
        Self::of(Path::new("/proc/self/exe"))
    }

    pub(crate) fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        Some(Self {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
}

struct ScreenGuard;

impl ScreenGuard {
    fn activate() -> Self {
        SCREEN_ACTIVE.store(true, Ordering::SeqCst);
        Self
    }

    fn deactivate() {
        SCREEN_ACTIVE.store(false, Ordering::SeqCst);
    }
}

impl Drop for ScreenGuard {
    fn drop(&mut self) {
        Self::deactivate();
    }
}

pub(crate) struct SessionSignals {
    default_interrupts: ConditionalDefaults,
    /// Set by SIGHUP: the terminal hung up.
    hangup: Arc<AtomicBool>,
    /// Set by SIGTERM: something asked holo to stop while the terminal may still be open.
    terminated: Arc<AtomicBool>,
    /// Set by external SIGINT while the TUI owns the screen.
    interrupted: Arc<AtomicBool>,
    /// Set by external SIGQUIT while the TUI owns the screen.
    quit: Arc<AtomicBool>,
    recorders: Vec<SigId>,
}

impl SessionSignals {
    fn clear_interrupts(&self) {
        self.interrupted.store(false, Ordering::SeqCst);
        self.quit.store(false, Ordering::SeqCst);
    }
}

impl Drop for SessionSignals {
    fn drop(&mut self) {
        for id in self.recorders.drain(..) {
            signal_hook::low_level::unregister(id);
        }
        self.default_interrupts.restore();
    }
}

pub(crate) fn with_screen(interact: impl FnOnce(&mut Screen) -> Result<()>) -> Result<()> {
    let screen = open_screen().and_then(|mut terminal| {
        let _guard = ScreenGuard::activate();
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

fn install_panic_hook() {
    PANIC_HOOK.call_once(|| {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_on_panic(&mut io::stdout());
            hook(info);
        }));
    });
}

fn restore_on_panic(out: &mut impl Write) {
    if SCREEN_ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, Show, DisableMouseCapture, LeaveAlternateScreen);
        let _ = disable_raw_mode();
    }
}

fn open_screen() -> Result<Screen> {
    install_panic_hook();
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

fn active_session_signals(filter: SignalFilter) -> Vec<i32> {
    match filter {
        SignalFilter::Known(signals) => signals,
        SignalFilter::Unknown => SESSION_SIGNALS.to_vec(),
    }
}

pub(crate) fn register_signals() -> Result<SessionSignals> {
    let active = active_session_signals(unignored(&SESSION_SIGNALS));
    let interrupts: Vec<i32> = active
        .iter()
        .copied()
        .filter(|sig| matches!(*sig, SIGINT | SIGQUIT))
        .collect();
    let mut default_interrupts = ConditionalDefaults::register(
        &interrupts,
        "failed to register terminal interrupt handler",
    )?;
    // Keep default SIGINT/SIGQUIT suppressed while the TUI owns the screen (so
    // external signals unwind cleanly through `check_session`) and during
    // `run_in_terminal` (so foreground children handle terminal interrupts).
    default_interrupts.suppress();
    let mut signals = SessionSignals {
        default_interrupts,
        hangup: Arc::new(AtomicBool::new(false)),
        terminated: Arc::new(AtomicBool::new(false)),
        interrupted: Arc::new(AtomicBool::new(false)),
        quit: Arc::new(AtomicBool::new(false)),
        recorders: Vec::new(),
    };
    for (signal, flag) in [
        (SIGHUP, &signals.hangup),
        (SIGTERM, &signals.terminated),
        (SIGINT, &signals.interrupted),
        (SIGQUIT, &signals.quit),
    ] {
        if active.contains(&signal) {
            let id = signal_hook::flag::register(signal, Arc::clone(flag))
                .context("failed to register terminal shutdown handler")?;
            signals.recorders.push(id);
        }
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
    let fd_ended = fds.iter().any(|fd| !fd.revents().is_empty());
    check_signal_flags(signals, fd_ended)
}

fn check_signal_flags(signals: &SessionSignals, fd_ended: bool) -> Result<()> {
    // A hangup explains a SIGTERM that comes with it, so it is named first.
    if signals.hangup.load(Ordering::SeqCst) || fd_ended {
        bail!("terminal session ended");
    }
    if signals.terminated.load(Ordering::SeqCst) {
        bail!("received SIGTERM");
    }
    if signals.interrupted.load(Ordering::SeqCst) {
        bail!("received SIGINT");
    }
    if signals.quit.load(Ordering::SeqCst) {
        bail!("received SIGQUIT");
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
    started_binary: Option<BinaryId>,
    action: &Action,
    signals: &SessionSignals,
    before_restart: impl FnOnce(),
) -> Result<()> {
    ScreenGuard::deactivate();
    terminal
        .show_cursor()
        .context("failed to show the terminal cursor")?;
    leave_screen()?;
    let status = run_in_terminal(program, action, signals)?;
    check_session(signals)?;
    enable_event_input()?;
    discard_pending_events(signals)?;
    print_result(io::stdout().lock(), &status).context("failed to print the command result")?;
    wait_for_enter(signals)?;

    if handoff_restarts(&action.destination, program, started_binary, &status) {
        before_restart();
        return restart_tui(program);
    }
    execute!(terminal.backend_mut(), EnterAlternateScreen)
        .context("failed to return to the terminal screen")?;
    terminal
        .clear()
        .context("failed to clear the terminal screen")?;
    enable_mouse_capture(terminal)?;
    SCREEN_ACTIVE.store(true, Ordering::SeqCst);
    Ok(())
}

fn handoff_restarts(
    destination: &Destination,
    program: &Path,
    started_binary: Option<BinaryId>,
    status: &io::Result<ExitStatus>,
) -> bool {
    *destination == Destination::Restart && should_restart(program, started_binary, status)
}

fn should_restart(
    program: &Path,
    started_binary: Option<BinaryId>,
    status: &io::Result<ExitStatus>,
) -> bool {
    if status.as_ref().is_ok_and(ExitStatus::success) {
        return true;
    }
    matches!(
        (started_binary, BinaryId::of(program)),
        (Some(before), Some(after)) if before != after
    )
}

fn build_terminal_command(program: &Path, action: &Action) -> Result<Command> {
    let mut command = Command::new(program);
    command.args(&action.args);
    apply_backup_target_env(&mut command, action.backup_target.as_ref())?;
    Ok(command)
}

fn run_in_terminal(
    program: &Path,
    action: &Action,
    signals: &SessionSignals,
) -> Result<io::Result<ExitStatus>> {
    let stdin = io::stdin();
    let settings = tcgetattr(&stdin).context("failed to save terminal settings")?;
    writeln!(io::stdout(), "{}", action.banner()).context("failed to print the command")?;
    let mut command = build_terminal_command(program, action)?;
    // The child keeps the terminal's foreground process group for job control.
    // `default_interrupts` is already suppressed; discard any SIGINT/SIGQUIT
    // delivered to the foreground group during the child's run so Ctrl-C in
    // `logs` or `env set` returns to the TUI rather than aborting it.
    let status = command.status();
    signals.clear_interrupts();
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
    Err(Command::new(program)
        .arg("tui")
        .env_remove(EXPECTED_TARGET_ENV)
        .exec())
    .context("failed to start the updated holo tui")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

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

    #[test]
    fn terminal_command_sets_or_clears_expected_backup_target_env() {
        use std::ffi::OsStr;

        use crate::action::BackupTarget;

        let target = BackupTarget::Remote(Some("r2:bucket/host/repo".into()));
        let bound = Action::builtin(
            "restore",
            vec!["--remote".into()],
            vec!["20261205T030000Z".into()],
        )
        .with_backup_target(target.clone());
        let cmd = build_terminal_command(Path::new("/usr/bin/holo"), &bound).unwrap();
        let expected = target.encode().unwrap();
        assert!(
            cmd.get_envs()
                .any(|(k, v)| k == OsStr::new(EXPECTED_TARGET_ENV)
                    && v == Some(OsStr::new(&expected)))
        );

        let unbound = Action::builtin("backup create", vec![], vec![]);
        let cleared = build_terminal_command(Path::new("/usr/bin/holo"), &unbound).unwrap();
        assert!(
            cleared
                .get_envs()
                .any(|(k, v)| k == OsStr::new(EXPECTED_TARGET_ENV) && v.is_none())
        );
    }

    #[test]
    fn active_session_signals_preserve_known_ignores_and_fallback_on_unknown() {
        assert_eq!(
            active_session_signals(SignalFilter::Known(vec![SIGTERM, SIGINT])),
            vec![SIGTERM, SIGINT]
        );
        assert_eq!(
            active_session_signals(SignalFilter::Unknown),
            vec![SIGHUP, SIGTERM, SIGINT, SIGQUIT]
        );
    }

    #[test]
    fn check_signal_flags_reports_each_shutdown_cause_in_priority_order() {
        let signals = SessionSignals {
            default_interrupts: ConditionalDefaults::register(&[], "test").unwrap(),
            hangup: Arc::new(AtomicBool::new(false)),
            terminated: Arc::new(AtomicBool::new(false)),
            interrupted: Arc::new(AtomicBool::new(false)),
            quit: Arc::new(AtomicBool::new(false)),
            recorders: Vec::new(),
        };
        check_signal_flags(&signals, false).unwrap();

        signals.quit.store(true, Ordering::SeqCst);
        assert_eq!(
            check_signal_flags(&signals, false).unwrap_err().to_string(),
            "received SIGQUIT"
        );
        signals.interrupted.store(true, Ordering::SeqCst);
        assert_eq!(
            check_signal_flags(&signals, false).unwrap_err().to_string(),
            "received SIGINT"
        );
        signals.terminated.store(true, Ordering::SeqCst);
        assert_eq!(
            check_signal_flags(&signals, false).unwrap_err().to_string(),
            "received SIGTERM"
        );
        signals.hangup.store(true, Ordering::SeqCst);
        assert_eq!(
            check_signal_flags(&signals, false).unwrap_err().to_string(),
            "terminal session ended"
        );
        signals.hangup.store(false, Ordering::SeqCst);
        assert_eq!(
            check_signal_flags(&signals, true).unwrap_err().to_string(),
            "terminal session ended"
        );
    }

    #[test]
    fn panic_restore_runs_only_once_while_screen_is_active_and_not_when_handed_off() {
        SCREEN_ACTIVE.store(false, Ordering::SeqCst);

        // Inactive before screen setup: writes nothing.
        let mut out = Vec::new();
        restore_on_panic(&mut out);
        assert!(out.is_empty(), "{out:?}");

        // Active screen: writes cursor show, mouse disable, leave alternate screen once.
        let guard = ScreenGuard::activate();
        restore_on_panic(&mut out);
        assert!(out.windows(6).any(|b| b == b"\x1b[?25h"), "{out:?}");
        assert!(out.windows(8).any(|b| b == b"\x1b[?1000l"), "{out:?}");
        assert!(out.windows(8).any(|b| b == b"\x1b[?1049l"), "{out:?}");

        // Second panic while already restored writes nothing.
        out.clear();
        restore_on_panic(&mut out);
        assert!(out.is_empty(), "{out:?}");

        // Deactivated during handoff: writes nothing.
        drop(guard);
        let handoff_guard = ScreenGuard::activate();
        ScreenGuard::deactivate();
        restore_on_panic(&mut out);
        assert!(out.is_empty(), "{out:?}");

        // Dropped guard after screen closes: writes nothing.
        drop(handoff_guard);
        let dropped_guard = ScreenGuard::activate();
        drop(dropped_guard);
        restore_on_panic(&mut out);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn should_restart_detects_replaced_binary_or_retargeted_symlink_even_on_nonzero_exit() {
        let tmp = TempDir::new().unwrap();
        let v1 = tmp.path().join("holo-v1");
        let v2 = tmp.path().join("holo-v2");
        let link = tmp.path().join("holo");
        fs::write(&v1, "v1").unwrap();
        fs::write(&v2, "v2").unwrap();
        symlink(&v1, &link).unwrap();

        let started = BinaryId::of(&link);
        let ok = Ok(ExitStatus::from_raw(0));
        let fail = Ok(ExitStatus::from_raw(256)); // exit code 1

        // Unchanged binary: restart on success, stay on failure.
        assert!(should_restart(&link, started, &ok));
        assert!(!should_restart(&link, started, &fail));

        // Retarget symlink to v2: restart even on failure.
        fs::remove_file(&link).unwrap();
        symlink(&v2, &link).unwrap();
        assert!(should_restart(&link, started, &fail));

        // Direct atomic replacement of a regular file: restart even on failure.
        let direct = tmp.path().join("direct");
        fs::write(&direct, "old").unwrap();
        let direct_started = BinaryId::of(&direct);
        let replacement = tmp.path().join("direct.new");
        fs::write(&replacement, "new").unwrap();
        fs::rename(&replacement, &direct).unwrap();
        assert!(should_restart(&direct, direct_started, &fail));
        assert!(handoff_restarts(
            &Destination::Restart,
            &direct,
            direct_started,
            &fail
        ));
        assert!(!handoff_restarts(
            &Destination::Terminal,
            &direct,
            direct_started,
            &ok
        ));
        assert!(!handoff_restarts(
            &Destination::Restart,
            &v1,
            BinaryId::of(&v1),
            &fail
        ));
    }

    #[test]
    fn binary_id_and_interrupt_status_classification() {
        assert_eq!(
            BinaryId::current_exe(),
            BinaryId::of(&std::env::current_exe().unwrap())
        );

        assert!(interrupted(ExitStatus::from_raw(SIGINT)));
        assert!(interrupted(ExitStatus::from_raw(SIGQUIT)));
        assert!(interrupted(ExitStatus::from_raw(130 << 8)));
        assert!(!interrupted(ExitStatus::from_raw(1 << 8)));
        assert!(!interrupted(ExitStatus::from_raw(0)));
    }

    #[test]
    fn print_result_formats_signal_and_start_error_variants() {
        let mut sigint = Vec::new();
        print_result(&mut sigint, &Ok(ExitStatus::from_raw(SIGINT))).unwrap();
        assert!(String::from_utf8_lossy(&sigint).contains("interrupted"));

        let mut sigterm = Vec::new();
        print_result(&mut sigterm, &Ok(ExitStatus::from_raw(SIGTERM))).unwrap();
        assert!(
            String::from_utf8_lossy(&sigterm).contains("failed (exit 143)"),
            "{}",
            String::from_utf8_lossy(&sigterm)
        );

        let mut err = Vec::new();
        print_result(&mut err, &Err(io::Error::other("boom"))).unwrap();
        assert!(String::from_utf8_lossy(&err).contains("failed to start: boom"));
    }

    fn run_term_probe(test_name: &str, env_key: &str) {
        let output = Command::new("env")
            .arg("--default-signal=USR1")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", test_name, "--test-threads=1"])
            .env(env_key, "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "term probe {test_name} failed: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn session_signals_clear_discard_and_unregister_on_drop() {
        use signal_hook::consts::SIGUSR1;

        const ENV: &str = "HOLO_TEST_TUI_TERM_SIG";
        const TEST: &str = "terminal::tests::session_signals_clear_discard_and_unregister_on_drop";
        if std::env::var_os(ENV).is_none() {
            run_term_probe(TEST, ENV);
            return;
        }

        let keeper = Arc::new(AtomicBool::new(false));
        let keep_id = signal_hook::flag::register(SIGUSR1, Arc::clone(&keeper)).unwrap();
        let watched = Arc::new(AtomicBool::new(false));
        let watched_id = signal_hook::flag::register(SIGUSR1, Arc::clone(&watched)).unwrap();
        let signals = SessionSignals {
            default_interrupts: ConditionalDefaults::register(&[], "test").unwrap(),
            hangup: Arc::default(),
            terminated: Arc::default(),
            interrupted: Arc::new(AtomicBool::new(true)),
            quit: Arc::new(AtomicBool::new(true)),
            recorders: vec![watched_id],
        };
        signals.clear_interrupts();
        assert!(!signals.interrupted.load(Ordering::SeqCst));
        assert!(!signals.quit.load(Ordering::SeqCst));

        signals.terminated.store(true, Ordering::SeqCst);
        let err = discard_pending_events(&signals).unwrap_err().to_string();
        assert!(err.contains("SIGTERM"), "{err}");
        let wait_err = wait_for_enter(&signals).unwrap_err().to_string();
        assert!(wait_err.contains("SIGTERM"), "{wait_err}");

        drop(signals);
        signal_hook::low_level::raise(SIGUSR1).unwrap();
        assert!(keeper.load(Ordering::SeqCst));
        assert!(!watched.load(Ordering::SeqCst));
        signal_hook::low_level::unregister(keep_id);
    }

    #[test]
    fn install_panic_hook_deactivates_screen_on_panic() {
        const ENV: &str = "HOLO_TEST_TUI_TERM_PANIC";
        const TEST: &str = "terminal::tests::install_panic_hook_deactivates_screen_on_panic";
        if std::env::var_os(ENV).is_none() {
            run_term_probe(TEST, ENV);
            return;
        }

        install_panic_hook();
        let _guard = ScreenGuard::activate();
        let _ = std::panic::catch_unwind(|| panic!("expected test panic"));
        assert!(!SCREEN_ACTIVE.load(Ordering::SeqCst));
    }

    #[test]
    fn run_in_terminal_and_restart_tui_work_inside_a_pty() {
        use std::os::unix::fs::PermissionsExt as _;

        const MODE_ENV: &str = "HOLO_TEST_TUI_PTY_MODE";
        const TEST: &str = "terminal::tests::run_in_terminal_and_restart_tui_work_inside_a_pty";
        match std::env::var(MODE_ENV).as_deref() {
            Ok("run") => {
                let signals = SessionSignals {
                    default_interrupts: ConditionalDefaults::register(&[], "test").unwrap(),
                    hangup: Arc::default(),
                    terminated: Arc::default(),
                    interrupted: Arc::default(),
                    quit: Arc::default(),
                    recorders: Vec::new(),
                };
                let status = run_in_terminal(
                    Path::new("/bin/false"),
                    &Action::plugin(Vec::new()),
                    &signals,
                )
                .unwrap()
                .unwrap();
                assert_eq!(status.code(), Some(1));
            }
            Ok("restart_err") => {
                let err = restart_tui(Path::new("/nonexistent/holo-missing"))
                    .unwrap_err()
                    .to_string();
                assert!(
                    err.contains("failed to start the updated holo tui"),
                    "{err}"
                );
            }
            Ok("restart_exec") => {
                let target = Path::new(&std::env::var_os("HOLO_TEST_TUI_PTY_DIR").unwrap())
                    .join("fake-holo");
                fs::write(
                    &target,
                    "#!/bin/sh\nprintf 'restarted:%s:%s\\n' \"$*\" \"${HOLO_EXPECTED_BACKUP_TARGET-unset}\"\nexit 0\n",
                )
                .unwrap();
                fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
                let _ = restart_tui(&target);
                panic!("restart_tui returned instead of execing");
            }
            _ => {
                let exe = std::env::current_exe().unwrap();
                let tmp = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
                for (mode, needle) in [
                    ("run", "1 passed"),
                    ("restart_err", "1 passed"),
                    ("restart_exec", "restarted:tui:unset"),
                ] {
                    let cmd = format!("exec \"$HOLO_TEST_EXE\" --exact '{TEST}' --test-threads=1");
                    let output = Command::new("script")
                        .args(["--quiet", "--return", "--command", &cmd, "/dev/null"])
                        .env("SHELL", "/bin/sh")
                        .env("HOLO_TEST_EXE", &exe)
                        .env(MODE_ENV, mode)
                        .env("HOLO_TEST_TUI_PTY_DIR", tmp.path())
                        .env(EXPECTED_TARGET_ENV, "stale")
                        .stdin(std::process::Stdio::null())
                        .output()
                        .unwrap();
                    let stdout = String::from_utf8_lossy(&output.stdout);
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    assert!(
                        output.status.success() && stdout.contains(needle),
                        "PTY probe {mode} failed ({:?}):\nstdout: {stdout}\nstderr: {stderr}",
                        output.status
                    );
                }
            }
        }
    }
}

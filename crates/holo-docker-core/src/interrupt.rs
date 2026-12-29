//! Signal handling for the direct Docker deployment commands.

use std::fmt;
use std::io::Read as _;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, ExitCode, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;

use anyhow::{Context as _, Result};
use holo_sys::process::{kill_group, wait_exited_nowait};
use holo_sys::signals::{ConditionalDefaults, SignalFilter, unignored};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::retry_on_intr;
use rustix::process::{Pid, Signal};
use signal_hook::{SigId, low_level};

const SIGNALS: [Signal; 3] = [Signal::INT, Signal::TERM, Signal::HUP];

/// A Docker deployment command stopped by a signal.
#[derive(Debug)]
pub struct Interrupted {
    signal: Signal,
}

impl Interrupted {
    const fn new(signal: Signal) -> Self {
        Self { signal }
    }

    /// The shell exit status for the signal.
    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(u8::try_from(128 + self.signal.as_raw()).unwrap_or(1))
    }
}

impl fmt::Display for Interrupted {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = low_level::signal_name(self.signal.as_raw()).unwrap_or("a signal");
        write!(out, "interrupted by {name}")
    }
}

impl std::error::Error for Interrupted {}

/// Handle to the active Docker deployment signal session, or a no-op handle
/// outside `up`, `down`, and `config`.
#[derive(Clone, Default)]
pub struct Interrupt(Option<Arc<Session>>);

impl Interrupt {
    /// A handle that never reports interruption.
    #[must_use]
    pub const fn noop() -> Self {
        Self(None)
    }

    /// Whether this handle is attached to an active signal session.
    #[must_use]
    pub const fn active(&self) -> bool {
        self.0.is_some()
    }

    /// Returns [`Interrupted`] if a watched signal has been received.
    ///
    /// # Errors
    ///
    /// Returns [`Interrupted`] when a signal arrived.
    pub fn check(&self) -> Result<()> {
        self.0.as_ref().map_or(Ok(()), |session| {
            let mut state = lock(&session.state);
            session.receive(&mut state);
            state.check()
        })
    }

    /// Whether holo has forwarded a signal to the active Docker command and
    /// is waiting for it to stop. Recovery commands are not stopping.
    #[must_use]
    pub fn stopping(&self) -> bool {
        self.0.as_ref().is_some_and(|session| {
            let mut state = lock(&session.state);
            session.receive(&mut state);
            state.check().is_err()
        })
    }

    /// Returns an interruption before treating an error as recoverable.
    ///
    /// # Errors
    ///
    /// Returns [`Interrupted`] when `err` is an interruption or a signal arrived.
    pub fn before_recovery(&self, err: anyhow::Error) -> Result<anyhow::Error> {
        if err.is::<Interrupted>() {
            return Err(err);
        }
        self.check()?;
        Ok(err)
    }

    /// A blocking operation that already has a deadline can finish, but its
    /// caller must check for interruption before acting on the result.
    ///
    /// # Errors
    ///
    /// Returns [`Interrupted`] if a signal arrived before or during `operation`.
    pub fn step<T>(&self, operation: impl FnOnce() -> T) -> Result<T> {
        self.check()?;
        let result = operation();
        self.check()?;
        Ok(result)
    }

    /// Spawns `command` and tracks its process group under this signal session.
    ///
    /// # Errors
    ///
    /// Fails if interrupted before spawning or if spawning fails.
    pub fn spawn(&self, command: &mut Command) -> Result<Child> {
        let Some(session) = &self.0 else {
            return Ok(command.spawn()?);
        };
        // The worker cannot forward a signal until it knows the child's
        // group. Check for signals again before starting a new child.
        let mut state = lock(&session.state);
        session.receive(&mut state);
        state.check()?;
        let child = command.spawn()?;
        state.group = Some(Pid::from_child(&child));
        Ok(child)
    }

    /// Waits for `child` while keeping its PID reserved until the worker can
    /// no longer signal its process group.
    ///
    /// # Errors
    ///
    /// Returns [`Interrupted`] when interrupted or an I/O wait error.
    pub fn wait(&self, mut child: Child) -> Result<ExitStatus> {
        let Some(session) = &self.0 else {
            return Ok(child.wait()?);
        };
        // Keep the PID reserved until the worker can no longer signal the
        // group. Drop `state` before the final `child.wait()` so the mutex
        // never stays locked across a blocking syscall.
        let exited = wait_exited_nowait(&child);
        let interrupted = {
            let mut state = lock(&session.state);
            session.receive(&mut state);
            let interrupted = state.check();
            if interrupted.is_err() || exited.is_err() {
                state.signal_group(Signal::KILL);
            }
            state.group = None;
            interrupted
        };
        let status = child.wait();
        interrupted?;
        Ok(status?)
    }
}

/// Runs `action` with signal handlers installed for Docker deployment commands.
///
/// # Errors
///
/// Returns an error if installing handlers fails, `action` fails, or a watched
/// signal interrupts the command.
pub fn run(action: impl FnOnce(&Interrupt) -> Result<()>) -> Result<()> {
    let (scope, session) = Scope::start()?;
    let interrupt = Interrupt(Some(Arc::clone(&session)));
    let result = action(&interrupt);
    drop(scope);
    if result.as_ref().is_err_and(anyhow::Error::is::<Interrupted>) {
        return result;
    }
    lock(&session.state).check().and(result)
}

/// The worker and command thread share the signal sockets. The worker
/// wakes during blocking I/O. The command thread drains pending messages
/// itself before a decision, so a child that signals holo and immediately
/// exits cannot look like an ordinary failure.
struct Session {
    notifications: Vec<(Signal, UnixStream)>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    first: Option<Signal>,
    group: Option<Pid>,
}

impl State {
    fn check(&self) -> Result<()> {
        self.first
            .map_or(Ok(()), |signal| Err(Interrupted::new(signal).into()))
    }

    fn signal_group(&self, signal: Signal) {
        if let Some(group) = self.group {
            kill_group(group, signal);
        }
    }

    fn interrupt(&mut self, signal: Signal) {
        if self.first.is_some() {
            self.signal_group(Signal::KILL);
            stopped_at_once(signal);
            low_level::exit(128 + signal.as_raw());
        }
        self.first = Some(signal);
        self.signal_group(signal);
    }
}

fn is_poll_writable(count: usize, revents: PollFlags) -> bool {
    count > 0 && revents.contains(PollFlags::OUT)
}

/// Tells the user that a second signal stopped holo at once. The command
/// thread may hold the lock of stderr while it waits on a full pipe, so
/// this writes to the descriptor itself, and only when it can take the
/// line without waiting. holo exits right after, written or not.
fn stopped_at_once(signal: Signal) {
    let line = holo_log::error_line(&format!("{}; stopped at once", Interrupted::new(signal)));
    let stderr = std::io::stderr();
    let mut fds = [PollFd::new(&stderr, PollFlags::OUT)];
    let ready = poll(&mut fds, Some(&Timespec::default()))
        .is_ok_and(|count| is_poll_writable(count, fds[0].revents()));
    if ready {
        let _ = rustix::io::write(&stderr, line.as_bytes());
    }
}

impl Session {
    fn receive(&self, state: &mut State) {
        for (signal, reader) in &self.notifications {
            let mut reader = reader;
            let mut bytes = [0; 2];
            if let Ok(count) = reader.read(&mut bytes) {
                for _ in 0..count {
                    state.interrupt(*signal);
                }
            }
        }
    }

    fn serve(&self, stop: &UnixStream) {
        let mut fds = Vec::with_capacity(1 + self.notifications.len());
        fds.push(PollFd::new(stop, PollFlags::IN));
        for (_, reader) in &self.notifications {
            fds.push(PollFd::new(reader, PollFlags::IN));
        }
        while retry_on_intr(|| poll(&mut fds, None)).is_ok() {
            self.receive(&mut lock(&self.state));
            if !fds[0].revents().is_empty() {
                break;
            }
        }
    }
}

#[derive(Default)]
struct Registrations(Vec<SigId>);

impl Registrations {
    fn listen(&mut self, signal: Signal) -> Result<(Signal, UnixStream)> {
        let (reader, writer) =
            UnixStream::pair().context("cannot create a Docker signal socket")?;
        reader
            .set_nonblocking(true)
            .context("cannot set up a Docker signal socket")?;
        self.0.push(
            low_level::pipe::register(signal.as_raw(), writer)
                .context("cannot listen for a Docker signal")?,
        );
        Ok((signal, reader))
    }
}

impl Drop for Registrations {
    fn drop(&mut self) {
        for id in self.0.drain(..) {
            low_level::unregister(id);
        }
    }
}

struct Scope {
    defaults: ConditionalDefaults,
    stop: UnixStream,
    worker: Option<thread::JoinHandle<()>>,
    _registrations: Registrations,
}

impl Scope {
    fn start() -> Result<(Self, Arc<Session>)> {
        let active = active_signals(unignored(&SIGNALS.map(Signal::as_raw)));
        let raw_signals: Vec<i32> = active.iter().map(|signal| signal.as_raw()).collect();
        let mut defaults = ConditionalDefaults::register(
            &raw_signals,
            "cannot set the default Docker signal action",
        )?;
        let mut registrations = Registrations::default();
        let mut notifications = Vec::with_capacity(active.len());
        for signal in active {
            notifications.push(registrations.listen(signal)?);
        }
        let session = Arc::new(Session {
            notifications,
            state: Mutex::default(),
        });
        let (stop, wake) =
            UnixStream::pair().context("cannot create a Docker signal wakeup socket")?;
        let listener = Arc::clone(&session);
        let worker = thread::Builder::new()
            .name("docker-signals".to_owned())
            .spawn(move || listener.serve(&wake))
            .context("cannot start the Docker signal worker")?;
        defaults.suppress();
        Ok((
            Self {
                defaults,
                stop,
                worker: Some(worker),
                _registrations: registrations,
            },
            session,
        ))
    }
}

fn active_signals(filter: SignalFilter) -> Vec<Signal> {
    match filter {
        SignalFilter::Known(allowed) => SIGNALS
            .into_iter()
            .filter(|signal| allowed.contains(&signal.as_raw()))
            .collect(),
        SignalFilter::Unknown => SIGNALS.to_vec(),
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        self.defaults.restore();
        let _ = self.stop.shutdown(Shutdown::Write);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) fn test_active() -> Interrupt {
    Interrupt(Some(Arc::new(Session {
        notifications: Vec::new(),
        state: Mutex::default(),
    })))
}

#[cfg(test)]
pub(crate) fn test_interrupted() -> Interrupt {
    Interrupt(Some(Arc::new(Session {
        notifications: Vec::new(),
        state: Mutex::new(State {
            first: Some(Signal::INT),
            group: None,
        }),
    })))
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader};
    use std::io::{ErrorKind, Write as _};
    use std::os::unix::process::CommandExt as _;
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use rustix::process::kill_process_group;

    use super::*;

    struct ReapChild(Option<Child>);

    impl Drop for ReapChild {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    fn wait_ready(child: &mut Child) {
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line, "ready\n");
    }

    fn wait_for_signal(guard: &mut ReapChild, expected: Signal, label: &str) {
        let deadline = Instant::now() + Duration::from_secs(2);
        let child = guard.0.as_mut().unwrap();
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                guard.0 = None;
                assert_eq!(
                    status.signal(),
                    Some(expected.as_raw()),
                    "{label} exited with {status:?}"
                );
                return;
            }
            assert!(Instant::now() < deadline, "{label} stayed alive");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn active_signals_filters_known_ignores_and_falls_back_on_unknown() {
        assert_eq!(
            active_signals(SignalFilter::Known(vec![
                Signal::INT.as_raw(),
                Signal::TERM.as_raw(),
            ])),
            vec![Signal::INT, Signal::TERM]
        );
        assert_eq!(active_signals(SignalFilter::Known(Vec::new())), Vec::new());
        assert_eq!(active_signals(SignalFilter::Unknown), SIGNALS.to_vec());
    }

    #[test]
    fn is_poll_writable_checks_count_and_out_flag() {
        assert!(is_poll_writable(1, PollFlags::OUT));
        assert!(!is_poll_writable(0, PollFlags::OUT));
        assert!(!is_poll_writable(1, PollFlags::empty()));
        assert!(!is_poll_writable(1, PollFlags::ERR));
    }

    #[test]
    fn output_or_message_clears_tracked_group_on_completion() {
        let dir = tempfile::TempDir::new().unwrap();
        let session = Arc::new(Session {
            notifications: Vec::new(),
            state: Mutex::default(),
        });
        let interrupt = Interrupt(Some(Arc::clone(&session)));
        let out = crate::exec::Cmd::new("sh", ["-c", "echo ok; echo warn >&2"])
            .interrupt(&interrupt)
            .output_or_message(dir.path())
            .unwrap();
        assert_eq!(out, "ok\n");
        assert!(lock(&session.state).group.is_none());
    }

    #[test]
    fn interrupt_active_check_and_group_signaling() {
        assert!(!Interrupt::noop().active());
        let (reader, mut writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let session = Arc::new(Session {
            notifications: vec![(Signal::TERM, reader)],
            state: Mutex::default(),
        });
        let interrupt = Interrupt(Some(Arc::clone(&session)));
        assert!(interrupt.active());
        interrupt.check().unwrap();

        let mut cmd = Command::new("env");
        cmd.args([
            "--default-signal=TERM",
            "sh",
            "-c",
            "echo ready; exec sleep 15",
        ])
        .stdout(Stdio::piped())
        .process_group(0);
        let mut guard = ReapChild(Some(interrupt.spawn(&mut cmd).unwrap()));
        wait_ready(guard.0.as_mut().unwrap());
        writer.write_all(&[1]).unwrap();
        let err = interrupt.check().unwrap_err();
        assert!(err.is::<Interrupted>(), "{err:#}");
        wait_for_signal(&mut guard, Signal::TERM, "signaled group");
    }

    #[test]
    fn session_serve_processes_notifications_until_stop_socket_closes() {
        let (reader, mut writer) = UnixStream::pair().unwrap();
        reader.set_nonblocking(true).unwrap();
        let (stop, wake) = UnixStream::pair().unwrap();
        let session = Arc::new(Session {
            notifications: vec![(Signal::TERM, reader)],
            state: Mutex::default(),
        });
        let listener = Arc::clone(&session);
        let (done_tx, done_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            listener.serve(&wake);
            let _ = done_tx.send(());
        });

        writer.write_all(&[1]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while lock(&session.state).first.is_none() {
            assert!(
                Instant::now() < deadline,
                "serve did not process notification"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(lock(&session.state).first, Some(Signal::TERM));
        assert!(
            done_rx.recv_timeout(Duration::from_millis(50)).is_err(),
            "serve exited before stop socket closed"
        );

        stop.shutdown(Shutdown::Write).unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("serve did not exit after stop socket closed");
        worker.join().unwrap();
    }

    #[test]
    fn registrations_and_scope_drop_clean_up_resources() {
        const CHILD_ENV: &str = "HOLO_TEST_INTERRUPT_SCOPE_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "interrupt::tests::registrations_and_scope_drop_clean_up_resources",
                    "--test-threads=1",
                ])
                .env(CHILD_ENV, "1")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "child interrupt scope probe failed ({:?}):\n{stdout}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let mut regs = Registrations::default();
        let (_, mut reader) = regs.listen(Signal::USR1).unwrap();
        let mut buf = [0_u8; 1];
        assert_eq!(
            reader.read(&mut buf).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        drop(regs);
        assert_eq!(reader.read(&mut buf).unwrap(), 0);

        let (scope, _session) = Scope::start().unwrap();
        let active = active_signals(unignored(&SIGNALS.map(Signal::as_raw)));
        if let Some(sig) = active.first() {
            assert_eq!(
                holo_sys::signals::default_enabled(sig.as_raw()),
                Some(false)
            );
        }
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            drop(scope);
            let _ = done_tx.send(());
        });
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("Scope::drop hung waiting for worker");
        if let Some(sig) = active.first() {
            assert_eq!(holo_sys::signals::default_enabled(sig.as_raw()), Some(true));
        }
    }

    #[test]
    fn scope_drop_joins_worker_before_returning() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let (stop, mut wake) = UnixStream::pair().unwrap();
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        let worker = thread::spawn(move || {
            let mut byte = [0_u8; 1];
            let _ = wake.read(&mut byte);
            thread::sleep(Duration::from_millis(80));
            flag.store(true, Ordering::Release);
        });
        let scope = Scope {
            defaults: ConditionalDefaults::register(&[], "test").unwrap(),
            stop,
            worker: Some(worker),
            _registrations: Registrations::default(),
        };
        drop(scope);
        assert!(
            finished.load(Ordering::Acquire),
            "Scope::drop returned before joining worker"
        );
    }

    #[test]
    fn interrupt_wait_kills_surviving_group_descendants_when_interrupted() {
        let session = Arc::new(Session {
            notifications: Vec::new(),
            state: Mutex::default(),
        });
        let interrupt = Interrupt(Some(Arc::clone(&session)));

        let mut leader_cmd = Command::new("sh");
        leader_cmd
            .args(["-c", "read _"])
            .stdin(Stdio::piped())
            .process_group(0);
        let mut leader = ReapChild(Some(interrupt.spawn(&mut leader_cmd).unwrap()));
        let leader_pgid = i32::try_from(leader.0.as_ref().unwrap().id()).unwrap();

        let mut member = ReapChild(Some(
            Command::new("sh")
                .args(["-c", "echo ready; exec sleep 15"])
                .stdout(Stdio::piped())
                .process_group(leader_pgid)
                .spawn()
                .unwrap(),
        ));
        wait_ready(member.0.as_mut().unwrap());

        drop(leader.0.as_mut().unwrap().stdin.take());
        lock(&session.state).first = Some(Signal::TERM);

        let err = interrupt.wait(leader.0.take().unwrap()).unwrap_err();
        assert!(err.is::<Interrupted>(), "{err:#}");
        wait_for_signal(&mut member, Signal::KILL, "group member");
    }
}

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

/// Tells the user that a second signal stopped holo at once. The command
/// thread may hold the lock of stderr while it waits on a full pipe, so
/// this writes to the descriptor itself, and only when it can take the
/// line without waiting. holo exits right after, written or not.
fn stopped_at_once(signal: Signal) {
    let line = holo_log::error_line(&format!("{}; stopped at once", Interrupted::new(signal)));
    let stderr = std::io::stderr();
    let mut fds = [PollFd::new(&stderr, PollFlags::OUT)];
    let ready = poll(&mut fds, Some(&Timespec::default()))
        .is_ok_and(|count| count > 0 && fds[0].revents().contains(PollFlags::OUT));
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
mod tests {
    use super::*;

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
    fn output_or_message_clears_tracked_group_on_completion() {
        let dir = tempfile::TempDir::new().unwrap();
        let (scope, session) = Scope::start().unwrap();
        let interrupt = Interrupt(Some(Arc::clone(&session)));
        let out = crate::exec::Cmd::new("sh", ["-c", "echo ok; echo warn >&2"])
            .interrupt(&interrupt)
            .output_or_message(dir.path())
            .unwrap();
        assert_eq!(out, "ok\n");
        assert!(lock(&session.state).group.is_none());
        drop(scope);
    }
}

//! Signal handling for the direct Docker deployment commands.

use std::cell::RefCell;
use std::fmt;
use std::io::Read as _;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, ExitCode, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::retry_on_intr;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use signal_hook::{SigId, flag, low_level};

const SIGNALS: [Signal; 3] = [Signal::INT, Signal::TERM, Signal::HUP];

/// A Docker deployment command stopped by a signal.
#[derive(Debug)]
pub struct Interrupted {
    signal: Signal,
    report: Option<String>,
}

impl Interrupted {
    const fn new(signal: Signal) -> Self {
        Self {
            signal,
            report: None,
        }
    }

    /// The shell exit status for the signal.
    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(u8::try_from(128 + self.signal.as_raw()).unwrap_or(1))
    }
}

impl fmt::Display for Interrupted {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = low_level::signal_name(self.signal.as_raw()).unwrap_or("a signal");
        write!(out, "interrupted by {name}")?;
        if let Some(report) = &self.report {
            write!(out, ": {report}")?;
        }
        Ok(())
    }
}

impl std::error::Error for Interrupted {}

thread_local! {
    static SESSION: RefCell<Option<Arc<Session>>> = const { RefCell::new(None) };
}

// signal-hook keeps its OS handlers after unregistering an action. Install
// these defaults once so the signals still work outside a deployment.
static DEFAULT_ACTION: LazyLock<Arc<AtomicBool>> =
    LazyLock::new(|| Arc::new(AtomicBool::new(true)));
static REGISTERED: Mutex<bool> = Mutex::new(false);

pub(crate) fn run(action: impl FnOnce() -> Result<()>) -> Result<()> {
    let mut registered = lock(&REGISTERED);
    if !*registered {
        for signal in SIGNALS {
            flag::register_conditional_default(signal.as_raw(), Arc::clone(&DEFAULT_ACTION))
                .context("cannot set the default Docker signal action")?;
        }
        *registered = true;
    }

    let (scope, session) = Scope::start()?;
    SESSION.with_borrow_mut(|active| *active = Some(Arc::clone(&session)));
    DEFAULT_ACTION.store(false, Ordering::SeqCst);
    let result = action();
    drop(scope);
    if result.as_ref().is_err_and(anyhow::Error::is::<Interrupted>) {
        return result;
    }
    lock(&session.state).check().and(result)
}

pub(crate) fn active() -> bool {
    SESSION.with_borrow(Option::is_some)
}

pub(crate) fn check() -> Result<()> {
    SESSION.with_borrow(|session| {
        session.as_ref().map_or(Ok(()), |session| {
            let mut state = lock(&session.state);
            session.receive(&mut state);
            state.check()
        })
    })
}

/// Whether holo has forwarded a signal to the active Docker command and
/// is waiting for it to stop. Recovery commands are not stopping.
pub(crate) fn stopping() -> bool {
    SESSION.with_borrow(|session| {
        session.as_ref().is_some_and(|session| {
            let mut state = lock(&session.state);
            session.receive(&mut state);
            state.check_child().is_err()
        })
    })
}

/// Returns an interruption before treating an error as recoverable.
pub(crate) fn before_recovery(err: anyhow::Error) -> Result<anyhow::Error> {
    if err.is::<Interrupted>() {
        return Err(err);
    }
    check()?;
    Ok(err)
}

/// A blocking operation that already has a deadline can finish, but its
/// caller must check for interruption before acting on the result.
pub(crate) fn step<T>(operation: impl FnOnce() -> T) -> Result<T> {
    check()?;
    let result = operation();
    check()?;
    Ok(result)
}

/// A verification request can block in the HTTP client. Let the command
/// thread start recovery without waiting for these read-only checks to finish.
pub(crate) fn wait_for_read_only(
    action: impl FnOnce() -> Result<()> + Send + 'static,
) -> Result<()> {
    let Some(session) = SESSION.with_borrow(Clone::clone) else {
        return action();
    };
    check()?;
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("docker-access-verify".to_owned())
        .spawn(move || {
            SESSION.with_borrow_mut(|active| *active = Some(session));
            let _ = send.send(check().and_then(|()| action()));
        })
        .context("cannot start the access verification worker")?;
    loop {
        match step(|| receive.recv_timeout(Duration::from_millis(50)))? {
            Ok(checked) => return checked,
            Err(RecvTimeoutError::Timeout) => (),
            Err(err) => return Err(err).context("the access verification worker exited"),
        }
    }
}

/// Recovery must be able to run Docker after the first signal. A second
/// signal can still kill the recovery child and exit holo immediately.
pub(crate) fn recover<T>(action: impl FnOnce() -> T) -> T {
    let session = SESSION.with_borrow(Clone::clone);
    if let Some(session) = &session {
        lock(&session.state).recovering = true;
    }
    let outcome = action();
    if let Some(session) = &session {
        lock(&session.state).recovering = false;
    }
    outcome
}

/// Keeps the interruption's exit code and shows the recovery report.
pub(crate) fn recovery_report(err: anyhow::Error, report: String) -> anyhow::Error {
    let err = check().err().unwrap_or(err);
    match err.downcast::<Interrupted>() {
        Ok(mut interrupted) => {
            interrupted.report = Some(report);
            interrupted.into()
        }
        Err(err) => err.context(report),
    }
}

/// The worker and command thread share the signal sockets. The worker
/// wakes during blocking I/O. The command thread drains pending messages
/// itself before a decision, so a child that signals holo and immediately
/// exits cannot look like an ordinary failure.
struct Session {
    notifications: [(Signal, UnixStream); SIGNALS.len()],
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    first: Option<Signal>,
    group: Option<Pid>,
    recovering: bool,
}

impl State {
    fn check(&self) -> Result<()> {
        self.first
            .map_or(Ok(()), |signal| Err(Interrupted::new(signal).into()))
    }

    fn check_child(&self) -> Result<()> {
        if self.recovering {
            Ok(())
        } else {
            self.check()
        }
    }

    fn signal_group(&self, signal: Signal) {
        if let Some(group) = self.group {
            let _ = kill_process_group(group, signal);
        }
    }

    fn interrupt(&mut self, signal: Signal) {
        if self.first.is_some() {
            self.signal_group(Signal::KILL);
            stopped_at_once(signal);
            low_level::exit(128 + signal.as_raw());
        }
        self.first = Some(signal);
        if !self.recovering {
            self.signal_group(signal);
        }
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
        let [int, term, hup] = &self.notifications;
        let mut fds = [
            PollFd::new(stop, PollFlags::IN),
            PollFd::new(&int.1, PollFlags::IN),
            PollFd::new(&term.1, PollFlags::IN),
            PollFd::new(&hup.1, PollFlags::IN),
        ];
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
    stop: UnixStream,
    worker: Option<thread::JoinHandle<()>>,
    _registrations: Registrations,
}

impl Scope {
    fn start() -> Result<(Self, Arc<Session>)> {
        let mut registrations = Registrations::default();
        let [int, term, hup] = SIGNALS;
        let session = Arc::new(Session {
            notifications: [
                registrations.listen(int)?,
                registrations.listen(term)?,
                registrations.listen(hup)?,
            ],
            state: Mutex::default(),
        });
        let (stop, wake) =
            UnixStream::pair().context("cannot create a Docker signal wakeup socket")?;
        let listener = Arc::clone(&session);
        let worker = thread::Builder::new()
            .name("docker-signals".to_owned())
            .spawn(move || listener.serve(&wake))
            .context("cannot start the Docker signal worker")?;
        Ok((
            Self {
                stop,
                worker: Some(worker),
                _registrations: registrations,
            },
            session,
        ))
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        DEFAULT_ACTION.store(true, Ordering::SeqCst);
        let _ = self.stop.shutdown(Shutdown::Write);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        SESSION.with_borrow_mut(|session| *session = None);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn spawn(command: &mut Command) -> Result<Child> {
    SESSION.with_borrow(|session| {
        let Some(session) = session else {
            return Ok(command.spawn()?);
        };
        // The worker cannot forward a signal until it knows the child's
        // group. Check for signals again before starting a new child.
        let mut state = lock(&session.state);
        session.receive(&mut state);
        state.check_child()?;
        let child = command.spawn()?;
        state.group = Some(Pid::from_child(&child));
        Ok(child)
    })
}

pub(crate) fn wait(mut child: Child) -> Result<ExitStatus> {
    SESSION.with_borrow(|session| {
        let Some(session) = session else {
            return Ok(child.wait()?);
        };
        // Keep the PID reserved until the worker can no longer signal the
        // group. This wait must leave the lock free for the signal worker.
        let pid = Pid::from_child(&child);
        let exited = retry_on_intr(|| {
            waitid(
                WaitId::Pid(pid),
                WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
            )
        });
        let mut state = lock(&session.state);
        session.receive(&mut state);
        let interrupted = state.check_child();
        if interrupted.is_err() || exited.is_err() {
            state.signal_group(Signal::KILL);
        }
        state.group = None;
        let status = child.wait();
        interrupted?;
        Ok(status?)
    })
}

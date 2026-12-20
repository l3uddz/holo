use std::collections::BTreeMap;
use std::fmt;
use std::io::Read as _;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::Config;
use holo_sys::process::{CancelHandle, kill_group, wait_exited_nowait};
use holo_sys::signals::{ConditionalDefaults, SignalFilter, unignored};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal};
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::{Handle, Signals};
use signal_hook::low_level;
use tracing::warn;

use crate::{proc, stops};

const WATCHED: [i32; 3] = [SIGINT, SIGTERM, SIGHUP];

/// A backup or restore command stopped by a signal.
#[derive(Debug)]
pub struct Interrupted {
    operation: Operation,
    failure: Option<anyhow::Error>,
}

#[derive(Debug)]
enum Operation {
    Command(&'static str),
    BackupUpload,
}

impl Interrupted {
    /// The operation error, if something other than the interruption failed.
    #[must_use]
    pub fn failure(&self) -> Option<&anyhow::Error> {
        self.failure.as_ref()
    }

    /// Whether the new run was written and only its upload or retention stopped.
    #[must_use]
    pub const fn after_backup(&self) -> bool {
        matches!(self.operation, Operation::BackupUpload)
    }
}

impl fmt::Display for Interrupted {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.operation {
            Operation::Command(operation) => write!(out, "{operation} interrupted"),
            Operation::BackupUpload => {
                out.write_str("upload interrupted; run holo backup upload to finish it")
            }
        }
    }
}

impl std::error::Error for Interrupted {}

#[derive(Debug)]
pub(crate) struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("backup or restore interrupted")
    }
}

impl std::error::Error for Cancelled {}

#[derive(Debug)]
pub(crate) struct Aborted;

impl fmt::Display for Aborted {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("backup stopped after an archive write failed")
    }
}

impl std::error::Error for Aborted {}

/// Stops one rclone command of holo, without a signal from the user.
#[derive(Default)]
pub(crate) struct Stop(AtomicBool);

pub(crate) struct Interrupt {
    state: Arc<State>,
    signals: Handle,
    thread: Option<JoinHandle<()>>,
    defaults: ConditionalDefaults,
}

#[derive(Default)]
struct State {
    cancelled: AtomicBool,
    aborted: AtomicBool,
    children: Mutex<BTreeMap<String, u32>>,
    rclone: Mutex<Option<Pid>>,
    next_probe_id: AtomicU64,
    probes: Mutex<Vec<(u64, CancelHandle)>>,
}

impl Interrupt {
    pub(crate) fn new(config: &Config) -> Result<Self> {
        let watched = match unignored(&WATCHED) {
            SignalFilter::Known(signals) => signals,
            SignalFilter::Unknown => WATCHED.to_vec(),
        };
        Self::with_signals(config, &watched)
    }

    fn with_signals(config: &Config, watched: &[i32]) -> Result<Self> {
        let mut defaults = ConditionalDefaults::register(watched, "watch for interruption")?;
        let mut signals = Signals::new(watched).context("watch for interruption")?;
        defaults.suppress();
        let handle = signals.handle();
        let state = Arc::new(State::default());
        let thread_state = Arc::clone(&state);
        let env = config.preference_exports();
        let journal = stops::journal(config);
        let thread = std::thread::spawn(move || {
            let mut first_signal: Option<i32> = None;
            let mut cancel_worker: Option<JoinHandle<()>> = None;
            for signal in signals.forever() {
                if let Some(first) = first_signal {
                    if should_escalate(first, signal) {
                        force_stop(&thread_state, signal, &journal);
                    }
                    continue;
                }
                first_signal = Some(signal);
                thread_state.cancelled.store(true, Ordering::Release);
                cancel_probes(&thread_state);
                cancel_rclone(&thread_state, signal);
                let helper_state = Arc::clone(&thread_state);
                let helper_env = env.clone();
                cancel_worker = Some(std::thread::spawn(move || {
                    cancel_helpers(&helper_env, &helper_state);
                }));
            }
            if let Some(worker) = cancel_worker {
                let _ = worker.join();
            }
        });
        Ok(Self {
            state,
            signals: handle,
            thread: Some(thread),
            defaults,
        })
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.cancelled() {
            return Err(Cancelled.into());
        }
        if self.state.aborted.load(Ordering::Acquire) {
            return Err(Aborted.into());
        }
        Ok(())
    }

    pub(crate) fn finish<T>(&self, operation: &'static str, result: Result<T>) -> Result<T> {
        self.finish_operation(Operation::Command(operation), result)
    }

    pub(crate) fn finish_upload<T>(&self, result: Result<T>) -> Result<T> {
        self.finish_operation(Operation::BackupUpload, result)
    }

    fn finish_operation<T>(&self, operation: Operation, result: Result<T>) -> Result<T> {
        if !self.cancelled() {
            return result;
        }
        let failure = result.err().filter(|err| !err.is::<Cancelled>());
        Err(Interrupted { operation, failure }.into())
    }

    pub(crate) fn abort_helpers(&self, config: &Config) {
        self.state.aborted.store(true, Ordering::Release);
        cancel_helpers(&config.preference_exports(), &self.state);
    }

    pub(crate) fn spawn<'a>(
        &'a self,
        name: &'a str,
        command: &mut Command,
    ) -> Result<(Child, Ticket<'a>)> {
        let mut children = self
            .state
            .children
            .lock()
            .map_err(|_| anyhow::anyhow!("helper tracker failed"))?;
        self.check()?;
        let child = command.spawn().context("run the backup helper")?;
        children.insert(name.to_owned(), child.id());
        Ok((
            child,
            Ticket {
                interrupt: self,
                child: TrackedChild::Helper(name),
            },
        ))
    }

    /// Prevents the rclone command that has `stop` from starting, or stops
    /// it when it runs.
    pub(crate) fn stop_rclone(&self, stop: &Stop) {
        // A spawn reads `stop` while it holds the tracker lock that
        // `cancel_rclone` takes, so it either sees `stop` or is tracked.
        stop.0.store(true, Ordering::Release);
        cancel_rclone(&self.state, SIGTERM);
    }

    pub(crate) fn spawn_rclone(
        &self,
        command: &mut Command,
        stop: Option<&Stop>,
    ) -> Result<(Child, Ticket<'_>)> {
        let mut tracked = self
            .state
            .rclone
            .lock()
            .map_err(|_| anyhow::anyhow!("rclone tracker failed"))?;
        self.check()?;
        ensure!(
            !stop.is_some_and(|stop| stop.0.load(Ordering::Acquire)),
            "rclone was stopped before it started"
        );
        let child = command.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("rclone is missing. Install rclone or unset backup_remote")
            } else {
                anyhow::Error::new(err).context("run rclone")
            }
        })?;
        *tracked = Some(Pid::from_child(&child));
        Ok((
            child,
            Ticket {
                interrupt: self,
                child: TrackedChild::Rclone,
            },
        ))
    }

    /// Runs `operation` with a scoped [`CancelHandle`] that is cancelled
    /// immediately if a watched signal arrives (or has already arrived).
    pub(crate) fn with_cancel_handle<T>(&self, operation: impl FnOnce(&CancelHandle) -> T) -> T {
        let cancel = CancelHandle::new();
        let id = self.state.next_probe_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut probes) = self.state.probes.lock() {
            if self.cancelled() {
                cancel.cancel();
            } else {
                probes.push((id, cancel.clone()));
            }
        }
        let _guard = ProbeGuard {
            state: &self.state,
            id,
        };
        operation(&cancel)
    }

    /// Runs a read-only probe `command` in its own process group, bounded by
    /// `timeout` and cancelled immediately on the first watched signal.
    pub(crate) fn run_probe(
        &self,
        command: &mut Command,
        timeout: Duration,
        label: &str,
    ) -> Result<Output> {
        self.check()?;
        let timed_out = AtomicBool::new(false);
        let done = (Mutex::new(false), Condvar::new());
        let output = self.with_cancel_handle(|cancel| {
            std::thread::scope(|scope| {
                let timer = scope.spawn(|| {
                    let (lock, cond) = &done;
                    if let Ok(guard) = lock.lock()
                        && !*guard
                    {
                        let (guard, wait) = match cond.wait_timeout_while(guard, timeout, |d| !*d) {
                            Ok(res) => res,
                            Err(err) => err.into_inner(),
                        };
                        if !*guard && wait.timed_out() {
                            timed_out.store(true, Ordering::Release);
                            cancel.cancel();
                        }
                    }
                });
                let result = cancel.output(command);
                if let Ok(mut guard) = done.0.lock() {
                    *guard = true;
                    done.1.notify_one();
                }
                let _ = timer.join();
                result
            })
        });
        self.check()?;
        if timed_out.load(Ordering::Acquire) {
            bail!("timed out waiting for {label}");
        }
        output.with_context(|| format!("run {label}"))
    }
}

struct ProbeGuard<'a> {
    state: &'a State,
    id: u64,
}

impl Drop for ProbeGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut probes) = self.state.probes.lock()
            && let Some(pos) = probes.iter().position(|(id, _)| *id == self.id)
        {
            probes.swap_remove(pos);
        }
    }
}

fn cancel_probes(state: &State) {
    let handles: Vec<CancelHandle> = match state.probes.lock() {
        Ok(probes) => probes.iter().map(|(_, handle)| handle.clone()).collect(),
        Err(_) => return,
    };
    for handle in handles {
        handle.cancel();
    }
}

fn cancel_rclone(state: &State, signal: i32) {
    if let Ok(tracked) = state.rclone.lock()
        && let Some(pid) = *tracked
        && let Some(signal) = Signal::from_named_raw(signal)
    {
        kill_group(pid, signal);
    }
}

/// Closing a terminal under an interactive shell such as bash can deliver two
/// back-to-back SIGHUPs (kernel hangup followed by the shell signalling its
/// jobs). Coalesce repeated SIGHUPs so graceful container restart still runs;
/// SIGINT, SIGTERM, or any differing second signal still escalates at once.
const fn should_escalate(first_signal: i32, next_signal: i32) -> bool {
    !(first_signal == SIGHUP && next_signal == SIGHUP)
}

fn force_stop(state: &State, signal: i32, journal: &Path) -> ! {
    cancel_probes(state);
    if let Ok(tracked) = state.rclone.lock()
        && let Some(pid) = *tracked
    {
        kill_group(pid, Signal::KILL);
    }
    force_kill_helpers(state);
    stopped_at_once(signal, journal);
    low_level::exit(130);
}

fn force_kill_helpers(state: &State) {
    if let Ok(children) = state.children.lock() {
        for &pid in children.values() {
            if let Ok(raw) = i32::try_from(pid)
                && let Some(pid) = Pid::from_raw(raw)
            {
                kill_group(pid, Signal::KILL);
            }
        }
    }
}

fn stopped_message(signal: i32, has_journal: bool) -> String {
    let name = low_level::signal_name(signal).unwrap_or("a signal");
    if has_journal {
        format!(
            "interrupted by {name}; stopped at once — stopped containers remain recorded in \
             backup-stopped; rerun `holo backup create` or `holo restore` to restart them"
        )
    } else {
        format!("interrupted by {name}; stopped at once")
    }
}

fn stopped_at_once(signal: i32, journal: &Path) {
    let line = holo_log::error_line(&stopped_message(signal, journal.exists()));
    let stderr = std::io::stderr();
    let mut fds = [PollFd::new(&stderr, PollFlags::OUT)];
    let ready = poll(&mut fds, Some(&Timespec::default()))
        .is_ok_and(|count| count > 0 && fds[0].revents().contains(PollFlags::OUT));
    if ready {
        let _ = rustix::io::write(&stderr, line.as_bytes());
    }
}

fn cancel_helpers(env: &[(String, String)], state: &State) {
    cancel_helpers_with(state, |name| {
        proc::output(proc::docker_env(env).args(["kill", name])).is_ok()
    });
}

fn cancel_helpers_with(state: &State, mut kill_container: impl FnMut(&str) -> bool) {
    let snapshot: Vec<(String, u32)> = match state.children.lock() {
        Ok(children) => children
            .iter()
            .map(|(name, &pid)| (name.clone(), pid))
            .collect(),
        Err(_) => return,
    };
    for (name, pid) in snapshot {
        if kill_container(&name) {
            continue;
        }
        // The Docker client may still be starting the container. Kill its
        // process group while holding `children` so the PID stays reserved,
        // then retry `docker kill` once outside the lock in case the daemon
        // created the container right before the client exited.
        if kill_tracked_group(state, &name, pid) {
            let _ = kill_container(&name);
        }
    }
}

fn kill_tracked_group(state: &State, name: &str, pid: u32) -> bool {
    let Ok(children) = state.children.lock() else {
        return false;
    };
    if children.get(name) != Some(&pid) {
        return false;
    }
    if let Ok(raw) = i32::try_from(pid)
        && let Some(pgid) = Pid::from_raw(raw)
    {
        kill_group(pgid, Signal::KILL);
        return true;
    }
    false
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        self.signals.close();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            warn!("backup signal handler failed");
        }
        self.defaults.restore();
    }
}

pub(crate) struct Ticket<'a> {
    interrupt: &'a Interrupt,
    child: TrackedChild<'a>,
}

enum TrackedChild<'a> {
    Helper(&'a str),
    Rclone,
}

impl Ticket<'_> {
    /// The caller streams or discards stdout. Drain stderr before waiting
    /// so the helper can write diagnostics even when the pipe fills.
    pub(crate) fn wait_with_output(self, mut child: Child) -> Result<Output> {
        let mut stderr = Vec::new();
        let read = child
            .stderr
            .take()
            .context("the backup helper stderr is missing")
            .and_then(|mut pipe| Ok(pipe.read_to_end(&mut stderr)?));
        let status = self.wait(child)?;
        read.context("read backup helper stderr")?;
        Ok(Output {
            status,
            stdout: Vec::new(),
            stderr,
        })
    }

    pub(crate) fn wait(self, mut child: Child) -> Result<ExitStatus> {
        let name = match self.child {
            TrackedChild::Helper(_) => "the backup helper",
            TrackedChild::Rclone => "rclone",
        };
        // Keep the PID reserved until the signal handler releases the
        // tracker lock and this ticket removes the child.
        let exited = wait_exited_nowait(&child);
        drop(self);
        let status = child.wait();
        exited.with_context(|| format!("wait for {name} to exit"))?;
        status.with_context(|| format!("reap {name}"))
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        match self.child {
            TrackedChild::Helper(name) => {
                if let Ok(mut children) = self.interrupt.state.children.lock() {
                    children.remove(name);
                }
            }
            TrackedChild::Rclone => {
                if let Ok(mut tracked) = self.interrupt.state.rclone.lock() {
                    *tracked = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_message_includes_recovery_hint_only_when_journal_exists() {
        let plain = stopped_message(SIGINT, false);
        assert!(
            plain.contains("interrupted by SIGINT; stopped at once"),
            "{plain}"
        );
        assert!(!plain.contains("backup-stopped"), "{plain}");

        let with_journal = stopped_message(SIGTERM, true);
        assert!(
            with_journal.contains("interrupted by SIGTERM; stopped at once"),
            "{with_journal}"
        );
        assert!(with_journal.contains("backup-stopped"), "{with_journal}");
        assert!(
            with_journal.contains("holo backup create") && with_journal.contains("holo restore"),
            "{with_journal}"
        );
    }

    #[test]
    fn cancel_helpers_releases_children_lock_during_docker_kill() {
        let state = State::default();
        state
            .children
            .lock()
            .unwrap()
            .insert("holo-helper-1".to_owned(), 999_999);
        let mut calls = 0;
        cancel_helpers_with(&state, |name| {
            calls += 1;
            // Lock must be free during the blocking `docker kill` call so
            // parallel worker threads can unregister finished helpers.
            let mut guard = state
                .children
                .try_lock()
                .expect("children lock must not be held across docker kill");
            assert_eq!(guard.remove(name), Some(999_999));
            false
        });
        // Because the helper finished and unregistered before re-check,
        // neither `kill_group` nor a retry `docker kill` runs.
        assert_eq!(calls, 1);
    }

    #[test]
    fn cancel_helpers_kills_group_and_retries_docker_kill_once() {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

        let mut child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let state = State::default();
        state
            .children
            .lock()
            .unwrap()
            .insert("holo-helper-2".to_owned(), child.id());

        let mut attempts = 0;
        cancel_helpers_with(&state, |name| {
            assert_eq!(name, "holo-helper-2");
            assert!(state.children.try_lock().is_ok());
            attempts += 1;
            false
        });

        let status = child.wait().unwrap();
        assert_eq!(attempts, 2);
        assert_eq!(status.signal(), Some(Signal::KILL.as_raw()));
    }

    #[test]
    fn repeated_sighup_does_not_escalate_but_other_second_signals_do() {
        assert!(!should_escalate(SIGHUP, SIGHUP));
        assert!(should_escalate(SIGHUP, SIGINT));
        assert!(should_escalate(SIGHUP, SIGTERM));
        assert!(should_escalate(SIGINT, SIGINT));
        assert!(should_escalate(SIGTERM, SIGTERM));
        assert!(should_escalate(SIGINT, SIGHUP));
    }

    #[test]
    fn interrupt_suppresses_and_restores_signal_defaults() {
        use signal_hook::consts::SIGUSR1;

        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::with_signals(&config, &[SIGUSR1]).unwrap();
        assert_eq!(holo_sys::signals::default_enabled(SIGUSR1), Some(false));
        drop(interrupt);
        assert_eq!(holo_sys::signals::default_enabled(SIGUSR1), Some(true));
    }
}

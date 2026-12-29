use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read as _;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use holo_config::Config;
use holo_sys::process::{CancelHandle, kill_group, wait_exited_nowait};
use holo_sys::signals::{ConditionalDefaults, SignalFilter, unignored};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, Signal, kill_process};
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::{Handle, Signals};
use signal_hook::low_level;
use tracing::warn;

use crate::{proc, stops};

const WATCHED: [i32; 3] = [SIGINT, SIGTERM, SIGHUP];
const UNLOCK_GRACE: Duration = Duration::from_secs(15);
const GRACEFUL_RETRY_STEP: Duration = Duration::from_millis(200);
const GRACEFUL_RESIGNAL_AFTER: Duration = Duration::from_secs(1);
const DOCKER_KILL_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_STEP: Duration = Duration::from_millis(50);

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
    BackupVerify,
}

impl Interrupted {
    /// The operation error, if something other than the interruption failed.
    #[must_use]
    pub fn failure(&self) -> Option<&anyhow::Error> {
        self.failure.as_ref()
    }

    /// Whether the new run was written and only its upload, retention, or
    /// verification stopped.
    #[must_use]
    pub const fn after_backup(&self) -> bool {
        matches!(
            self.operation,
            Operation::BackupUpload | Operation::BackupVerify
        )
    }

    pub(crate) fn mask_failure(&mut self, mask: impl FnOnce(&str) -> String) {
        if let Some(err) = self.failure.take() {
            self.failure = Some(anyhow::anyhow!("{}", mask(&format!("{err:#}"))));
        }
    }
}

impl fmt::Display for Interrupted {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.operation {
            Operation::Command(operation) => write!(out, "{operation} interrupted"),
            Operation::BackupUpload => {
                out.write_str("upload interrupted; run holo backup upload to finish it")
            }
            Operation::BackupVerify => {
                out.write_str("verification interrupted; the backup run was saved")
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

pub(crate) struct Interrupt {
    state: Arc<State>,
    signals: Handle,
    thread: Option<JoinHandle<()>>,
    defaults: ConditionalDefaults,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TrackedHelper {
    pid: u32,
    graceful: bool,
}

#[derive(Default)]
struct State {
    cancelled: AtomicBool,
    forced: AtomicBool,
    dropping: AtomicBool,
    children: Mutex<BTreeMap<String, TrackedHelper>>,
    cancel_worker: Mutex<Option<JoinHandle<()>>>,
    host_restic: Mutex<BTreeMap<u64, Pid>>,
    next_restic_id: AtomicU64,
    cleanup_restic: Mutex<Option<Pid>>,
    bridges: Mutex<BTreeMap<u64, Pid>>,
    next_bridge_id: AtomicU64,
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
            for signal in signals.forever() {
                if let Some(first) = first_signal {
                    if should_escalate(first, signal) {
                        thread_state.forced.store(true, Ordering::Release);
                        force_stop(&env, &thread_state, signal, &journal);
                    }
                    continue;
                }
                first_signal = Some(signal);
                thread_state.cancelled.store(true, Ordering::Release);
                cancel_probes(&thread_state);
                cancel_rclone(&thread_state, signal);
                let worker_state = Arc::clone(&thread_state);
                let worker_env = env.clone();
                let worker = std::thread::spawn(move || {
                    graceful_shutdown(&worker_env, &worker_state, UNLOCK_GRACE);
                });
                if let Ok(mut slot) = thread_state.cancel_worker.lock() {
                    *slot = Some(worker);
                }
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

    #[cfg(test)]
    pub(crate) fn cancel_for_test(&self) {
        self.state.cancelled.store(true, Ordering::Release);
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.cancelled() {
            return Err(Cancelled.into());
        }
        Ok(())
    }

    pub(crate) fn check_forced(&self) -> Result<()> {
        if self.state.forced.load(Ordering::Acquire) {
            return Err(Cancelled.into());
        }
        Ok(())
    }

    pub(crate) fn finish<T>(&self, operation: &'static str, result: Result<T>) -> Result<T> {
        self.finish_operation(Operation::Command(operation), result)
    }

    pub(crate) fn finish_upload<T>(&self, result: Result<T>) -> Result<T> {
        self.finish_operation(Operation::BackupUpload, result)
    }

    pub(crate) fn finish_verify<T>(&self, result: Result<T>) -> Result<T> {
        self.finish_operation(Operation::BackupVerify, result)
    }

    fn finish_operation<T>(&self, operation: Operation, result: Result<T>) -> Result<T> {
        if !self.cancelled() {
            return result;
        }
        let failure = result.err().filter(|err| !err.is::<Cancelled>());
        Err(Interrupted { operation, failure }.into())
    }

    pub(crate) fn spawn<'a>(
        &'a self,
        name: &'a str,
        command: &mut Command,
    ) -> Result<(Child, Ticket<'a>)> {
        self.spawn_helper(name, command, false)
    }

    /// Spawns a Restic backup/restore helper container that handles `SIGINT`
    /// gracefully to release repository locks before exiting.
    pub(crate) fn spawn_restic_helper<'a>(
        &'a self,
        name: &'a str,
        command: &mut Command,
    ) -> Result<(Child, Ticket<'a>)> {
        self.spawn_helper(name, command, true)
    }

    fn spawn_helper<'a>(
        &'a self,
        name: &'a str,
        command: &mut Command,
        graceful: bool,
    ) -> Result<(Child, Ticket<'a>)> {
        let mut children = self
            .state
            .children
            .lock()
            .map_err(|_| anyhow::anyhow!("helper tracker failed"))?;
        self.check()?;
        let child = command.spawn().context("run the backup helper")?;
        children.insert(
            name.to_owned(),
            TrackedHelper {
                pid: child.id(),
                graceful,
            },
        );
        Ok((
            child,
            Ticket {
                interrupt: self,
                child: TrackedChild::Helper(name),
            },
        ))
    }

    /// Spawns a host-side `restic` process tracked separately so Ctrl-C
    /// signals only the `restic` PID first, allowing Restic to release its
    /// repository lock cleanly while its `rclone` child stays alive.
    pub(crate) fn spawn_restic(&self, command: &mut Command) -> Result<(Child, Ticket<'_>)> {
        let mut tracked = self
            .state
            .host_restic
            .lock()
            .map_err(|_| anyhow::anyhow!("restic tracker failed"))?;
        self.check()?;
        let child = command.spawn().context("run restic")?;
        let id = self.state.next_restic_id.fetch_add(1, Ordering::Relaxed);
        tracked.insert(id, Pid::from_child(&child));
        Ok((
            child,
            Ticket {
                interrupt: self,
                child: TrackedChild::Restic(id),
            },
        ))
    }

    /// Spawns a host-side `restic` cleanup process (such as forgetting an
    /// uncommitted app snapshot after a first signal or error). Tracked in its
    /// own slot so the first signal's graceful shutdown never interrupts or
    /// kills cleanup, while a second signal refuses new spawns and force-kills
    /// any active cleanup process group immediately.
    pub(crate) fn spawn_restic_cleanup(
        &self,
        command: &mut Command,
    ) -> Result<(Child, Ticket<'_>)> {
        let mut tracked = self
            .state
            .cleanup_restic
            .lock()
            .map_err(|_| anyhow::anyhow!("cleanup restic tracker failed"))?;
        self.check_forced()?;
        let child = command.spawn().context("run restic")?;
        *tracked = Some(Pid::from_child(&child));
        Ok((
            child,
            Ticket {
                interrupt: self,
                child: TrackedChild::CleanupRestic,
            },
        ))
    }

    /// Spawns a bridge `rclone serve restic --stdio` process tracked in the
    /// multi-child bridge table. Kept alive while Restic handles `SIGINT` so
    /// remote locks are released cleanly.
    pub(crate) fn spawn_bridge(&self, command: &mut Command) -> Result<(Child, BridgeTicket<'_>)> {
        let mut bridges = self
            .state
            .bridges
            .lock()
            .map_err(|_| anyhow::anyhow!("bridge tracker failed"))?;
        let child = command.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!("rclone is missing. Install rclone or unset backup_remote")
            } else {
                anyhow::Error::new(err).context("run rclone")
            }
        })?;
        let id = self.state.next_bridge_id.fetch_add(1, Ordering::Relaxed);
        bridges.insert(id, Pid::from_child(&child));
        Ok((
            child,
            BridgeTicket {
                interrupt: self,
                id,
            },
        ))
    }

    pub(crate) fn spawn_rclone(&self, command: &mut Command) -> Result<(Child, Ticket<'_>)> {
        let mut tracked = self
            .state
            .rclone
            .lock()
            .map_err(|_| anyhow::anyhow!("rclone tracker failed"))?;
        self.check()?;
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
                        let (guard, _) = match cond.wait_timeout_while(guard, timeout, |d| !*d) {
                            Ok(res) => res,
                            Err(err) => err.into_inner(),
                        };
                        if !*guard {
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

fn signal_host_restic(state: &State, signal: Signal) {
    if let Ok(tracked) = state.host_restic.lock() {
        for &pid in tracked.values() {
            // Hold the lock across the syscall so Ticket::wait cannot drop its
            // entry and reap the PID before the signal is delivered. Signal
            // only the restic PID (not its process group) so any rclone
            // subprocess spawned by restic stays alive while restic unlocks.
            let _ = kill_process(pid, signal);
        }
    }
}

fn force_kill_host_restic(state: &State) {
    if let Ok(tracked) = state.host_restic.lock() {
        for &pid in tracked.values() {
            kill_group(pid, Signal::KILL);
        }
    }
}

fn signal_bridges(state: &State, signal: Signal) {
    if let Ok(bridges) = state.bridges.lock() {
        for &pid in bridges.values() {
            kill_group(pid, signal);
        }
    }
}

fn has_active_helpers(state: &State) -> bool {
    state
        .children
        .lock()
        .is_ok_and(|children| !children.is_empty())
}

fn has_active_graceful_restic(state: &State) -> bool {
    let helper_active = state
        .children
        .lock()
        .is_ok_and(|children| children.values().any(|helper| helper.graceful));
    let host_active = state
        .host_restic
        .lock()
        .is_ok_and(|tracked| !tracked.is_empty());
    helper_active || host_active
}

/// Signals Restic (host PIDs and graceful Restic helper containers via
/// `SIGINT`) first while immediately killing non-Restic helpers and keeping
/// bridge `rclone` processes alive for up to `grace` so Restic can release its
/// repository lock, then shuts down any remaining helpers/bridges.
fn graceful_shutdown(env: &[(String, String)], state: &State, grace: Duration) {
    signal_host_restic(state, Signal::INT);
    cancel_helpers(env, state, HelperCancel::ImmediateNonGraceful, None);
    let mut signaled = BTreeSet::new();
    cancel_helpers(env, state, HelperCancel::GracefulInt, Some(&mut signaled));
    wait_for_restic_exit(env, state, grace, &mut signaled);
    if has_active_graceful_restic(state) {
        force_kill_host_restic(state);
        cancel_helpers(env, state, HelperCancel::ForceAll, None);
    }
    signal_bridges(state, Signal::TERM);
}

fn wait_for_restic_exit(
    env: &[(String, String)],
    state: &State,
    grace: Duration,
    signaled: &mut BTreeSet<String>,
) {
    wait_for_restic_exit_with(
        state,
        grace,
        GRACEFUL_RETRY_STEP,
        GRACEFUL_RESIGNAL_AFTER,
        signaled,
        |name| {
            run_docker_kill(
                env,
                &["--signal", "SIGINT", name],
                Some(state),
                DOCKER_KILL_TIMEOUT,
            )
        },
    );
}

fn wait_for_restic_exit_with(
    state: &State,
    grace: Duration,
    retry_step: Duration,
    resignal_after: Duration,
    signaled: &mut BTreeSet<String>,
    mut send_sigint: impl FnMut(&str) -> bool,
) {
    let start = Instant::now();
    let deadline = start + grace;
    let mut last_retry = start;
    // Track per-container (first_signaled_at, resignaled) so even a slow-starting
    // container gets its single follow-up SIGINT after `resignal_after`.
    let mut tracked: BTreeMap<String, (Instant, bool)> = signaled
        .iter()
        .map(|name| (name.clone(), (start, false)))
        .collect();
    while has_active_graceful_restic(state) {
        if Instant::now() >= deadline {
            break;
        }
        if last_retry.elapsed() >= retry_step && has_unsignaled_graceful(state, signaled) {
            cancel_helpers_with(
                state,
                HelperCancel::GracefulInt,
                Some(signaled),
                &mut send_sigint,
            );
            let now = Instant::now();
            for name in signaled.iter() {
                tracked.entry(name.clone()).or_insert((now, false));
            }
            last_retry = Instant::now();
        }
        let due: Vec<String> = active_graceful_names(state)
            .into_iter()
            .filter(|name| {
                tracked
                    .get(name)
                    .is_some_and(|&(at, done)| !done && at.elapsed() >= resignal_after)
            })
            .collect();
        for name in due {
            // Re-deliver SIGINT once in case the first SIGINT landed in the
            // brief PID-1 exec window before Go's runtime installed its handler.
            let _ = send_sigint(&name);
            if let Some(entry) = tracked.get_mut(&name) {
                entry.1 = true;
            }
        }
        std::thread::sleep(POLL_STEP);
    }
}

fn active_graceful_names(state: &State) -> Vec<String> {
    state.children.lock().map_or_default(|children| {
        children
            .iter()
            .filter(|(_, helper)| helper.graceful)
            .map(|(name, _)| name.clone())
            .collect()
    })
}

fn has_unsignaled_graceful(state: &State, signaled: &BTreeSet<String>) -> bool {
    state.children.lock().is_ok_and(|children| {
        children
            .iter()
            .any(|(name, helper)| helper.graceful && !signaled.contains(name))
    })
}

/// Closing a terminal under an interactive shell such as bash can deliver two
/// back-to-back SIGHUPs (kernel hangup followed by the shell signalling its
/// jobs). Coalesce repeated SIGHUPs so graceful container restart still runs;
/// SIGINT, SIGTERM, or any differing second signal still escalates at once.
const fn should_escalate(first_signal: i32, next_signal: i32) -> bool {
    !(first_signal == SIGHUP && next_signal == SIGHUP)
}

fn force_kill_tracked(env: &[(String, String)], state: &State) {
    cancel_probes(state);
    force_kill_host_restic(state);
    if let Ok(tracked) = state.cleanup_restic.lock()
        && let Some(pid) = *tracked
    {
        kill_group(pid, Signal::KILL);
    }
    signal_bridges(state, Signal::KILL);
    if let Ok(tracked) = state.rclone.lock()
        && let Some(pid) = *tracked
    {
        kill_group(pid, Signal::KILL);
    }
    force_kill_helpers(env, state);
}

fn force_stop(env: &[(String, String)], state: &State, signal: i32, journal: &Path) -> ! {
    force_kill_tracked(env, state);
    stopped_at_once(signal, journal);
    low_level::exit(130);
}

fn force_kill_helpers(env: &[(String, String)], state: &State) {
    force_kill_helpers_with(state, |names| {
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let _ = run_docker_kill(env, &refs, None, DOCKER_KILL_TIMEOUT);
    });
}

fn run_docker_kill(
    env: &[(String, String)],
    args: &[&str],
    state: Option<&State>,
    timeout: Duration,
) -> bool {
    let mut cmd = proc::docker_env(env);
    cmd.arg("kill")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Err(_) => return false,
            Ok(None) => {
                let abandoned = state
                    .is_some_and(|s| s.dropping.load(Ordering::Acquire) && !has_active_helpers(s));
                if abandoned || Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn force_kill_helpers_with(state: &State, kill_containers: impl FnOnce(&[String])) {
    let snapshot: Vec<(String, u32)> = match state.children.lock() {
        Ok(children) => children
            .iter()
            .map(|(name, helper)| (name.clone(), helper.pid))
            .collect(),
        Err(_) => return,
    };
    if !snapshot.is_empty() {
        let names: Vec<String> = snapshot.iter().map(|(name, _)| name.clone()).collect();
        kill_containers(&names);
    }
    for (_, pid) in snapshot {
        if let Ok(raw) = i32::try_from(pid)
            && let Some(pid) = Pid::from_raw(raw)
        {
            kill_group(pid, Signal::KILL);
        }
    }
}

#[derive(Clone, Copy)]
enum HelperCancel {
    ImmediateNonGraceful,
    GracefulInt,
    ForceAll,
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
        .is_ok_and(|_| fds[0].revents().contains(PollFlags::OUT));
    if ready {
        let _ = rustix::io::write(&stderr, line.as_bytes());
    }
}

fn cancel_helpers(
    env: &[(String, String)],
    state: &State,
    mode: HelperCancel,
    signaled: Option<&mut BTreeSet<String>>,
) {
    cancel_helpers_with(state, mode, signaled, |name| match mode {
        HelperCancel::GracefulInt => run_docker_kill(
            env,
            &["--signal", "SIGINT", name],
            Some(state),
            DOCKER_KILL_TIMEOUT,
        ),
        HelperCancel::ImmediateNonGraceful | HelperCancel::ForceAll => {
            run_docker_kill(env, &[name], Some(state), DOCKER_KILL_TIMEOUT)
        }
    });
}

fn cancel_helpers_with(
    state: &State,
    mode: HelperCancel,
    mut signaled: Option<&mut BTreeSet<String>>,
    mut kill_container: impl FnMut(&str) -> bool,
) {
    let snapshot: Vec<(String, u32)> = match state.children.lock() {
        Ok(children) => children
            .iter()
            .filter(|(name, helper)| match mode {
                HelperCancel::ImmediateNonGraceful => !helper.graceful,
                HelperCancel::GracefulInt => {
                    helper.graceful && signaled.as_ref().is_none_or(|set| !set.contains(*name))
                }
                HelperCancel::ForceAll => true,
            })
            .map(|(name, helper)| (name.clone(), helper.pid))
            .collect(),
        Err(_) => return,
    };
    for (name, pid) in snapshot {
        if kill_container(&name) {
            if let Some(set) = signaled.as_deref_mut() {
                set.insert(name);
            }
            continue;
        }
        if !matches!(mode, HelperCancel::GracefulInt) && kill_tracked_group(state, &name, pid) {
            let _ = kill_container(&name);
        }
    }
}

fn kill_tracked_group(state: &State, name: &str, pid: u32) -> bool {
    let Ok(children) = state.children.lock() else {
        return false;
    };
    if children.get(name).map(|h| h.pid) != Some(pid) {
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
        self.state.dropping.store(true, Ordering::Release);
        // Wait for any active graceful cancellation worker BEFORE closing
        // `self.signals`, so a second Ctrl-C during shutdown still escalates
        // immediately via `force_stop` instead of being dropped.
        let worker = self
            .state
            .cancel_worker
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(worker) = worker {
            let _ = worker.join();
        }
        self.signals.close();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            warn!("backup signal handler failed");
        }
        let late_worker = self
            .state
            .cancel_worker
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(worker) = late_worker {
            let _ = worker.join();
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
    Restic(u64),
    CleanupRestic,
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
            TrackedChild::Restic(_) | TrackedChild::CleanupRestic => "restic",
            TrackedChild::Rclone => "rclone",
        };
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
            TrackedChild::Restic(id) => {
                if let Ok(mut tracked) = self.interrupt.state.host_restic.lock() {
                    tracked.remove(&id);
                }
            }
            TrackedChild::CleanupRestic => {
                if let Ok(mut tracked) = self.interrupt.state.cleanup_restic.lock() {
                    *tracked = None;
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

pub(crate) struct BridgeTicket<'a> {
    interrupt: &'a Interrupt,
    id: u64,
}

impl BridgeTicket<'_> {
    pub(crate) fn wait(self, mut child: Child) -> Result<ExitStatus> {
        let exited = wait_exited_nowait(&child);
        drop(self);
        let status = child.wait();
        exited.context("wait for rclone bridge to exit")?;
        status.context("reap rclone bridge")
    }
}

impl Drop for BridgeTicket<'_> {
    fn drop(&mut self) {
        if let Ok(mut bridges) = self.interrupt.state.bridges.lock() {
            bridges.remove(&self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_child_bounded(child: &mut Child, timeout: Duration) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("child did not exit within {timeout:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_ticket_bounded(mut child: Child, ticket: Ticket<'_>, timeout: Duration) -> ExitStatus {
        let pid = child.id();
        let stat_path = format!("/proc/{pid}/stat");
        let deadline = Instant::now() + timeout;
        loop {
            let dead = match std::fs::read_to_string(&stat_path) {
                Ok(stat) => stat
                    .rsplit_once(") ")
                    .and_then(|(_, rest)| rest.bytes().next())
                    .is_some_and(|state| matches!(state, b'Z' | b'X' | b'x')),
                Err(_) => true,
            };
            if dead {
                return ticket.wait(child).unwrap();
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                drop(ticket);
                let _ = child.wait();
                panic!("tracked child did not exit within {timeout:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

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
        state.children.lock().unwrap().insert(
            "holo-helper-1".to_owned(),
            TrackedHelper {
                pid: 999_999,
                graceful: false,
            },
        );
        let mut calls = 0;
        cancel_helpers_with(&state, HelperCancel::ImmediateNonGraceful, None, |name| {
            calls += 1;
            let mut guard = state
                .children
                .try_lock()
                .expect("children lock must not be held across docker kill");
            assert_eq!(guard.remove(name).map(|h| h.pid), Some(999_999));
            false
        });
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
        state.children.lock().unwrap().insert(
            "holo-helper-2".to_owned(),
            TrackedHelper {
                pid: child.id(),
                graceful: false,
            },
        );

        let mut attempts = 0;
        cancel_helpers_with(&state, HelperCancel::ImmediateNonGraceful, None, |name| {
            assert_eq!(name, "holo-helper-2");
            assert!(state.children.try_lock().is_ok());
            attempts += 1;
            false
        });

        let status = wait_child_bounded(&mut child, Duration::from_secs(2));
        assert_eq!(attempts, 2);
        assert_eq!(status.signal(), Some(Signal::KILL.as_raw()));
    }

    #[test]
    fn force_kill_helpers_kills_containers_and_local_cli_groups() {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

        let mut child = Command::new("sleep")
            .arg("60")
            .process_group(0)
            .spawn()
            .unwrap();
        let state = State::default();
        state.children.lock().unwrap().insert(
            "holo-helper-force".to_owned(),
            TrackedHelper {
                pid: child.id(),
                graceful: true,
            },
        );

        let mut killed = Vec::new();
        force_kill_helpers_with(&state, |names| {
            assert!(state.children.try_lock().is_ok());
            killed.extend_from_slice(names);
        });
        assert_eq!(killed, ["holo-helper-force"]);
        let status = wait_child_bounded(&mut child, Duration::from_secs(2));
        assert_eq!(status.signal(), Some(Signal::KILL.as_raw()));
    }

    #[test]
    fn non_graceful_helpers_do_not_trigger_unlock_grace_wait() {
        let state = State::default();
        state.children.lock().unwrap().insert(
            "holo-helper-remove".to_owned(),
            TrackedHelper {
                pid: 123_456,
                graceful: false,
            },
        );
        assert!(!has_active_graceful_restic(&state));
        state.children.lock().unwrap().insert(
            "holo-helper-backup".to_owned(),
            TrackedHelper {
                pid: 123_457,
                graceful: true,
            },
        );
        assert!(has_active_graceful_restic(&state));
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
        let handle = interrupt.signals.clone();
        let state = Arc::clone(&interrupt.state);
        assert_eq!(holo_sys::signals::default_enabled(SIGUSR1), Some(false));
        assert!(!state.dropping.load(Ordering::Acquire) && !handle.is_closed());
        drop(interrupt);
        assert!(state.dropping.load(Ordering::Acquire) && handle.is_closed());
        assert_eq!(holo_sys::signals::default_enabled(SIGUSR1), Some(true));
    }

    fn ready_sleeper_command(sig: &str) -> Command {
        use std::os::unix::process::CommandExt as _;
        use std::process::Stdio;

        let mut cmd = Command::new("env");
        cmd.args([
            &format!("--default-signal={sig}"),
            "sh",
            "-c",
            "echo ready; exec sleep 60",
        ])
        .stdout(Stdio::piped())
        .process_group(0);
        cmd
    }

    fn wait_ready(child: &mut Child) {
        use std::io::{BufRead as _, BufReader};

        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "ready");
    }

    struct ChildGuard(Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn graceful_shutdown_signals_restic_before_terminating_bridges() {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
        use std::process::Stdio;

        let dir = crate::test_support::clean_tempdir();
        let events_log = dir.path().join("shutdown-events.log");

        // Trap SIGINT, log receipt, delay briefly (simulating lock release), log
        // completion, and exit 0 so skipping `wait_for_restic_exit` SIGKILLs it
        // and premature bridge termination shows up out of order in the event log.
        let mut restic = ChildGuard(
            Command::new("env")
                .args([
                    "--default-signal=INT",
                    "sh",
                    "-c",
                    "trap 'printf \"restic-int\\n\" >> \"$EVENT_LOG\"; sleep 0.15; printf \"restic-done\\n\" >> \"$EVENT_LOG\"; exit 0' INT; echo ready; i=0; while [ \"$i\" -lt 1200 ]; do sleep 0.05; i=$((i+1)); done",
                ])
                .env("EVENT_LOG", &events_log)
                .stdout(Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap(),
        );
        wait_ready(&mut restic.0);
        let mut bridge = ChildGuard(
            Command::new("env")
                .args([
                    "--default-signal=TERM",
                    "sh",
                    "-c",
                    "trap 'printf \"bridge-term\\n\" >> \"$EVENT_LOG\"; trap - TERM; kill -TERM $$' TERM; echo ready; i=0; while [ \"$i\" -lt 1200 ]; do sleep 0.05; i=$((i+1)); done",
                ])
                .env("EVENT_LOG", &events_log)
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .process_group(0)
                .spawn()
                .unwrap(),
        );
        wait_ready(&mut bridge.0);
        let state = Arc::new(State::default());
        state
            .host_restic
            .lock()
            .unwrap()
            .insert(1, Pid::from_child(&restic.0));
        state
            .bridges
            .lock()
            .unwrap()
            .insert(1, Pid::from_child(&bridge.0));

        let wait_state = Arc::clone(&state);
        let reaper = std::thread::spawn(move || {
            let status = wait_child_bounded(&mut restic.0, Duration::from_secs(3));
            wait_state.host_restic.lock().unwrap().remove(&1);
            status
        });

        graceful_shutdown(&[], &state, Duration::from_secs(2));
        let bridge_status = wait_child_bounded(&mut bridge.0, Duration::from_secs(2));
        let restic_status = reaper.join().unwrap();
        assert_eq!(restic_status.code(), Some(0));
        assert_eq!(bridge_status.signal(), Some(Signal::TERM.as_raw()));
        let events: Vec<String> = std::fs::read_to_string(&events_log)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(events, ["restic-int", "restic-done", "bridge-term"]);
    }

    #[test]
    fn stalled_docker_kill_aborts_promptly_when_dropping_and_helpers_gone() {
        let dir = crate::test_support::exec_tempdir();
        let fake_docker = dir.path().join("docker");
        crate::test_support::write_exec_script(&fake_docker, "#!/bin/sh\nexec sleep 6\n");
        let path_env = format!("{}:/usr/bin:/bin", dir.path().display());
        let env = vec![("PATH".to_owned(), path_env)];
        let state = Arc::new(State::default());
        let started = Instant::now();
        let trigger_state = Arc::clone(&state);
        let trigger = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            trigger_state.dropping.store(true, Ordering::Release);
        });
        let ok = run_docker_kill(
            &env,
            &["--signal", "SIGINT", "holo-helper-stalled"],
            Some(&state),
            Duration::from_secs(5),
        );
        trigger.join().unwrap();
        assert!(!ok);
        assert!(
            started.elapsed() >= Duration::from_millis(60)
                && started.elapsed() < Duration::from_secs(1),
            "stalled docker kill waited {:?}",
            started.elapsed()
        );

        // With an active helper present, `dropping` alone must NOT abort early.
        state.children.lock().unwrap().insert(
            "active-helper".to_owned(),
            TrackedHelper {
                pid: 1,
                graceful: true,
            },
        );
        let started_active = Instant::now();
        assert!(!run_docker_kill(
            &env,
            &["--signal", "SIGINT", "holo-helper-stalled"],
            Some(&state),
            Duration::from_millis(140),
        ));
        assert!(
            started_active.elapsed() >= Duration::from_millis(110),
            "aborted despite active helper after {:?}",
            started_active.elapsed()
        );
    }

    #[test]
    fn wait_for_restic_exit_resends_sigint_once_when_first_signal_was_ignored() {
        let state = Arc::new(State::default());
        state.children.lock().unwrap().insert(
            "holo-helper-exec-race".to_owned(),
            TrackedHelper {
                pid: 424_242,
                graceful: true,
            },
        );
        let mut signaled = BTreeSet::new();
        let mut calls = 0usize;
        // First SIGINT succeeds during the PID-1 exec window, but helper keeps running.
        cancel_helpers_with(
            &state,
            HelperCancel::GracefulInt,
            Some(&mut signaled),
            |_| {
                calls += 1;
                true
            },
        );
        assert!(signaled.contains("holo-helper-exec-race"));
        assert_eq!(calls, 1);

        // Keep helper alive past multiple `resignal_after` intervals to prove
        // the follow-up SIGINT waits for `resignal_after` and fires exactly once.
        let resignal_start = Instant::now();
        let mut resignal_at = None;
        wait_for_restic_exit_with(
            &state,
            Duration::from_millis(220),
            Duration::from_millis(20),
            Duration::from_millis(80),
            &mut signaled,
            |name| {
                assert_eq!(name, "holo-helper-exec-race");
                resignal_at = Some(resignal_start.elapsed());
                calls += 1;
                true
            },
        );
        assert_eq!(calls, 2);
        assert!(
            resignal_at.unwrap() >= Duration::from_millis(75),
            "resignal fired early at {resignal_at:?}"
        );
        assert!(has_active_graceful_restic(&state));
        assert_graceful_int_helper_filtering();

        // Also confirm that when the follow-up SIGINT terminates the helper,
        // `wait_for_restic_exit_with` exits promptly (well before the 5 s grace deadline).
        let mut signaled2 = BTreeSet::from(["holo-helper-exec-race".to_owned()]);
        let mut calls2 = 1usize;
        let clear_state = Arc::clone(&state);
        let started = Instant::now();
        wait_for_restic_exit_with(
            &state,
            Duration::from_secs(5),
            Duration::from_millis(20),
            Duration::from_millis(60),
            &mut signaled2,
            |name| {
                assert_eq!(name, "holo-helper-exec-race");
                calls2 += 1;
                clear_state.children.lock().unwrap().remove(name);
                true
            },
        );
        assert_eq!(calls2, 2);
        assert!(!has_active_graceful_restic(&state));
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "expected prompt exit after follow-up SIGINT cleared helper, took {:?}",
            started.elapsed()
        );
    }

    fn assert_graceful_int_helper_filtering() {
        let filter_state = State::default();
        {
            let mut map = filter_state.children.lock().unwrap();
            map.insert(
                "non-graceful".into(),
                TrackedHelper {
                    pid: 1,
                    graceful: false,
                },
            );
            map.insert(
                "already-signaled".into(),
                TrackedHelper {
                    pid: 2,
                    graceful: true,
                },
            );
            map.insert(
                "fresh-graceful".into(),
                TrackedHelper {
                    pid: 3,
                    graceful: true,
                },
            );
        }
        let mut filter_signaled = BTreeSet::from(["already-signaled".to_owned()]);
        let mut picked = Vec::new();
        cancel_helpers_with(
            &filter_state,
            HelperCancel::GracefulInt,
            Some(&mut filter_signaled),
            |name| {
                picked.push(name.to_owned());
                true
            },
        );
        assert_eq!(picked, ["fresh-graceful"]);
        assert!(!has_unsignaled_graceful(&filter_state, &filter_signaled));
    }

    #[test]
    fn mask_command_error_preserves_interrupted_type_and_redacts_failure() {
        let secret = "interrupted-secret-value";
        let _guard = holo_log::mask_secrets([secret.to_owned()]);
        let err: anyhow::Error = Interrupted {
            operation: Operation::Command("backup"),
            failure: Some(anyhow::anyhow!(
                "containers could not be started; recover from /cfg-{secret}/backup-stopped"
            )),
        }
        .into();
        let masked_err = crate::mask_command_error::<()>(Err(err)).unwrap_err();
        let interrupted = masked_err
            .downcast_ref::<Interrupted>()
            .expect("Interrupted type must be preserved");
        let failure = format!("{:#}", interrupted.failure().unwrap());
        assert!(!failure.contains(secret), "{failure}");
        assert!(
            failure.contains("/cfg-********/backup-stopped"),
            "{failure}"
        );
    }

    #[test]
    fn cleanup_restic_survives_graceful_shutdown_and_stops_on_force() {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::with_signals(&config, &[]).unwrap();
        interrupt.state.cancelled.store(true, Ordering::Release);

        // First-signal graceful_shutdown must never signal or kill a cleanup
        // restic process, even if it runs concurrently with a tight grace window.
        let mut short = Command::new("sleep");
        short.arg("0.15").process_group(0);
        let (child, ticket) = interrupt.spawn_restic_cleanup(&mut short).unwrap();
        assert!(interrupt.state.host_restic.lock().unwrap().is_empty());
        assert!(interrupt.state.cleanup_restic.lock().unwrap().is_some());
        graceful_shutdown(&[], &interrupt.state, Duration::from_millis(20));
        let status = ticket.wait(child).unwrap();
        assert!(
            status.success(),
            "first-signal graceful_shutdown interrupted cleanup_restic: {status:?}"
        );
        assert!(interrupt.state.cleanup_restic.lock().unwrap().is_none());

        // Second-signal escalation kills an active cleanup_restic process group
        // with SIGKILL and refuses any subsequent cleanup spawn.
        let mut long = Command::new("sleep");
        long.arg("60").process_group(0);
        let (long_child, long_ticket) = interrupt.spawn_restic_cleanup(&mut long).unwrap();
        interrupt.state.forced.store(true, Ordering::Release);
        force_kill_tracked(&[], &interrupt.state);
        let killed = wait_ticket_bounded(long_child, long_ticket, Duration::from_secs(2));
        assert_eq!(
            killed.signal(),
            Some(Signal::KILL.as_raw()),
            "second-signal force_kill_tracked must SIGKILL cleanup_restic: {killed:?}"
        );

        let mut blocked = Command::new("true");
        let err = interrupt
            .spawn_restic_cleanup(&mut blocked)
            .err()
            .expect("forced escalation must refuse new cleanup spawns");
        assert!(err.is::<Cancelled>(), "{err:#}");
    }

    fn spawn_sleep(interrupt: &Interrupt) -> (Child, Ticket<'_>) {
        let mut cmd = ready_sleeper_command("INT");
        let (mut child, ticket) = interrupt.spawn_restic(&mut cmd).unwrap();
        wait_ready(&mut child);
        (child, ticket)
    }

    fn assert_children_signaled(children: Vec<(Child, Ticket<'_>)>, expected: Signal) {
        use std::os::unix::process::ExitStatusExt as _;

        for (child, ticket) in children {
            assert_eq!(
                wait_ticket_bounded(child, ticket, Duration::from_secs(2)).signal(),
                Some(expected.as_raw())
            );
        }
    }

    #[test]
    fn spawn_restic_tracks_and_signals_multiple_concurrent_children() {
        use std::os::unix::process::CommandExt as _;

        // Ensure spawned children inherit default SIGINT disposition even when
        // the test runner itself runs with SIGINT ignored.
        let mut sigint_guard =
            ConditionalDefaults::register(&[SIGINT], "reset ignored SIGINT for test").unwrap();
        sigint_guard.suppress();

        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::with_signals(&config, &[]).unwrap();

        // Both concurrent children must be tracked and receive SIGINT.
        let initial: Vec<_> = (0..2).map(|_| spawn_sleep(&interrupt)).collect();
        assert_eq!(interrupt.state.host_restic.lock().unwrap().len(), 2);
        signal_host_restic(&interrupt.state, Signal::INT);
        assert_children_signaled(initial, Signal::INT);
        assert!(interrupt.state.host_restic.lock().unwrap().is_empty());

        // Dropping one ticket must leave its live siblings tracked, and
        // escalation must SIGKILL every active concurrent child.
        let mut short_cmd = Command::new("true");
        short_cmd.process_group(0);
        let (short_child, short_ticket) = interrupt.spawn_restic(&mut short_cmd).unwrap();
        let live: Vec<_> = (0..2).map(|_| spawn_sleep(&interrupt)).collect();
        let live_pids: Vec<Pid> = live.iter().map(|(c, _)| Pid::from_child(c)).collect();
        assert!(short_ticket.wait(short_child).unwrap().success());
        assert_eq!(
            interrupt
                .state
                .host_restic
                .lock()
                .unwrap()
                .values()
                .copied()
                .collect::<Vec<_>>(),
            live_pids
        );
        force_kill_host_restic(&interrupt.state);
        assert_children_signaled(live, Signal::KILL);
        assert!(interrupt.state.host_restic.lock().unwrap().is_empty());
        sigint_guard.restore();
    }

    #[test]
    fn finish_verify_marks_after_backup_and_names_saved_run() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::with_signals(&config, &[]).unwrap();
        interrupt.state.cancelled.store(true, Ordering::Release);

        let err = interrupt
            .finish_verify::<()>(Err(Cancelled.into()))
            .unwrap_err();
        let interrupted = err.downcast_ref::<Interrupted>().unwrap();
        assert!(interrupted.after_backup());
        assert!(interrupted.failure().is_none());
        assert_eq!(
            interrupted.to_string(),
            "verification interrupted; the backup run was saved"
        );
    }

    #[test]
    fn interrupted_display_and_finish_helpers_work() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::with_signals(&config, &[]).unwrap();

        assert_eq!(Cancelled.to_string(), "backup or restore interrupted");
        assert!(interrupt.check().is_ok());
        assert_eq!(interrupt.finish("backup", Ok(7usize)).unwrap(), 7);
        assert_eq!(interrupt.finish_upload(Ok(8usize)).unwrap(), 8);

        interrupt.state.cancelled.store(true, Ordering::Release);
        assert!(interrupt.check().unwrap_err().is::<Cancelled>());
        let cmd_err = interrupt
            .finish::<()>("backup", Err(anyhow::anyhow!("boom")))
            .unwrap_err();
        let cmd_int = cmd_err.downcast_ref::<Interrupted>().unwrap();
        assert_eq!(
            (cmd_int.after_backup(), cmd_int.to_string().as_str()),
            (false, "backup interrupted")
        );
        assert!(cmd_int.failure().unwrap().to_string().contains("boom"));

        let up_err = interrupt
            .finish_upload::<()>(Err(Cancelled.into()))
            .unwrap_err();
        let up_int = up_err.downcast_ref::<Interrupted>().unwrap();
        assert!(up_int.after_backup() && up_int.to_string().contains("upload interrupted"));
    }

    #[test]
    fn spawn_helpers_track_and_reap_children() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::with_signals(&config, &[]).unwrap();

        let mut hcmd = Command::new("/bin/sh");
        hcmd.args(["-c", "printf 'helper-err' >&2"])
            .stderr(std::process::Stdio::piped());
        let (hchild, hticket) = interrupt.spawn("h1", &mut hcmd).unwrap();
        assert!(has_active_helpers(&interrupt.state));
        let hout = hticket.wait_with_output(hchild).unwrap();
        assert!(hout.status.success() && hout.stderr == b"helper-err");
        assert!(!has_active_helpers(&interrupt.state));
    }

    #[test]
    fn spawn_restic_helper_and_bridge_track_and_reap_children() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::with_signals(&config, &[]).unwrap();

        let mut gcmd = Command::new("true");
        let (gchild, gticket) = interrupt.spawn_restic_helper("g1", &mut gcmd).unwrap();
        assert!(has_active_graceful_restic(&interrupt.state));
        assert!(gticket.wait(gchild).unwrap().success());
        assert!(!has_active_graceful_restic(&interrupt.state));

        let mut bcmd = Command::new("/bin/sh");
        bcmd.args(["-c", "exit 7"]);
        let (bchild, bticket) = interrupt.spawn_bridge(&mut bcmd).unwrap();
        assert_eq!(interrupt.state.bridges.lock().unwrap().len(), 1);
        assert_eq!(bticket.wait(bchild).unwrap().code(), Some(7));
        assert!(interrupt.state.bridges.lock().unwrap().is_empty());
    }

    #[test]
    fn spawn_rclone_missing_binary_and_run_probe_cancel_work() {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::with_signals(&config, &[]).unwrap();

        let mut missing_bin = Command::new("/nonexistent/holo-rclone-bin");
        assert!(
            interrupt
                .spawn_bridge(&mut missing_bin)
                .err()
                .unwrap()
                .to_string()
                .contains("rclone is missing")
        );
        assert!(
            interrupt
                .spawn_rclone(&mut missing_bin)
                .err()
                .unwrap()
                .to_string()
                .contains("rclone is missing")
        );

        let mut rcmd = ready_sleeper_command("TERM");
        let (mut rchild, rticket) = interrupt.spawn_rclone(&mut rcmd).unwrap();
        wait_ready(&mut rchild);
        cancel_rclone(&interrupt.state, SIGTERM);
        let rstat = wait_ticket_bounded(rchild, rticket, Duration::from_secs(2));
        assert_eq!(rstat.signal(), Some(Signal::TERM.as_raw()));

        let mut ok_probe = Command::new("/bin/sh");
        ok_probe.args(["-c", "printf ok"]).process_group(0);
        let pout = interrupt
            .run_probe(&mut ok_probe, Duration::from_secs(5), "ok probe")
            .unwrap();
        assert_eq!(pout.stdout, b"ok");
        assert!(interrupt.state.probes.lock().unwrap().is_empty());

        let mut slow_probe = Command::new("sleep");
        slow_probe.arg("10").process_group(0);
        let perr = interrupt
            .run_probe(&mut slow_probe, Duration::from_millis(80), "slow probe")
            .unwrap_err()
            .to_string();
        assert!(perr.contains("timed out waiting for slow probe"), "{perr}");

        interrupt.with_cancel_handle(|handle| {
            assert_eq!(interrupt.state.probes.lock().unwrap().len(), 1);
            cancel_probes(&interrupt.state);
            let mut blocked = Command::new("sleep");
            blocked.arg("10").process_group(0);
            assert!(handle.output(&mut blocked).is_err());
        });
        assert!(interrupt.state.probes.lock().unwrap().is_empty());
    }

    #[test]
    fn wait_for_restic_exit_retries_unsignaled_and_docker_kill_reports_success() {
        // Late-arriving unsignaled graceful helper waits for retry_step before being signaled.
        let state = Arc::new(State::default());
        state.children.lock().unwrap().insert(
            "non-graceful-only".to_owned(),
            TrackedHelper {
                pid: 111_110,
                graceful: false,
            },
        );
        let mut signaled = BTreeSet::new();
        assert!(!has_unsignaled_graceful(&state, &signaled));
        state.children.lock().unwrap().insert(
            "late-helper".to_owned(),
            TrackedHelper {
                pid: 111_111,
                graceful: true,
            },
        );
        assert!(has_unsignaled_graceful(&state, &signaled));
        let clear = Arc::clone(&state);
        let retry_start = Instant::now();
        let mut first_elapsed = None;
        let mut seen = Vec::new();
        wait_for_restic_exit_with(
            &state,
            Duration::from_secs(2),
            Duration::from_millis(80),
            Duration::from_millis(80),
            &mut signaled,
            |name| {
                if first_elapsed.is_none() {
                    first_elapsed = Some(retry_start.elapsed());
                }
                seen.push(name.to_owned());
                if seen.len() == 2 {
                    clear.children.lock().unwrap().remove(name);
                }
                true
            },
        );
        assert_eq!(seen, ["late-helper", "late-helper"]);
        assert!(
            first_elapsed.unwrap() >= Duration::from_millis(75),
            "retry fired early at {first_elapsed:?}"
        );
        assert!(!has_unsignaled_graceful(&state, &signaled));
        state.children.lock().unwrap().remove("non-graceful-only");
        assert_fake_docker_cancel_and_force_kill(&state);
    }

    fn assert_fake_docker_cancel_and_force_kill(state: &State) {
        use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};

        let bin_dir = crate::test_support::exec_tempdir();
        let log_path = bin_dir.path().join("docker.log");
        let fake_docker = bin_dir.path().join("docker");
        crate::test_support::write_exec_script(
            &fake_docker,
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$HOLO_KILL_LOG\"\nexit 0\n",
        );
        let env = vec![
            ("PATH".to_owned(), bin_dir.path().display().to_string()),
            ("HOLO_KILL_LOG".to_owned(), log_path.display().to_string()),
        ];

        assert!(run_docker_kill(
            &env,
            &["--signal", "SIGINT", "c1"],
            None,
            Duration::from_secs(2)
        ));
        let mut victim = ChildGuard(
            Command::new("sleep")
                .arg("60")
                .process_group(0)
                .spawn()
                .unwrap(),
        );
        state.children.lock().unwrap().insert(
            "c2".to_owned(),
            TrackedHelper {
                pid: victim.0.id(),
                graceful: false,
            },
        );
        cancel_helpers(&env, state, HelperCancel::ImmediateNonGraceful, None);
        let after_cancel = std::fs::read_to_string(&log_path).unwrap();
        assert!(after_cancel.contains("kill c2"), "{after_cancel}");
        force_kill_helpers(&env, state);
        let killed = wait_child_bounded(&mut victim.0, Duration::from_secs(2));
        assert_eq!(killed.signal(), Some(Signal::KILL.as_raw()));
        let log = std::fs::read_to_string(&log_path).unwrap();
        assert!(
            log.contains("kill --signal SIGINT c1") && log.contains("kill c2"),
            "{log}"
        );
    }

    #[test]
    fn stopped_at_once_writes_error_line_to_stderr() {
        const PROBE_ENV: &str = "HOLO_TEST_STOPPED_AT_ONCE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let dir = crate::test_support::clean_tempdir();
            let journal = dir.path().join("backup-stopped");
            std::fs::write(&journal, "").unwrap();
            stopped_at_once(SIGTERM, &journal);
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = Command::new(&exe)
            .args([
                "--exact",
                "signals::tests::stopped_at_once_writes_error_line_to_stderr",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            stderr.contains("interrupted by SIGTERM; stopped at once")
                && stderr.contains("backup-stopped"),
            "{stderr}"
        );
    }
}

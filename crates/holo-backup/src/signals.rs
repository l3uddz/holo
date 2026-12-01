use std::collections::BTreeMap;
use std::fmt;
use std::io::Read as _;
use std::process::{Child, Command, ExitStatus, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use rustix::io::retry_on_intr;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::{Handle, Signals};
use tracing::warn;

use crate::proc;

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

pub(crate) struct Interrupt {
    state: Arc<State>,
    signals: Handle,
    thread: Option<JoinHandle<()>>,
}

#[derive(Default)]
struct State {
    cancelled: AtomicBool,
    aborted: AtomicBool,
    children: Mutex<BTreeMap<String, u32>>,
    rclone: Mutex<Option<Pid>>,
}

impl Interrupt {
    pub(crate) fn new(config: &Config) -> Result<Self> {
        let mut signals =
            Signals::new([SIGINT, SIGTERM, SIGHUP]).context("watch for interruption")?;
        let handle = signals.handle();
        let state = Arc::new(State::default());
        let thread_state = Arc::clone(&state);
        let env = config.exports();
        let thread = std::thread::spawn(move || {
            if let Some(signal) = signals.forever().next() {
                thread_state.cancelled.store(true, Ordering::Release);
                cancel_rclone(&thread_state, signal);
                cancel_helpers(&env, &thread_state);
            }
        });
        Ok(Self {
            state,
            signals: handle,
            thread: Some(thread),
        })
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::Acquire)
    }

    pub(crate) fn check(&self) -> Result<()> {
        if self.cancelled() {
            return Err(Cancelled.into());
        }
        ensure!(
            !self.state.aborted.load(Ordering::Acquire),
            "backup stopped after an archive write failed"
        );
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
        cancel_helpers(&config.exports(), &self.state);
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
}

fn cancel_rclone(state: &State, signal: i32) {
    if let Ok(tracked) = state.rclone.lock()
        && let Some(pid) = *tracked
        && let Some(signal) = Signal::from_named_raw(signal)
    {
        let _ = kill_process_group(pid, signal);
    }
}

fn cancel_helpers(env: &[(String, String)], state: &State) {
    if let Ok(children) = state.children.lock() {
        for (name, &pid) in children.iter() {
            if proc::output(proc::docker_env(env).args(["kill", name])).is_err() {
                // The Docker client can still be starting the container.
                // Terminate its process group so its streams close.
                if let Ok(raw) = i32::try_from(pid)
                    && let Some(pid) = Pid::from_raw(raw)
                {
                    let _ = kill_process_group(pid, Signal::KILL);
                }
            }
        }
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        self.signals.close();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            warn!("backup signal handler failed");
        }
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
        let exited = retry_on_intr(|| {
            waitid(
                WaitId::Pid(Pid::from_child(&child)),
                WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
            )
        });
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

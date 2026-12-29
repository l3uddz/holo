//! Process-group signaling, PID-reserving waits, and cancellable probe commands.

use std::io::{self, ErrorKind, Read as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::process::{Child, Command, ExitCode, ExitStatus, Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};

use rustix::io::retry_on_intr;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

const WAIT_EXITED_NOWAIT: WaitIdOptions = WaitIdOptions::EXITED.union(WaitIdOptions::NOWAIT);

/// Waits until `child` has exited without reaping it (`WNOWAIT`), keeping its
/// PID reserved so concurrent signal handlers cannot signal a reused PID
/// before locks are updated and [`Child::wait`] reaps the process.
///
/// # Errors
///
/// Returns the underlying `waitid` error if waiting fails.
pub fn wait_exited_nowait(child: &Child) -> rustix::io::Result<()> {
    retry_on_intr(|| waitid(WaitId::Pid(Pid::from_child(child)), WAIT_EXITED_NOWAIT)).map(drop)
}

/// Sends `signal` to process group `group`, ignoring errors such as an
/// already-exited group.
pub fn kill_group(group: Pid, signal: Signal) {
    let _ = kill_process_group(group, signal);
}

/// Mirrors a child process exit code; termination by signal maps to
/// `128 + signal` as in POSIX shells.
pub fn exit_code(status: ExitStatus) -> ExitCode {
    let code = status
        .code()
        .or_else(|| status.signal().map(|sig| 128 + sig));
    code.and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

/// Shared cancellation handle for read-only background probe commands.
///
/// Every command run through [`Self::output`] runs in its own process group.
/// Calling [`Self::cancel`] prevents new probes from starting and sends
/// `SIGKILL` to every running probe process group so its owning thread reaps
/// the child promptly without leaving orphans on exit or `exec`.
#[derive(Clone, Default)]
pub struct CancelHandle {
    state: Arc<Mutex<CancelState>>,
}

#[derive(Default)]
struct CancelState {
    cancelled: bool,
    groups: Vec<Pid>,
}

impl CancelHandle {
    /// Creates an uncancelled handle.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether [`Self::cancel`] has been called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    /// Marks the handle cancelled and sends `SIGKILL` to all active probe
    /// process groups.
    pub fn cancel(&self) {
        let mut state = self.lock();
        state.cancelled = true;
        for &group in &state.groups {
            kill_group(group, Signal::KILL);
        }
    }

    /// Runs `command` in its own process group, captures stdout and stderr
    /// concurrently, and reaps the child safely.
    ///
    /// # Errors
    ///
    /// Returns [`ErrorKind::Interrupted`] if [`Self::cancel`] was called before
    /// spawning, or any underlying spawn/I/O/wait error.
    pub fn output(&self, command: &mut Command) -> io::Result<Output> {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        let mut child = self.spawn_tracked(command)?;
        let pid = Pid::from_child(&child);
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let pipes = read_pipes(stdout_pipe, stderr_pipe);
        let _ = wait_exited_nowait(&child);
        self.untrack(pid);
        let status = child.wait()?;
        let (stdout, stderr) = pipes?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }

    fn spawn_tracked(&self, command: &mut Command) -> io::Result<Child> {
        let mut state = self.lock();
        if state.cancelled {
            return Err(io::Error::new(ErrorKind::Interrupted, "probe cancelled"));
        }
        let child = command.spawn()?;
        state.groups.push(Pid::from_child(&child));
        Ok(child)
    }

    fn untrack(&self, pid: Pid) {
        let mut state = self.lock();
        if let Some(pos) = state.groups.iter().position(|&group| group == pid) {
            state.groups.swap_remove(pos);
        }
    }

    fn lock(&self) -> MutexGuard<'_, CancelState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

fn read_pipes(
    stdout_pipe: Option<std::process::ChildStdout>,
    stderr_pipe: Option<std::process::ChildStderr>,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    std::thread::scope(|scope| {
        let err_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                pipe.read_to_end(&mut buf)?;
            }
            Ok::<_, io::Error>(buf)
        });
        let mut stdout = Vec::new();
        let out_res =
            stdout_pipe.map_or(Ok(()), |mut pipe| pipe.read_to_end(&mut stdout).map(drop));
        let stderr = err_reader.join().unwrap_or_else(|_| Ok(Vec::new()))?;
        out_res?;
        Ok((stdout, stderr))
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn wait_exited_nowait_keeps_child_reapable() {
        let mut child = Command::new("sh")
            .args(["-c", "sleep 0.15"])
            .spawn()
            .unwrap();
        wait_exited_nowait(&child).unwrap();
        let status = child.try_wait().unwrap();
        if status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("wait_exited_nowait returned before the child exited");
        }
        assert!(status.unwrap().success());
    }

    #[test]
    fn cancel_handle_kills_and_reaps_running_probe_group() {
        let cancel = CancelHandle::new();
        assert!(!cancel.is_cancelled());
        let tmp = tempfile::tempdir().unwrap();
        let pid_file = tmp.path().join("child.pid");
        let worker_cancel = cancel.clone();
        let worker_pid_file = pid_file.clone();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", r#"printf '%s\n' "$$" > "$1"; exec sleep 15"#, "sh"])
                .arg(&worker_pid_file);
            let res = worker_cancel.output(&mut cmd);
            let _ = done_tx.send(());
            res
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        let child_pid = loop {
            let text = std::fs::read_to_string(&pid_file).unwrap_or_default();
            if !text.trim().is_empty() {
                break text.trim().to_owned();
            }
            assert!(Instant::now() < deadline, "probe did not start");
            std::thread::sleep(Duration::from_millis(10));
        };

        cancel.cancel();
        assert!(cancel.is_cancelled());
        if done_rx.recv_timeout(Duration::from_secs(3)).is_err() {
            if let Ok(raw) = child_pid.parse::<i32>()
                && let Some(pgid) = Pid::from_raw(raw)
            {
                let _ = kill_process_group(pgid, Signal::KILL);
            }
            let _ = worker.join();
            panic!("cancel did not stop running probe group {child_pid}");
        }
        let output = worker.join().unwrap().unwrap();
        assert!(!output.status.success());
        assert!(
            !Path::new(&format!("/proc/{child_pid}")).exists(),
            "probe {child_pid} stayed alive or zombie"
        );
        // Subsequent probes do not even spawn once cancelled.
        let err = cancel.output(&mut Command::new("true")).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Interrupted);
    }

    #[test]
    fn cancel_handle_untracks_finished_probes_by_matching_pid() {
        let cancel = CancelHandle::new();
        let out = cancel.output(&mut Command::new("true")).unwrap();
        assert!(out.status.success());
        assert_eq!(cancel.lock().groups, [] as [Pid; 0]);

        let first = Pid::from_raw(10_001).unwrap();
        let second = Pid::from_raw(10_002).unwrap();
        cancel.lock().groups.extend([first, second]);
        cancel.untrack(first);
        assert_eq!(cancel.lock().groups, [second]);
    }
}

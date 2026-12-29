use std::io::{self, BufRead as _, BufReader, PipeReader};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use rustix::fs::{OFlags, fcntl_setfl};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};

use crate::action::{BackupTarget, apply_backup_target_env};

const BATCH_SIZE: usize = 256;
const MAX_LINE_BYTES: usize = 8 * 1024;
/// How long a Docker deployment gets to stop its own Docker group after the
/// screen closes, before holo kills the pane's process group.
const DEPLOYMENT_EXIT_WAIT: Duration = Duration::from_millis(800);
const EXIT_POLL: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InterruptStage {
    None,
    Soft,
    Hard,
}

pub(crate) struct Runner {
    child: Child,
    output: BufReader<PipeReader>,
    pending: PendingLine,
    exited: Option<ExitStatus>,
    /// The pane has finished reading the output pipe.
    drained: bool,
    stage: InterruptStage,
    /// Deployments and restarts stop their own Docker process groups.
    docker_deployment: bool,
}

#[derive(Default)]
struct PendingLine {
    bytes: Vec<u8>,
    trailing_cr: bool,
}

impl PendingLine {
    fn append(&mut self, chunk: &[u8]) {
        if chunk.is_empty() {
            return;
        }
        // A CR at the end of a chunk could be the first byte of CRLF.
        if self.trailing_cr {
            self.bytes.clear();
        }
        self.trailing_cr = chunk.ends_with(b"\r");
        let mut segment = chunk.strip_suffix(b"\r").unwrap_or(chunk);
        if let Some(cr) = segment.iter().rposition(|&byte| byte == b'\r') {
            self.bytes.clear();
            segment = &segment[cr + 1..];
        }
        let keep = segment.len().min(MAX_LINE_BYTES - self.bytes.len());
        self.bytes.extend_from_slice(&segment[..keep]);
    }

    fn take(&mut self) -> String {
        let text = String::from_utf8_lossy(&self.bytes).into_owned();
        self.bytes.clear();
        self.trailing_cr = false;
        text
    }

    fn finish(&mut self) -> Option<String> {
        if self.trailing_cr {
            self.bytes.clear();
        }
        (self.trailing_cr || !self.bytes.is_empty()).then(|| self.take())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    Failed(i32),
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Poll {
    pub(crate) outcome: Option<Outcome>,
    /// True when the batch limit was reached without hitting EOF or `WouldBlock`,
    /// so the caller should poll again right away rather than waiting a full
    /// idle tick.
    pub(crate) more_pending: bool,
}

impl Runner {
    pub(crate) fn start(
        program: &Path,
        args: &[String],
        backup_target: Option<&BackupTarget>,
    ) -> Result<Self> {
        let (read, write) = io::pipe().context("failed to create a command output pipe")?;
        fcntl_setfl(&read, OFlags::NONBLOCK).context("failed to set up command output reads")?;
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(
                write
                    .try_clone()
                    .context("failed to share the command output pipe")?,
            )
            .stderr(write)
            .process_group(0);
        apply_backup_target_env(&mut command, backup_target)?;

        let child = command
            .spawn()
            .context("failed to start the holo command")?;
        Ok(Self {
            child,
            output: BufReader::new(read),
            pending: PendingLine::default(),
            exited: None,
            drained: false,
            stage: InterruptStage::None,
            docker_deployment: matches!(
                args,
                [docker, verb, ..]
                if docker == "docker" && matches!(verb.as_str(), "up" | "down" | "config" | "restart")
            ),
        })
    }

    pub(crate) fn poll(&mut self, mut line: impl FnMut(String)) -> Result<Poll> {
        if self.docker_deployment {
            self.reap()?;
        }
        let more_pending = if self.drained {
            false
        } else {
            self.poll_output(&mut line)
                .context("failed to read the holo command output")?
        };
        if self.drained && !self.docker_deployment {
            // Other commands may still need their group signalled until EOF.
            self.reap()?;
        }
        Ok(Poll {
            outcome: self.outcome(),
            more_pending,
        })
    }

    fn reap(&mut self) -> Result<()> {
        if self.exited.is_none() {
            self.exited = self
                .child
                .try_wait()
                .context("failed to wait for the holo command")?;
        }
        Ok(())
    }

    fn poll_output(&mut self, line: &mut impl FnMut(String)) -> io::Result<bool> {
        for _ in 0..BATCH_SIZE {
            let chunk = match self.output.fill_buf() {
                Ok(chunk) => chunk,
                Err(err) => match classify_read_error(err.kind(), self.exited.is_some()) {
                    ReadErrorAction::Retry => continue,
                    ReadErrorAction::Stop => return Ok(false),
                    ReadErrorAction::Eof => &[],
                    ReadErrorAction::Propagate => return Err(err),
                },
            };
            if chunk.is_empty() {
                self.drained = true;
                if let Some(text) = self.pending.finish() {
                    line(text);
                }
                return Ok(false);
            }
            let consumed = if let Some(end) = chunk.iter().position(|&byte| byte == b'\n') {
                self.pending.append(&chunk[..end]);
                line(self.pending.take());
                end + 1
            } else {
                self.pending.append(chunk);
                chunk.len()
            };
            self.output.consume(consumed);
        }
        Ok(true)
    }

    /// Sends SIGINT first. Docker deployment commands get SIGTERM on the
    /// second interrupt so they can stop their Docker group cleanly, and
    /// SIGKILL on a third interrupt if they still ignore SIGTERM. Other
    /// commands get SIGKILL on the second interrupt.
    pub(crate) fn interrupt(&mut self) -> Result<&'static str> {
        if self.docker_deployment {
            self.reap()?;
        }
        if self.exited.is_some() {
            // Stop reading if a descendant is still writing after the command exited.
            self.drained = true;
            return Ok("Interrupt sent.");
        }
        let (signal, next, hint) = match (self.stage, self.docker_deployment) {
            (InterruptStage::None, _) => (
                Signal::INT,
                InterruptStage::Soft,
                "Interrupt sent. Press Ctrl-C again to stop it at once.",
            ),
            (InterruptStage::Soft, true) => (
                Signal::TERM,
                InterruptStage::Hard,
                "Stop signal sent. Press Ctrl-C again to force-kill it.",
            ),
            (InterruptStage::Soft, false) | (InterruptStage::Hard, _) => {
                (Signal::KILL, InterruptStage::Hard, "Force-kill sent.")
            }
        };
        match kill_process_group(Pid::from_child(&self.child), signal) {
            Ok(()) => self.stage = next,
            Err(Errno::SRCH) => {}
            Err(err) => return Err(err).context("failed to interrupt the holo command"),
        }
        Ok(hint)
    }

    /// Whether the command exits before `limit`, so closing the screen
    /// never waits on a command that is stuck.
    fn exits_within(&mut self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) if !deadline.saturating_duration_since(Instant::now()).is_zero() => {
                    thread::sleep(EXIT_POLL);
                }
                Ok(None) | Err(_) => return false,
            }
        }
    }

    fn outcome(&self) -> Option<Outcome> {
        let status = self.exited.filter(|_| self.drained)?;
        Some(
            if self.stage != InterruptStage::None || status.signal() == Some(Signal::INT.as_raw()) {
                Outcome::Interrupted
            } else if status.success() {
                Outcome::Done
            } else {
                Outcome::Failed(
                    status
                        .code()
                        .unwrap_or_else(|| 128 + status.signal().unwrap_or_default()),
                )
            },
        )
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        if self.exited.is_some() {
            return;
        }
        let group = Pid::from_child(&self.child);
        if self.docker_deployment {
            // Two distinct signals cannot merge into one pending signal.
            // The deployment kills its Docker group before it exits.
            let _ = kill_process_group(group, Signal::TERM);
            let _ = kill_process_group(group, Signal::HUP);
            if self.exits_within(DEPLOYMENT_EXIT_WAIT) {
                return;
            }
        }
        let stopped = kill_process_group(group, Signal::KILL);
        stop_and_reap(&mut self.child, stopped);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ReadErrorAction {
    Retry,
    Stop,
    Eof,
    Propagate,
}

const fn classify_read_error(kind: io::ErrorKind, exited: bool) -> ReadErrorAction {
    match kind {
        io::ErrorKind::Interrupted => ReadErrorAction::Retry,
        io::ErrorKind::WouldBlock if !exited => ReadErrorAction::Stop,
        io::ErrorKind::WouldBlock => ReadErrorAction::Eof,
        _ => ReadErrorAction::Propagate,
    }
}

fn stop_and_reap(child: &mut Child, stopped: Result<(), Errno>) {
    match stopped {
        Ok(()) | Err(Errno::SRCH) => {
            let _ = child.wait();
        }
        Err(_) => {
            if child.kill().is_ok() {
                let _ = child.wait();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    const TIMEOUT: Duration = Duration::from_secs(5);

    #[test]
    fn merges_the_streams_and_returns_the_exit_code() {
        let tmp = TempDir::new().unwrap();
        let mut runner = start(
            &tmp,
            "printf 'one %s\\n' \"$1\"; echo two >&2; printf three; exit 7",
            &["two words".into()],
        )
        .unwrap();
        let mut lines = Vec::new();
        let exit = finish(&mut runner, &mut lines);
        assert_eq!(exit, Outcome::Failed(7));
        assert_eq!(lines, ["one two words", "two", "three"]);
    }

    #[test]
    fn truncates_long_output_lines_and_keeps_the_lines_after_them() {
        let tmp = TempDir::new().unwrap();
        let mut runner = start(
            &tmp,
            "printf 'start%*sdiscard\\n\\nnext line' \"$1\" ''",
            &[(MAX_LINE_BYTES * 3).to_string()],
        )
        .unwrap();
        let mut lines = Vec::new();
        assert_eq!(finish(&mut runner, &mut lines), Outcome::Done);
        let clipped = format!("start{}", " ".repeat(MAX_LINE_BYTES - "start".len()));
        assert_eq!(lines, [clipped.as_str(), "", "next line"]);
    }

    #[test]
    fn long_progress_output_keeps_the_latest_text_before_crlf() {
        let tmp = TempDir::new().unwrap();
        let mut runner = start(
            &tmp,
            "printf 'first%*s\\rsecond%*s\\rlatest\\r\\nnext\\n' \"$1\" '' \"$1\" ''",
            &[(MAX_LINE_BYTES * 3).to_string()],
        )
        .unwrap();
        let mut lines = Vec::new();
        assert_eq!(finish(&mut runner, &mut lines), Outcome::Done);
        assert_eq!(lines, ["latest", "next"]);
    }

    #[test]
    fn deployment_finishes_when_a_descendant_keeps_output_open() {
        let tmp = TempDir::new().unwrap();
        let mut runner = start(
            &tmp,
            "(while [ -d \"$1\" ]; do sleep 0.02; done) & printf 'before exit'; exit 7",
            &[tmp.path().to_string_lossy().into_owned()],
        )
        .unwrap();
        runner.docker_deployment = true;
        let mut lines = Vec::new();
        assert_eq!(finish(&mut runner, &mut lines), Outcome::Failed(7));
        assert_eq!(lines, ["before exit"]);
    }

    #[test]
    fn interrupt_keeps_the_exit_status_when_deployment_output_is_still_pending() {
        use rustix::process::{WaitId, WaitIdOptions, waitid};

        let tmp = TempDir::new().unwrap();
        let mut runner = start(
            &tmp,
            "i=0; while [ \"$i\" -lt \"$1\" ]; do echo x; i=$((i + 1)); done; exit 7",
            &[(BATCH_SIZE + 1).to_string()],
        )
        .unwrap();
        runner.docker_deployment = true;
        // Wait for the shell to exit without reaping it or draining its output.
        waitid(
            WaitId::Pid(Pid::from_child(&runner.child)),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        )
        .unwrap();
        let first = runner.poll(|_| {}).unwrap();
        assert_eq!(first.outcome, None);
        assert!(first.more_pending);
        runner.interrupt().unwrap();
        assert_eq!(
            runner.poll(|_| {}).unwrap().outcome,
            Some(Outcome::Failed(7))
        );
    }

    #[test]
    fn interrupts_the_process_group_and_drains_its_last_line() {
        let tmp = TempDir::new().unwrap();
        let mut runner = start(
            &tmp,
            "trap 'echo interrupted; exit 0' INT\nsh -c 'echo ready; exec sleep 30'",
            &[],
        )
        .unwrap();
        wait_for_ready(&mut runner);
        runner.interrupt().unwrap();
        let mut lines = Vec::new();
        assert_eq!(finish(&mut runner, &mut lines), Outcome::Interrupted);
        assert!(lines.iter().any(|line| line == "interrupted"));
    }

    #[test]
    fn a_second_interrupt_kills_a_group_that_ignores_sigint() {
        let tmp = TempDir::new().unwrap();
        let mut runner =
            start(&tmp, "trap '' INT\nsh -c 'echo ready; exec sleep 30'", &[]).unwrap();
        wait_for_ready(&mut runner);
        runner.interrupt().unwrap();
        runner.interrupt().unwrap();
        let mut lines = Vec::new();
        assert_eq!(finish(&mut runner, &mut lines), Outcome::Interrupted);
    }

    #[test]
    fn a_third_interrupt_force_kills_a_deployment_ignoring_sigint_and_sigterm() {
        let tmp = TempDir::new().unwrap();
        let mut runner = start(
            &tmp,
            "trap '' INT TERM\nsh -c 'echo ready; exec sleep 30'",
            &[],
        )
        .unwrap();
        runner.docker_deployment = true;
        wait_for_ready(&mut runner);
        let first = runner.interrupt().unwrap();
        assert!(first.contains("Interrupt sent."), "{first}");
        let second = runner.interrupt().unwrap();
        assert!(second.contains("force-kill"), "{second}");
        assert_eq!(runner.poll(|_| {}).unwrap().outcome, None);
        let third = runner.interrupt().unwrap();
        assert!(third.contains("Force-kill"), "{third}");
        let mut lines = Vec::new();
        assert_eq!(finish(&mut runner, &mut lines), Outcome::Interrupted);
    }

    /// Runs `body` through `/bin/sh`, so no test executes a file that a
    /// forked sibling test may still hold open for writing (`ETXTBSY`).
    fn start(tmp: &TempDir, body: &str, args: &[String]) -> Result<Runner> {
        let path = tmp.path().join("command");
        fs::write(&path, format!("{body}\n")).unwrap();
        let mut words = vec![path.to_string_lossy().into_owned()];
        words.extend_from_slice(args);
        Runner::start(Path::new("/bin/sh"), &words, None)
    }

    #[test]
    fn start_passes_expected_backup_target_env_only_when_bound() {
        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("print-env");
        fs::write(
            &script,
            "printf '%s\\n' \"${HOLO_EXPECTED_BACKUP_TARGET:-UNSET}\"\n",
        )
        .unwrap();
        let words = vec![script.to_string_lossy().into_owned()];

        let target = BackupTarget::Remote(Some("r2:bucket/host/repo".into()));
        let mut with_target = Runner::start(Path::new("/bin/sh"), &words, Some(&target)).unwrap();
        let mut lines = Vec::new();
        assert_eq!(finish(&mut with_target, &mut lines), Outcome::Done);
        assert_eq!(lines, vec![target.encode().unwrap()]);

        let mut without_target = Runner::start(Path::new("/bin/sh"), &words, None).unwrap();
        let mut unset_lines = Vec::new();
        assert_eq!(finish(&mut without_target, &mut unset_lines), Outcome::Done);
        assert_eq!(unset_lines, vec!["UNSET"]);
    }

    #[test]
    fn pending_line_keeps_up_to_8kib_and_read_error_classification_covers_all_cases() {
        let mut pending = PendingLine::default();
        pending.append(&vec![b'x'; 8_192]);
        assert_eq!(pending.take().len(), 8_192);
        pending.append(&vec![b'y'; 8_193]);
        assert_eq!(pending.take().len(), 8_192);

        assert_eq!(
            classify_read_error(io::ErrorKind::Interrupted, false),
            ReadErrorAction::Retry
        );
        assert_eq!(
            classify_read_error(io::ErrorKind::WouldBlock, false),
            ReadErrorAction::Stop
        );
        assert_eq!(
            classify_read_error(io::ErrorKind::WouldBlock, true),
            ReadErrorAction::Eof
        );
        assert_eq!(
            classify_read_error(io::ErrorKind::BrokenPipe, false),
            ReadErrorAction::Propagate
        );
    }

    #[test]
    fn poll_signal_outcome_exits_within_and_stop_and_reap() {
        let tmp = TempDir::new().unwrap();

        // Signal-terminated command reports 128 + signal (SIGTERM = 15 -> 143).
        let mut signaled = start(
            &tmp,
            "exec env --default-signal=TERM sh -c 'kill -TERM $$'",
            &[],
        )
        .unwrap();
        let mut lines = Vec::new();
        assert_eq!(finish(&mut signaled, &mut lines), Outcome::Failed(143));

        // Non-deployment command with descendant holding pipe open is not reaped before EOF,
        // so `interrupt()` still signals the process group instead of returning early.
        let mut held = start(&tmp, "sleep 15 & echo ready; exit 0", &[]).unwrap();
        wait_for_ready(&mut held);
        thread::sleep(Duration::from_millis(30));
        let poll = held.poll(|_| {}).unwrap();
        assert_eq!(poll.outcome, None);
        let hint = held.interrupt().unwrap();
        assert!(hint.contains("Press Ctrl-C again"), "{hint}");
        drop(held);

        // `exits_within` returns false immediately on zero timeout for a live child,
        // and true when a child exits within the window.
        let mut sleeper = start(&tmp, "sleep 15", &[]).unwrap();
        assert!(!sleeper.exits_within(Duration::ZERO));
        drop(sleeper);

        let mut quick = start(&tmp, "sleep 0.05", &[]).unwrap();
        assert!(quick.exits_within(Duration::from_secs(2)));
        drop(quick);

        // `stop_and_reap` falls back to `child.kill()` when group kill returns EPERM.
        let mut child = Command::new("sleep").arg("15").spawn().unwrap();
        let pid = child.id();
        let started = Instant::now();
        stop_and_reap(&mut child, Err(Errno::PERM));
        assert!(started.elapsed() < Duration::from_secs(2));
        let status = child.try_wait().unwrap().unwrap();
        assert_eq!(status.signal(), Some(Signal::KILL.as_raw()));
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }

    fn finish(runner: &mut Runner, lines: &mut Vec<String>) -> Outcome {
        let start = Instant::now();
        loop {
            if let Some(outcome) = runner.poll(|line| lines.push(line)).unwrap().outcome {
                return outcome;
            }
            assert!(start.elapsed() < TIMEOUT, "command did not finish");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_for_ready(runner: &mut Runner) {
        let start = Instant::now();
        loop {
            let mut ready = false;
            assert_eq!(
                runner
                    .poll(|line| ready |= line == "ready")
                    .unwrap()
                    .outcome,
                None
            );
            if ready {
                return;
            }
            assert!(start.elapsed() < TIMEOUT, "command did not become ready");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

use std::io::{self, BufRead as _, BufReader, PipeReader};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group};

const BATCH_SIZE: usize = 256;
/// How long a Docker deployment gets to stop its own Docker group after the
/// screen closes, before holo kills the pane's process group.
const DEPLOYMENT_EXIT_WAIT: Duration = Duration::from_millis(800);
const EXIT_POLL: Duration = Duration::from_millis(20);

pub(crate) struct Runner {
    child: Child,
    lines: Receiver<io::Result<String>>,
    exited: Option<ExitStatus>,
    /// The output pipe closed, so no process of the group holds it any more.
    drained: bool,
    interrupted: bool,
    /// Docker deployment commands stop their own subprocess groups.
    docker_deployment: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Outcome {
    Done,
    Failed(i32),
    Interrupted,
}

impl Runner {
    pub(crate) fn start(program: &Path, args: &[String]) -> Result<Self> {
        let (read, write) = io::pipe().context("failed to create a command output pipe")?;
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

        let (send, lines) = mpsc::sync_channel(BATCH_SIZE);
        thread::Builder::new()
            .name("holo-tui-output".into())
            .spawn(move || read_lines(read, &send))
            .context("failed to start the command output thread")?;
        let child = command
            .spawn()
            .context("failed to start the holo command")?;
        Ok(Self {
            child,
            lines,
            exited: None,
            drained: false,
            interrupted: false,
            docker_deployment: matches!(
                args,
                [docker, verb, ..]
                if docker == "docker" && matches!(verb.as_str(), "up" | "down" | "config")
            ),
        })
    }

    pub(crate) fn poll(&mut self, mut line: impl FnMut(String)) -> Result<Option<Outcome>> {
        if self.exited.is_none() {
            self.exited = self
                .child
                .try_wait()
                .context("failed to wait for the holo command")?;
        }
        for _ in 0..BATCH_SIZE {
            match self.lines.try_recv() {
                Ok(text) => line(text.context("failed to read the holo command output")?),
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => {
                    self.drained = true;
                    return Ok(self.outcome());
                }
            }
        }
        Ok(None)
    }

    /// Sends SIGINT first. Docker deployment commands need a second
    /// catchable signal so they can kill the Docker group before exiting.
    pub(crate) fn interrupt(&mut self) -> Result<()> {
        if self.finished() {
            return Ok(());
        }
        let signal = match (self.interrupted, self.docker_deployment) {
            (false, _) => Signal::INT,
            (true, true) => Signal::TERM,
            (true, false) => Signal::KILL,
        };
        match kill_process_group(Pid::from_child(&self.child), signal) {
            Ok(()) => self.interrupted = true,
            Err(Errno::SRCH) => {}
            Err(err) => return Err(err).context("failed to interrupt the holo command"),
        }
        Ok(())
    }

    /// Whether the command exits before `limit`, so closing the screen
    /// never waits on a command that is stuck.
    fn exits_within(&mut self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return true,
                Ok(None) if Instant::now() < deadline => thread::sleep(EXIT_POLL),
                Ok(None) | Err(_) => return false,
            }
        }
    }

    fn finished(&self) -> bool {
        self.exited.is_some() && (self.drained || self.docker_deployment)
    }

    fn outcome(&self) -> Option<Outcome> {
        let status = self.exited?;
        Some(
            if self.interrupted || status.signal() == Some(Signal::INT.as_raw()) {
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
        if self.finished() {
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
        if matches!(stopped, Ok(()) | Err(Errno::SRCH)) || self.child.kill().is_ok() {
            let _ = self.child.wait();
        }
    }
}

fn read_lines(read: PipeReader, send: &SyncSender<io::Result<String>>) {
    let mut reader = BufReader::new(read);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        match reader.read_until(b'\n', &mut buffer) {
            Ok(0) => break,
            Ok(_) => {
                let bytes = buffer
                    .strip_suffix(b"\r\n")
                    .or_else(|| buffer.strip_suffix(b"\n"))
                    .unwrap_or(&buffer);
                if send
                    .send(Ok(String::from_utf8_lossy(bytes).into_owned()))
                    .is_err()
                {
                    break;
                }
            }
            Err(err) => {
                let _ = send.send(Err(err));
                break;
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
    fn interrupts_the_process_group_and_drains_its_last_line() {
        let tmp = TempDir::new().unwrap();
        let mut runner = start(
            &tmp,
            "trap 'echo interrupted; exit 0' INT\nsh -c 'echo ready; exec sleep 30'",
            &[],
        )
        .unwrap();
        assert_eq!(
            runner.lines.recv_timeout(TIMEOUT).unwrap().unwrap(),
            "ready"
        );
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
        assert_eq!(
            runner.lines.recv_timeout(TIMEOUT).unwrap().unwrap(),
            "ready"
        );
        runner.interrupt().unwrap();
        runner.interrupt().unwrap();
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
        Runner::start(Path::new("/bin/sh"), &words)
    }

    fn finish(runner: &mut Runner, lines: &mut Vec<String>) -> Outcome {
        let start = Instant::now();
        loop {
            if let Some(outcome) = runner.poll(|line| lines.push(line)).unwrap() {
                return outcome;
            }
            assert!(start.elapsed() < TIMEOUT, "command did not finish");
            thread::sleep(Duration::from_millis(5));
        }
    }
}

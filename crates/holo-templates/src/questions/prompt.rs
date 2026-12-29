//! Interactive terminal prompting and secret echo suppression for template
//! questions.

use std::collections::BTreeMap;
use std::io::{self, BufRead, IsTerminal as _, Write};
use std::os::fd::{AsFd as _, BorrowedFd};

use anyhow::{Context as _, Result, ensure};
use holo_log::note;
use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};

use super::{Answer, Kind, Question, Questions, Responses};

pub(crate) struct Prompts<'a> {
    pub(crate) terminal: bool,
    pub(crate) echo_fd: Option<BorrowedFd<'a>>,
    pub(crate) input: &'a mut dyn BufRead,
    pub(crate) output: &'a mut dyn Write,
}

/// Disables terminal echo while reading a secret answer and restores the
/// previous terminal settings on drop, even on I/O errors or EOF.
struct EchoGuard<'a> {
    fd: BorrowedFd<'a>,
    saved: Termios,
}

impl<'a> EchoGuard<'a> {
    fn disable(fd: BorrowedFd<'a>) -> io::Result<Self> {
        let saved = tcgetattr(fd).map_err(io::Error::from)?;
        let mut next = saved.clone();
        next.local_modes.remove(LocalModes::ECHO);
        tcsetattr(fd, OptionalActions::Now, &next).map_err(io::Error::from)?;
        Ok(Self { fd, saved })
    }
}

impl Drop for EchoGuard<'_> {
    fn drop(&mut self) {
        let _ = tcsetattr(self.fd, OptionalActions::Now, &self.saved);
    }
}

impl Prompts<'_> {
    pub(super) fn answer(
        &mut self,
        question: &Question,
        default: Option<Answer>,
    ) -> Result<Option<Answer>> {
        if !self.terminal {
            if let Some(answer) = &default {
                note!("{}: using {answer}", question.name);
            }
            return Ok(default);
        }
        loop {
            self.show(question, default.as_ref())?;
            let input = self.read(false)?;
            if input.is_empty() && default.is_some() {
                return Ok(default);
            }
            match question.parse_answer(&input, true) {
                Ok(answer) => return Ok(Some(answer)),
                Err(err) => writeln!(self.output, "{err}")?,
            }
        }
    }

    pub(super) fn variable(
        &mut self,
        question: &Question,
        is_set: impl Fn(&str) -> bool,
    ) -> Result<Option<String>> {
        let name = &question.name;
        if is_set(name) {
            return Ok(None);
        }
        if self.terminal {
            loop {
                self.show(question, None)?;
                let input = self.read(question.secret == Some(true))?;
                if input.is_empty() {
                    break;
                }
                if input.contains('\0') {
                    writeln!(self.output, "a variable value cannot contain a NUL byte")?;
                } else {
                    return Ok(Some(input));
                }
            }
        }
        note!("run `holo env set {name}` to set {name}");
        Ok(None)
    }

    fn show(&mut self, question: &Question, default: Option<&Answer>) -> Result<()> {
        writeln!(self.output, "{}", question.ask)?;
        for (index, choice) in question.choices.iter().flatten().enumerate() {
            write!(self.output, "  {}. {}", index + 1, choice.value)?;
            if let Some(label) = &choice.label {
                write!(self.output, " ({label})")?;
            }
            writeln!(self.output)?;
        }
        match (default, &question.example, question.kind) {
            (Some(Answer::Bool(true)), _, _) => write!(self.output, "[Y/n] ")?,
            (Some(Answer::Bool(false)), _, _) => write!(self.output, "[y/N] ")?,
            (Some(default), _, _) => write!(self.output, "[{default}] ")?,
            (None, Some(example), _) => write!(self.output, "(for example {example}) ")?,
            (None, None, Kind::YesNo) => write!(self.output, "[y/n] ")?,
            (None, None, Kind::Variable) => write!(self.output, "[Enter to skip] ")?,
            (None, None, Kind::Text | Kind::Choice) => {}
        }
        write!(self.output, "> ")?;
        self.output.flush()?;
        Ok(())
    }

    fn read(&mut self, secret: bool) -> Result<String> {
        let echo = if secret {
            self.echo_fd
                .map(EchoGuard::disable)
                .transpose()
                .context("failed to disable terminal echo for the secret answer")?
        } else {
            None
        };
        let mut input = String::new();
        let read = self.input.read_line(&mut input);
        drop(echo);
        if secret {
            writeln!(self.output)?;
        }
        read.context(if secret {
            "failed to read the secret answer"
        } else {
            "failed to read an answer"
        })?;
        ensure!(
            input.ends_with('\n'),
            "reached the end of input while reading an answer"
        );
        input.pop();
        if input.ends_with('\r') {
            input.pop();
        }
        Ok(input)
    }
}

impl Questions {
    /// Collects answers from `--set` and interactive standard-I/O prompts when
    /// both stdin and stderr are terminals (or defaults otherwise).
    pub(crate) fn ask_stdio(
        &self,
        service: &str,
        set: &[String],
        stored: &BTreeMap<String, Answer>,
        variable_is_set: impl Fn(&str) -> bool,
    ) -> Result<Responses> {
        let stdin = io::stdin();
        let terminal = stdin.is_terminal() && io::stderr().is_terminal();
        let mut locked = stdin.lock();
        let mut stderr = io::stderr();
        self.ask(
            service,
            set,
            stored,
            variable_is_set,
            &mut Prompts {
                terminal,
                echo_fd: terminal.then(|| stdin.as_fd()),
                input: &mut locked,
                output: &mut stderr,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use super::*;
    use crate::questions::Metadata;

    const PROBE_ENV: &str = "HOLO_TEST_PROMPT_PROBE";

    fn run_in_script_pty(test_name: &str, probe_kind: &str, shell_suffix: &str) {
        let exe = std::env::current_exe().unwrap();
        let command = format!(
            "exec \"$HOLO_TEST_EXE\" --exact '{test_name}' --test-threads=1 {shell_suffix}"
        );
        let output = Command::new("script")
            .args(["--quiet", "--return", "--command", &command, "/dev/null"])
            .env("SHELL", "/bin/sh")
            .env("HOLO_TEST_EXE", exe)
            .env(PROBE_ENV, probe_kind)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "probe {probe_kind} failed ({:?}):\nstdout: {stdout}\nstderr: {stderr}",
            output.status
        );
    }

    #[test]
    fn ask_stdio_requires_both_stdin_and_stderr_to_be_terminals() {
        const TEST: &str =
            "questions::prompt::tests::ask_stdio_requires_both_stdin_and_stderr_to_be_terminals";
        match std::env::var(PROBE_ENV).as_deref() {
            Ok("non_tty_stdin") => {
                assert!(!io::stdin().is_terminal());
                assert!(io::stderr().is_terminal());
            }
            Ok("non_tty_stderr") => {
                assert!(io::stdin().is_terminal());
                assert!(!io::stderr().is_terminal());
            }
            _ => {
                run_in_script_pty(TEST, "non_tty_stdin", "< /dev/null");
                run_in_script_pty(TEST, "non_tty_stderr", "2> /dev/null");
                return;
            }
        }
        let questions = Metadata::parse(
            "description = 'Test'\n\
             [[questions]]\n\
             name = 'http3'\n\
             ask = 'Enable HTTP/3?'\n\
             type = 'yes-no'\n\
             default = false\n",
        )
        .unwrap()
        .questions;
        let responses = questions
            .ask_stdio("caddy", &[], &BTreeMap::new(), |_| false)
            .unwrap();
        assert_eq!(responses.answers.get("http3"), Some(&Answer::Bool(false)));
    }

    #[test]
    fn echo_guard_disables_and_restores_terminal_echo_on_drop() {
        const TEST: &str =
            "questions::prompt::tests::echo_guard_disables_and_restores_terminal_echo_on_drop";
        if std::env::var_os(PROBE_ENV).as_deref() != Some("echo_guard".as_ref()) {
            run_in_script_pty(TEST, "echo_guard", "");
            return;
        }
        let stdin = io::stdin();
        assert!(stdin.is_terminal());
        let mut initial = tcgetattr(&stdin).unwrap();
        initial.local_modes.insert(LocalModes::ECHO);
        tcsetattr(&stdin, OptionalActions::Now, &initial).unwrap();
        assert!(
            tcgetattr(&stdin)
                .unwrap()
                .local_modes
                .contains(LocalModes::ECHO)
        );

        let guard = EchoGuard::disable(stdin.as_fd()).unwrap();
        assert!(
            !tcgetattr(&stdin)
                .unwrap()
                .local_modes
                .contains(LocalModes::ECHO)
        );
        drop(guard);
        assert!(
            tcgetattr(&stdin)
                .unwrap()
                .local_modes
                .contains(LocalModes::ECHO)
        );
    }
}

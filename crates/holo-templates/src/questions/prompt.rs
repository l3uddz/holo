//! Interactive terminal prompting and secret echo suppression for template
//! questions.

use std::io::{self, BufRead, Write};
use std::os::fd::BorrowedFd;

use anyhow::{Context as _, Result, ensure};
use holo_log::note;
use rustix::termios::{LocalModes, OptionalActions, Termios, tcgetattr, tcsetattr};

use super::{Answer, Kind, Question};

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

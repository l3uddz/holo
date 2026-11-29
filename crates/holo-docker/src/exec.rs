//! Running external programs (`docker`) from the stack root.

use std::fmt;
use std::io::{self, ErrorKind, Write as _};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

use anyhow::{Context as _, Result, anyhow, bail};
use tracing::{debug, trace};

/// A program invocation. `stdin` is never logged, so it can carry secrets.
pub(crate) struct Cmd {
    program: &'static str,
    args: Vec<String>,
    envs: Vec<(String, String)>,
    stdin: Option<String>,
    /// Indexes of arguments that logs and errors show masked.
    secret_args: Vec<usize>,
}

impl Cmd {
    pub(crate) fn new<I, S>(program: &'static str, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            program,
            args: args.into_iter().map(Into::into).collect(),
            envs: Vec::new(),
            stdin: None,
            secret_args: Vec::new(),
        }
    }

    pub(crate) fn envs(mut self, envs: &[(String, String)]) -> Self {
        self.envs.extend_from_slice(envs);
        self
    }

    /// Shows argument `index` masked wherever the command is displayed.
    pub(crate) fn secret_arg(mut self, index: usize) -> Self {
        self.secret_args.push(index);
        self
    }

    pub(crate) fn stdin(mut self, input: String) -> Self {
        self.stdin = Some(input);
        self
    }

    /// Runs with inherited stderr, and stdout sent to holo's stderr: holo's
    /// stdout holds only command results, and `docker`'s output, such as
    /// that of `image prune`, is not one.
    pub(crate) fn run(&self, dir: &Path) -> Result<()> {
        let mut command = self.command(dir);
        command.stdout(io::stderr());
        if self.stdin.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = self.spawn(&mut command)?;
        if let Some(input) = &self.stdin {
            let mut pipe = child.stdin.take().context("child stdin was not piped")?;
            pipe.write_all(input.as_bytes())
                .with_context(|| format!("failed to write stdin to `{self}`"))?;
        }
        let status = child
            .wait()
            .with_context(|| format!("failed to wait for `{self}`"))?;
        debug!("`{self}` exited with {status}");
        if !status.success() {
            bail!("`{self}` failed ({status})");
        }
        Ok(())
    }

    /// Runs and returns stdout. Output is never logged or included in errors,
    /// and stderr is discarded, because `docker compose config` output and
    /// diagnostics can contain resolved secrets.
    pub(crate) fn output(&self, dir: &Path) -> Result<String> {
        let mut command = self.command(dir);
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let child = self.spawn(&mut command)?;
        let Output { status, stdout, .. } = child
            .wait_with_output()
            .with_context(|| format!("failed to wait for `{self}`"))?;
        debug!("`{self}` exited with {status}");
        if !status.success() {
            bail!("`{self}` failed ({status})");
        }
        String::from_utf8(stdout).with_context(|| format!("`{self}` printed invalid UTF-8"))
    }

    fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(self.program);
        command
            .args(&self.args)
            .envs(self.envs.iter().map(|(k, v)| (k, v)))
            .current_dir(dir);
        command
    }

    fn spawn(&self, command: &mut Command) -> Result<Child> {
        debug!("running `{self}`");
        for (name, value) in &self.envs {
            trace!("  with {name}={}", holo_config::shown(name, value));
        }
        command.spawn().map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                anyhow!("`{}` not found on PATH", self.program)
            } else {
                anyhow::Error::new(err).context(format!("failed to run `{self}`"))
            }
        })
    }
}

impl fmt::Display for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.program)?;
        for (index, arg) in self.args.iter().enumerate() {
            if self.secret_args.contains(&index) {
                write!(f, " {}", holo_config::mask(arg))?;
            } else {
                write!(f, " {arg}")?;
            }
        }
        Ok(())
    }
}

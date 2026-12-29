//! Running external programs (`docker`) from the stack root.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{self, BufRead, BufReader, ErrorKind, Read as _, Write};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use anyhow::{Context as _, Result, anyhow, bail};
use holo_sys::process::CancelHandle;
use tracing::{debug, trace};

use crate::interrupt::Interrupt;

/// One argument passed to a child process.
enum Arg {
    Plain(OsString),
    Secret(String),
}

impl Arg {
    fn value(&self) -> &OsStr {
        match self {
            Self::Plain(value) => value.as_os_str(),
            Self::Secret(value) => OsStr::new(value),
        }
    }
}

/// Runs commands in a fixed working directory with shared environment
/// variables and an [`Interrupt`] handle.
#[derive(Clone, Copy)]
pub struct Runner<'a> {
    dir: &'a Path,
    envs: &'a [(String, String)],
    interrupt: &'a Interrupt,
}

impl<'a> Runner<'a> {
    /// Creates a runner bound to `dir`, `envs`, and `interrupt`.
    #[must_use]
    pub const fn new(
        dir: &'a Path,
        envs: &'a [(String, String)],
        interrupt: &'a Interrupt,
    ) -> Self {
        Self {
            dir,
            envs,
            interrupt,
        }
    }

    /// Runs `cmd` with the runner's interrupt handle and environment, showing
    /// indented output on stderr.
    ///
    /// # Errors
    ///
    /// Fails if spawning, running, or waiting for the command fails, or if
    /// the command exits non-zero.
    pub fn run(&self, cmd: Cmd) -> Result<()> {
        cmd.interrupt(self.interrupt).envs(self.envs).run(self.dir)
    }

    /// Runs `cmd` with the runner's interrupt handle and environment and
    /// returns stdout.
    ///
    /// # Errors
    ///
    /// Fails if spawning, running, waiting, or UTF-8 decoding fails, or if
    /// the command exits non-zero.
    pub fn output(&self, cmd: Cmd) -> Result<String> {
        cmd.interrupt(self.interrupt)
            .envs(self.envs)
            .output(self.dir)
    }

    /// Runs `docker <args...>` with indented output on stderr.
    ///
    /// # Errors
    ///
    /// Fails if `docker` cannot be run or exits non-zero.
    pub fn docker_run(&self, args: &[&str]) -> Result<()> {
        self.run(Cmd::new("docker", args.iter().copied()))
    }

    /// Runs `docker <args...>` and returns stdout.
    ///
    /// # Errors
    ///
    /// Fails if `docker` cannot be run, exits non-zero, or prints non-UTF-8.
    pub fn docker_output(&self, args: &[&str]) -> Result<String> {
        self.output(Cmd::new("docker", args.iter().copied()))
    }
}

/// A program invocation. `stdin` is never logged, so it can carry secrets.
pub struct Cmd {
    program: &'static str,
    args: Vec<Arg>,
    envs: Vec<(String, String)>,
    stdin: Option<String>,
    own_group: bool,
    /// Output lines that [`Cmd::run`] does not show.
    hidden: fn(&[u8]) -> bool,
    interrupt: Interrupt,
}

impl Cmd {
    /// Creates a new command for `program` with initial plain `args`.
    #[must_use]
    pub fn new<I, S>(program: &'static str, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Self {
            program,
            args: args
                .into_iter()
                .map(|arg| Arg::Plain(arg.as_ref().to_os_string()))
                .collect(),
            envs: Vec::new(),
            stdin: None,
            own_group: false,
            hidden: |_| false,
            interrupt: Interrupt::noop(),
        }
    }

    /// Appends a plain argument.
    #[must_use]
    pub fn arg(mut self, arg: impl AsRef<OsStr>) -> Self {
        self.args.push(Arg::Plain(arg.as_ref().to_os_string()));
        self
    }

    /// Appends an argument that logs and errors show masked.
    #[must_use]
    pub fn secret_arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(Arg::Secret(arg.into()));
        self
    }

    /// Attaches an [`Interrupt`] handle to this command.
    #[must_use]
    pub fn interrupt(mut self, interrupt: &Interrupt) -> Self {
        self.interrupt = interrupt.clone();
        self
    }

    /// Appends environment variables passed to the child process.
    #[must_use]
    pub fn envs(mut self, envs: &[(String, String)]) -> Self {
        self.envs.extend_from_slice(envs);
        self
    }

    /// Places the child in its own process group even without an active interrupt.
    #[must_use]
    pub const fn own_group(mut self, enabled: bool) -> Self {
        self.own_group = enabled;
        self
    }

    /// Hides the output lines for which `hidden` returns true.
    #[must_use]
    pub fn hide_lines(mut self, hidden: fn(&[u8]) -> bool) -> Self {
        self.hidden = hidden;
        self
    }

    /// Feeds `input` to the child's stdin without logging it.
    #[must_use]
    pub fn stdin(mut self, input: String) -> Self {
        self.stdin = Some(input);
        self
    }

    /// Runs, and shows the command's output on holo's stderr, each line
    /// indented under the step that ran it as soon as it is complete. holo's
    /// stdout holds only command results, and `docker`'s output, such as
    /// that of `pull`, is not one.
    ///
    /// # Errors
    ///
    /// Fails if creating pipes, spawning, writing stdin, or waiting fails, or
    /// if the command exits non-zero.
    pub fn run(&self, dir: &Path) -> Result<()> {
        self.run_to(dir, io::stderr())
    }

    /// [`Cmd::run`], writing the indented output to `out`. stdout and
    /// stderr share one pipe, so their lines keep the order in which the
    /// command wrote them.
    fn run_to(&self, dir: &Path, out: impl Write) -> Result<()> {
        let (reader, writer) = io::pipe().context("failed to create a pipe")?;
        let mut command = self.command(dir);
        command
            .stdout(writer.try_clone().context("failed to create a pipe")?)
            .stderr(writer);
        if self.stdin.is_some() {
            command.stdin(Stdio::piped());
        }
        let mut child = self.spawn(&mut command)?;
        // The command holds the write ends; the reader sees the end of the
        // pipe only once they are closed.
        drop(command);
        let input = self.feed_stdin(&mut child);
        copy_indented(BufReader::new(reader), out, self.hidden, || {
            self.interrupt.stopping()
        });
        let status = self
            .interrupt
            .wait(child)
            .with_context(|| format!("failed to wait for `{self}`"))?;
        input?;
        debug!("`{self}` exited with {status}");
        if !status.success() {
            bail!("`{self}` failed ({status})");
        }
        Ok(())
    }

    /// Writes the input, a short token at most, and closes stdin. The input
    /// fits in the pipe's buffer, so this does not wait for the child to
    /// read.
    fn feed_stdin(&self, child: &mut Child) -> Result<()> {
        if let Some(input) = &self.stdin {
            let mut pipe = child.stdin.take().context("child stdin was not piped")?;
            pipe.write_all(input.as_bytes())
                .with_context(|| format!("failed to write stdin to `{self}`"))?;
        }
        Ok(())
    }

    /// Runs and returns stdout. Output is never logged or included in errors,
    /// and stderr is discarded, because `docker compose config` output and
    /// diagnostics can contain resolved secrets.
    ///
    /// # Errors
    ///
    /// Fails if spawning, reading stdout, waiting, or UTF-8 decoding fails, or
    /// if the command exits non-zero.
    pub fn output(&self, dir: &Path) -> Result<String> {
        let mut command = self.command(dir);
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = self.spawn(&mut command)?;
        let mut stdout = Vec::new();
        let read = child
            .stdout
            .take()
            .context("child stdout was not piped")
            .and_then(|mut pipe| {
                pipe.read_to_end(&mut stdout)
                    .context("failed to read child stdout")
            });
        let status = self
            .interrupt
            .wait(child)
            .with_context(|| format!("failed to wait for `{self}`"))?;
        read?;
        debug!("`{self}` exited with {status}");
        if !status.success() {
            bail!("`{self}` failed ({status})");
        }
        String::from_utf8(stdout).with_context(|| format!("`{self}` printed invalid UTF-8"))
    }

    /// Like [`Cmd::output`], running the child through `cancel` so an external
    /// cancellation handle (such as `holo-backup`'s signal handler) can
    /// terminate its process group immediately. Stderr is discarded without
    /// logging because Compose diagnostics can contain resolved secrets.
    ///
    /// # Errors
    ///
    /// Fails if cancelled, spawning, reading stdout, waiting, or UTF-8 decoding
    /// fails, or if the command exits non-zero.
    pub fn output_cancellable(&self, dir: &Path, cancel: &CancelHandle) -> Result<String> {
        debug!("running `{self}`");
        for (name, value) in &self.envs {
            trace!("  with {name}={}", holo_config::shown(name, value));
        }
        let mut command = self.command(dir);
        let output = cancel.output(&mut command).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                anyhow!("`{}` not found on PATH", self.program)
            } else {
                anyhow::Error::new(err).context(format!("failed to run `{self}`"))
            }
        })?;
        debug!("`{self}` exited with {}", output.status);
        if !output.status.success() {
            bail!("`{self}` failed ({})", output.status);
        }
        String::from_utf8(output.stdout).with_context(|| format!("`{self}` printed invalid UTF-8"))
    }

    /// Runs, and returns stdout. On failure, the error is what the command
    /// wrote to stderr, without the values that Compose quotes from an env
    /// file. Use this only when nothing else that it reads can hold a secret.
    ///
    /// # Errors
    ///
    /// Fails if spawning, reading pipes, waiting, or UTF-8 decoding fails, or
    /// if the command exits non-zero.
    pub fn output_or_message(&self, dir: &Path) -> Result<String> {
        let mut command = self.command(dir);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = self.spawn(&mut command)?;
        let stdout_pipe = child.stdout.take().context("child stdout was not piped")?;
        let stderr_pipe = child.stderr.take().context("child stderr was not piped")?;
        // Drain both pipes concurrently so neither can fill up and block, then
        // reap through `self.interrupt.wait` so `State::group` is always cleared.
        let pipes = read_pipes(stdout_pipe, stderr_pipe);
        let status = self
            .interrupt
            .wait(child)
            .with_context(|| format!("failed to wait for `{self}`"))?;
        let (stdout, stderr) = pipes?;
        debug!("`{self}` exited with {status}");
        if !status.success() {
            let message = message_without_values(&stderr);
            let message = message.trim();
            if message.is_empty() {
                bail!("`{self}` failed ({status})");
            }
            bail!("{message}");
        }
        String::from_utf8(stdout).with_context(|| format!("`{self}` printed invalid UTF-8"))
    }

    fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(self.program);
        if self.own_group || self.interrupt.active() {
            command.process_group(0);
        }
        if self.interrupt.active() {
            // Deployment steps are noninteractive. Login overrides this
            // with a pipe for its token.
            command.stdin(Stdio::null());
        }
        command
            .env_remove(crate::EXPECTED_BACKUP_TARGET_ENV)
            .args(self.args.iter().map(Arg::value))
            .envs(self.envs.iter().map(|(k, v)| (k, v)))
            .current_dir(dir);
        command
    }

    fn spawn(&self, command: &mut Command) -> Result<Child> {
        debug!("running `{self}`");
        for (name, value) in &self.envs {
            trace!("  with {name}={}", holo_config::shown(name, value));
        }
        self.interrupt.spawn(command).map_err(|err| {
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|io| io.kind() == ErrorKind::NotFound)
            {
                anyhow!("`{}` not found on PATH", self.program)
            } else {
                err.context(format!("failed to run `{self}`"))
            }
        })
    }
}

fn read_pipes(
    mut stdout_pipe: impl io::Read + Send,
    mut stderr_pipe: impl io::Read + Send,
) -> Result<(Vec<u8>, Vec<u8>)> {
    std::thread::scope(|scope| {
        let err_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            stderr_pipe.read_to_end(&mut buf)?;
            io::Result::Ok(buf)
        });
        let mut stdout = Vec::new();
        let out_result = stdout_pipe.read_to_end(&mut stdout);
        let err_result = err_reader
            .join()
            .map_err(|_| anyhow!("failed to read child stderr"))?;
        out_result.context("failed to read child stdout")?;
        let stderr = err_result.context("failed to read child stderr")?;
        Ok((stdout, stderr))
    })
}

/// The indent of a command's output under its step.
const INDENT: &[u8] = b"    ";

/// Copies `input` to `output` line by line, each line indented, as soon as
/// it is complete, except the lines that `hidden` matches. A last line
/// without a newline gets one. Bytes pass through unchanged. When `output`
/// fails, the rest of `input` is still read, so the command never blocks on
/// a full pipe.
///
/// A signal that reaches `docker` while it starts the Compose plugin can
/// make it print a flag error and its usage text, which reads as if holo
/// passed a wrong flag. Once `stopping` says that holo forwarded a signal,
/// that error and every line after it are dropped. After a line that holds
/// Compose's env file error or its interpolation error, every later line is
/// dropped too.
fn copy_indented(
    mut input: impl BufRead,
    mut output: impl Write,
    hidden: fn(&[u8]) -> bool,
    stopping: impl Fn() -> bool,
) {
    let mut line = Vec::new();
    let mut writable = true;
    let mut dropping = false;
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(err) => {
                debug!("stopped reading the command's output: {err}");
                return;
            }
        }
        if !dropping && is_flag_error(&line) && stopping() {
            debug!("dropping Docker's usage text after the interrupt");
            dropping = true;
        }
        if writable && !dropping && !hidden(&line) {
            writable = write_indented(&mut output, &without_value(&line)).is_ok();
        }
        dropping |= value_can_follow(&line);
    }
}

/// Whether Compose's error in `line` can quote a value on the next lines.
/// Such an error ends Compose's output.
fn value_can_follow(line: &[u8]) -> bool {
    find(line, ENV_ERROR).is_some() || find(line, INTERPOLATION_ERROR).is_some()
}

/// The text of `output`, without the values that [`copy_indented`] hides.
fn message_without_values(output: &[u8]) -> String {
    let mut shown = Vec::new();
    for line in output.split_inclusive(|byte| *byte == b'\n') {
        shown.extend_from_slice(&without_value(line));
        if value_can_follow(line) {
            break;
        }
    }
    String::from_utf8_lossy(&shown).into_owned()
}

/// A progress line of one image layer in Compose's plain output, such as
/// `7eaa652d74a4 Downloading 1.081MB`: a 12-digit hexadecimal layer ID and
/// a status. Compose prints several per layer, so a pull of a large image
/// floods the log. The `Image … Pulled` lines and errors stay.
/// Whether a line is Docker's layer-progress noise from `docker compose pull`.
#[must_use]
pub fn is_layer_progress(line: &[u8]) -> bool {
    let line = line.trim_ascii_start();
    line.len() > 13
        && line[..12]
            .iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        && line[12] == b' '
}

/// How Compose's error for an env file it cannot load starts.
const ENV_ERROR: &[u8] = b"failed to read ";

/// How Compose's error for a value with a broken `${…}` starts. The lines
/// after it hold the whole value.
const INTERPOLATION_ERROR: &[u8] = b"invalid interpolation format for ";

/// A line of Compose's output without the value that an env file error or
/// an interpolation error can quote.
fn without_value(line: &[u8]) -> Cow<'_, [u8]> {
    if find(line, INTERPOLATION_ERROR).is_none() {
        return without_env_value(line);
    }
    let mut shown = line.trim_ascii_end().to_vec();
    shown.extend_from_slice(
        b" (holo hides the rest: it can quote the value; write $$ for a literal $)",
    );
    Cow::Owned(shown)
}

/// Compose's error for a malformed env file, such as `failed to read
/// /srv/app/.env: line 2: unterminated quoted value <value>`, can quote a
/// value of that file. Such a line keeps the file and the line number, and
/// holo hides the rest. If no `: ` separates the path from the error detail,
/// holo fails closed and hides everything after `failed to read `. Other
/// lines stay as they are.
fn without_env_value(line: &[u8]) -> Cow<'_, [u8]> {
    let Some(path) = find(line, ENV_ERROR).map(|start| start + ENV_ERROR.len()) else {
        return Cow::Borrowed(line);
    };
    let mut shown = match find(&line[path..], b": ").map(|colon| path + colon) {
        Some(mut end) => {
            if let Some(number) = line[end + 2..].strip_prefix(b"line ") {
                let digits = number
                    .iter()
                    .take_while(|byte| byte.is_ascii_digit())
                    .count();
                if digits > 0 {
                    end += 2 + b"line ".len() + digits;
                }
            }
            line[..end].to_vec()
        }
        None => line[..path].trim_ascii_end().to_vec(),
    };
    shown.extend_from_slice(b" (holo hides the rest: it can quote a value)");
    Cow::Owned(shown)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The first line of the Docker CLI's error for an unknown flag.
fn is_flag_error(line: &[u8]) -> bool {
    line.starts_with(b"unknown shorthand flag: ") || line.starts_with(b"unknown flag: ")
}

/// Writes one indented line with a single write, so no other line of
/// holo's lands inside it.
fn write_indented(output: &mut impl Write, line: &[u8]) -> io::Result<()> {
    let mut indented = Vec::with_capacity(INDENT.len() + line.len() + 1);
    indented.extend_from_slice(INDENT);
    indented.extend_from_slice(line);
    if !line.ends_with(b"\n") {
        indented.push(b'\n');
    }
    output.write_all(&indented)?;
    output.flush()
}

impl fmt::Display for Cmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.program)?;
        for arg in &self.args {
            match arg {
                Arg::Secret(value) => write!(f, " {}", holo_config::mask(value))?,
                Arg::Plain(value) => write!(f, " {}", value.to_string_lossy())?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tempfile::TempDir;

    fn indented(input: &[u8]) -> Vec<u8> {
        copy(input, false)
    }

    fn copy(input: &[u8], stopping: bool) -> Vec<u8> {
        let mut out = Vec::new();
        copy_indented(input, &mut out, |_| false, || stopping);
        out
    }

    const USAGE: &[u8] = b"Image busybox:1.36 Interrupted\n\
        unknown shorthand flag: 'f' in -f\n\
        \n\
        Usage:  docker [OPTIONS] COMMAND [ARG...]\n\
        \n\
        Run 'docker --help' for more information\n";

    #[test]
    fn output_or_message_reads_both_streams_and_fails_with_stderr() {
        let dir = TempDir::new().unwrap();
        // Each stream is larger than a pipe's buffer.
        let fill = "head -c 200000 /dev/zero | tr '\\0' x";
        let script = format!("{fill} >&2; {fill}; exit \"$1\"");
        let run = |status: &str| {
            Cmd::new("sh", ["-c", script.as_str(), "sh", status]).output_or_message(dir.path())
        };
        assert_eq!(run("0").unwrap().len(), 200_000);
        assert_eq!(run("1").unwrap_err().to_string().len(), 200_000);
        let silent = Cmd::new("sh", ["-c", "exit 3"]).output_or_message(dir.path());
        assert!(silent.unwrap_err().to_string().contains("exit status: 3"));
    }

    #[test]
    fn output_or_message_hides_a_value_of_an_env_file() {
        let dir = TempDir::new().unwrap();
        let script = "echo 'a warning' >&2
            printf 'failed to read /srv/.env: line 2: unterminated quoted value \"s3cret\\ns3cret\\n' >&2
            exit 1";
        let err = Cmd::new("sh", ["-c", script]).output_or_message(dir.path());
        assert_eq!(
            err.unwrap_err().to_string(),
            "a warning\nfailed to read /srv/.env: line 2 (holo hides the rest: it can quote a value)"
        );
    }

    #[test]
    fn interpolation_errors_keep_the_field_but_not_the_value() {
        let hint = " (holo hides the rest: it can quote the value; write $$ for a literal $)";
        for value in ["s3cret-${", "line1\nline2 ${s3cret"] {
            let input = format!(
                "Container web Created\n\
                 invalid interpolation format for services.web.environment.TOKEN.\n\
                 You may need to escape any $ with another $.\n{value}\n"
            );
            let out = String::from_utf8(indented(input.as_bytes())).unwrap();
            assert_eq!(
                out,
                format!(
                    "    Container web Created\n    \
                     invalid interpolation format for services.web.environment.TOKEN.{hint}\n"
                )
            );
        }
    }

    #[test]
    fn env_file_errors_keep_the_file_and_line_but_not_the_value() {
        for (input, shown) in [
            (
                "failed to read /srv/app/.env: line 2: unterminated quoted value \"s3cret\n",
                "    failed to read /srv/app/.env: line 2 (holo hides the rest: it can quote a value)\n",
            ),
            (
                "failed to read /srv/app/.env: line 4: unexpected character \"=\" in variable name \"A B=s3cret\"\n",
                "    failed to read /srv/app/.env: line 4 (holo hides the rest: it can quote a value)\n",
            ),
            (
                "failed to read /srv/app/web/app.env: Invalid template: \"s3cret${\"\n",
                "    failed to read /srv/app/web/app.env (holo hides the rest: it can quote a value)\n",
            ),
            (
                "Container app-web-1 Started\n",
                "    Container app-web-1 Started\n",
            ),
        ] {
            assert_eq!(
                String::from_utf8(indented(input.as_bytes())).unwrap(),
                shown
            );
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_compose_env_errors_hide_the_entire_multiline_value(
            file in "[a-z]{1,16}", line in 1u32..=u32::MAX, secret in "(?s).{1,64}",
        ) {
            let location = format!("failed to read /srv/{file}/.env: line {line}");
            let diagnostic = format!("{location}: unterminated quoted value {secret}\nmore\n");
            assert_eq!(
                message_without_values(diagnostic.as_bytes()),
                format!("{location} (holo hides the rest: it can quote a value)"),
            );
        }
    }

    #[test]
    fn lines_after_an_env_file_error_are_dropped() {
        let input = b"failed to read /srv/app/web/app.env: required variable KEY is missing a value: first\n\
            second line of the value\n";
        assert_eq!(
            indented(input),
            b"    failed to read /srv/app/web/app.env (holo hides the rest: it can quote a value)\n"
        );
        let mid_line = b"Error: failed to read /srv/app/.env: line 2: unterminated \"secret\n\
            secret-line-2\n";
        assert_eq!(
            indented(mid_line),
            b"    Error: failed to read /srv/app/.env: line 2 (holo hides the rest: it can quote a value)\n"
        );
        let no_colon = b"failed to read /srv/app/.env secret-value\nsecond-secret\n";
        assert_eq!(
            indented(no_colon),
            b"    failed to read (holo hides the rest: it can quote a value)\n"
        );
        let prefixed_no_colon =
            b"Error: failed to read /srv/app/.env secret-value\nsecond-secret\n";
        assert_eq!(
            indented(prefixed_no_colon),
            b"    Error: failed to read (holo hides the rest: it can quote a value)\n"
        );
    }

    #[test]
    fn typed_secret_args_mask_in_display_but_pass_raw_value_to_process() {
        let dir = TempDir::new().unwrap();
        let cmd = Cmd::new("sh", ["-c", "printf '%s' \"$1\"", "sh"])
            .secret_arg("top-secret-arg")
            .arg("ignored");
        let shown = cmd.to_string();
        assert!(!shown.contains("top-secret-arg"), "{shown}");
        assert!(shown.contains("ignored"), "{shown}");
        let output = cmd.output(dir.path()).unwrap();
        assert_eq!(output, "top-secret-arg");
    }

    #[test]
    fn drops_the_usage_text_once_holo_forwarded_a_signal() {
        assert_eq!(copy(USAGE, true), b"    Image busybox:1.36 Interrupted\n");
    }

    #[test]
    fn keeps_a_flag_error_without_a_signal() {
        let out = String::from_utf8(copy(USAGE, false)).unwrap();
        assert!(
            out.contains("    unknown shorthand flag: 'f' in -f\n"),
            "{out}"
        );
        assert!(
            out.ends_with("    Run 'docker --help' for more information\n"),
            "{out}"
        );
    }

    #[test]
    fn keeps_output_after_a_signal_without_a_flag_error() {
        assert_eq!(
            copy(b"Container a Stopping\nContainer a Stopped\n", true),
            b"    Container a Stopping\n    Container a Stopped\n"
        );
    }

    #[test]
    fn hides_layer_progress_and_keeps_image_lines() {
        let pull = [
            " Image example/app:1 Pulling",
            " 1e6e7ca511b9 Already exists 0B",
            " 7eaa652d74a4 Downloading 48.55kB",
            " 7eaa652d74a4 Pull complete 0B",
            " Image example/app:1 Pulled",
            "Error response from daemon: manifest unknown",
        ]
        .join("\n");
        let mut out = Vec::new();
        copy_indented(pull.as_bytes(), &mut out, is_layer_progress, || false);
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "     Image example/app:1 Pulling\n     Image example/app:1 Pulled\n    \
             Error response from daemon: manifest unknown\n"
        );
    }

    #[test]
    fn layer_progress_needs_a_layer_id_and_a_status() {
        assert!(is_layer_progress(b"5a02ea32f356 Waiting 0B\n"));
        assert!(!is_layer_progress(b"5a02ea32f356\n"));
        assert!(!is_layer_progress(b"5A02EA32F356 Waiting\n"));
        assert!(!is_layer_progress(b"Container 5a02ea32f356 Started\n"));
        assert!(!is_layer_progress(b"5a02ea32f3561 Waiting\n"));
    }

    #[test]
    fn indents_each_line() {
        assert_eq!(indented(b"a\nb\n"), b"    a\n    b\n");
        assert_eq!(indented(b""), b"");
    }

    #[test]
    fn ends_a_last_line_without_a_newline() {
        assert_eq!(indented(b"a\nb"), b"    a\n    b\n");
    }

    #[test]
    fn keeps_bytes_that_are_not_utf8() {
        assert_eq!(indented(b"\xff\xfe\n"), b"    \xff\xfe\n");
    }

    struct Failing;

    impl Write for Failing {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::from(ErrorKind::BrokenPipe))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_failing_output_still_drains_the_input() {
        let mut input = Cursor::new(b"a\nb\nc\n".to_vec());
        copy_indented(&mut input, Failing, |_| false, || false);
        assert_eq!(input.position(), 6);
    }

    fn run_sh(script: &str, stdin: Option<&str>) -> (Result<()>, String) {
        let tmp = TempDir::new().unwrap();
        let mut cmd = Cmd::new("sh", ["-c", script]);
        if let Some(input) = stdin {
            cmd = cmd.stdin(input.to_owned());
        }
        let mut out = Vec::new();
        let result = cmd.run_to(tmp.path(), &mut out);
        (result, String::from_utf8(out).unwrap())
    }

    #[test]
    fn run_keeps_the_order_of_stdout_and_stderr() {
        let (result, out) = run_sh("echo one; echo two >&2; echo three", None);
        result.unwrap();
        assert_eq!(out, "    one\n    two\n    three\n");
    }

    #[test]
    fn run_passes_stdin_and_reports_a_failure() {
        let (result, out) = run_sh("timeout 2 cat && { echo eof; exit 3; }", Some("token\n"));
        assert_eq!(out, "    token\n    eof\n");
        let err = result.unwrap_err();
        assert!(format!("{err:#}").contains("failed"), "{err:#}");
    }

    #[test]
    fn layer_progress_and_env_error_enforce_exact_boundaries() {
        // Exactly 13 bytes (12 hex + space, no status text) must not match.
        assert!(!is_layer_progress(b"5a02ea32f356 "));
        assert!(is_layer_progress(b"5a02ea32f356 x"));

        // `": line "` without digits must not append an empty line suffix.
        assert_eq!(
            indented(b"failed to read /srv/app/.env: line : secret\n"),
            b"    failed to read /srv/app/.env (holo hides the rest: it can quote a value)\n"
        );
    }

    #[test]
    fn runner_docker_run_and_spawn_distinguish_missing_vs_other_errors() {
        let tmp = TempDir::new().unwrap();
        std::os::unix::fs::symlink("/bin/sh", tmp.path().join("docker")).unwrap();
        let envs = [("PATH".to_owned(), tmp.path().to_string_lossy().into_owned())];
        let noop = Interrupt::noop();
        let runner = Runner::new(tmp.path(), &envs, &noop);
        runner.docker_run(&["-c", "true"]).unwrap();
        assert!(runner.docker_run(&["-c", "exit 1"]).is_err());

        let missing = Cmd::new("holo-missing-bin-xyz", ["a"])
            .output(tmp.path())
            .unwrap_err();
        assert!(
            missing.to_string().contains("not found on PATH"),
            "{missing:#}"
        );

        let not_a_dir = tmp.path().join("not-a-dir");
        std::fs::write(&not_a_dir, "").unwrap();
        let bad_dir = Cmd::new("sh", ["-c", "true"])
            .output(&not_a_dir)
            .unwrap_err();
        assert!(
            bad_dir.to_string().contains("failed to run")
                && !bad_dir.to_string().contains("not found on PATH"),
            "{bad_dir:#}"
        );
    }

    #[test]
    fn output_cancellable_and_own_group_enforce_process_groups_and_errors() {
        let tmp = TempDir::new().unwrap();
        let active_cancel = CancelHandle::new();
        let out = Cmd::new("sh", ["-c", "printf ok"])
            .output_cancellable(tmp.path(), &active_cancel)
            .unwrap();
        assert_eq!(out, "ok");

        let failed = Cmd::new("sh", ["-c", "exit 2"])
            .output_cancellable(tmp.path(), &active_cancel)
            .unwrap_err();
        assert!(failed.to_string().contains("failed"), "{failed:#}");

        let missing = Cmd::new("holo-missing-bin-xyz", ["a"])
            .output_cancellable(tmp.path(), &active_cancel)
            .unwrap_err();
        assert!(
            missing.to_string().contains("not found on PATH"),
            "{missing:#}"
        );

        let cancelled = CancelHandle::new();
        cancelled.cancel();
        let interrupted = Cmd::new("sh", ["-c", "true"])
            .output_cancellable(tmp.path(), &cancelled)
            .unwrap_err();
        assert!(
            interrupted.to_string().contains("failed to run")
                && !interrupted.to_string().contains("not found on PATH"),
            "{interrupted:#}"
        );

        let check_pgid = |cmd: Cmd| {
            let stat = cmd.output(tmp.path()).unwrap();
            let pid = stat.split_whitespace().next().unwrap();
            let (_, rest) = stat.rsplit_once(") ").unwrap();
            let group_id = rest.split_whitespace().nth(2).unwrap();
            assert_eq!(
                pid, group_id,
                "child must lead its own process group: {stat}"
            );
        };
        check_pgid(Cmd::new("sh", ["-c", "exec cat /proc/self/stat"]).own_group(true));
        let active_interrupt = crate::interrupt::test_active();
        check_pgid(Cmd::new("sh", ["-c", "exec cat /proc/self/stat"]).interrupt(&active_interrupt));
    }
}

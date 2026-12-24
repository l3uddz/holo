use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Read as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus, Stdio};

use anyhow::{Context as _, Result, bail};
use holo_log::{Progress, Total, detail};
use holo_sys::process::CancelHandle;
use serde_json::Value;
use tracing::debug;

use crate::manifest::check_host_name;
use crate::signals::{Interrupt, Stop, Ticket};

pub(crate) const FILTERS: &[&str] = &[
    "RCLONE_INCLUDE",
    "RCLONE_INCLUDE_FROM",
    "RCLONE_EXCLUDE",
    "RCLONE_EXCLUDE_FROM",
    "RCLONE_EXCLUDE_IF_PRESENT",
    "RCLONE_FILTER",
    "RCLONE_FILTER_FROM",
    "RCLONE_FILES_FROM",
    "RCLONE_FILES_FROM_RAW",
    "RCLONE_FILES_FROM0",
    "RCLONE_IGNORE_CASE",
    "RCLONE_METADATA_INCLUDE",
    "RCLONE_METADATA_INCLUDE_FROM",
    "RCLONE_METADATA_EXCLUDE",
    "RCLONE_METADATA_EXCLUDE_FROM",
    "RCLONE_METADATA_FILTER",
    "RCLONE_METADATA_FILTER_FROM",
    "RCLONE_MIN_SIZE",
    "RCLONE_MAX_SIZE",
    "RCLONE_MIN_AGE",
    "RCLONE_MAX_AGE",
    "RCLONE_MAX_DEPTH",
    "RCLONE_IGNORE_EXISTING",
    "RCLONE_UPDATE",
    "RCLONE_IGNORE_SIZE",
    "RCLONE_IGNORE_CHECKSUM",
    "RCLONE_SIZE_ONLY",
    "RCLONE_MAX_TRANSFER",
    "RCLONE_DRY_RUN",
    "RCLONE_HASH_FILTER",
    "RCLONE_COMPARE_DEST",
    "RCLONE_COPY_DEST",
    "RCLONE_LOG_FILE",
    "RCLONE_SYSLOG",
    "RCLONE_IGNORE_ERRORS",
    "RCLONE_BACKUP_DIR",
    "RCLONE_SUFFIX",
    "RCLONE_SUFFIX_KEEP_EXTENSION",
    "RCLONE_IMMUTABLE",
    "RCLONE_MAX_DELETE",
    "RCLONE_MAX_DELETE_SIZE",
    "RCLONE_NO_CHECK_DEST",
];

pub(crate) fn host_path(remote: &str, host: &str) -> Result<String> {
    check_host_name(host)?;
    let separator = if remote.ends_with([':', '/']) {
        ""
    } else {
        "/"
    };
    Ok(format!("{remote}{separator}{host}"))
}

/// Applies holo's sanitized `rclone` environment (removing disruptive
/// filter/logging/backup-dir variables and adding Drive upload defaults) to
/// `command` (either `rclone` itself or `restic`, which spawns `rclone`).
pub(crate) fn apply_env(command: &mut Command, chunk_size: Option<&str>) {
    for name in FILTERS {
        command.env_remove(name);
    }
    if let Some(value) = drive_upload_limit(std::env::var_os(DRIVE_UPLOAD_LIMIT).as_deref()) {
        command.env(DRIVE_UPLOAD_LIMIT, value);
    }
    if let Some(size) = chunk_size {
        command.env(DRIVE_CHUNK_SIZE, size);
    }
}

fn command(program: impl AsRef<OsStr>, operation: &str, level: &str) -> Command {
    let mut command = Command::new(program);
    command
        .arg(operation)
        .args(["--log-level", level, "--use-json-log"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    apply_env(&mut command, None);
    command
}

/// Makes Google Drive fail at once when it reaches its daily upload limit,
/// instead of retrying for hours. Other backends ignore it.
const DRIVE_UPLOAD_LIMIT: &str = "RCLONE_DRIVE_STOP_ON_UPLOAD_LIMIT";

/// The value holo sets, or `None` to keep the user's own setting.
fn drive_upload_limit(current: Option<&OsStr>) -> Option<&'static str> {
    current.is_none().then_some("true")
}

/// The size of the chunks that rclone sends to Google Drive one by one,
/// waiting for a reply after each. Other backends ignore it.
const DRIVE_CHUNK_SIZE: &str = "RCLONE_DRIVE_CHUNK_SIZE";

/// The chunk size holo sets for an upload, because rclone's default of
/// 8 MiB makes large archives slow. It is `None` to keep the user's own
/// size: the variable wins over `rclone.conf`, so holo must not set it when
/// a Drive remote there has a size.
pub(crate) fn drive_chunk_size(interrupt: &Interrupt) -> Result<Option<&'static str>> {
    if std::env::var_os(DRIVE_CHUNK_SIZE).is_some() {
        return Ok(None);
    }
    match run(interrupt, "config", ["redacted"]) {
        Ok(config) => Ok((!sets_drive_chunk_size(&config)).then_some("128M")),
        Err(err) => {
            interrupt.check()?;
            debug!("cannot read the rclone configuration: {err:#}");
            Ok(None)
        }
    }
}

/// Whether a Google Drive remote in `config`, the text of an `rclone.conf`,
/// sets `chunk_size`.
fn sets_drive_chunk_size(config: &str) -> bool {
    config.split("\n[").any(|section| {
        let value = |key: &str| {
            section.lines().find_map(|line| {
                let (name, value) = line.split_once('=')?;
                (name.trim() == key).then_some(value.trim())
            })
        };
        value("type") == Some("drive") && value("chunk_size").is_some_and(|size| !size.is_empty())
    })
}

pub(crate) fn run(
    interrupt: &Interrupt,
    operation: &str,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<String> {
    read_stdout(
        operation,
        output(Some(interrupt), None, operation, args, None)?,
    )
}

/// Runs `rclone check` or `cryptcheck` like [`run`], and returns whether
/// it passed although it could not compare the hash of some files, so it
/// compared only their sizes.
pub(crate) fn check(
    interrupt: &Interrupt,
    operation: &str,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<bool> {
    let output = output(Some(interrupt), None, operation, args, None)?;
    let unchecked = output.diagnostics.unchecked_hashes;
    read_stdout(operation, output)?;
    Ok(unchecked)
}

/// How [`copy`] runs.
pub(crate) struct Transfer<'a> {
    pub progress: &'a Progress,
    pub stop: Option<&'a Stop>,
    pub drive_chunk_size: Option<&'static str>,
}

pub(crate) fn copy(
    interrupt: &Interrupt,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    transfer: &Transfer<'_>,
) -> Result<()> {
    read_stdout(
        "copy",
        output(Some(interrupt), None, "copy", args, Some(transfer))?,
    )?;
    Ok(())
}

pub(crate) fn lsjson(interrupt: Option<&Interrupt>, args: &[&str]) -> Result<Option<String>> {
    lsjson_with(interrupt, None, args)
}

pub(crate) fn lsjson_cancellable(
    cancel: Option<&CancelHandle>,
    args: &[&str],
) -> Result<Option<String>> {
    lsjson_with(None, cancel, args)
}

fn lsjson_with(
    interrupt: Option<&Interrupt>,
    cancel: Option<&CancelHandle>,
    args: &[&str],
) -> Result<Option<String>> {
    let output = output(interrupt, cancel, "lsjson", args, None)?;
    if output.status.code() == Some(3) {
        return Ok(None);
    }
    read_stdout("lsjson", output).map(Some)
}

fn output(
    interrupt: Option<&Interrupt>,
    cancel: Option<&CancelHandle>,
    operation: &str,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    transfer: Option<&Transfer<'_>>,
) -> Result<Output> {
    let verbose = interrupt.is_some() && tracing::enabled!(tracing::Level::DEBUG);
    let level = if verbose { "INFO" } else { "NOTICE" };
    let mut command = command("rclone", operation, level);
    if let Some(transfer) = transfer {
        command.args(["--stats", "1s", "--stats-log-level", "NOTICE"]);
        if let Some(size) = transfer.drive_chunk_size {
            command.env(DRIVE_CHUNK_SIZE, size);
        }
    }
    command.args(args);
    let Some(interrupt) = interrupt else {
        return quiet_output(&mut command, cancel);
    };
    let stop = transfer.and_then(|transfer| transfer.stop);
    let (child, ticket) = interrupt.spawn_rclone(&mut command, stop)?;
    let progress = transfer.map(|transfer| transfer.progress);
    let output = collect(child, ticket, progress, verbose)?;
    interrupt.check()?;
    Ok(output)
}

struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
    diagnostics: Diagnostics,
    verbose: bool,
}

fn quiet_output(command: &mut Command, cancel: Option<&CancelHandle>) -> Result<Output> {
    let captured = match cancel {
        Some(cancel) => cancel.output(command).context("run rclone")?,
        None => command.output().context("run rclone")?,
    };
    Ok(Output {
        status: captured.status,
        stdout: captured.stdout,
        diagnostics: read_diagnostics(captured.stderr.as_slice(), None, |_| {})?,
        verbose: false,
    })
}

fn read_stdout(operation: &str, output: Output) -> Result<String> {
    let status = output.status;
    if !status.success() {
        let more = if output.diagnostics.more_errors && !output.verbose {
            "; run with -v to see every rclone message"
        } else {
            ""
        };
        if let Some(message) = output.diagnostics.first_error.or(output.diagnostics.last) {
            bail!("rclone {operation} failed ({status}): {message}{more}");
        }
        bail!("rclone {operation} failed ({status})");
    }
    String::from_utf8(output.stdout)
        .with_context(|| format!("rclone {operation} gave invalid UTF-8"))
}

fn collect(
    mut child: Child,
    ticket: Ticket<'_>,
    progress: Option<&Progress>,
    verbose: bool,
) -> Result<Output> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let show_message = |message: &str| {
        if verbose {
            detail!("{message}");
        }
    };
    let captured = std::thread::scope(|scope| {
        let capture = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout
                .context("rclone stdout is missing")?
                .read_to_end(&mut bytes)?;
            Ok::<_, anyhow::Error>(bytes)
        });
        let diagnostics = stderr
            .context("rclone stderr is missing")
            .and_then(|stderr| {
                read_diagnostics(BufReader::new(stderr), progress, show_message)
                    .context("read rclone stderr")
            });
        let stdout = capture
            .join()
            .map_err(|_| anyhow::anyhow!("rclone stdout reader failed"))??;
        Ok::<_, anyhow::Error>((stdout, diagnostics?))
    });
    let status = ticket.wait(child)?;
    let (stdout, diagnostics) = captured?;
    Ok(Output {
        status,
        stdout,
        diagnostics,
        verbose,
    })
}

#[derive(Default)]
struct Diagnostics {
    last: Option<String>,
    // rclone logs follow-on errors after the cause, such as a failed
    // chtimes after a failed mkdir, so the first error names the cause.
    first_error: Option<String>,
    // The file and the reason of the first error, to tell a follow-on
    // error from an error on another file.
    first_cause: Option<(String, String)>,
    more_errors: bool,
    /// A check logged that it could not compare some hashes.
    unchecked_hashes: bool,
}

impl Diagnostics {
    fn record_error(&mut self, object: &str, reason: &str, shown: &str) {
        match &self.first_cause {
            None => {
                self.first_cause = Some((object.to_owned(), reason.to_owned()));
                self.first_error = Some(shown.to_owned());
            }
            Some((first_object, first_reason)) => {
                self.more_errors |=
                    object != first_object || !reason.contains(first_reason.as_str());
            }
        }
    }

    fn message(&mut self, line: &[u8], progress: Option<&Progress>) -> Option<String> {
        if let Ok(log) = serde_json::from_slice::<Value>(line) {
            if log["stats"].is_object() {
                if let Some(progress) = progress {
                    record_stats(&log["stats"], progress);
                }
                return None;
            }
            if let (Some(level), Some(reason)) = (log["level"].as_str(), log["msg"].as_str()) {
                if level != "error" {
                    return Some(reason.to_owned());
                }
                // An error names its file in `object`, as rclone's text log
                // does before the colon. Other levels put the whole remote
                // there, so only errors show it.
                let object = log["object"].as_str().unwrap_or_default();
                let shown = if object.is_empty() {
                    reason.to_owned()
                } else {
                    format!("{object}: {reason}")
                };
                self.record_error(object, reason, &shown);
                return Some(shown);
            }
        }
        Some(String::from_utf8_lossy(line).into_owned())
    }
}

fn record_stats(stats: &Value, progress: &Progress) {
    let total = stats["totalBytes"]
        .as_u64()
        .filter(|&bytes| bytes > 0)
        .map_or(Total::Unknown, Total::Exact);
    progress.set_total(total);
    if let Some(bytes) = stats["bytes"].as_u64() {
        progress.set(bytes);
    }
}

fn read_diagnostics(
    stderr: impl BufRead,
    progress: Option<&Progress>,
    mut show_message: impl FnMut(&str),
) -> io::Result<Diagnostics> {
    let mut diagnostics = Diagnostics::default();
    for line in stderr.split(b'\n') {
        let line = line?;
        let line = line.strip_suffix(b"\r").unwrap_or(&line);
        if !line.is_empty()
            && let Some(message) = diagnostics.message(line, progress)
        {
            diagnostics.unchecked_hashes |= message.ends_with("hashes could not be checked");
            show_message(&message);
            diagnostics.last = Some(message);
        }
    }
    Ok(diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn remote_host_joins_to_root_or_subfolder() {
        for (value, path) in [
            ("name:", "name:host"),
            ("name:path", "name:path/host"),
            ("name:path/", "name:path/host"),
        ] {
            assert_eq!(host_path(value, "host").unwrap(), path);
        }
    }

    #[test]
    fn remote_host_must_be_a_single_path_component() {
        for host in ["", ".", "..", "/host", "old/host", "host/"] {
            assert!(
                host_path("name:", host)
                    .unwrap_err()
                    .to_string()
                    .contains("Set the hostname preference"),
                "{host:?}"
            );
        }
    }

    #[test]
    fn rclone_removes_file_filters_and_inherits_backend_settings() {
        let command = command("rclone", "copy", "NOTICE");
        let removed: std::collections::BTreeSet<_> = command
            .get_envs()
            .filter_map(|(name, value)| value.is_none().then_some(name.to_str().unwrap()))
            .collect();
        assert_eq!(removed, FILTERS.iter().copied().collect());
        for variable in [
            "RCLONE_MAX_SIZE",
            "RCLONE_EXCLUDE",
            "RCLONE_HASH_FILTER",
            "RCLONE_COMPARE_DEST",
            "RCLONE_METADATA_FILTER",
            "RCLONE_FILES_FROM0",
            "RCLONE_UPDATE",
            "RCLONE_LOG_FILE",
            "RCLONE_SYSLOG",
            "RCLONE_IGNORE_ERRORS",
            "RCLONE_BACKUP_DIR",
            "RCLONE_SUFFIX",
            "RCLONE_SUFFIX_KEEP_EXTENSION",
            "RCLONE_IMMUTABLE",
            "RCLONE_MAX_DELETE",
            "RCLONE_MAX_DELETE_SIZE",
            "RCLONE_NO_CHECK_DEST",
        ] {
            assert!(removed.contains(variable));
        }
        assert!(!removed.contains("RCLONE_CONFIG"));
    }

    #[test]
    fn drive_upload_limit_is_on_unless_the_user_set_it() {
        assert_eq!(drive_upload_limit(None), Some("true"));
        assert_eq!(drive_upload_limit(Some(OsStr::new("false"))), None);
        assert_eq!(drive_upload_limit(Some(OsStr::new("true"))), None);
    }

    #[test]
    fn only_a_chunk_size_of_a_drive_remote_counts_as_the_users_own() {
        let drive = "[a]\ntype = drive\ntoken = XXX\n\n";
        let s3 = "[b]\ntype = s3\nchunk_size = 16M\n";
        for (config, sets) in [
            (String::new(), false),
            (format!("{drive}{s3}"), false),
            (format!("{s3}\n{drive}"), false),
            // rclone ignores an empty value.
            ("[c]\ntype = drive\nchunk_size = \n".to_owned(), false),
            (format!("{s3}\n[c]\nchunk_size = 32M\ntype = drive\n"), true),
            (format!("[c]\ntype = drive\nchunk_size = 32M\n\n{s3}"), true),
        ] {
            assert_eq!(sets_drive_chunk_size(&config), sets, "{config}");
        }
    }

    #[test]
    fn a_check_notes_hashes_it_could_not_compare() {
        let unchecked = br#"{"level":"notice","msg":"2 hashes could not be checked"}
{"level":"notice","msg":"2 matching files"}
"#;
        let diagnostics = read_diagnostics(unchecked.as_slice(), None, |_| {}).unwrap();
        assert!(diagnostics.unchecked_hashes);
        let matching = br#"{"level":"notice","msg":"2 matching files"}
"#;
        let diagnostics = read_diagnostics(matching.as_slice(), None, |_| {}).unwrap();
        assert!(!diagnostics.unchecked_hashes);
    }

    #[test]
    fn errors_name_their_file_and_errors_on_other_files_count_as_more() {
        let stderr = br#"{"level":"error","msg":"md5 differ","object":"apps/alpha.tar.zst"}
{"level":"error","msg":"md5 differ","object":"holo.tar.zst"}
"#;
        let diagnostics = read_diagnostics(stderr.as_slice(), None, |_| {}).unwrap();
        assert_eq!(
            diagnostics.first_error.as_deref(),
            Some("apps/alpha.tar.zst: md5 differ")
        );
        assert!(diagnostics.more_errors);

        let follow_on = br#"{"level":"error","msg":"mkdir failed","object":"apps"}
{"level":"error","msg":"chtimes failed: mkdir failed","object":"apps"}
"#;
        let diagnostics = read_diagnostics(follow_on.as_slice(), None, |_| {}).unwrap();
        assert!(!diagnostics.more_errors);
    }

    #[test]
    fn quiet_list_prefers_the_first_error_but_can_fall_back_to_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("rclone");
        std::fs::write(
            &script,
            r#"#!/bin/sh
if [ "$1 $2 $3 $4" != 'lsjson --log-level NOTICE --use-json-log' ]; then exit 1; fi
if [ "$5" = errors ]; then
    printf '%s\n' '{"level":"error","msg":"first error"}' \
        '{"level":"error","msg":"last error"}' >&2
fi
printf '%s\n' '{"level":"notice","msg":"later notice"}' 'plain diagnostic' >&2
exit 7
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let first = "first error; run with -v to see every rclone message";
        for (logs, last) in [("errors", first), ("notice", "plain diagnostic")] {
            let mut command = command(&script, "lsjson", "NOTICE");
            let error = read_stdout("lsjson", quiet_output(command.arg(logs), None).unwrap())
                .unwrap_err()
                .to_string();
            assert_eq!(
                error,
                format!("rclone lsjson failed (exit status: 7): {last}")
            );
        }
    }
}

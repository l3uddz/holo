//! `rclone` environment sanitization, host-path construction, and Drive
//! chunk-size probing (`rclone config redacted`).

use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Read as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Command, ExitStatus, Stdio};

use anyhow::{Context as _, Result, bail};
use holo_config::Config;
use holo_log::detail;
use serde_json::Value;
use tracing::debug;

use crate::manifest::check_host_name;
use crate::restic;
use crate::signals::{Interrupt, Ticket};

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
    "RCLONE_LOG_FILE_COMPRESS",
    "RCLONE_LOG_FILE_MAX_AGE",
    "RCLONE_LOG_FILE_MAX_BACKUPS",
    "RCLONE_LOG_FILE_MAX_SIZE",
    "RCLONE_LOG_FORMAT",
    "RCLONE_LOG_LEVEL",
    "RCLONE_LOG_SYSTEMD",
    "RCLONE_USE_JSON_LOG",
    "RCLONE_VERBOSE",
    "RCLONE_DUMP",
    "RCLONE_DUMP_BODIES",
    "RCLONE_DUMP_HEADERS",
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
    command.env_remove(crate::repo::EXPECTED_TARGET_ENV);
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

const DRIVE_UPLOAD_LIMIT: &str = "RCLONE_DRIVE_STOP_ON_UPLOAD_LIMIT";

fn drive_upload_limit(current: Option<&OsStr>) -> Option<&'static str> {
    current.is_none().then_some("true")
}

const DRIVE_CHUNK_SIZE: &str = "RCLONE_DRIVE_CHUNK_SIZE";

/// The chunk size holo sets for a remote write unless already configured in
/// the environment or in `rclone config redacted`.
pub(crate) fn drive_chunk_size(
    config: &Config,
    interrupt: &Interrupt,
) -> Result<Option<&'static str>> {
    if std::env::var_os(DRIVE_CHUNK_SIZE).is_some() {
        return Ok(None);
    }
    let password = restic::resolve_password(config).unwrap_or_default();
    let mask = |line: &str| restic::sanitize(config, None, &password, line);
    match run(interrupt, "config", ["redacted"], &mask) {
        Ok(rclone_cfg) => Ok((!sets_drive_chunk_size(&rclone_cfg)).then_some("128M")),
        Err(err) => {
            interrupt.check()?;
            debug!(
                "cannot read the rclone configuration: {}",
                mask(&format!("{err:#}"))
            );
            Ok(None)
        }
    }
}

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

fn run(
    interrupt: &Interrupt,
    operation: &str,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    mask: &(impl Fn(&str) -> String + Sync),
) -> Result<String> {
    let verbose = tracing::enabled!(tracing::Level::DEBUG);
    let level = if verbose { "INFO" } else { "NOTICE" };
    let mut cmd = command("rclone", operation, level);
    cmd.args(args);
    let (child, ticket) = interrupt.spawn_rclone(&mut cmd)?;
    let out = collect(child, ticket, verbose, mask)?;
    interrupt.check()?;
    read_stdout(operation, out)
}

struct Output {
    status: ExitStatus,
    stdout: Vec<u8>,
    diagnostics: Diagnostics,
    verbose: bool,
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
    verbose: bool,
    mask: &(impl Fn(&str) -> String + Sync),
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
                read_diagnostics(BufReader::new(stderr), mask, show_message)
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
    first_error: Option<String>,
    first_cause: Option<(String, String)>,
    more_errors: bool,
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

    fn message(&mut self, line: &[u8]) -> String {
        if let Ok(log) = serde_json::from_slice::<Value>(line)
            && let (Some(level), Some(reason)) = (log["level"].as_str(), log["msg"].as_str())
        {
            if level != "error" {
                return reason.to_owned();
            }
            let object = log["object"].as_str().unwrap_or_default();
            let shown = if object.is_empty() {
                reason.to_owned()
            } else {
                format!("{object}: {reason}")
            };
            self.record_error(object, reason, &shown);
            return shown;
        }
        String::from_utf8_lossy(line).into_owned()
    }
}

fn read_diagnostics(
    stderr: impl BufRead,
    mask: &(impl Fn(&str) -> String + Sync),
    mut show_message: impl FnMut(&str),
) -> io::Result<Diagnostics> {
    let mut diagnostics = Diagnostics::default();
    let mut suppress_rest = false;
    for line in stderr.split(b'\n') {
        let line = line?;
        let line = line.strip_suffix(b"\r").unwrap_or(&line);
        if !line.is_empty() && !suppress_rest {
            let raw_msg = diagnostics.message(line);
            let lower = raw_msg.to_ascii_lowercase();
            if lower.contains("failed to get bearer token using")
                || lower.contains("failed to create file system")
                || lower.contains("failed to load config file")
                || lower.contains("could not parse line:")
                || lower.contains("couldn't parse config item")
            {
                suppress_rest = true;
            }
            let message = mask(&raw_msg);
            show_message(&message);
            diagnostics.last = Some(message);
        }
    }
    if let Some(err) = diagnostics.first_error.take() {
        diagnostics.first_error = Some(mask(&err));
    }
    Ok(diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let command = command("rclone", "config", "NOTICE");
        let removed: std::collections::BTreeSet<_> = command
            .get_envs()
            .filter_map(|(name, value)| value.is_none().then_some(name.to_str().unwrap()))
            .collect();
        let mut expected: std::collections::BTreeSet<_> = FILTERS.iter().copied().collect();
        expected.insert(crate::repo::EXPECTED_TARGET_ENV);
        assert_eq!(removed, expected);
        for var in [
            "RCLONE_DUMP",
            "RCLONE_DUMP_HEADERS",
            "RCLONE_DUMP_BODIES",
            "RCLONE_VERBOSE",
            "RCLONE_LOG_LEVEL",
        ] {
            assert!(removed.contains(var), "{var} must be stripped");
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
            ("[c]\ntype = drive\nchunk_size = \n".to_owned(), false),
            (format!("{s3}\n[c]\nchunk_size = 32M\ntype = drive\n"), true),
            (format!("[c]\ntype = drive\nchunk_size = 32M\n\n{s3}"), true),
        ] {
            assert_eq!(sets_drive_chunk_size(&config), sets, "{config}");
        }
    }

    #[test]
    fn read_diagnostics_classifies_json_errors() {
        let input = concat!(
            "\r\n",
            "{\"level\":\"notice\",\"msg\":\"starting\"}\r\n",
            "{\"level\":\"error\",\"object\":\"a\",\"msg\":\"boom secret1\"}\n",
            "{\"level\":\"error\",\"object\":\"a\",\"msg\":\"boom secret1 detail\"}\n",
            "{\"level\":\"error\",\"object\":\"b\",\"msg\":\"other\"}\n",
            "plain stderr\n",
        );
        let mut shown = Vec::new();
        let diag = read_diagnostics(
            io::Cursor::new(input),
            &|s| s.replace("secret1", "********"),
            |line| shown.push(line.to_owned()),
        )
        .unwrap();
        assert_eq!(diag.first_error.as_deref(), Some("a: boom ********"));
        assert!(diag.more_errors);
        assert_eq!(diag.last.as_deref(), Some("plain stderr"));
        assert_eq!(shown.len(), 5);
        assert_eq!(shown[0], "starting");

        let mut single = Diagnostics::default();
        assert_eq!(
            single.message(br#"{"level":"error","msg":"first"}"#),
            "first"
        );
        single.message(br#"{"level":"error","msg":"first extended"}"#);
        assert!(!single.more_errors);
        single.message(br#"{"level":"error","msg":"unrelated"}"#);
        assert!(single.more_errors);
    }

    #[test]
    fn read_diagnostics_suppresses_lines_after_fatal_config_triggers() {
        for trigger in [
            "failed to get bearer token using \"/tmp/tok\"",
            "failed to create file system for \"r:\"",
            "failed to load config file \"/tmp/rclone.conf\"",
            "could not parse line: bad",
            "couldn't parse config item \"k\"",
        ] {
            let text = format!("{trigger}\nTRAILING_LEAK\n");
            let mut lines = Vec::new();
            let d = read_diagnostics(io::Cursor::new(text), &str::to_owned, |line| {
                lines.push(line.to_owned());
            })
            .unwrap();
            assert_eq!(lines, [trigger]);
            assert_eq!(d.last.as_deref(), Some(trigger));
        }
    }

    #[test]
    fn read_stdout_formats_success_utf8_and_verbosity_hints() {
        use std::os::unix::process::ExitStatusExt as _;

        let ok = Output {
            status: ExitStatus::from_raw(0),
            stdout: b"hello".to_vec(),
            diagnostics: Diagnostics::default(),
            verbose: false,
        };
        assert_eq!(read_stdout("config", ok).unwrap(), "hello");

        let bad_utf8 = Output {
            status: ExitStatus::from_raw(0),
            stdout: vec![0xff],
            diagnostics: Diagnostics::default(),
            verbose: false,
        };
        assert!(read_stdout("config", bad_utf8).is_err());

        let make_fail =
            |first: Option<&str>, last: Option<&str>, more: bool, verbose: bool| Output {
                status: ExitStatus::from_raw(1 << 8),
                stdout: Vec::new(),
                diagnostics: Diagnostics {
                    first_error: first.map(str::to_owned),
                    last: last.map(str::to_owned),
                    first_cause: None,
                    more_errors: more,
                },
                verbose,
            };
        let msg_more = read_stdout("config", make_fail(Some("first"), None, true, false))
            .unwrap_err()
            .to_string();
        assert!(msg_more.contains("run with -v"), "{msg_more}");

        let msg_v = read_stdout("config", make_fail(Some("first"), None, true, true))
            .unwrap_err()
            .to_string();
        assert!(!msg_v.contains("run with -v"), "{msg_v}");

        let msg_one = read_stdout("config", make_fail(None, Some("only"), false, false))
            .unwrap_err()
            .to_string();
        assert!(
            msg_one.contains(": only") && !msg_one.contains("run with -v"),
            "{msg_one}"
        );
    }

    #[test]
    fn drive_chunk_size_and_run_use_rclone_config_redacted() {
        const PROBE_ENV: &str = "HOLO_TEST_RCLONE_PROBE";
        const MODE_ENV: &str = "HOLO_TEST_RCLONE_MODE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_rclone_probe(&std::env::var(MODE_ENV).unwrap());
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let check_args = r#"if [ "$#" -ne 5 ] || [ "$1" != "config" ] || [ "$2" != "--log-level" ] || { [ "$3" != "NOTICE" ] && [ "$3" != "INFO" ]; } || [ "$4" != "--use-json-log" ] || [ "$5" != "redacted" ]; then printf 'unexpected args: %s\n' "$*" >&2; exit 2; fi"#;

        for (mode, body, extra_env) in [
            (
                "default",
                format!("#!/bin/sh\n{check_args}\nprintf '[a]\\ntype = drive\\n'\n"),
                None,
            ),
            (
                "custom",
                format!(
                    "#!/bin/sh\n{check_args}\nprintf '[a]\\ntype = drive\\nchunk_size = 64M\\n'\n"
                ),
                None,
            ),
            (
                "env",
                "#!/bin/sh\nexit 99\n".to_owned(),
                Some((DRIVE_CHUNK_SIZE, "32M")),
            ),
            (
                "fail",
                format!("#!/bin/sh\n{check_args}\nprintf 'err\\n' >&2\nexit 1\n"),
                None,
            ),
        ] {
            let bin_dir = crate::test_support::exec_tempdir();
            crate::test_support::write_exec_script(&bin_dir.path().join("rclone"), &body);
            let mut cmd = Command::new(&exe);
            cmd.args([
                "--exact",
                "rclone::tests::drive_chunk_size_and_run_use_rclone_config_redacted",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", bin_dir.path())
            .env(PROBE_ENV, crate::test_support::probe_token())
            .env(MODE_ENV, mode);
            if let Some((k, v)) = extra_env {
                cmd.env(k, v);
            }
            let out = cmd.output().unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "mode {mode} failed:\nstdout:\n{stdout}\nstderr:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    fn run_rclone_probe(mode: &str) {
        let dir = crate::test_support::clean_tempdir();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::new(&config).unwrap();
        match mode {
            "default" => {
                assert_eq!(drive_chunk_size(&config, &interrupt).unwrap(), Some("128M"));
                let out = run(&interrupt, "config", ["redacted"], &str::to_owned).unwrap();
                assert!(out.contains("type = drive"), "{out}");
            }
            "custom" | "env" => {
                assert_eq!(drive_chunk_size(&config, &interrupt).unwrap(), None);
            }
            "fail" => {
                assert!(run(&interrupt, "config", ["redacted"], &str::to_owned).is_err());
                assert_eq!(drive_chunk_size(&config, &interrupt).unwrap(), None);
            }
            other => panic!("unexpected mode {other}"),
        }
    }
}

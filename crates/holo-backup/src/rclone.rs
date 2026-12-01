use std::ffi::OsStr;
use std::io::{BufRead as _, BufReader, Read as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, ChildStderr, Command, Output, Stdio};

use anyhow::{Context as _, Result, bail};
use holo_log::detail;

use crate::manifest::check_host_name;
use crate::signals::{Interrupt, Ticket};

const FILTERS: &[&str] = &[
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

fn command(program: impl AsRef<OsStr>, operation: &str, level: &str) -> Command {
    let mut command = Command::new(program);
    command
        .arg(operation)
        .args(["--log-level", level])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    for name in FILTERS {
        command.env_remove(name);
    }
    command
}

pub(crate) fn run(
    interrupt: &Interrupt,
    operation: &str,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<String> {
    read_stdout(operation, output(Some(interrupt), operation, args)?)
}

pub(crate) fn lsjson(interrupt: Option<&Interrupt>, args: [&str; 2]) -> Result<Option<String>> {
    let output = output(interrupt, "lsjson", args)?;
    if output.status.code() == Some(3) {
        return Ok(None);
    }
    read_stdout("lsjson", output).map(Some)
}

fn output(
    interrupt: Option<&Interrupt>,
    operation: &str,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<Output> {
    let level = if interrupt.is_some() && tracing::enabled!(tracing::Level::DEBUG) {
        "INFO"
    } else {
        "NOTICE"
    };
    let mut command = command("rclone", operation, level);
    command.args(args);
    let Some(interrupt) = interrupt else {
        return command.output().context("run rclone");
    };
    let (child, ticket) = interrupt.spawn_rclone(&mut command)?;
    let output = collect(child, ticket)?;
    interrupt.check()?;
    Ok(output)
}

fn read_stdout(operation: &str, output: Output) -> Result<String> {
    let status = output.status;
    if !status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if let Some(line) = stderr.trim_end().lines().last() {
            bail!("rclone {operation} failed ({status}): {line}");
        }
        bail!("rclone {operation} failed ({status})");
    }
    String::from_utf8(output.stdout)
        .with_context(|| format!("rclone {operation} gave invalid UTF-8"))
}

fn collect(mut child: Child, ticket: Ticket<'_>) -> Result<Output> {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let captured = std::thread::scope(|scope| {
        let capture = scope.spawn(move || {
            let mut bytes = Vec::new();
            stdout
                .context("rclone stdout is missing")?
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        });
        let diagnostics = show_stderr(stderr).context("read rclone stderr");
        let bytes = capture
            .join()
            .map_err(|_| anyhow::anyhow!("rclone stdout reader failed"))?;
        diagnostics.and(bytes)
    });
    let status = ticket.wait(child)?;
    Ok(Output {
        status,
        stdout: captured?,
        stderr: Vec::new(),
    })
}

fn show_stderr(stderr: Option<ChildStderr>) -> Result<()> {
    for line in BufReader::new(stderr.context("rclone stderr is missing")?).split(b'\n') {
        let line = line?;
        detail!("{}", String::from_utf8_lossy(&line));
    }
    Ok(())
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
        ] {
            assert!(removed.contains(variable));
        }
        assert!(!removed.contains("RCLONE_CONFIG"));
    }

    #[test]
    fn quiet_list_captures_stderr_and_keeps_only_the_last_line_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("rclone");
        std::fs::write(
            &script,
            "#!/bin/sh\n\
             if [ \"$*\" != 'lsjson --log-level NOTICE' ]; then exit 1; fi\n\
             printf 'first diagnostic\\nlast diagnostic\\n' >&2\n\
             exit 7\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut command = command(&script, "lsjson", "NOTICE");
        assert!(
            command
                .get_envs()
                .any(|(key, value)| key == "RCLONE_FILTER" && value.is_none())
        );
        let error = read_stdout("lsjson", command.output().unwrap())
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "rclone lsjson failed (exit status: 7): last diagnostic"
        );
    }
}

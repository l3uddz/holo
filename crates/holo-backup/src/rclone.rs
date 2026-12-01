use std::ffi::OsStr;
use std::io::{BufRead as _, BufReader, Read as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, ChildStderr, Command, ExitStatus, Stdio};

use anyhow::{Context as _, Result, ensure};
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

fn command(operation: &str) -> Command {
    let level = if tracing::enabled!(tracing::Level::DEBUG) {
        "INFO"
    } else {
        "NOTICE"
    };
    let mut command = Command::new("rclone");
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
    let (child, ticket) = interrupt.spawn_rclone(command(operation).args(args))?;
    let (status, stdout) = collect(child, ticket)?;
    interrupt.check()?;
    if operation == "lsf" && status.code() == Some(3) {
        return Ok(String::new());
    }
    ensure!(status.success(), "rclone {operation} failed ({status})");
    String::from_utf8(stdout).with_context(|| format!("rclone {operation} gave invalid UTF-8"))
}

fn collect(mut child: Child, ticket: Ticket<'_>) -> Result<(ExitStatus, Vec<u8>)> {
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
    Ok((status, captured?))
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
        let command = command("copy");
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
}

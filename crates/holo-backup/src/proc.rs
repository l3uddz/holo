use std::ffi::OsStr;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;

use crate::signals::Interrupt;

pub(crate) fn docker(config: &Config) -> Command {
    docker_env(&config.preference_exports())
}

pub(crate) fn docker_env(env: &[(String, String)]) -> Command {
    let mut command = Command::new("docker");
    command
        .env_remove(crate::repo::EXPECTED_TARGET_ENV)
        .envs(env.iter().map(|(key, value)| (key, value)))
        .process_group(0);
    command
}

pub(crate) fn docker_output(
    config: &Config,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<String> {
    output(docker(config).args(args))
}

pub(crate) fn docker_output_cancellable(
    config: &Config,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    interrupt: &Interrupt,
    timeout: Duration,
) -> Result<String> {
    checked_cancellable(
        docker(config).args(args),
        false,
        |_| false,
        interrupt,
        timeout,
    )
}

pub(crate) fn output(command: &mut Command) -> Result<String> {
    checked(command, false, |_| false)
}

// Only use diagnostics for commands restricted to container IDs and the
// narrow inspect format. Other Docker operations may handle secrets.
pub(crate) fn containers(
    config: &Config,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    missing: impl Fn(&str) -> bool,
) -> Result<String> {
    checked(docker(config).args(args), true, missing)
}

pub(crate) fn containers_cancellable(
    config: &Config,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
    missing: impl Fn(&str) -> bool,
    interrupt: &Interrupt,
    timeout: Duration,
) -> Result<String> {
    checked_cancellable(docker(config).args(args), true, missing, interrupt, timeout)
}

fn checked_cancellable(
    command: &mut Command,
    diagnostics: bool,
    missing: impl Fn(&str) -> bool,
    interrupt: &Interrupt,
    timeout: Duration,
) -> Result<String> {
    let operation = command
        .get_args()
        .next()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let label = format!("docker {operation}");
    let mut output = interrupt.run_probe(command, timeout, &label)?;
    if !diagnostics {
        output.stderr.clear();
    }
    check_status(&operation, &output, missing)?;
    String::from_utf8(output.stdout)
        .with_context(|| format!("docker {operation} gave invalid UTF-8"))
}

fn checked(
    command: &mut Command,
    diagnostics: bool,
    missing: impl Fn(&str) -> bool,
) -> Result<String> {
    command.stdin(Stdio::null());
    if !diagnostics {
        command.stderr(Stdio::null());
    }
    let operation = command
        .get_args()
        .next()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let output = command
        .output()
        .with_context(|| format!("run docker {operation}"))?;
    check_status(&operation, &output, missing)?;
    String::from_utf8(output.stdout)
        .with_context(|| format!("docker {operation} gave invalid UTF-8"))
}

fn check_status(operation: &str, output: &Output, missing: impl Fn(&str) -> bool) -> Result<()> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    let ignored = !stderr.is_empty() && missing(stderr);
    let detail = if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    };
    ensure!(
        output.status.success() || ignored,
        "docker {operation} failed ({}){detail}",
        output.status
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn docker_exports_only_host_preferences_never_env_toml_secrets() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(dir.path().join("env.toml"), "TUNNEL_TOKEN = \"s3cr3t\"\n").unwrap();
        let config = Config::load_from(path, |_| None).unwrap();

        let cmd = docker(&config);
        let envs: BTreeMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v?.to_str()?.to_owned())))
            .collect();
        assert!(envs.contains_key("HOLO_DATA_DIR"), "{envs:?}");
        assert!(!envs.contains_key("TUNNEL_TOKEN"), "{envs:?}");
    }

    #[test]
    fn check_status_enforces_diagnostics_and_ignored_missing_predicate() {
        use std::os::unix::process::ExitStatusExt as _;
        use std::process::ExitStatus;

        let ok = Output {
            status: ExitStatus::from_raw(0),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        check_status("inspect", &ok, |_| false).unwrap();

        let fail_empty = Output {
            status: ExitStatus::from_raw(1 << 8),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        // Empty stderr must NOT be ignored even if predicate returns true.
        assert!(check_status("inspect", &fail_empty, |_| true).is_err());

        let fail_msg = Output {
            status: ExitStatus::from_raw(1 << 8),
            stdout: Vec::new(),
            stderr: b"No such object: abc\n".to_vec(),
        };
        check_status("inspect", &fail_msg, |s| s.contains("No such")).unwrap();
        let err = check_status("inspect", &fail_msg, |_| false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("No such object: abc"), "{err}");
    }

    #[test]
    fn docker_output_and_containers_handle_sync_cancellable_and_diagnostics() {
        use std::os::unix::fs::PermissionsExt as _;

        const PROBE_ENV: &str = "HOLO_TEST_PROC_PROBE";
        if let Some(root_raw) = std::env::var_os(PROBE_ENV) {
            run_proc_probe(&std::path::PathBuf::from(root_raw));
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let bin_dir = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
        let fake_docker = bin_dir.path().join("docker");
        std::fs::write(
            &fake_docker,
            "#!/bin/sh\nif [ \"$1\" = \"ok\" ]; then printf 'stdout-ok\\n'; exit 0; fi\nprintf 'secret-stderr\\n' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_docker, std::fs::Permissions::from_mode(0o755)).unwrap();

        let out = Command::new(&exe)
            .args([
                "--exact",
                "proc::tests::docker_output_and_containers_handle_sync_cancellable_and_diagnostics",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", bin_dir.path())
            .env("TMPDIR", bin_dir.path())
            .env(PROBE_ENV, bin_dir.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn run_proc_probe(root: &std::path::Path) {
        let config = Config::load_from(root.join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::new(&config).unwrap();
        let timeout = Duration::from_secs(5);

        assert_eq!(docker_output(&config, ["ok"]).unwrap(), "stdout-ok\n");
        assert_eq!(
            docker_output_cancellable(&config, ["ok"], &interrupt, timeout).unwrap(),
            "stdout-ok\n"
        );
        assert_eq!(
            containers(&config, ["ok"], |_| false).unwrap(),
            "stdout-ok\n"
        );
        assert_eq!(
            containers_cancellable(&config, ["ok"], |_| false, &interrupt, timeout).unwrap(),
            "stdout-ok\n"
        );
        assert_proc_failures(&config, &interrupt, timeout);
    }

    fn assert_proc_failures(config: &Config, interrupt: &Interrupt, timeout: Duration) {
        let sync_err = docker_output(config, ["fail"]).unwrap_err().to_string();
        assert!(!sync_err.contains("secret-stderr"), "{sync_err}");
        let cancel_err = docker_output_cancellable(config, ["fail"], interrupt, timeout)
            .unwrap_err()
            .to_string();
        assert!(!cancel_err.contains("secret-stderr"), "{cancel_err}");

        let cont_err = containers(config, ["fail"], |_| false)
            .unwrap_err()
            .to_string();
        assert!(cont_err.contains("secret-stderr"), "{cont_err}");
        assert_eq!(
            containers(config, ["fail"], |s| s.contains("secret-stderr")).unwrap(),
            ""
        );
        assert_eq!(
            containers_cancellable(
                config,
                ["fail"],
                |s| s.contains("secret-stderr"),
                interrupt,
                timeout,
            )
            .unwrap(),
            ""
        );
    }
}

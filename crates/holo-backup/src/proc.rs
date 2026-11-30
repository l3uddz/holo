use std::ffi::OsStr;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Output, Stdio};

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;

pub(crate) fn docker(config: &Config) -> Command {
    docker_env(&config.exports())
}

pub(crate) fn docker_env(env: &[(String, String)]) -> Command {
    let mut command = Command::new("docker");
    command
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

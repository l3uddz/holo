use std::ffi::OsStr;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};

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
    command.stdin(Stdio::null()).stderr(Stdio::null());
    let operation = command
        .get_args()
        .next()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let output = command
        .output()
        .with_context(|| format!("run docker {operation}"))?;
    ensure!(
        output.status.success(),
        "docker {operation} failed ({})",
        output.status
    );
    String::from_utf8(output.stdout)
        .with_context(|| format!("docker {operation} gave invalid UTF-8"))
}

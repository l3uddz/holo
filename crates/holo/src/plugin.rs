//! External plugins: `holo <name> [args...]` runs `holo-<name> [args...]`.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::{Command, ExitCode, ExitStatus};

use anyhow::{Context as _, Result, bail};
use holo_config::Config;
use tracing::level_filters::LevelFilter;
use tracing::{debug, trace};

/// Variable telling plugins the log level holo runs at, such as `info`.
const LOG_VAR: &str = "HOLO_LOG";

/// Runs the plugin named by the first element of `command_line` with the
/// remaining arguments and returns its exit code. The plugin receives the
/// host preferences as `HOLO_*` variables and the log level as `HOLO_LOG`.
pub(crate) fn run(
    command_line: &[OsString],
    config: &Config,
    level: LevelFilter,
) -> Result<ExitCode> {
    let (name, plugin_args) = command_line.split_first().context("missing plugin name")?;
    let name = name
        .to_str()
        .filter(|name| holo_update::is_plugin_name(name))
        .with_context(|| format!("invalid command name `{}`", name.display()))?;
    let program = format!("holo-{name}");
    // A managed plugin wins over `PATH`; a broken one fails here.
    let path = holo_update::plugin_path(name)?
        .map_or_else(|| program.clone().into(), PathBuf::into_os_string);

    let mut env = config.exports();
    env.push((LOG_VAR.to_owned(), level.to_string()));
    debug!("running plugin `{}`", path.to_string_lossy());
    for (name, value) in &env {
        trace!("  with {name}={}", holo_config::shown(name, value));
    }
    let status = Command::new(&path).args(plugin_args).envs(env).status();
    match status {
        Ok(status) => {
            debug!("`{program}` exited with {status}");
            Ok(exit_code(status))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {
            bail!(
                "unknown command `{name}` (no built-in command, no installed plugin and no `{program}` on PATH)"
            )
        }
        Err(err) => Err(err).with_context(|| format!("failed to run `{program}`")),
    }
}

/// Mirrors the plugin's exit code; a signal maps to 128 + signal as in shells.
fn exit_code(status: ExitStatus) -> ExitCode {
    let code = status
        .code()
        .or_else(|| signal(status).map(|sig| 128 + sig));
    code.and_then(|code| u8::try_from(code).ok())
        .map_or(ExitCode::FAILURE, ExitCode::from)
}

#[cfg(unix)]
fn signal(status: ExitStatus) -> Option<i32> {
    std::os::unix::process::ExitStatusExt::signal(&status)
}

#[cfg(not(unix))]
fn signal(_: ExitStatus) -> Option<i32> {
    None
}

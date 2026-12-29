//! `holo system doctor`: read-only host diagnostic checks.
//!
//! Checks Docker, Compose, configuration, `env.toml` permissions, `data_dir`,
//! btrfs status, registered stacks, `restic` (when backups are configured),
//! `rclone` (when `backup_remote` is set), and credential presence without
//! printing any secret values or modifying the host.

use std::fs;
use std::io::{ErrorKind, Read as _, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Child, Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use holo_config::{Config, Key};
use serde::Serialize;

use crate::btrfs::{self, Health};

const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_POLL: Duration = Duration::from_millis(10);
const PROBE_OUTPUT_LIMIT: u64 = 1024 * 1024;

const CREDENTIAL_NAMES: [&str; 8] = [
    "GHCR_TOKEN",
    "CLOUDFLARE_API_TOKEN",
    "TUNNEL_TOKEN",
    "GITHUB_TOKEN",
    "GH_TOKEN",
    "RESTIC_PASSWORD",
    "PUSHOVER_APP_TOKEN",
    "PUSHOVER_USER_KEY",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Ok,
    Warn,
    Fail,
    Skip,
}

impl Status {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
            Self::Skip => "skip",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Check {
    pub(crate) status: Status,
    pub(crate) name: &'static str,
    pub(crate) detail: String,
}

impl Check {
    pub(crate) fn new(status: Status, name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            status,
            name,
            detail: detail.into(),
        }
    }
}

#[derive(Serialize)]
struct DoctorJson<'a> {
    ok: bool,
    checks: Vec<CheckJson<'a>>,
}

#[derive(Serialize)]
struct CheckJson<'a> {
    name: &'a str,
    status: &'static str,
    detail: &'a str,
}

/// Runs every host diagnostic check and writes aligned rows or JSON to `out`.
pub(crate) fn run(config: &Config, out: &mut impl Write, json: bool) -> Result<ExitCode> {
    let (docker, docker_present) = check_docker();
    let docker_reachable = docker.status == Status::Ok;
    let checks = [
        docker,
        check_compose(docker_present),
        check_config(config),
        check_env(config),
        check_data_dir(config),
        check_btrfs(config),
        crate::doctor_nocow::check(config, docker_reachable),
        check_stacks(config),
        check_restic(config),
        check_rclone(config),
        check_credentials(|name| has_credential(config, name)),
    ];
    let has_fail = checks.iter().any(|check| check.status == Status::Fail);
    if json {
        let payload = DoctorJson {
            ok: !has_fail,
            checks: checks
                .iter()
                .map(|check| CheckJson {
                    name: check.name,
                    status: check.status.as_str(),
                    detail: &check.detail,
                })
                .collect(),
        };
        serde_json::to_writer_pretty(&mut *out, &payload).context("write doctor JSON report")?;
        writeln!(out)?;
        return Ok(ExitCode::from(u8::from(has_fail)));
    }
    let rows: Vec<Vec<String>> = checks
        .into_iter()
        .map(|check| {
            vec![
                check.status.as_str().to_owned(),
                check.name.to_owned(),
                check.detail,
            ]
        })
        .collect();
    holo_log::write_rows(out, &rows).context("write doctor report")?;
    Ok(ExitCode::from(u8::from(has_fail)))
}

fn check_docker() -> (Check, bool) {
    match run_probe("docker", &["version", "--format", "{{.Server.Version}}"]) {
        Probe::Ok(output) => {
            let version = output.trim();
            let detail = if version.is_empty() {
                "reachable".to_owned()
            } else {
                format!("daemon {version}")
            };
            (Check::new(Status::Ok, "docker", detail), true)
        }
        Probe::Failed => (
            Check::new(Status::Fail, "docker", "cannot reach the Docker daemon"),
            true,
        ),
        Probe::TimedOut => (
            Check::new(
                Status::Fail,
                "docker",
                "timed out waiting for the Docker daemon",
            ),
            true,
        ),
        Probe::NotFound => (
            Check::new(Status::Fail, "docker", "`docker` not found on PATH"),
            false,
        ),
        Probe::Error(err) => (
            Check::new(
                Status::Fail,
                "docker",
                format!("failed to run docker: {err}"),
            ),
            false,
        ),
    }
}

fn check_compose(docker_present: bool) -> Check {
    if !docker_present {
        return Check::new(Status::Skip, "compose", "docker not found");
    }
    match run_probe("docker", &["compose", "version", "--short"]) {
        Probe::Ok(output) => {
            let version = output.trim();
            let detail = if version.is_empty() {
                "available".to_owned()
            } else if version.starts_with('v') {
                version.to_owned()
            } else {
                format!("v{version}")
            };
            Check::new(Status::Ok, "compose", detail)
        }
        Probe::TimedOut => Check::new(Status::Fail, "compose", "timed out checking docker compose"),
        Probe::Failed | Probe::NotFound | Probe::Error(_) => Check::new(
            Status::Fail,
            "compose",
            "docker compose v2 plugin not available",
        ),
    }
}

fn check_config(config: &Config) -> Check {
    let path = config.path();
    if !path.is_file() {
        return Check::new(
            Status::Warn,
            "config",
            format!("{} (not created yet; using defaults)", path.display()),
        );
    }
    if config.get(Key::Uid).is_none() || config.get(Key::Gid).is_none() {
        return Check::new(
            Status::Warn,
            "config",
            format!(
                "{} (uid or gid unset; run `holo config set uid <uid>` and `holo config set gid \
                 <gid>`)",
                path.display()
            ),
        );
    }
    Check::new(Status::Ok, "config", path.display().to_string())
}

fn check_env(config: &Config) -> Check {
    let path = config.env_path();
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Check::new(
                Status::Skip,
                "env",
                format!("not created ({})", path.display()),
            );
        }
        Err(err) => {
            return Check::new(
                Status::Warn,
                "env",
                format!("cannot inspect {}: {err}", path.display()),
            );
        }
    };
    let mode = meta.permissions().mode() & 0o777;
    if mode & 0o077 != 0 {
        return Check::new(
            Status::Warn,
            "env",
            format!(
                "{} has mode {mode:04o}; run `chmod 600 {}`",
                path.display(),
                path.display()
            ),
        );
    }
    let count = config.variable_names().count();
    let noun = if count == 1 { "variable" } else { "variables" };
    Check::new(
        Status::Ok,
        "env",
        format!("{} (mode {mode:04o}, {count} {noun})", path.display()),
    )
}

fn check_data_dir(config: &Config) -> Check {
    let dir = config.data_dir();
    match fs::metadata(&dir) {
        Ok(meta) if meta.is_dir() => Check::new(Status::Ok, "data_dir", dir.display().to_string()),
        Ok(_) => Check::new(
            Status::Fail,
            "data_dir",
            format!("{} is not a directory", dir.display()),
        ),
        Err(err) if err.kind() == ErrorKind::NotFound => Check::new(
            Status::Warn,
            "data_dir",
            format!("{} does not exist yet", dir.display()),
        ),
        Err(err) => Check::new(
            Status::Fail,
            "data_dir",
            format!("cannot read {}: {err}", dir.display()),
        ),
    }
}

fn check_btrfs(config: &Config) -> Check {
    match btrfs::check_dir(&config.data_dir()) {
        Health::Ok { mount, verdict } => Check::new(
            Status::Ok,
            "btrfs",
            format!("{} ({verdict})", mount.display()),
        ),
        Health::LowSpace { mount, verdict } => Check::new(
            Status::Warn,
            "btrfs",
            format!("{} ({verdict})", mount.display()),
        ),
        Health::Unreadable { mount } => Check::new(
            Status::Warn,
            "btrfs",
            format!("{} (could not read sysfs allocation)", mount.display()),
        ),
        Health::NotBtrfs(fstype) => Check::new(
            Status::Skip,
            "btrfs",
            format!("not on btrfs ({fstype}; backups stop containers per app)"),
        ),
        Health::Unavailable => Check::new(Status::Skip, "btrfs", "data_dir unavailable"),
    }
}

fn check_stacks(config: &Config) -> Check {
    let stacks = config.stacks();
    if stacks.is_empty() {
        return Check::new(
            Status::Warn,
            "stacks",
            "no stacks registered (run `holo stack new <name>` or `holo stack add <path>`)",
        );
    }
    let mut missing = Vec::new();
    let mut disabled = 0_usize;
    for (name, path) in stacks {
        if !path.is_dir() {
            missing.push(name.as_str());
        } else if !holo_config::is_stack_enabled(path) {
            disabled += 1;
        }
    }
    let total = stacks.len();
    if !missing.is_empty() {
        let available = total - missing.len();
        return Check::new(
            Status::Fail,
            "stacks",
            format!(
                "{} missing or not a directory ({available}/{total} available)",
                missing.join(", ")
            ),
        );
    }
    if disabled > 0 {
        let enabled = total - disabled;
        return Check::new(
            Status::Ok,
            "stacks",
            format!("{total} registered ({enabled} enabled, {disabled} disabled)"),
        );
    }
    Check::new(Status::Ok, "stacks", format!("{total} registered"))
}

fn backups_configured_with(config: &Config, env_has: impl Fn(&str) -> bool) -> bool {
    config.get(Key::BackupRemote).is_some()
        || has_credential_with(config, "RESTIC_PASSWORD", env_has)
        || config
            .backup_dir()
            .is_some_and(|dir| dir.join("repo").exists())
}

fn check_restic(config: &Config) -> Check {
    check_restic_with(config, |name| {
        std::env::var_os(name).is_some_and(|value| !value.is_empty())
    })
}

fn check_restic_with(config: &Config, env_has: impl Fn(&str) -> bool) -> Check {
    if !backups_configured_with(config, env_has) {
        return Check::new(Status::Skip, "restic", "backups not configured");
    }
    evaluate_restic_probe(run_probe_removing_env(
        "restic",
        &["version"],
        holo_backup::CONFLICTING_RESTIC_VARS,
    ))
}

fn evaluate_restic_probe(probe: Probe) -> Check {
    let (min_maj, min_min, min_pat) = holo_backup::MIN_RESTIC_VERSION;
    match probe {
        Probe::Ok(output) => match holo_backup::parse_restic_version(&output) {
            Some(version @ (maj, min, pat)) if version >= holo_backup::MIN_RESTIC_VERSION => {
                Check::new(Status::Ok, "restic", format!("restic {maj}.{min}.{pat}"))
            }
            Some((maj, min, pat)) => Check::new(
                Status::Warn,
                "restic",
                format!(
                    "restic {maj}.{min}.{pat} is older than {min_maj}.{min_min}.{min_pat}; \
                     upgrade to static restic {min_maj}.{min_min}.{min_pat} or newer"
                ),
            ),
            None => Check::new(
                Status::Fail,
                "restic",
                "could not parse `restic version` output",
            ),
        },
        Probe::NotFound => Check::new(
            Status::Warn,
            "restic",
            format!(
                "`restic` not found on PATH; install static restic \
                 {min_maj}.{min_min}.{min_pat} or newer"
            ),
        ),
        Probe::TimedOut => Check::new(Status::Fail, "restic", "timed out running `restic version`"),
        Probe::Failed => Check::new(Status::Fail, "restic", "`restic version` failed"),
        Probe::Error(err) => Check::new(
            Status::Fail,
            "restic",
            format!("failed to run restic: {err}"),
        ),
    }
}

fn check_rclone(config: &Config) -> Check {
    if config.get(Key::BackupRemote).is_none() {
        return Check::new(Status::Skip, "rclone", "backup_remote is not set");
    }
    match run_probe("rclone", &["version"]) {
        Probe::Ok(output) => {
            let detail = output
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or("available");
            Check::new(Status::Ok, "rclone", detail)
        }
        Probe::NotFound => Check::new(
            Status::Fail,
            "rclone",
            "`rclone` not found on PATH (required for backup_remote)",
        ),
        Probe::TimedOut => Check::new(Status::Fail, "rclone", "timed out running `rclone version`"),
        Probe::Failed | Probe::Error(_) => {
            Check::new(Status::Fail, "rclone", "`rclone version` failed")
        }
    }
}

fn has_credential(config: &Config, name: &str) -> bool {
    has_credential_with(config, name, |var| {
        std::env::var_os(var).is_some_and(|value| !value.is_empty())
    })
}

/// Checks whether a known credential is available where holo actually reads
/// it: Pushover keys are read only from `holo env` (`env.toml`), `GH_TOKEN`
/// is read only from the process environment, and the others read both.
fn has_credential_with(config: &Config, name: &str, in_env: impl FnOnce(&str) -> bool) -> bool {
    if name != "GH_TOKEN"
        && config
            .variable(name)
            .is_some_and(|(value, _)| !value.is_empty())
    {
        return true;
    }
    !matches!(name, "PUSHOVER_APP_TOKEN" | "PUSHOVER_USER_KEY") && in_env(name)
}

fn check_credentials(present: impl Fn(&str) -> bool) -> Check {
    let found: Vec<&str> = CREDENTIAL_NAMES
        .into_iter()
        .filter(|name| present(name))
        .collect();
    if found.is_empty() {
        return Check::new(Status::Skip, "credentials", "none configured (optional)");
    }
    let has_app = found.contains(&"PUSHOVER_APP_TOKEN");
    let has_user = found.contains(&"PUSHOVER_USER_KEY");
    if has_app != has_user {
        return Check::new(
            Status::Warn,
            "credentials",
            format!(
                "set: {} (Pushover needs both PUSHOVER_APP_TOKEN and PUSHOVER_USER_KEY)",
                found.join(", ")
            ),
        );
    }
    Check::new(
        Status::Ok,
        "credentials",
        format!("set: {}", found.join(", ")),
    )
}

pub(crate) enum Probe {
    Ok(String),
    Failed,
    TimedOut,
    NotFound,
    Error(String),
}

fn probe_timeout() -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var_os("HOLO_TEST_PROBE_TIMEOUT_MS")
        .and_then(|value| value.into_string().ok())
        .and_then(|value| value.parse::<u64>().ok())
    {
        return Duration::from_millis(ms);
    }
    PROBE_TIMEOUT
}

/// Runs a diagnostic command without forwarding stored `holo env` secrets and
/// discards stderr so host diagnostics cannot leak sensitive context text.
pub(crate) fn run_probe(program: &str, args: &[&str]) -> Probe {
    run_probe_with_timeout(program, args, &[], probe_timeout())
}

fn run_probe_removing_env(program: &str, args: &[&str], remove_vars: &[&str]) -> Probe {
    run_probe_with_timeout(program, args, remove_vars, probe_timeout())
}

fn run_probe_with_timeout(
    program: &str,
    args: &[&str],
    remove_vars: &[&str],
    timeout: Duration,
) -> Probe {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for var in remove_vars {
        cmd.env_remove(var);
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == ErrorKind::NotFound => return Probe::NotFound,
        Err(err) => return Probe::Error(err.to_string()),
    };
    let stdout = child.stdout.take();
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stdout {
            let _ = pipe.take(PROBE_OUTPUT_LIMIT).read_to_end(&mut bytes);
        }
        bytes
    });
    wait_for_probe(&mut child, reader, Instant::now() + timeout)
}

fn wait_for_probe(
    child: &mut Child,
    reader: thread::JoinHandle<Vec<u8>>,
    deadline: Instant,
) -> Probe {
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                let bytes = reader.join().unwrap_or_default();
                return Probe::Ok(String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(Some(_)) => return Probe::Failed,
            Ok(None) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Probe::TimedOut;
                }
                thread::sleep(PROBE_POLL.min(left));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Probe::Error(err.to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn credentials_check_reports_only_names_and_warns_on_half_pushover() {
        assert_eq!(
            check_credentials(|_| false),
            Check::new(Status::Skip, "credentials", "none configured (optional)")
        );
        assert_eq!(
            check_credentials(|name| matches!(name, "GHCR_TOKEN" | "CLOUDFLARE_API_TOKEN")),
            Check::new(
                Status::Ok,
                "credentials",
                "set: GHCR_TOKEN, CLOUDFLARE_API_TOKEN"
            )
        );
        let half = check_credentials(|name| name == "PUSHOVER_APP_TOKEN");
        assert_eq!(half.status, Status::Warn);
        assert!(half.detail.contains("PUSHOVER_USER_KEY"), "{}", half.detail);

        // Pushover keys must be stored in `env.toml`; shell-only env vars do not count.
        let tmp = TempDir::new().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        assert!(!has_credential_with(&config, "PUSHOVER_APP_TOKEN", |_| {
            true
        }));
        assert!(!has_credential_with(&config, "PUSHOVER_USER_KEY", |_| true));
        assert!(has_credential_with(&config, "CLOUDFLARE_API_TOKEN", |_| {
            true
        }));
    }

    #[test]
    fn github_token_and_gh_token_follow_their_read_sources() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("env.toml"), "GH_TOKEN = \"stored\"\n").unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        assert!(has_credential_with(&config, "GITHUB_TOKEN", |_| true));
        assert!(has_credential_with(&config, "GH_TOKEN", |_| true));
        assert!(!has_credential_with(&config, "GH_TOKEN", |_| false));
    }

    #[test]
    fn timed_probe_kills_hung_command_and_returns_timed_out() {
        let probe = run_probe_with_timeout(
            "sh",
            &["-c", "exec sleep 30"],
            &[],
            Duration::from_millis(80),
        );
        assert!(matches!(probe, Probe::TimedOut));
    }

    #[test]
    fn stacks_check_reports_empty_missing_and_disabled() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        assert_eq!(check_stacks(&config).status, Status::Warn);

        let apps = tmp.path().join("apps");
        fs::create_dir_all(&apps).unwrap();
        let infra = tmp.path().join("infra");
        fs::create_dir_all(&infra).unwrap();
        fs::write(infra.join(".disabled"), "").unwrap();
        config.add_stack("apps", &apps).unwrap();
        config.add_stack("infra", &infra).unwrap();
        assert_eq!(
            check_stacks(&config),
            Check::new(Status::Ok, "stacks", "2 registered (1 enabled, 1 disabled)")
        );

        fs::remove_dir_all(&apps).unwrap();
        let broken = check_stacks(&config);
        assert_eq!(broken.status, Status::Fail);
        assert!(broken.detail.contains("apps missing"), "{}", broken.detail);
        assert!(
            broken.detail.contains("(1/2 available)"),
            "{}",
            broken.detail
        );
    }

    #[test]
    fn env_check_flags_world_readable_mode_without_printing_values() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        assert_eq!(check_env(&config).status, Status::Skip);

        config.set_variable("TUNNEL_TOKEN", "s3cret-value").unwrap();
        let ok = check_env(&config);
        assert_eq!(ok.status, Status::Ok);
        assert!(
            ok.detail.contains("mode 0600, 1 variable)"),
            "{}",
            ok.detail
        );
        assert!(!ok.detail.contains("s3cret"));

        fs::set_permissions(config.env_path(), fs::Permissions::from_mode(0o644)).unwrap();
        let warn = check_env(&config);
        assert_eq!(warn.status, Status::Warn);
        assert!(warn.detail.contains("mode 0644"), "{}", warn.detail);
        assert!(warn.detail.contains("chmod 600"), "{}", warn.detail);
    }

    #[test]
    fn env_check_pluralizes_variables_and_warns_on_inspect_error() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config.set_variable("TUNNEL_TOKEN", "s3cret-value").unwrap();
        config.set_variable("GHCR_TOKEN", "s3cret-two").unwrap();
        let plural = check_env(&config);
        assert_eq!(plural.status, Status::Ok);
        assert!(
            plural.detail.contains("mode 0600, 2 variables)"),
            "{}",
            plural.detail
        );

        // Non-NotFound inspect error (parent is a file -> ENOTDIR) warns instead of skipping.
        let bad_cfg_dir = TempDir::new().unwrap();
        let bad_cfg =
            Config::load_from(bad_cfg_dir.path().join("sub/config.toml"), |_| None).unwrap();
        fs::write(bad_cfg_dir.path().join("sub"), "file").unwrap();
        let inspect_err = check_env(&bad_cfg);
        assert_eq!(inspect_err.status, Status::Warn);
        assert!(
            inspect_err.detail.contains("cannot inspect"),
            "{}",
            inspect_err.detail
        );
    }

    #[test]
    fn empty_stored_credentials_are_not_counted_as_available() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("env.toml"), "CLOUDFLARE_API_TOKEN = \"\"\n").unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        assert!(!has_credential_with(
            &config,
            "CLOUDFLARE_API_TOKEN",
            |_| false
        ));
        assert!(has_credential_with(&config, "CLOUDFLARE_API_TOKEN", |_| {
            true
        }));
    }

    #[test]
    fn restic_check_skips_only_when_no_backup_config_or_repo_exists() {
        let tmp = TempDir::new().unwrap();
        let backups = tmp.path().join("backups");
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config
            .set(Key::BackupDir, backups.to_str().unwrap())
            .unwrap();
        assert!(!backups_configured_with(&config, |_| false));
        assert!(backups_configured_with(&config, |name| {
            name == "RESTIC_PASSWORD"
        }));
        assert_eq!(
            check_restic_with(&config, |_| false),
            Check::new(Status::Skip, "restic", "backups not configured")
        );

        fs::create_dir_all(backups.join("repo")).unwrap();
        assert!(backups_configured_with(&config, |_| false));
    }

    #[test]
    fn restic_probe_classifies_versions_missing_and_errors() {
        let cases = [
            (
                Probe::Ok("restic 0.18.0 compiled with go1.24.0 on linux/amd64\n".into()),
                Status::Ok,
                "restic 0.18.0",
            ),
            (
                Probe::Ok("restic 0.17.3 compiled with go1.23.0 on linux/amd64\n".into()),
                Status::Warn,
                "0.18.0",
            ),
            (Probe::NotFound, Status::Warn, "0.18.0"),
            (Probe::TimedOut, Status::Fail, "timed out"),
            (Probe::Failed, Status::Fail, "failed"),
            (Probe::Ok("unexpected".into()), Status::Fail, "parse"),
        ];
        for (probe, status, needle) in cases {
            let check = evaluate_restic_probe(probe);
            assert_eq!(check.status, status, "{}", check.detail);
            assert!(check.detail.contains(needle), "{}", check.detail);
        }
    }

    #[test]
    fn restic_password_is_recognized_without_exposing_value() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config
            .set_variable("RESTIC_PASSWORD", "super-secret-restic-pass")
            .unwrap();
        assert!(has_credential_with(&config, "RESTIC_PASSWORD", |_| false));
        let check = check_credentials(|name| has_credential_with(&config, name, |_| false));
        assert_eq!(
            check,
            Check::new(Status::Ok, "credentials", "set: RESTIC_PASSWORD")
        );
        assert!(!check.detail.contains("super-secret"));
    }

    #[test]
    fn config_check_warns_when_missing_or_only_one_of_uid_gid_is_set() {
        let tmp = TempDir::new().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        let missing = Config::load_from(cfg_path.clone(), |_| None).unwrap();
        assert_eq!(check_config(&missing).status, Status::Warn);

        let mut uid_only = Config::load_from(cfg_path.clone(), |_| None).unwrap();
        uid_only.set(Key::Uid, "1000").unwrap();
        assert_eq!(check_config(&uid_only).status, Status::Warn);

        let mut gid_only = Config::load_from(tmp.path().join("gid.toml"), |_| None).unwrap();
        gid_only.set(Key::Gid, "1000").unwrap();
        assert_eq!(check_config(&gid_only).status, Status::Warn);

        uid_only.set(Key::Gid, "1000").unwrap();
        assert_eq!(check_config(&uid_only).status, Status::Ok);
    }

    #[test]
    fn data_dir_check_handles_dir_file_missing_and_unreadable_parent() {
        let tmp = TempDir::new().unwrap();
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();

        let dir = tmp.path().join("opt");
        fs::create_dir(&dir).unwrap();
        config.set(Key::DataDir, dir.to_str().unwrap()).unwrap();
        assert_eq!(check_data_dir(&config).status, Status::Ok);

        let file = tmp.path().join("file");
        fs::write(&file, "").unwrap();
        config.set(Key::DataDir, file.to_str().unwrap()).unwrap();
        let not_dir = check_data_dir(&config);
        assert_eq!(not_dir.status, Status::Fail);
        assert!(
            not_dir.detail.contains("is not a directory"),
            "{}",
            not_dir.detail
        );

        let absent = tmp.path().join("absent");
        config.set(Key::DataDir, absent.to_str().unwrap()).unwrap();
        let missing = check_data_dir(&config);
        assert_eq!(missing.status, Status::Warn);
        assert!(
            missing.detail.contains("does not exist yet"),
            "{}",
            missing.detail
        );

        let impossible = file.join("child");
        config
            .set(Key::DataDir, impossible.to_str().unwrap())
            .unwrap();
        let unreadable = check_data_dir(&config);
        assert_eq!(unreadable.status, Status::Fail);
        assert!(
            unreadable.detail.contains("cannot read"),
            "{}",
            unreadable.detail
        );
    }

    #[test]
    fn probe_reads_large_stdout_and_distinguishes_not_found_from_exec_error() {
        let big = run_probe_with_timeout(
            "sh",
            &["-c", "printf '%4096s' ''"],
            &[],
            Duration::from_secs(5),
        );
        let Probe::Ok(output) = big else {
            panic!("expected Probe::Ok for 4 KiB output");
        };
        assert_eq!(output.len(), 4096);

        let tmp = TempDir::new().unwrap();
        let missing = tmp.path().join("no-such-bin");
        assert!(matches!(
            run_probe_with_timeout(missing.to_str().unwrap(), &[], &[], Duration::from_secs(1)),
            Probe::NotFound
        ));

        let bad = tmp.path().join("badfmt");
        fs::write(&bad, b"\x7fELFnot-an-elf").unwrap();
        fs::set_permissions(&bad, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            run_probe_with_timeout(bad.to_str().unwrap(), &[], &[], Duration::from_secs(1)),
            Probe::Error(_)
        ));
    }
}

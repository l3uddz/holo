//! Read-only backup summaries for the command line and terminal UI, backed by
//! `--no-lock` Restic snapshot summary tags.

use std::fmt;
use std::fs;
use std::time::SystemTime;

use anyhow::Result;
use holo_config::{Config, Key};
use holo_sys::process::CancelHandle;

use crate::manifest;
use crate::remote;
use crate::repo::{self, GroupedRun, RunState};
use crate::restic::Restic;
use crate::schedule;

/// The state of a run in a Restic repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalRunState {
    /// The run finished and every app snapshot succeeded.
    Complete,
    /// The run finished with this many failed app snapshots.
    Failed(usize),
    /// The run has app snapshots without a promoted `kind:config` snapshot.
    Incomplete,
    /// The run's summary tags could not be parsed.
    Unreadable(String),
}

impl fmt::Display for LocalRunState {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Complete => out.write_str("complete"),
            Self::Failed(count) => write!(out, "failed: {count}"),
            Self::Incomplete => out.write_str("incomplete"),
            Self::Unreadable(_) => out.write_str("unreadable"),
        }
    }
}

/// A run in the local Restic repository (`<backup_dir>/repo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRun {
    /// Run timestamp (`YYYYMMDDTHHMMSSZ`).
    pub name: String,
    /// State of the run.
    pub state: LocalRunState,
    /// Number of apps recorded in the run.
    pub apps: usize,
    /// Logical bytes recorded in the run's summary tags.
    pub bytes: u64,
    /// Comma-separated app backup modes.
    pub modes: String,
}

/// A run in the host repository on the backup remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRun {
    /// Run timestamp (`YYYYMMDDTHHMMSSZ`).
    pub name: String,
    /// State of the run on the remote repository.
    pub state: LocalRunState,
    /// Number of apps recorded in the run.
    pub apps: usize,
    /// Logical bytes recorded for the run.
    pub bytes: u64,
}

impl RemoteRun {
    /// Whether the remote holds a published `kind:config` snapshot for the run.
    #[must_use]
    pub const fn is_published(&self) -> bool {
        matches!(
            self.state,
            LocalRunState::Complete | LocalRunState::Failed(_)
        )
    }
}

/// A listing of the host repository on the backup remote.
#[derive(Debug)]
pub struct RemoteList {
    /// The full remote repository path (`<backup_remote>/<host>/repo`).
    pub location: String,
    /// The runs, newest first.
    pub runs: Vec<RemoteRun>,
}

/// Status of the systemd user timer for backups.
#[derive(Debug)]
pub enum ScheduleStatus {
    /// There is no backup timer.
    Off,
    /// The timer exists. Times are `-` when systemd has no value.
    On {
        /// Daily or weekly schedule text.
        text: String,
        /// Time of the next scheduled run.
        next_run: String,
        /// When the service last started.
        last_start: String,
        /// `running`, `success`, `failed`, or `-`.
        last_result: &'static str,
    },
}

/// Whether local repository backups are enabled (`backup_keep_local >= 1`).
#[must_use]
pub fn local_enabled(config: &Config) -> bool {
    repo::keep_local_count(config).unwrap_or(1) >= 1
}

/// Returns the local repository folder (`<backup_dir>/repo`) when configured.
#[must_use]
pub fn local_repo_dir(config: &Config) -> Option<std::path::PathBuf> {
    repo::local_repo_path(config).ok()
}

/// Returns the effective host name used to filter backup snapshots.
#[must_use]
pub fn effective_host(config: &Config) -> Option<String> {
    manifest::host_name(config).ok()
}

/// Returns the effective remote repository location (`<backup_remote>/<host>/repo`)
/// when `backup_remote` is configured.
#[must_use]
pub fn remote_location(config: &Config) -> Option<String> {
    config.get(Key::BackupRemote)?;
    let host = manifest::host_name(config).ok()?;
    let target = repo::remote_repo(config, &host).ok()?;
    target.rclone_path().map(str::to_owned)
}

/// Returns the modification time of `<backup_dir>/repo/snapshots` when
/// available so periodic TUI ticks can skip redundant `restic snapshots` calls.
#[must_use]
pub fn repo_snapshots_mtime(config: &Config) -> Option<SystemTime> {
    if !local_enabled(config) {
        return None;
    }
    let dir = repo::local_repo_path(config).ok()?.join("snapshots");
    fs::metadata(dir).ok()?.modified().ok()
}

/// Reads the local runs of this host, newest first, using `--no-lock` without
/// taking the backup lock.
///
/// # Errors
///
/// Returns an error if `backup_dir` is unset or `restic snapshots` fails.
pub fn local_runs(config: &Config) -> Result<Vec<LocalRun>> {
    local_runs_with(config, None)
}

/// Like [`local_runs`], running `restic` under `cancel` so a TUI exit or
/// restart stops and reaps any in-flight local listing.
///
/// # Errors
///
/// Returns an error if `backup_dir` is unset or `restic snapshots` fails.
pub fn local_runs_cancellable(config: &Config, cancel: &CancelHandle) -> Result<Vec<LocalRun>> {
    local_runs_with(config, Some(cancel))
}

fn local_runs_with(config: &Config, cancel: Option<&CancelHandle>) -> Result<Vec<LocalRun>> {
    if !local_enabled(config) {
        return Ok(Vec::new());
    }
    let local_path = repo::local_repo_path(config)?;
    if !local_path.join("config").try_exists()? {
        return Ok(Vec::new());
    }
    let host = manifest::host_name(config)?;
    let restic = Restic::prepare(config, repo::cache_dir(), None, cancel)?;
    let snaps = restic
        .snapshots(config, &local_path.display().to_string(), None, cancel)?
        .unwrap_or_default();
    Ok(groups_to_local(repo::group_snapshots(snaps), &host))
}

fn group_state(group: &GroupedRun) -> LocalRunState {
    if group.has_unreadable_config() {
        LocalRunState::Unreadable(format!("read run {}: invalid summary metadata", group.time))
    } else {
        match group.state() {
            RunState::Complete => LocalRunState::Complete,
            RunState::Failed(count) => LocalRunState::Failed(count),
            RunState::Incomplete => LocalRunState::Incomplete,
        }
    }
}

fn groups_to_local(groups: Vec<GroupedRun>, host: &str) -> Vec<LocalRun> {
    groups
        .into_iter()
        .filter(|g| g.host == host)
        .map(|g| {
            let state = group_state(&g);
            let apps = g.app_count();
            let bytes = g.logical_bytes();
            let modes = g.modes().join(",");
            LocalRun {
                name: g.time,
                state,
                apps,
                bytes,
                modes,
            }
        })
        .collect()
}

/// Lists the host's remote runs quietly using `--no-lock`, or returns `None`
/// without a remote.
///
/// # Errors
///
/// Returns an error if the remote repository cannot be queried.
pub fn remote_runs(config: &Config) -> Result<Option<RemoteList>> {
    remote_runs_with(config, None)
}

/// Like [`remote_runs`], running `restic` under `cancel` so a TUI exit or
/// restart stops and reaps any in-flight remote listing.
///
/// # Errors
///
/// Returns an error if the remote repository cannot be queried.
pub fn remote_runs_cancellable(
    config: &Config,
    cancel: &CancelHandle,
) -> Result<Option<RemoteList>> {
    remote_runs_with(config, Some(cancel))
}

fn remote_runs_with(config: &Config, cancel: Option<&CancelHandle>) -> Result<Option<RemoteList>> {
    if config.get(Key::BackupRemote).is_none() {
        return Ok(None);
    }
    let host = manifest::host_name(config)?;
    let remote_target = repo::remote_repo(config, &host)?;
    remote::ensure_rclone_on_path()?;
    let restic = Restic::prepare(config, repo::cache_dir(), None, cancel)?;
    let snaps = restic
        .snapshots(config, &remote_target.restic_arg(), None, cancel)?
        .unwrap_or_default();
    let runs = repo::group_snapshots(snaps)
        .into_iter()
        .filter(|g| g.host == host)
        .map(|g| {
            let state = group_state(&g);
            let apps = g.app_count();
            let bytes = g.logical_bytes();
            RemoteRun {
                name: g.time,
                state,
                apps,
                bytes,
            }
        })
        .collect();
    let location = remote_target.rclone_path().unwrap_or_default().to_owned();
    Ok(Some(RemoteList { location, runs }))
}

/// Reads the backup timer and its latest run status without changing them.
///
/// # Errors
///
/// Returns an error if the timer cannot be read or systemd cannot report its status.
pub fn schedule() -> Result<ScheduleStatus> {
    schedule::status(None)
}

/// Like [`schedule`], running `systemctl` under `cancel` so a TUI exit or
/// restart stops and reaps any in-flight status probe.
///
/// # Errors
///
/// Returns an error if the timer cannot be read or systemd cannot report its status.
pub fn schedule_cancellable(cancel: &CancelHandle) -> Result<ScheduleStatus> {
    schedule::status(Some(cancel))
}

pub use crate::repo::{EXPECTED_TARGET_ENV, ExpectedBackupTarget};
pub use holo_log::size;

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    use super::*;
    use crate::restic::Snapshot;

    #[test]
    fn display_and_remote_published_state_match_variants() {
        for (state, text, published) in [
            (LocalRunState::Complete, "complete", true),
            (LocalRunState::Failed(2), "failed: 2", true),
            (LocalRunState::Incomplete, "incomplete", false),
            (LocalRunState::Unreadable("bad".into()), "unreadable", false),
        ] {
            assert_eq!(state.to_string(), text);
            let run = RemoteRun {
                name: "20261201T030000Z".into(),
                state,
                apps: 1,
                bytes: 10,
            };
            assert_eq!(run.is_published(), published);
        }
    }

    #[test]
    fn config_accessors_report_local_remote_and_mtime_values() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let bak = root.join("bak");
        fs::create_dir_all(bak.join("repo/snapshots")).unwrap();
        let cfg = Config::load_from(root.join("config.toml"), |name| match name {
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_KEEP_LOCAL" => Some("1".to_owned()),
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".to_owned()),
            "HOLO_HOSTNAME" => Some("box1".to_owned()),
            _ => None,
        })
        .unwrap();
        assert!(local_enabled(&cfg));
        assert_eq!(local_repo_dir(&cfg), Some(bak.join("repo")));
        assert_eq!(effective_host(&cfg).as_deref(), Some("box1"));
        assert_eq!(
            remote_location(&cfg).as_deref(),
            Some("r2:bucket/box1/repo")
        );
        assert!(repo_snapshots_mtime(&cfg).is_some());

        let cfg_direct = Config::load_from(root.join("direct.toml"), |name| match name {
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_KEEP_LOCAL" => Some("0".to_owned()),
            _ => None,
        })
        .unwrap();
        assert!(!local_enabled(&cfg_direct));
        assert_eq!(remote_location(&cfg_direct), None);
        assert_eq!(repo_snapshots_mtime(&cfg_direct), None);
    }

    #[test]
    fn groups_to_local_filters_by_host_and_maps_states() {
        let snaps: Vec<Snapshot> = serde_json::from_str(
            r#"[
              {"id":"c1","hostname":"box1","tags":["holo","run:20261202T030000Z","kind:config","state:complete","apps:1","complete_apps:1","bytes:100","modes:live"]},
              {"id":"a1","hostname":"box1","tags":["holo","run:20261202T030000Z","kind:app","app:plex","stack:media","mode:live"]},
              {"id":"c2","hostname":"other","tags":["holo","run:20261201T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}
            ]"#,
        )
        .unwrap();
        let rows = groups_to_local(repo::group_snapshots(snaps), "box1");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "20261202T030000Z");
        assert_eq!(rows[0].state, LocalRunState::Complete);
        assert_eq!(rows[0].apps, 1);
        assert_eq!(rows[0].bytes, 100);
        assert_eq!(rows[0].modes, "live");
    }

    #[test]
    fn overview_queries_local_remote_and_schedule_via_isolated_tools() {
        const PROBE_ENV: &str = "HOLO_TEST_OVERVIEW_PROBE";
        if let Some(root_raw) = std::env::var_os(PROBE_ENV) {
            run_overview_probe(&std::path::PathBuf::from(root_raw));
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let bin_dir = tempfile::tempdir_in(exe.parent().unwrap()).unwrap();
        let root = bin_dir.path().canonicalize().unwrap();
        let fake_restic = root.join("restic");
        fs::write(
            &fake_restic,
            r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
printf '[{"id":"c1","hostname":"box1","tags":["holo","run:20261202T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},{"id":"c2","hostname":"other","tags":["holo","run:20261201T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
"#,
        )
        .unwrap();
        fs::set_permissions(&fake_restic, fs::Permissions::from_mode(0o755)).unwrap();

        let fake_rclone = root.join("rclone");
        fs::write(&fake_rclone, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&fake_rclone, fs::Permissions::from_mode(0o755)).unwrap();

        let out = Command::new(&exe)
            .args([
                "--exact",
                "overview::tests::overview_queries_local_remote_and_schedule_via_isolated_tools",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &root)
            .env("TMPDIR", &root)
            .env("XDG_CONFIG_HOME", root.join("xdg"))
            .env("XDG_CACHE_HOME", root.join("cache"))
            .env("RESTIC_PASSWORD", "test-pass")
            .env(PROBE_ENV, &root)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn overview_cfg(
        path: std::path::PathBuf,
        bak: &std::path::Path,
        keep_local: &str,
        remote: Option<&str>,
    ) -> Config {
        Config::load_from(path, |name| match name {
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_KEEP_LOCAL" => Some(keep_local.to_owned()),
            "HOLO_BACKUP_REMOTE" => remote.map(str::to_owned),
            "HOLO_HOSTNAME" => Some("box1".to_owned()),
            _ => None,
        })
        .unwrap()
    }

    fn run_overview_probe(root: &std::path::Path) {
        let bak = root.join("bak");
        let cancel = CancelHandle::new();

        let empty_cfg = overview_cfg(
            root.join("empty.toml"),
            &root.join("missing-bak"),
            "1",
            None,
        );
        assert_eq!(local_runs(&empty_cfg).unwrap(), []);
        assert!(remote_runs(&empty_cfg).unwrap().is_none());

        fs::create_dir_all(bak.join("repo")).unwrap();
        fs::write(bak.join("repo/config"), "{}").unwrap();
        let direct_cfg = overview_cfg(root.join("direct.toml"), &bak, "0", None);
        assert_eq!(local_runs(&direct_cfg).unwrap(), []);

        let cfg = overview_cfg(root.join("config.toml"), &bak, "1", Some("r2:bucket"));
        assert_active_overview(&cfg, &cancel);
    }

    fn assert_active_overview(cfg: &Config, cancel: &CancelHandle) {
        let local = local_runs(cfg).unwrap();
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].name, "20261202T030000Z");
        assert_eq!(local_runs_cancellable(cfg, cancel).unwrap(), local);
        assert_active_remote_and_schedule(cfg, cancel);
    }

    fn assert_active_remote_and_schedule(cfg: &Config, cancel: &CancelHandle) {
        let remote = remote_runs(cfg).unwrap().unwrap();
        assert_eq!(remote.location, "r2:bucket/box1/repo");
        assert_eq!(remote.runs.len(), 1);
        assert_eq!(remote.runs[0].name, "20261202T030000Z");
        assert_eq!(
            remote_runs_cancellable(cfg, cancel).unwrap().unwrap().runs,
            remote.runs
        );
        assert!(matches!(schedule().unwrap(), ScheduleStatus::Off));
        assert!(matches!(
            schedule_cancellable(cancel).unwrap(),
            ScheduleStatus::Off
        ));
    }
}

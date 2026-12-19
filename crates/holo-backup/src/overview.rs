//! Read-only backup summaries for the command line and terminal UI.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use holo_config::{Config, Key};
use holo_sys::process::CancelHandle;

use crate::manifest::{self, Kind, Manifest, Status, is_timestamp};
use crate::{rclone, remote, schedule};

/// The state of a run in the local backup folder.
#[derive(Debug)]
pub enum LocalRunState {
    /// The run finished and every app archive succeeded.
    Complete,
    /// The run finished with this many failed app archives.
    Failed(usize),
    /// The run folder still has its `.partial` suffix.
    Incomplete,
    /// The run's manifest could not be read or understood.
    Unreadable(anyhow::Error),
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

/// A run in `backup_dir`.
#[derive(Debug)]
pub struct LocalRun {
    /// Run folder name, including `.partial` if present.
    pub name: String,
    /// State of the run.
    pub state: LocalRunState,
    /// Number of app archives recorded in the manifest.
    pub apps: usize,
    /// Archive bytes from the manifest, or regular file bytes for a partial run.
    pub bytes: u64,
    /// Comma-separated app backup modes.
    pub modes: String,
}

impl LocalRun {
    /// Run name without a trailing `.partial` suffix.
    #[must_use]
    pub fn base_name(&self) -> &str {
        self.name.strip_suffix(".partial").unwrap_or(&self.name)
    }

    /// Whether this local folder is the unfinished `.partial` copy of `name`.
    #[must_use]
    pub fn is_partial_of(&self, name: &str) -> bool {
        self.name.strip_suffix(".partial") == Some(name)
    }
}

/// Whether `local` holds an unfinished `<name>.partial` folder, which
/// `holo backup download` refuses to replace.
#[must_use]
pub fn has_partial_copy(local: &[LocalRun], name: &str) -> bool {
    local.iter().any(|run| run.is_partial_of(name))
}

/// A run in the host folder on the backup remote.
#[derive(Debug)]
pub struct RemoteRun {
    /// Run folder name.
    pub name: String,
    /// Whether the remote has a manifest for the run.
    pub uploaded: bool,
    /// Total bytes of the files in the run.
    pub bytes: u64,
}

impl RemoteRun {
    /// Display label for the state of the remote copy.
    #[must_use]
    pub const fn state(&self) -> &'static str {
        if self.uploaded {
            "uploaded"
        } else {
            "incomplete"
        }
    }
}

/// A listing of the host folder on the backup remote.
#[derive(Debug)]
pub struct RemoteList {
    /// The full remote path, including the host folder.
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

/// Reads the local runs, newest first, without taking the backup lock.
///
/// # Errors
///
/// Returns an error if `backup_dir` is unset or its folders cannot be listed.
/// A run that cannot be read stays in the list with zero apps and bytes.
pub fn local_runs(config: &Config) -> Result<Vec<LocalRun>> {
    Ok(local_listing(&configured_dir(config)?)?.collect())
}

pub(crate) fn local_listing(base: &Path) -> Result<impl Iterator<Item = LocalRun> + use<>> {
    Ok(run_folders(base)?
        .into_iter()
        .map(|(name, dir)| summarize_local(name, &dir)))
}

fn summarize_local(name: String, dir: &Path) -> LocalRun {
    let read = if is_partial(dir) {
        folder_size(dir).map(|bytes| (LocalRunState::Incomplete, bytes))
    } else {
        match Manifest::read(dir) {
            Ok(manifest) => return summarize_manifest(name, &manifest),
            Err(err) => Err(err),
        }
    };
    let (state, bytes) = read
        .with_context(|| format!("read run {name}"))
        .unwrap_or_else(|err| (LocalRunState::Unreadable(err), 0));
    LocalRun {
        name,
        state,
        apps: 0,
        bytes,
        modes: String::new(),
    }
}

fn summarize_manifest(name: String, manifest: &Manifest) -> LocalRun {
    let apps = manifest
        .archives
        .iter()
        .filter(|archive| archive.kind == Kind::App);
    let failed = apps
        .clone()
        .filter(|archive| archive.status == Status::Failed)
        .count();
    let state = if failed == 0 {
        LocalRunState::Complete
    } else {
        LocalRunState::Failed(failed)
    };
    let bytes = manifest
        .archives
        .iter()
        .map(|archive| archive.size)
        .fold(0, u64::saturating_add);
    let modes: BTreeSet<_> = apps.clone().map(|archive| archive.mode.as_str()).collect();
    LocalRun {
        name,
        state,
        apps: apps.count(),
        bytes,
        modes: modes.into_iter().collect::<Vec<_>>().join(","),
    }
}

fn folder_size(dir: &Path) -> Result<u64> {
    let mut bytes = 0_u64;
    for entry in ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .build()
    {
        let entry = entry.with_context(|| format!("read files in {}", dir.display()))?;
        if entry.file_type().is_some_and(|kind| kind.is_file()) {
            bytes = bytes.saturating_add(entry.metadata()?.len());
        }
    }
    Ok(bytes)
}

pub(crate) fn configured_dir(config: &Config) -> Result<PathBuf> {
    config
        .backup_dir()
        .context("set backup_dir with `holo config set backup_dir <path>`")
}

pub(crate) fn run_folders(base: &Path) -> Result<Vec<(String, PathBuf)>> {
    let entries = match fs::read_dir(base) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("read {}", base.display())),
    };
    let mut runs = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if is_timestamp(name.strip_suffix(".partial").unwrap_or(&name).as_bytes())
            && entry.file_type()?.is_dir()
        {
            runs.push((name, entry.path()));
        }
    }
    runs.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    Ok(runs)
}

pub(crate) fn is_partial(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "partial")
}

/// Lists the host's remote runs quietly, or returns `None` without a remote.
///
/// # Errors
///
/// Returns an error if the host path cannot be built, rclone fails, or its
/// listing cannot be read.
pub fn remote_runs(config: &Config) -> Result<Option<RemoteList>> {
    remote_runs_with(config, None)
}

/// Like [`remote_runs`], running `rclone` under `cancel` so a TUI exit or
/// restart stops and reaps any in-flight remote listing.
///
/// # Errors
///
/// Returns an error if the host path cannot be built, rclone fails, or its
/// listing cannot be read.
pub fn remote_runs_cancellable(
    config: &Config,
    cancel: &CancelHandle,
) -> Result<Option<RemoteList>> {
    remote_runs_with(config, Some(cancel))
}

fn remote_runs_with(config: &Config, cancel: Option<&CancelHandle>) -> Result<Option<RemoteList>> {
    let Some(address) = config.get(Key::BackupRemote) else {
        return Ok(None);
    };
    let location = rclone::host_path(address, &manifest::host_name(config)?)?;
    let runs = remote::quiet_runs(address, &location, cancel)?;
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

pub use holo_log::size;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_manifest_stays_in_the_local_list() {
        let dir = tempfile::tempdir().unwrap();
        let name = "20261201T030000Z";
        let run = dir.path().join(name);
        fs::create_dir(&run).unwrap();
        fs::write(run.join(manifest::MANIFEST_FILE), "invalid").unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |key| {
            (key == "HOLO_BACKUP_DIR").then(|| dir.path().display().to_string())
        })
        .unwrap();

        let runs = local_runs(&config).unwrap();
        let [run] = runs.as_slice() else {
            panic!("expected one run, got {runs:?}");
        };
        assert_eq!(run.name, name);
        assert_eq!(run.state.to_string(), "unreadable");
        let LocalRunState::Unreadable(err) = &run.state else {
            panic!("expected unreadable, got {:?}", run.state);
        };
        assert_eq!(
            format!("{err:#}"),
            format!("read run {name}: invalid run manifest")
        );
    }

    #[test]
    fn an_unreadable_partial_run_does_not_hide_the_others() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let healthy = "20261201T030000Z";
        let partial = "20261202T030000Z.partial";
        let config = Config::load_from(dir.path().join("config.toml"), |key| match key {
            "HOLO_BACKUP_DIR" => Some(dir.path().display().to_string()),
            "HOLO_HOSTNAME" => Some("test-host".to_owned()),
            _ => None,
        })
        .unwrap();
        let manifest = Manifest::new(&config, "1.0.0", healthy.to_owned()).unwrap();
        manifest::Run::start(dir.path(), healthy)
            .unwrap()
            .finish(&manifest)
            .unwrap();
        let closed = dir.path().join(partial).join("closed");
        fs::create_dir_all(closed.join("inner")).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&closed).is_ok() {
            // Root can read the folder anyway.
            fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let runs = local_runs(&config);
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
        let names: Vec<_> = runs
            .unwrap()
            .into_iter()
            .map(|run| (run.name, run.state.to_string()))
            .collect();
        assert!(
            names.contains(&(partial.to_owned(), "unreadable".to_owned())),
            "{names:?}"
        );
        assert!(
            names.contains(&(healthy.to_owned(), "complete".to_owned())),
            "{names:?}"
        );
    }
}

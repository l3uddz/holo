//! Repository paths, tag encoding, canonical snapshot grouping, and init logic.

use std::collections::BTreeMap;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{Config, Key};
use holo_sys::xdg;
use serde::{Deserialize, Serialize};

use crate::manifest::is_timestamp;
use crate::overview;
use crate::rclone;
use crate::restic::{Restic, Snapshot, ensure_private_dir};
use crate::retention::{RepoRun, RunHealth};
use crate::signals::Interrupt;

pub use holo_docker_core::EXPECTED_BACKUP_TARGET_ENV as EXPECTED_TARGET_ENV;

pub(crate) const LOCAL_REPO_SUBDIR: &str = "repo";
pub(crate) const TAG_HOLO: &str = "holo";
pub(crate) const TAG_KIND_APP: &str = "kind:app";
pub(crate) const TAG_KIND_CONFIG: &str = "kind:config";
pub(crate) const TAG_STATE_PENDING: &str = "state:pending";
pub(crate) const TAG_STATE_COMPLETE: &str = "state:complete";

/// Repository identity bound to a backup-run action before spawning a child.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpectedBackupTarget {
    /// Local repository `<backup_dir>/repo` for `host` (requires
    /// `backup_keep_local >= 1`).
    Local {
        /// Expected local repository path (`<backup_dir>/repo`).
        folder: Option<PathBuf>,
        /// Expected effective host name.
        host: Option<String>,
    },
    /// Remote repository `<backup_remote>/<host>/repo`.
    Remote(Option<String>),
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum WireExpectedTarget {
    Local {
        folder_bytes: Option<Vec<u8>>,
        host: Option<String>,
    },
    Remote {
        location: Option<String>,
    },
}

impl ExpectedBackupTarget {
    /// Encodes the bound target for transport in [`EXPECTED_TARGET_ENV`].
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn encode(&self) -> Result<String> {
        let wire = match self {
            Self::Local { folder, host } => WireExpectedTarget::Local {
                folder_bytes: folder
                    .as_ref()
                    .map(|path| path.as_os_str().as_bytes().to_vec()),
                host: host.clone(),
            },
            Self::Remote(location) => WireExpectedTarget::Remote {
                location: location.clone(),
            },
        };
        serde_json::to_string(&wire).context("encode expected backup target")
    }

    /// Decodes a target previously produced by [`Self::encode`].
    ///
    /// # Errors
    ///
    /// Returns an error if `raw` is not valid encoded target JSON.
    pub fn decode(raw: &str) -> Result<Self> {
        let wire: WireExpectedTarget =
            serde_json::from_str(raw).context("decode expected backup target")?;
        Ok(match wire {
            WireExpectedTarget::Local { folder_bytes, host } => Self::Local {
                folder: folder_bytes.map(|bytes| PathBuf::from(OsString::from_vec(bytes))),
                host,
            },
            WireExpectedTarget::Remote { location } => Self::Remote(location),
        })
    }

    /// Whether `config` currently resolves to this exact repository identity.
    #[must_use]
    pub fn matches_config(&self, config: &Config) -> bool {
        match self {
            Self::Remote(expected) => {
                expected.is_some() && overview::remote_location(config) == *expected
            }
            Self::Local { folder, host } => {
                folder.is_some()
                    && host.is_some()
                    && overview::local_enabled(config)
                    && overview::local_repo_dir(config) == *folder
                    && overview::effective_host(config) == *host
            }
        }
    }

    pub(crate) fn matches_selected(&self, target: &RepoTarget, host: &str) -> bool {
        match self {
            Self::Remote(Some(expected)) => {
                matches!(target, RepoTarget::Remote { rclone_path, .. } if rclone_path == expected)
            }
            Self::Local {
                folder: Some(expected_folder),
                host: Some(expected_host),
            } => {
                matches!(target, RepoTarget::Local(path) if path == expected_folder)
                    && expected_host == host
            }
            _ => false,
        }
    }
}

/// Parses [`EXPECTED_TARGET_ENV`] when set, failing closed on invalid values.
pub(crate) fn parse_expected_target_env() -> Result<Option<ExpectedBackupTarget>> {
    parse_target_env(env::var_os(EXPECTED_TARGET_ENV).as_deref())
}

fn parse_target_env(raw: Option<&OsStr>) -> Result<Option<ExpectedBackupTarget>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let text = raw
        .to_str()
        .context("invalid HOLO_EXPECTED_BACKUP_TARGET; refusing to select backup repository")?;
    let expected = ExpectedBackupTarget::decode(text)
        .context("invalid HOLO_EXPECTED_BACKUP_TARGET; refusing to select backup repository")?;
    Ok(Some(expected))
}

/// Validates [`EXPECTED_TARGET_ENV`] (when present) against the repository
/// selected by the child process, failing closed on any mismatch or malformed
/// value.
pub(crate) fn verify_env_matches(target: &RepoTarget, host: &str) -> Result<()> {
    verify_target_env(env::var_os(EXPECTED_TARGET_ENV).as_deref(), target, host)
}

fn verify_target_env(raw: Option<&OsStr>, target: &RepoTarget, host: &str) -> Result<()> {
    let Some(expected) = parse_target_env(raw)? else {
        return Ok(());
    };
    ensure!(
        expected.matches_selected(target, host),
        "backup repository changed before the command started; action cancelled"
    );
    Ok(())
}

/// Resolved Restic repository target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RepoTarget {
    Local(PathBuf),
    Remote {
        /// Restic `-r` URL (`rclone:<backup_remote>/<host>/repo`).
        url: String,
        /// Bare `rclone` path (`<backup_remote>/<host>/repo`) for the bridge.
        rclone_path: String,
    },
}

impl RepoTarget {
    pub(crate) fn restic_arg(&self) -> String {
        match self {
            Self::Local(path) => path.display().to_string(),
            Self::Remote { url, .. } => url.clone(),
        }
    }

    pub(crate) const fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }

    pub(crate) fn local_path(&self) -> Option<&Path> {
        match self {
            Self::Local(path) => Some(path),
            Self::Remote { .. } => None,
        }
    }

    pub(crate) fn rclone_path(&self) -> Option<&str> {
        match self {
            Self::Local(_) => None,
            Self::Remote { rclone_path, .. } => Some(rclone_path),
        }
    }
}

/// Returns `<backup_dir>/repo`.
pub(crate) fn local_repo_path(config: &Config) -> Result<PathBuf> {
    let dir = config.backup_dir().context(
        "backup_dir is not set. Set backup_dir with `holo config set backup_dir <path>`",
    )?;
    Ok(dir.join(LOCAL_REPO_SUBDIR))
}

/// Returns `RepoTarget::Remote` for `<backup_remote>/<host>/repo`.
pub(crate) fn remote_repo(config: &Config, host: &str) -> Result<RepoTarget> {
    let remote = config.get(Key::BackupRemote).context(
        "backup_remote is not set. Set backup_remote with `holo config set backup_remote <remote>`",
    )?;
    let host_dir = rclone::host_path(remote, host)?;
    let rclone_path = format!("{host_dir}/{LOCAL_REPO_SUBDIR}");
    Ok(RepoTarget::Remote {
        url: format!("rclone:{rclone_path}"),
        rclone_path,
    })
}

/// Resolves Restic's cache directory (`RESTIC_CACHE_DIR` if non-empty, else
/// `$XDG_CACHE_HOME/holo/restic`, else `$HOME/.cache/holo/restic`).
pub(crate) fn cache_dir() -> PathBuf {
    if let Some(custom) = env::var_os("RESTIC_CACHE_DIR").filter(|val| !val.is_empty()) {
        return crate::restic::normalize_dir_path(Path::new(&custom));
    }
    xdg::cache_home(|name| env::var_os(name))
        .unwrap_or_else(env::temp_dir)
        .join("holo")
        .join("restic")
}

/// Resolves host-owned disk temp directory for helper pack staging and
/// `/var/tmp/holo/excludes` (`$XDG_CACHE_HOME/holo/restic-tmp`).
pub(crate) fn temp_dir() -> PathBuf {
    xdg::cache_home(|name| env::var_os(name))
        .unwrap_or_else(env::temp_dir)
        .join("holo")
        .join("restic-tmp")
}

/// Selects the active repository following `backup_keep_local`:
/// - `remote_flag || host_flag || backup_keep_local == 0` -> remote repo
/// - otherwise -> local `<backup_dir>/repo`
///
/// Also returns a leftover `<backup_dir>/repo` path when `backup_keep_local == 0`
/// and `<backup_dir>/repo` still exists on disk so callers can warn once.
pub(crate) fn select_active(
    config: &Config,
    host: &str,
    remote_flag: bool,
    host_flag: bool,
) -> Result<(RepoTarget, Option<PathBuf>)> {
    select_active_with(
        config,
        host,
        remote_flag,
        host_flag,
        env::var_os(EXPECTED_TARGET_ENV).as_deref(),
        Path::exists,
    )
}

fn select_active_with(
    config: &Config,
    host: &str,
    remote_flag: bool,
    host_flag: bool,
    expected_env: Option<&OsStr>,
    leftover_exists: impl FnOnce(&Path) -> bool,
) -> Result<(RepoTarget, Option<PathBuf>)> {
    let keep_local = keep_local_count(config)?;
    let use_remote = remote_flag || host_flag || keep_local == 0;
    let target = if use_remote {
        remote_repo(config, host)?
    } else {
        RepoTarget::Local(local_repo_path(config)?)
    };
    verify_target_env(expected_env, &target, host)?;
    let leftover = if use_remote && !remote_flag && !host_flag && keep_local == 0 {
        config
            .backup_dir()
            .map(|dir| dir.join(LOCAL_REPO_SUBDIR))
            .filter(|path| leftover_exists(path))
    } else {
        None
    };
    Ok((target, leftover))
}

pub(crate) fn keep_local_count(config: &Config) -> Result<usize> {
    config
        .get(Key::BackupKeepLocal)
        .context("backup_keep_local is not set")?
        .parse()
        .context("read backup_keep_local")
}

/// Encodes an app name for Restic's comma-delimited `--tag` flag (`%` -> `%25`,
/// `,` -> `%2C`).
pub(crate) fn encode_app_tag(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '%' => out.push_str("%25"),
            ',' => out.push_str("%2C"),
            other => out.push(other),
        }
    }
    out
}

/// Decodes an `app:` tag value produced by [`encode_app_tag`].
pub(crate) fn decode_app_tag(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('%') {
            let hex = after.get(..2)?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            out.push(char::from(value));
            rest = &after[2..];
        } else {
            let mut chars = rest.chars();
            let ch = chars.next()?;
            out.push(ch);
            rest = chars.as_str();
        }
    }
    Some(out)
}

pub(crate) fn build_app_tags(run: &str, app: &str, stack: &str, mode: &str) -> Vec<String> {
    vec![
        TAG_HOLO.to_owned(),
        format!("run:{run}"),
        TAG_KIND_APP.to_owned(),
        format!("app:{}", encode_app_tag(app)),
        format!("stack:{stack}"),
        format!("mode:{mode}"),
    ]
}

pub(crate) fn build_config_tags(
    run: &str,
    apps_total: usize,
    complete_apps: usize,
    logical_bytes: u64,
    modes: &[String],
) -> Vec<String> {
    let modes_value = if modes.is_empty() {
        "none".to_owned()
    } else {
        modes.join("+")
    };
    vec![
        TAG_HOLO.to_owned(),
        format!("run:{run}"),
        TAG_KIND_CONFIG.to_owned(),
        TAG_STATE_PENDING.to_owned(),
        format!("apps:{apps_total}"),
        format!("complete_apps:{complete_apps}"),
        format!("bytes:{logical_bytes}"),
        format!("modes:{modes_value}"),
    ]
}

/// Published state encoded in `kind:config` snapshot tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunState {
    Complete,
    Failed(usize),
    Incomplete,
}

impl RunState {
    pub(crate) const fn health(self) -> RunHealth {
        match self {
            Self::Complete => RunHealth::Healthy,
            Self::Failed(_) => RunHealth::Failed,
            Self::Incomplete => RunHealth::Incomplete,
        }
    }

    pub(crate) fn display(self) -> String {
        match self {
            Self::Complete => "complete".to_owned(),
            Self::Failed(count) => format!("failed: {count}"),
            Self::Incomplete => "incomplete".to_owned(),
        }
    }
}

/// One `kind:app` snapshot inside a [`GroupedRun`].
#[derive(Debug, Clone)]
pub(crate) struct AppSnapshot {
    pub app: String,
    pub stack: String,
    pub mode: String,
    pub snapshot: Snapshot,
}

/// Summary tags parsed from a promoted `kind:config` snapshot for fast `ls`
/// and TUI refreshes without running `restic dump`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigSummaryTags {
    pub state: RunState,
    pub apps_total: usize,
    pub complete_apps: usize,
    pub logical_bytes: u64,
    pub modes: Vec<String>,
}

/// Snapshots belonging to one `(host, run_time)` pair inside one repository.
#[derive(Debug, Clone)]
pub(crate) struct GroupedRun {
    pub host: String,
    pub time: String,
    /// Authoritative promoted `kind:config` snapshot (if published).
    pub config: Option<Snapshot>,
    /// Parsed summary tags from `config` (None if missing or unreadable).
    pub config_tags: Option<ConfigSummaryTags>,
    /// Any additional promoted `kind:config` snapshots sharing `(host, time)`
    /// (kept separate from `pending_configs` so routine cleanup never deletes
    /// conflicting promoted snapshots; only forgotten when the run itself expires).
    pub extra_configs: Vec<Snapshot>,
    /// Any `state:pending` `kind:config` snapshots for this run (cleaned up
    /// during maintenance/forget; ignored when `config` is present).
    pub pending_configs: Vec<Snapshot>,
    /// Completed `kind:app` snapshots present in this repository.
    pub apps: Vec<AppSnapshot>,
}

impl GroupedRun {
    /// Effective run state in this repository. A promoted `kind:config` counts
    /// as incomplete if conflicting promoted configs exist or fewer `kind:app`
    /// snapshots exist than `complete_apps`.
    pub(crate) fn state(&self) -> RunState {
        if !self.extra_configs.is_empty() {
            return RunState::Incomplete;
        }
        let Some(tags) = &self.config_tags else {
            return RunState::Incomplete;
        };
        if self.apps.len() < tags.complete_apps {
            return RunState::Incomplete;
        }
        tags.state
    }

    pub(crate) fn is_published(&self) -> bool {
        self.state() != RunState::Incomplete
    }

    pub(crate) fn has_unreadable_config(&self) -> bool {
        self.config.is_some() && self.config_tags.is_none()
    }

    pub(crate) fn to_repo_run(&self) -> RepoRun {
        RepoRun {
            time: self.time.clone(),
            host: self.host.clone(),
            health: self.state().health(),
        }
    }

    pub(crate) fn app_count(&self) -> usize {
        self.config_tags
            .as_ref()
            .map_or(self.apps.len(), |tags| tags.apps_total)
    }

    pub(crate) fn logical_bytes(&self) -> u64 {
        self.config_tags.as_ref().map_or_else(
            || {
                self.apps
                    .iter()
                    .filter_map(|app| app.snapshot.summary.as_ref())
                    .map(|sum| sum.total_bytes_processed)
                    .sum()
            },
            |tags| tags.logical_bytes,
        )
    }

    pub(crate) fn modes(&self) -> Vec<String> {
        if let Some(tags) = &self.config_tags {
            return tags.modes.clone();
        }
        let mut modes: Vec<String> = self.apps.iter().map(|app| app.mode.clone()).collect();
        modes.sort();
        modes.dedup();
        modes
    }

    /// All `kind:config` snapshot IDs (promoted, extra promoted siblings, and
    /// any redundant pending ones) to forget in Phase 1 (unpublish first).
    pub(crate) fn config_snapshot_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .config
            .iter()
            .chain(&self.extra_configs)
            .chain(&self.pending_configs)
            .map(|snap| snap.id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// All `kind:app` snapshot IDs to forget in Phase 2.
    pub(crate) fn app_snapshot_ids(&self) -> Vec<String> {
        self.apps
            .iter()
            .map(|app| app.snapshot.id.clone())
            .collect()
    }

    /// Resolves a completed app snapshot in this repo by `canonical_id` (or
    /// exact `id`) plus `app` and `stack` tags.
    pub(crate) fn find_app(
        &self,
        app: &str,
        stack: &str,
        expected_canonical: &str,
    ) -> Option<&Snapshot> {
        self.apps
            .iter()
            .find(|entry| {
                entry.app == app
                    && entry.stack == stack
                    && (entry.snapshot.canonical_id() == expected_canonical
                        || entry.snapshot.id == expected_canonical)
            })
            .map(|entry| &entry.snapshot)
    }
}

/// Groups raw Restic snapshots tagged `holo` by `(hostname, run:<time>)`,
/// preferring promoted `kind:config` snapshots over leftover `state:pending`
/// siblings.
pub(crate) fn group_snapshots(snapshots: Vec<Snapshot>) -> Vec<GroupedRun> {
    let mut map: BTreeMap<(String, String), GroupedRun> = BTreeMap::new();
    for snap in snapshots {
        if !snap.has_tag(TAG_HOLO) {
            continue;
        }
        let Some(run_time) = snap
            .tag_value("run:")
            .filter(|t| is_timestamp(t.as_bytes()))
        else {
            continue;
        };
        let key = (snap.hostname.clone(), run_time.to_owned());
        let entry = map.entry(key).or_insert_with(|| GroupedRun {
            host: snap.hostname.clone(),
            time: run_time.to_owned(),
            config: None,
            config_tags: None,
            extra_configs: Vec::new(),
            pending_configs: Vec::new(),
            apps: Vec::new(),
        });
        insert_snapshot(entry, snap);
    }
    let mut runs: Vec<GroupedRun> = map.into_values().collect();
    runs.sort_by(|a, b| b.time.cmp(&a.time).then_with(|| a.host.cmp(&b.host)));
    runs
}

fn insert_snapshot(group: &mut GroupedRun, snap: Snapshot) {
    if snap.has_tag(TAG_KIND_CONFIG) {
        if snap.has_tag(TAG_STATE_PENDING) {
            group.pending_configs.push(snap);
        } else if group.config.is_none() {
            group.config_tags = parse_config_summary_tags(&snap);
            group.config = Some(snap);
        } else {
            group.extra_configs.push(snap);
        }
    } else if snap.has_tag(TAG_KIND_APP)
        && let Some(app_raw) = snap.tag_value("app:")
        && let Some(app) = decode_app_tag(app_raw)
        && let Some(stack) = snap.tag_value("stack:")
    {
        let mode = snap.tag_value("mode:").unwrap_or("unknown").to_owned();
        group.apps.push(AppSnapshot {
            app,
            stack: stack.to_owned(),
            mode,
            snapshot: snap,
        });
    }
}

fn parse_config_summary_tags(snap: &Snapshot) -> Option<ConfigSummaryTags> {
    let state = parse_state_tag(snap)?;
    let apps_total = snap.tag_value("apps:")?.parse().ok()?;
    let complete_apps = snap.tag_value("complete_apps:")?.parse().ok()?;
    let logical_bytes = snap.tag_value("bytes:")?.parse().ok()?;
    let modes_raw = snap.tag_value("modes:")?;
    let modes = if modes_raw == "none" {
        Vec::new()
    } else {
        modes_raw.split('+').map(str::to_owned).collect()
    };
    Some(ConfigSummaryTags {
        state,
        apps_total,
        complete_apps,
        logical_bytes,
        modes,
    })
}

fn parse_state_tag(snap: &Snapshot) -> Option<RunState> {
    if snap.has_tag(TAG_STATE_COMPLETE) {
        return Some(RunState::Complete);
    }
    let failed = snap.tag_value("state:failed:")?;
    let count: usize = failed.parse().ok()?;
    (count > 0).then_some(RunState::Failed(count))
}

/// Checks whether two promoted `kind:config` snapshots across repositories
/// represent the exact same promoted config snapshot (`canonical_id` + summary tags).
pub(crate) fn config_matches(local: &Snapshot, remote: &Snapshot) -> bool {
    let local_tags = parse_config_summary_tags(local);
    local.canonical_id() == remote.canonical_id()
        && local.hostname == remote.hostname
        && local.tag_value("run:") == remote.tag_value("run:")
        && remote.has_tag(TAG_KIND_CONFIG)
        && !remote.has_tag(TAG_STATE_PENDING)
        && local_tags.is_some()
        && local_tags == parse_config_summary_tags(remote)
}

/// Checks whether a local `AppSnapshot` is present in `remote_run` using
/// canonical ID (`original.unwrap_or(id)`) plus host/run/app/stack tags.
pub(crate) fn app_present_in(local: &AppSnapshot, remote_run: &GroupedRun) -> bool {
    remote_run.host == local.snapshot.hostname
        && remote_run
            .find_app(&local.app, &local.stack, local.snapshot.canonical_id())
            .is_some()
}

/// Upload status of a local run relative to the remote repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UploadPlace {
    LocalOnly,
    Synced,
    RemoteIncomplete,
}

/// Determines whether `local` is completely mirrored in `remote` by matching
/// the promoted `kind:config` AND every completed `kind:app` snapshot via
/// canonical ID (`original.unwrap_or(id)`) and tags.
pub(crate) fn classify_upload(local: &GroupedRun, remote: Option<&GroupedRun>) -> UploadPlace {
    if local
        .config_tags
        .as_ref()
        .is_some_and(|tags| tags.complete_apps == 0)
    {
        return classify_upload_apps(local, remote, &[]);
    }
    let refs: Vec<&AppSnapshot> = local.apps.iter().collect();
    classify_upload_apps(local, remote, &refs)
}

/// Determines upload status for `local` against an explicit list of
/// manifest-authorized `kind:app` snapshots.
pub(crate) fn classify_upload_apps(
    local: &GroupedRun,
    remote: Option<&GroupedRun>,
    authorized_apps: &[&AppSnapshot],
) -> UploadPlace {
    let Some(remote) = remote else {
        return UploadPlace::LocalOnly;
    };
    let has_any = remote.config.is_some()
        || !remote.extra_configs.is_empty()
        || !remote.pending_configs.is_empty()
        || !remote.apps.is_empty();
    if !has_any {
        return UploadPlace::LocalOnly;
    }
    let config_ok = match (&local.config, &remote.config) {
        (Some(l_cfg), Some(r_cfg)) => config_matches(l_cfg, r_cfg),
        _ => false,
    };
    let expected_apps = local
        .config_tags
        .as_ref()
        .map_or(0, |tags| tags.complete_apps);
    let apps_ok = authorized_apps.len() >= expected_apps
        && remote.apps.len() >= expected_apps
        && authorized_apps
            .iter()
            .all(|app| app_present_in(app, remote));
    if config_ok && apps_ok {
        UploadPlace::Synced
    } else {
        UploadPlace::RemoteIncomplete
    }
}

/// Returns the newest completed `kind:app` snapshot ID for `(host, app, stack)`
/// to pass as `--parent` on the next backup of that app.
pub(crate) fn latest_app_parent(
    runs: &[GroupedRun],
    host: &str,
    app: &str,
    stack: &str,
) -> Option<String> {
    runs.iter()
        .filter(|run| run.host == host && run.is_published())
        .find_map(|run| {
            run.apps
                .iter()
                .find(|entry| entry.app == app && entry.stack == stack)
                .map(|entry| entry.snapshot.id.clone())
        })
}

/// Refuses a non-empty local directory at `<backup_dir>/repo` that does not
/// contain a Restic `config` file.
pub(crate) fn check_local_repo_dir(repo_dir: &Path) -> Result<bool> {
    let meta = match fs::symlink_metadata(repo_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(err).with_context(|| format!("inspect {}", repo_dir.display()));
        }
    };
    ensure!(
        meta.is_dir(),
        "{} exists and is not a directory",
        repo_dir.display()
    );
    let config_path = repo_dir.join("config");
    match fs::metadata(&config_path) {
        Ok(cfg_meta) if cfg_meta.is_file() => return Ok(true),
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(err).with_context(|| format!("inspect {}", config_path.display()));
        }
    }
    let mut entries =
        fs::read_dir(repo_dir).with_context(|| format!("read {}", repo_dir.display()))?;
    if entries.next().is_some() {
        bail!(
            "{} is not empty and is not a Restic repository (missing `config` file)",
            repo_dir.display()
        );
    }
    Ok(false)
}

/// Validates an existing repository before verification, pruning, removal, or
/// upload: enforces user-owned mode `0700` on local repositories and requires
/// Restic format version `>= 2`. Returns `Ok(true)` if the repository exists
/// and is valid, or `Ok(false)` if it does not exist yet.
pub(crate) fn validate_existing(
    restic: &Restic,
    config: &Config,
    target: &RepoTarget,
    interrupt: &Interrupt,
) -> Result<bool> {
    if let Some(local) = target.local_path() {
        if !check_local_repo_dir(local)? {
            return Ok(false);
        }
        ensure_private_dir(local)?;
    }
    let Some(version) = restic.repo_version(config, &target.restic_arg(), Some(interrupt))? else {
        return Ok(false);
    };
    ensure_v2_version(&target.restic_arg(), version)?;
    Ok(true)
}

/// Ensures `target` is initialized as a Restic v2 repository (and mode `0700`
/// for local repositories), copying chunker parameters from `align_from` when
/// that sibling repository already exists.
pub(crate) fn ensure_initialized(
    restic: &Restic,
    config: &Config,
    target: &RepoTarget,
    align_from: Option<&RepoTarget>,
    interrupt: &Interrupt,
) -> Result<bool> {
    if validate_existing(restic, config, target, interrupt)? {
        return Ok(false);
    }
    if let Some(local) = target.local_path() {
        ensure_private_dir(local)?;
    }
    let from_arg = resolve_chunker_source(restic, config, align_from, interrupt)?;
    restic.init(config, &target.restic_arg(), from_arg.as_deref(), interrupt)?;
    Ok(true)
}

fn ensure_v2_version(repo_arg: &str, version: u32) -> Result<()> {
    ensure!(
        version >= 2,
        "backup repository {repo_arg} uses Restic format version {version}; \
         holo requires repository version 2 (run `restic migrate upgrade_repo_v2`)"
    );
    Ok(())
}

fn resolve_chunker_source(
    restic: &Restic,
    config: &Config,
    align_from: Option<&RepoTarget>,
    interrupt: &Interrupt,
) -> Result<Option<String>> {
    let Some(source) = align_from else {
        return Ok(None);
    };
    let source_arg = source.restic_arg();
    if let Some(path) = source.local_path()
        && !check_local_repo_dir(path)?
    {
        return Ok(None);
    }
    let Some(version) = restic.repo_version(config, &source_arg, Some(interrupt))? else {
        return Ok(None);
    };
    ensure_v2_version(&source_arg, version)?;
    Ok(Some(source_arg))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(id: &str, orig: Option<&str>, host: &str, tags: &[&str]) -> Snapshot {
        Snapshot {
            id: id.to_owned(),
            original: orig.map(str::to_owned),
            hostname: host.to_owned(),
            tags: tags.iter().map(|s| (*s).to_owned()).collect(),
            summary: None,
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_restic_tags_keep_each_app_and_canonical_id_after_copy(
            names in proptest::collection::btree_set("app[éa-z0-9,%]{1,12},%2C", 1..10),
        ) {
            let mut snapshots = Vec::new();
            let mut expected = Vec::new();
            for (i, name) in names.into_iter().enumerate() {
                let original = format!("{i:064x}");
                let copy = format!("{:064x}", i + 100);
                let tags = build_app_tags("20260101T030000Z", &name, "media", "snapshot");
                // Restic splits each --tag argument at commas.
                let joined = tags.join(",");
                let fields: Vec<_> = joined.split(',').collect();
                snapshots.push(snap(&copy, Some(&original), "host", &fields));
                expected.push((name, original, copy));
            }
            let groups = group_snapshots(snapshots);
            assert_eq!(groups.len(), 1);
            let run = &groups[0];
            assert_eq!(run.apps.len(), expected.len());
            for (name, original, copy) in expected {
                let found = run.find_app(&name, "media", &original).unwrap();
                assert_eq!(found.id, copy);
                assert!(run.find_app(&name, "other", &original).is_none());
                assert!(run.find_app(&name, "media", &"f".repeat(64)).is_none());
            }
        }
    }

    #[test]
    fn encodes_and_decodes_commas_and_percents_in_app_tags() {
        for name in ["plex", "app,one", "100%real,app%2C"] {
            let encoded = encode_app_tag(name);
            assert!(!encoded.contains(','), "{encoded}");
            assert_eq!(decode_app_tag(&encoded).as_deref(), Some(name));
        }
    }

    #[test]
    fn promoted_config_matches_remote_copy_via_canonical_id() {
        // Local pending ID was `pending1`; `restic tag` produced `promoted2`
        // with original=`pending1`; `restic copy` produced `remote3` with
        // original=`pending1`.
        let local_snaps = vec![
            snap(
                "app_local",
                None,
                "nuc",
                &[
                    "holo",
                    "run:20261223T030000Z",
                    "kind:app",
                    "app:plex",
                    "stack:media",
                    "mode:snapshot",
                ],
            ),
            snap(
                "pending1",
                None,
                "nuc",
                &[
                    "holo",
                    "run:20261223T030000Z",
                    "kind:config",
                    "state:pending",
                    "apps:1",
                    "complete_apps:1",
                    "bytes:100",
                    "modes:snapshot",
                ],
            ),
            snap(
                "promoted2",
                Some("pending1"),
                "nuc",
                &[
                    "holo",
                    "run:20261223T030000Z",
                    "kind:config",
                    "state:complete",
                    "apps:1",
                    "complete_apps:1",
                    "bytes:100",
                    "modes:snapshot",
                ],
            ),
        ];
        let remote_snaps = vec![
            snap(
                "app_remote",
                Some("app_local"),
                "nuc",
                &[
                    "holo",
                    "run:20261223T030000Z",
                    "kind:app",
                    "app:plex",
                    "stack:media",
                    "mode:snapshot",
                ],
            ),
            snap(
                "remote3",
                Some("pending1"),
                "nuc",
                &[
                    "holo",
                    "run:20261223T030000Z",
                    "kind:config",
                    "state:complete",
                    "apps:1",
                    "complete_apps:1",
                    "bytes:100",
                    "modes:snapshot",
                ],
            ),
        ];
        let local_runs = group_snapshots(local_snaps);
        let remote_runs = group_snapshots(remote_snaps);
        assert_eq!(local_runs.len(), 1);
        assert_eq!(local_runs[0].state(), RunState::Complete);
        assert_eq!(local_runs[0].pending_configs.len(), 1);
        assert_eq!(
            classify_upload(&local_runs[0], Some(&remote_runs[0])),
            UploadPlace::Synced
        );
    }

    #[test]
    fn active_repo_follows_backup_keep_local_and_detects_leftover_local_repo() {
        let dir = tempfile::tempdir().unwrap();
        let backup_dir = dir.path().join("backups");
        fs::create_dir_all(backup_dir.join("repo")).unwrap();
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            format!(
                "backup_dir = \"{}\"\nbackup_remote = \"r2:bucket\"\nbackup_keep_local = \"0\"\n",
                backup_dir.display()
            ),
        )
        .unwrap();
        let config = Config::load_from(cfg_path, |_| None).unwrap();
        let (target, leftover) = select_active(&config, "nuc", false, false).unwrap();
        assert_eq!(
            target,
            RepoTarget::Remote {
                url: "rclone:r2:bucket/nuc/repo".to_owned(),
                rclone_path: "r2:bucket/nuc/repo".to_owned(),
            }
        );
        assert_eq!(leftover, Some(backup_dir.join("repo")));
    }

    #[test]
    fn non_empty_non_repo_local_dir_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("stray.txt"), "hi").unwrap();
        let err = check_local_repo_dir(dir.path()).unwrap_err().to_string();
        assert!(err.contains("not a Restic repository"), "{err}");
    }

    #[test]
    fn expected_backup_target_round_trips_and_enforces_exact_match() {
        // Non-UTF-8 Unix path round-trips losslessly.
        let raw_dir = PathBuf::from(OsString::from_vec(b"/srv/backups/\xff/repo".to_vec()));
        let local = ExpectedBackupTarget::Local {
            folder: Some(raw_dir.clone()),
            host: Some("host-a".into()),
        };
        let encoded_local = local.encode().unwrap();
        assert_eq!(ExpectedBackupTarget::decode(&encoded_local).unwrap(), local);

        let local_target = RepoTarget::Local(raw_dir);
        let remote_a = RepoTarget::Remote {
            url: "rclone:r2:bucket-a/host-a/repo".into(),
            rclone_path: "r2:bucket-a/host-a/repo".into(),
        };
        let remote_b = RepoTarget::Remote {
            url: "rclone:r2:bucket-b/host-a/repo".into(),
            rclone_path: "r2:bucket-b/host-a/repo".into(),
        };

        verify_target_env(Some(OsStr::new(&encoded_local)), &local_target, "host-a").unwrap();
        assert!(
            verify_target_env(Some(OsStr::new(&encoded_local)), &local_target, "host-b").is_err()
        );
        assert!(verify_target_env(Some(OsStr::new(&encoded_local)), &remote_a, "host-a").is_err());

        let expected_remote = ExpectedBackupTarget::Remote(Some("r2:bucket-a/host-a/repo".into()));
        let encoded_remote = expected_remote.encode().unwrap();
        verify_target_env(Some(OsStr::new(&encoded_remote)), &remote_a, "host-a").unwrap();
        let err = verify_target_env(Some(OsStr::new(&encoded_remote)), &remote_b, "host-a")
            .unwrap_err()
            .to_string();
        assert!(err.contains("backup repository changed"), "{err}");

        // Malformed or incomplete targets fail closed.
        assert!(verify_target_env(Some(OsStr::new("not-json")), &remote_a, "host-a").is_err());
        let unset = ExpectedBackupTarget::Remote(None).encode().unwrap();
        assert!(verify_target_env(Some(OsStr::new(&unset)), &remote_a, "host-a").is_err());
    }

    #[test]
    fn select_active_validates_expected_target_before_probing_leftover_local_repo() {
        let dir = crate::test_support::clean_tempdir();
        let backup_dir = dir.path().join("backups");
        let repo_dir = backup_dir.join("repo");
        fs::create_dir_all(&repo_dir).unwrap();
        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            format!(
                "backup_dir = \"{}\"\nbackup_remote = \"r2:bucket\"\nbackup_keep_local = \"0\"\n",
                backup_dir.display()
            ),
        )
        .unwrap();
        let config = Config::load_from(cfg_path, |_| None).unwrap();

        // Mismatched local-bound target under backup_keep_local = 0 must fail
        // before probing `<backup_dir>/repo` for leftover detection.
        let local_expected = ExpectedBackupTarget::Local {
            folder: Some(repo_dir.clone()),
            host: Some("nuc".into()),
        }
        .encode()
        .unwrap();
        let mut probed = false;
        let err = select_active_with(
            &config,
            "nuc",
            false,
            false,
            Some(OsStr::new(&local_expected)),
            |path| {
                probed = true;
                path.exists()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("backup repository changed"), "{err}");
        assert!(
            !probed,
            "select_active must not probe leftover local repo before target validation"
        );

        // Matching remote-bound target still probes and reports the leftover repo.
        let remote_expected = ExpectedBackupTarget::Remote(Some("r2:bucket/nuc/repo".into()))
            .encode()
            .unwrap();
        let mut probed_match = false;
        let (_, leftover) = select_active_with(
            &config,
            "nuc",
            false,
            false,
            Some(OsStr::new(&remote_expected)),
            |path| {
                probed_match = true;
                path.exists()
            },
        )
        .unwrap();
        assert!(probed_match);
        assert_eq!(leftover, Some(repo_dir));

        // Exhaustive remote_flag / host_flag / keep_local combinations for use_remote and leftover.
        let keep_one_path = dir.path().join("keep1.toml");
        fs::write(
            &keep_one_path,
            format!(
                "backup_dir = \"{}\"\nbackup_remote = \"r2:bucket\"\nbackup_keep_local = \"1\"\n",
                backup_dir.display()
            ),
        )
        .unwrap();
        let keep_one = Config::load_from(keep_one_path, |_| None).unwrap();
        for (cfg, remote_flag, host_flag, expect_remote, expect_leftover) in [
            (&keep_one, false, false, false, false),
            (&keep_one, true, false, true, false),
            (&keep_one, false, true, true, false),
            (&keep_one, true, true, true, false),
            (&config, true, false, true, false),
            (&config, false, true, true, false),
            (&config, true, true, true, false),
            (&config, false, false, true, true),
        ] {
            let (selected, found_leftover) =
                select_active_with(cfg, "nuc", remote_flag, host_flag, None, |_| true).unwrap();
            assert_eq!(
                (selected.is_remote(), found_leftover.is_some()),
                (expect_remote, expect_leftover),
                "case remote={remote_flag} host={host_flag}"
            );
        }
    }

    #[test]
    fn expected_backup_target_matches_config_checks_every_field() {
        let dir = crate::test_support::clean_tempdir();
        let bak = dir.path().join("bak");
        let cfg = Config::load_from(dir.path().join("config.toml"), |k| match k {
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_KEEP_LOCAL" => Some("1".to_owned()),
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".to_owned()),
            "HOLO_HOSTNAME" => Some("box1".to_owned()),
            _ => None,
        })
        .unwrap();
        let off_cfg = Config::load_from(dir.path().join("off.toml"), |k| match k {
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_KEEP_LOCAL" => Some("0".to_owned()),
            "HOLO_HOSTNAME" => Some("box1".to_owned()),
            _ => None,
        })
        .unwrap();

        let local_ok = ExpectedBackupTarget::Local {
            folder: Some(bak.join("repo")),
            host: Some("box1".into()),
        };
        assert!(local_ok.matches_config(&cfg));
        assert!(!local_ok.matches_config(&off_cfg));
        for bad in [
            ExpectedBackupTarget::Local {
                folder: None,
                host: Some("box1".into()),
            },
            ExpectedBackupTarget::Local {
                folder: Some(bak.join("repo")),
                host: None,
            },
            ExpectedBackupTarget::Local {
                folder: Some(bak.join("other")),
                host: Some("box1".into()),
            },
            ExpectedBackupTarget::Local {
                folder: Some(bak.join("repo")),
                host: Some("box2".into()),
            },
            ExpectedBackupTarget::Remote(None),
            ExpectedBackupTarget::Remote(Some("r2:other/box1/repo".into())),
        ] {
            assert!(!bad.matches_config(&cfg), "{bad:?}");
        }
        assert!(
            ExpectedBackupTarget::Remote(Some("r2:bucket/box1/repo".into())).matches_config(&cfg)
        );
    }

    #[test]
    fn repo_target_accessors_return_local_and_remote_details() {
        let local = RepoTarget::Local(PathBuf::from("/bak/repo"));
        assert_eq!(local.restic_arg(), "/bak/repo");
        assert!(!local.is_remote());
        assert_eq!(local.local_path(), Some(Path::new("/bak/repo")));
        assert_eq!(local.rclone_path(), None);

        let remote = RepoTarget::Remote {
            url: "rclone:r2:b/h/repo".into(),
            rclone_path: "r2:b/h/repo".into(),
        };
        assert_eq!(remote.restic_arg(), "rclone:r2:b/h/repo");
        assert!(remote.is_remote());
        assert_eq!(remote.local_path(), None);
        assert_eq!(remote.rclone_path(), Some("r2:b/h/repo"));
    }

    #[test]
    fn tag_builders_and_run_state_display_format_expected_values() {
        assert_eq!(
            build_app_tags("20261220T030000Z", "a,b", "media", "live"),
            [
                "holo",
                "run:20261220T030000Z",
                "kind:app",
                "app:a%2Cb",
                "stack:media",
                "mode:live",
            ]
        );
        assert_eq!(
            build_config_tags("20261220T030000Z", 0, 0, 0, &[]),
            [
                "holo",
                "run:20261220T030000Z",
                "kind:config",
                "state:pending",
                "apps:0",
                "complete_apps:0",
                "bytes:0",
                "modes:none",
            ]
        );
        assert!(
            build_config_tags(
                "20261220T030000Z",
                2,
                1,
                50,
                &["live".into(), "snapshot".into()],
            )
            .contains(&"modes:live+snapshot".to_owned())
        );
        assert_eq!(RunState::Complete.display(), "complete");
        assert_eq!(RunState::Failed(3).display(), "failed: 3");
        assert_eq!(RunState::Incomplete.display(), "incomplete");
    }

    #[test]
    fn unpublished_grouped_run_falls_back_to_app_summary_and_find_app_checks_identity() {
        let mut a1 = snap(
            "app1",
            Some("orig1"),
            "nuc",
            &[
                "holo",
                "run:20261220T030000Z",
                "kind:app",
                "app:plex",
                "stack:media",
                "mode:live",
            ],
        );
        a1.summary = Some(crate::restic::SnapshotSummary {
            data_added_packed: 0,
            total_files_processed: 1,
            total_bytes_processed: 777,
        });
        let bad_cfg = snap(
            "badcfg",
            None,
            "nuc",
            &[
                "holo",
                "run:20261220T030000Z",
                "kind:config",
                "state:failed:0",
            ],
        );
        let unpub = group_snapshots(vec![a1, bad_cfg]);
        assert_eq!(unpub.len(), 1);
        assert!(unpub[0].has_unreadable_config());
        assert_eq!(unpub[0].state(), RunState::Incomplete);
        assert_eq!(unpub[0].app_count(), 1);
        assert_eq!(unpub[0].logical_bytes(), 777);
        assert_eq!(unpub[0].modes(), ["live"]);
        assert_eq!(unpub[0].config_snapshot_ids(), ["badcfg"]);
        assert_eq!(unpub[0].app_snapshot_ids(), ["app1"]);
        assert_find_app_and_parent(&unpub);
    }

    fn assert_find_app_and_parent(unpub: &[GroupedRun]) {
        assert!(unpub[0].find_app("plex", "media", "orig1").is_some());
        assert!(unpub[0].find_app("plex", "media", "app1").is_some());
        assert!(unpub[0].find_app("other", "media", "orig1").is_none());
        assert!(unpub[0].find_app("plex", "other", "orig1").is_none());
        assert_eq!(latest_app_parent(unpub, "nuc", "plex", "media"), None);
    }

    #[test]
    fn published_grouped_run_reads_config_summary_tags_and_resolves_latest_parent() {
        let ok_cfg = snap(
            "cfg2",
            None,
            "nuc",
            &[
                "holo",
                "run:20261221T030000Z",
                "kind:config",
                "state:failed:1",
                "apps:2",
                "complete_apps:1",
                "bytes:900",
                "modes:none",
            ],
        );
        let a2 = snap(
            "app2",
            None,
            "nuc",
            &[
                "holo",
                "run:20261221T030000Z",
                "kind:app",
                "app:plex",
                "stack:media",
                "mode:live",
            ],
        );
        let pub_runs = group_snapshots(vec![ok_cfg, a2]);
        assert_eq!(
            (
                pub_runs[0].has_unreadable_config(),
                pub_runs[0].state(),
                pub_runs[0].app_count(),
                pub_runs[0].logical_bytes(),
                pub_runs[0].modes(),
            ),
            (false, RunState::Failed(1), 2, 900, Vec::new())
        );
        assert_eq!(
            [
                latest_app_parent(&pub_runs, "nuc", "plex", "media"),
                latest_app_parent(&pub_runs, "other", "plex", "media"),
                latest_app_parent(&pub_runs, "nuc", "other", "media"),
                latest_app_parent(&pub_runs, "nuc", "plex", "other"),
            ],
            [Some("app2".to_owned()), None, None, None]
        );
        assert_eq!(
            (
                parse_state_tag(&snap("s0", None, "nuc", &["state:failed:0"])),
                parse_state_tag(&snap("s1", None, "nuc", &["state:failed:1"])),
            ),
            (None, Some(RunState::Failed(1)))
        );
    }

    #[test]
    fn config_matches_enforces_canonical_id_host_run_and_non_pending() {
        let base_tags = [
            "holo",
            "run:20261220T030000Z",
            "kind:config",
            "state:complete",
            "apps:1",
            "complete_apps:1",
            "bytes:100",
            "modes:live",
        ];
        let local_cfg = snap("c1", None, "nuc", &base_tags);
        let remote_ok = snap("c2", Some("c1"), "nuc", &base_tags);
        assert!(config_matches(&local_cfg, &remote_ok));
        assert!(!config_matches(
            &local_cfg,
            &snap("c2", Some("c9"), "nuc", &base_tags)
        ));
        assert!(!config_matches(
            &local_cfg,
            &snap("c2", Some("c1"), "box", &base_tags)
        ));
        assert!(!config_matches(
            &local_cfg,
            &snap(
                "c2",
                Some("c1"),
                "nuc",
                &[
                    "holo",
                    "run:20261221T030000Z",
                    "kind:config",
                    "state:complete",
                    "apps:1",
                    "complete_apps:1",
                    "bytes:100",
                    "modes:live",
                ],
            )
        ));
        assert!(!config_matches(
            &local_cfg,
            &snap(
                "c2",
                Some("c1"),
                "nuc",
                &[
                    "holo",
                    "run:20261220T030000Z",
                    "kind:config",
                    "state:pending",
                    "state:complete",
                    "apps:1",
                    "complete_apps:1",
                    "bytes:100",
                    "modes:live",
                ],
            )
        ));
    }

    #[test]
    fn classify_upload_distinguishes_local_only_and_remote_incomplete() {
        let local_cfg = snap(
            "c1",
            None,
            "nuc",
            &[
                "holo",
                "run:20261220T030000Z",
                "kind:config",
                "state:complete",
                "apps:1",
                "complete_apps:1",
                "bytes:100",
                "modes:live",
            ],
        );
        let local_app = snap(
            "a1",
            None,
            "nuc",
            &[
                "holo",
                "run:20261220T030000Z",
                "kind:app",
                "app:plex",
                "stack:media",
                "mode:live",
            ],
        );
        let local_run = group_snapshots(vec![local_cfg, local_app]).pop().unwrap();
        assert_eq!(classify_upload(&local_run, None), UploadPlace::LocalOnly);

        let empty_remote = GroupedRun {
            host: "nuc".into(),
            time: "20261220T030000Z".into(),
            config: None,
            config_tags: None,
            extra_configs: Vec::new(),
            pending_configs: Vec::new(),
            apps: Vec::new(),
        };
        assert_eq!(
            classify_upload(&local_run, Some(&empty_remote)),
            UploadPlace::LocalOnly
        );
        let mut only_pending = empty_remote.clone();
        only_pending
            .pending_configs
            .push(snap("p1", None, "nuc", &["holo"]));
        assert_eq!(
            classify_upload(&local_run, Some(&only_pending)),
            UploadPlace::RemoteIncomplete
        );
        assert!(!app_present_in(&local_run.apps[0], &empty_remote));
        assert_eq!(
            classify_upload_apps(&local_run, Some(&only_pending), &[]),
            UploadPlace::RemoteIncomplete
        );
        assert_classify_upload_app_cases(&local_run, &empty_remote);
    }

    fn assert_classify_upload_app_cases(local_run: &GroupedRun, empty_remote: &GroupedRun) {
        let cfg_tags = [
            "holo",
            "run:20261220T030000Z",
            "kind:config",
            "state:complete",
            "apps:1",
            "complete_apps:1",
            "bytes:100",
            "modes:live",
        ];
        let app_tags = [
            "holo",
            "run:20261220T030000Z",
            "kind:app",
            "app:plex",
            "stack:media",
            "mode:live",
        ];
        let remote_cfg = snap("rc1", Some("c1"), "nuc", &cfg_tags);
        let remote_app = snap("ra1", Some("a1"), "nuc", &app_tags);
        let wrong_app = snap("ra_other", Some("a9"), "nuc", &app_tags);
        let only_cfg = group_snapshots(vec![remote_cfg.clone()]).pop().unwrap();
        let mut only_extra = empty_remote.clone();
        only_extra.extra_configs.push(remote_cfg.clone());
        let synced_remote = group_snapshots(vec![remote_cfg.clone(), remote_app.clone()])
            .pop()
            .unwrap();
        let wrong_app_remote = group_snapshots(vec![remote_cfg, wrong_app]).pop().unwrap();
        let mut bad_cfg_remote = synced_remote.clone();
        bad_cfg_remote.config = Some(snap("rc_bad", Some("other-id"), "nuc", &cfg_tags));
        let auth_one: Vec<&AppSnapshot> = local_run.apps.iter().collect();

        let two_cfg = snap(
            "c_two",
            None,
            "nuc",
            &[
                "holo",
                "run:20261220T030000Z",
                "kind:config",
                "state:complete",
                "apps:2",
                "complete_apps:2",
                "bytes:100",
                "modes:live",
            ],
        );
        let two_local = group_snapshots(vec![two_cfg.clone(), local_run.apps[0].snapshot.clone()])
            .pop()
            .unwrap();
        let two_remote = group_snapshots(vec![two_cfg, remote_app]).pop().unwrap();
        let dup_auth = [&two_local.apps[0], &two_local.apps[0]];

        assert_eq!(
            [
                classify_upload(local_run, Some(&only_cfg)),
                classify_upload(local_run, Some(&only_extra)),
                classify_upload_apps(local_run, Some(&synced_remote), &auth_one),
                classify_upload_apps(local_run, Some(&synced_remote), &[]),
                classify_upload_apps(local_run, Some(&wrong_app_remote), &auth_one),
                classify_upload_apps(local_run, Some(&bad_cfg_remote), &auth_one),
                classify_upload_apps(&two_local, Some(&two_remote), &dup_auth),
            ],
            [
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
                UploadPlace::Synced,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
                UploadPlace::RemoteIncomplete,
            ]
        );
    }

    #[test]
    fn env_paths_check_local_dir_and_init_alignment_work_with_fake_restic() {
        const PROBE_ENV: &str = "HOLO_TEST_REPO_PROBE";
        const TARGET_PROBE_ENV: &str = "HOLO_TEST_REPO_TARGET_PROBE";
        if crate::test_support::is_probe_child(TARGET_PROBE_ENV) {
            let expected = ExpectedBackupTarget::Remote(Some("r2:bucket/nuc/repo".into()));
            assert_eq!(parse_expected_target_env().unwrap(), Some(expected));
            let ok_target = RepoTarget::Remote {
                url: "rclone:r2:bucket/nuc/repo".into(),
                rclone_path: "r2:bucket/nuc/repo".into(),
            };
            verify_env_matches(&ok_target, "nuc").unwrap();
            assert!(
                verify_env_matches(&RepoTarget::Local(PathBuf::from("/wrong")), "nuc").is_err()
            );
            assert_eq!(cache_dir(), PathBuf::from("/custom/restic/cache"));
            return;
        }
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_repo_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        crate::test_support::write_exec_script(&bin_root.join("restic"), FAKE_REPO_RESTIC);

        let xdg_cache = crate::test_support::clean_tempdir();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "repo::tests::env_paths_check_local_dir_and_init_alignment_work_with_fake_restic",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", xdg_cache.path())
            .env("RESTIC_CACHE_DIR", "")
            .env("RESTIC_PASSWORD", "repo-pw")
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let encoded = ExpectedBackupTarget::Remote(Some("r2:bucket/nuc/repo".into()))
            .encode()
            .unwrap();
        let target_out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "repo::tests::env_paths_check_local_dir_and_init_alignment_work_with_fake_restic",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(EXPECTED_TARGET_ENV, &encoded)
            .env("RESTIC_CACHE_DIR", "/custom/restic/cache")
            .env(TARGET_PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let target_stdout = String::from_utf8_lossy(&target_out.stdout);
        assert!(
            target_out.status.success() && target_stdout.contains("1 passed"),
            "stdout:\n{target_stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&target_out.stderr)
        );
    }

    const FAKE_REPO_RESTIC: &str = r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
repo=""
prev=""
cmd=""
from_repo=""
for a in "$@"; do
  if [ "$prev" = "-r" ]; then repo="$a"; fi
  if [ "$prev" = "--from-repo" ]; then from_repo="$a"; fi
  case "$a" in
    cat|init) cmd="$a" ;;
  esac
  prev="$a"
done
base="${repo##*/}"
case "$cmd:$base" in
  cat:v1-repo) printf '{"version":1,"id":"id1"}\n'; exit 0 ;;
  cat:v2-repo|cat:align-src) printf '{"version":2,"id":"id2"}\n'; exit 0 ;;
  cat:new-repo)
    if [ -f "$repo/config" ]; then printf '{"version":2,"id":"idnew"}\n'; exit 0; fi
    printf 'Is there a repository at the following location?\n' >&2; exit 10
    ;;
  init:new-repo)
    printf '{"version":2,"from":"%s"}\n' "$from_repo" > "$repo/config"
    exit 0
    ;;
esac
exit 1
"#;

    fn run_repo_probe(root: &Path) {
        let sample_local = RepoTarget::Local(root.join("any"));
        verify_env_matches(&sample_local, "nuc").unwrap();

        let empty = root.join("empty");
        fs::create_dir(&empty).unwrap();
        let dir_cfg = root.join("dir-cfg");
        fs::create_dir_all(dir_cfg.join("config")).unwrap();
        let file_repo = root.join("not-a-dir");
        fs::write(&file_repo, b"x").unwrap();
        let loop_repo = root.join("loop-repo");
        fs::create_dir(&loop_repo).unwrap();
        std::os::unix::fs::symlink("config", loop_repo.join("config")).unwrap();
        let loop_err = check_local_repo_dir(&loop_repo).unwrap_err().to_string();

        assert_eq!(
            [
                cache_dir().ends_with("holo/restic"),
                temp_dir().ends_with("holo/restic-tmp"),
                parse_expected_target_env().unwrap().is_none(),
                !check_local_repo_dir(&root.join("absent")).unwrap(),
                !check_local_repo_dir(&empty).unwrap(),
                check_local_repo_dir(&dir_cfg).is_err(),
                check_local_repo_dir(&file_repo).is_err(),
                check_local_repo_dir(&file_repo.join("repo")).is_err(),
                loop_err.contains("inspect") && !loop_err.contains("not empty"),
            ],
            [true; 9]
        );
        verify_repo_init_and_version(root);
    }

    fn verify_repo_init_and_version(root: &Path) {
        let cfg = Config::load_from(root.join("config.toml"), |_| None).unwrap();
        let restic = Restic::prepare(&cfg, root.join("cache"), None, None).unwrap();
        let interrupt = Interrupt::new(&cfg).unwrap();

        let v1 = root.join("v1-repo");
        fs::create_dir(&v1).unwrap();
        fs::write(v1.join("config"), "{}").unwrap();
        assert!(validate_existing(&restic, &cfg, &RepoTarget::Local(v1), &interrupt).is_err());

        let align_src = root.join("align-src");
        fs::create_dir(&align_src).unwrap();
        fs::write(align_src.join("config"), "{}").unwrap();
        let src_target = RepoTarget::Local(align_src.clone());
        assert!(validate_existing(&restic, &cfg, &src_target, &interrupt).unwrap());
        assert!(!ensure_initialized(&restic, &cfg, &src_target, None, &interrupt).unwrap());

        let new_repo = root.join("new-repo");
        let new_target = RepoTarget::Local(new_repo.clone());
        assert!(!validate_existing(&restic, &cfg, &new_target, &interrupt).unwrap());
        assert!(
            ensure_initialized(&restic, &cfg, &new_target, Some(&src_target), &interrupt).unwrap()
        );
        let cfg_written = fs::read_to_string(new_repo.join("config")).unwrap();
        assert!(
            cfg_written.contains(&align_src.display().to_string()),
            "{cfg_written}"
        );
        assert_eq!(
            resolve_chunker_source(
                &restic,
                &cfg,
                Some(&RepoTarget::Local(root.join("no-src"))),
                &interrupt,
            )
            .unwrap(),
            None
        );
    }
}

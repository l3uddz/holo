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
        let dir = tempfile::tempdir().unwrap();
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
    }
}

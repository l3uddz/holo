//! Persistent `<config_dir>/backup-state.toml` (mode `0600`) storing:
//! - non-secret last-healthy-run metadata per host for `backup_keep_local = 0`
//! - write-ahead `local_prune_pending` / `remote_prune_pending` flags so even
//!   an uncatchable `SIGKILL` mid-write triggers deferred pruning on the next
//!   locked run without pruning on clean runs
//! - per-host, per-repository (`local` and `remote`) scheduled verification
//!   progress keyed by Restic repository ID.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_sys::fs::{AtomicWrite, replace};
use rustix::fs::{Mode, OFlags, open};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::apps::Resolved;
use crate::manifest::is_timestamp;

const STATE_LIMIT: u64 = 1024 * 1024;
const STATE_OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);
pub(crate) const STATE_FILE: &str = "backup-state.toml";

/// Path of `<config_dir>/backup-state.toml` beside `config.toml`.
pub(crate) fn state_path(config: &Config) -> PathBuf {
    config.path().with_file_name(STATE_FILE)
}

fn collides_with_config(config: &Config, target: &Path) -> bool {
    if config
        .path()
        .file_name()
        .is_some_and(|name| name == STATE_FILE)
        || target == config.path()
    {
        return true;
    }
    let (Ok(cfg), Ok(state)) = (fs::metadata(config.path()), fs::metadata(target)) else {
        return false;
    };
    cfg.dev() == state.dev() && cfg.ino() == state.ino()
}

/// Refuses a configuration path that would be overwritten by `backup-state.toml`.
pub(crate) fn check_state_path(config: &Config) -> Result<()> {
    let path = state_path(config);
    ensure!(
        !collides_with_config(config, &path),
        "the config file {} cannot be named or share a file with {STATE_FILE}; \
         rename the config file",
        config.path().display()
    );
    Ok(())
}

/// Persisted scheduled verification progress for one repository of a host.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct VerifyState {
    pub repo_id: Option<String>,
    pub last_date: Option<String>,
    pub next_slice: Option<u16>,
    pub slice_total: Option<u16>,
}

/// Deserializes an optional [`VerifyState`] tolerantly so non-table records
/// (such as `local_verify = "bad"`) or malformed individual fields (such as
/// negative/overflowing slices or unquoted dates) reset cleanly without
/// invalidating the whole `backup-state.toml` file and erasing unrelated state.
fn deserialize_opt_verify_lenient<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<VerifyState>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<toml::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(toml::Value::Table(table)) => Some(VerifyState {
            repo_id: table
                .get("repo_id")
                .and_then(toml::Value::as_str)
                .map(str::to_owned),
            last_date: table
                .get("last_date")
                .and_then(toml::Value::as_str)
                .map(str::to_owned),
            next_slice: table
                .get("next_slice")
                .and_then(toml::Value::as_integer)
                .and_then(|n| u16::try_from(n).ok()),
            slice_total: table
                .get("slice_total")
                .and_then(toml::Value::as_integer)
                .and_then(|n| u16::try_from(n).ok()),
        }),
        _ => None,
    })
}

/// Persisted last-healthy-run metadata and scheduled verification state for one
/// host.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HostState {
    #[serde(default)]
    pub run: Option<String>,
    #[serde(default)]
    pub stacks: bool,
    #[serde(default)]
    pub apps: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_opt_verify_lenient")]
    pub local_verify: Option<VerifyState>,
    #[serde(default, deserialize_with = "deserialize_opt_verify_lenient")]
    pub remote_verify: Option<VerifyState>,
}

impl HostState {
    pub(crate) fn check_app_data(&self, resolved: &Resolved, data: &Path) -> Result<()> {
        if let Some(time) = &self.run
            && resolved.apps.is_empty()
            && resolved
                .missing
                .iter()
                .any(|name| self.apps.iter().any(|recorded| recorded == name))
        {
            anyhow::bail!(
                "no app has a data folder in data_dir {}, but run {time} holds app data; \
                 if data_dir is on another filesystem, mount it; if the data is gone for good, \
                 create the app folders again (holo docker up does it for enabled services)",
                data.display()
            );
        }
        Ok(())
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct StateFile {
    #[serde(default)]
    local_prune_pending: bool,
    #[serde(default)]
    remote_prune_pending: bool,
    #[serde(default)]
    hosts: BTreeMap<String, HostState>,
}

/// Reads the persisted per-host state for `host` (ignoring corrupt or
/// symlinked files with a warning).
pub(crate) fn read_host(config: &Config, host: &str) -> HostState {
    let path = state_path(config);
    if collides_with_config(config, &path) {
        return HostState::default();
    }
    let Some(mut file) = load_lenient(config, &path) else {
        return HostState::default();
    };
    let Some(entry) = file.hosts.remove(host) else {
        return HostState::default();
    };
    if entry
        .run
        .as_deref()
        .is_some_and(|time| !is_timestamp(time.as_bytes()))
    {
        warn!(
            "ignoring backup state cache {}: invalid run timestamp",
            mask_state_text(config, &path.display().to_string())
        );
        return HostState::default();
    }
    entry
}

/// Reads whether a prior write left `prune_pending` set for the repository.
pub(crate) fn is_prune_pending(config: &Config, remote: bool) -> bool {
    let path = state_path(config);
    if collides_with_config(config, &path) {
        return false;
    }
    load_lenient(config, &path).is_some_and(|file| {
        if remote {
            file.remote_prune_pending
        } else {
            file.local_prune_pending
        }
    })
}

/// Write-ahead helper called BEFORE the first write to a repository:
/// reads the existing persisted `prune_pending` flag (`was_pending`), then
/// persists `true` so even an uncatchable `SIGKILL` mid-write guarantees
/// deferred pruning on the next locked run.
pub(crate) fn mark_prune_pending(config: &Config, remote: bool) -> Result<bool> {
    check_state_path(config)?;
    let path = state_path(config);
    let mut state = load_lenient(config, &path).unwrap_or_default();
    let flag = if remote {
        &mut state.remote_prune_pending
    } else {
        &mut state.local_prune_pending
    };
    let was_pending = *flag;
    if !was_pending {
        *flag = true;
        write_state(&path, &state)?;
    }
    Ok(was_pending)
}

/// Clears `prune_pending` for a repository after `restic prune` succeeds or
/// after a clean run where `!was_pending` and no forgets/failures/rewrites occurred.
pub(crate) fn clear_prune_pending(config: &Config, remote: bool) -> Result<()> {
    check_state_path(config)?;
    let path = state_path(config);
    let Some(mut state) = load_lenient(config, &path) else {
        return Ok(());
    };
    let flag = if remote {
        &mut state.remote_prune_pending
    } else {
        &mut state.local_prune_pending
    };
    if *flag {
        *flag = false;
        write_state(&path, &state)?;
    }
    Ok(())
}

/// Saves non-secret last-healthy-run metadata for `host` (used when
/// `backup_keep_local == 0`), updating fields in place so verification state
/// and other hosts remain intact.
pub(crate) fn save_host_healthy(
    config: &Config,
    host: &str,
    run: String,
    stacks: bool,
    apps: Vec<String>,
) {
    if let Err(err) = check_state_path(config) {
        warn!("{}", mask_state_text(config, &format!("{err:#}")));
        return;
    }
    let path = state_path(config);
    let mut state = load_lenient(config, &path).unwrap_or_default();
    let entry = state.hosts.entry(host.to_owned()).or_default();
    entry.run = Some(run);
    entry.stacks = stacks;
    entry.apps = apps;
    if let Err(err) = write_state(&path, &state) {
        warn!(
            "cannot save backup state {}: {}",
            mask_state_text(config, &path.display().to_string()),
            mask_state_text(config, &format!("{err:#}"))
        );
    }
}

/// Reads the persisted scheduled verification state for one host and
/// repository (`local` or `remote`), returning `None` on missing, corrupt, or
/// symlinked state files.
pub(crate) fn read_verify(config: &Config, host: &str, remote: bool) -> Option<VerifyState> {
    let path = state_path(config);
    if collides_with_config(config, &path) {
        return None;
    }
    let mut file = load_lenient(config, &path)?;
    let entry = file.hosts.remove(host)?;
    if remote {
        entry.remote_verify
    } else {
        entry.local_verify
    }
}

/// Persists scheduled verification state for one host and repository in place,
/// preserving healthy-run metadata, the sibling repository's verification
/// state, other hosts, and prune flags. Logs a sanitized warning on write error
/// without failing the backup.
pub(crate) fn save_verify(config: &Config, host: &str, remote: bool, verify: VerifyState) {
    if let Err(err) = check_state_path(config) {
        warn!("{}", mask_state_text(config, &format!("{err:#}")));
        return;
    }
    let path = state_path(config);
    let mut state = load_lenient(config, &path).unwrap_or_default();
    let entry = state.hosts.entry(host.to_owned()).or_default();
    if remote {
        entry.remote_verify = Some(verify);
    } else {
        entry.local_verify = Some(verify);
    }
    if let Err(err) = write_state(&path, &state) {
        warn!(
            "cannot save backup state {}: {}",
            mask_state_text(config, &path.display().to_string()),
            mask_state_text(config, &format!("{err:#}"))
        );
    }
}

fn mask_state_text(config: &Config, text: &str) -> String {
    let env_pass = std::env::var("RESTIC_PASSWORD").unwrap_or_default();
    crate::restic::sanitize(config, None, &env_pass, text)
}

fn load_lenient(config: &Config, path: &Path) -> Option<StateFile> {
    match load_state_file(path) {
        Ok(state) => state,
        Err(err) => {
            warn!(
                "ignoring unreadable backup state {}: {}",
                mask_state_text(config, &path.display().to_string()),
                mask_state_text(config, &format!("{err:#}"))
            );
            None
        }
    }
}

fn load_state_file(path: &Path) -> Result<Option<StateFile>> {
    let fd = match open(path, STATE_OPEN_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(rustix::io::Errno::LOOP) => anyhow::bail!("refusing to follow symbolic link"),
        Err(err) => return Err(err.into()),
    };
    let file = File::from(fd);
    let meta = file.metadata()?;
    ensure!(meta.is_file(), "not a regular file");
    ensure!(meta.len() <= STATE_LIMIT, "file is larger than 1 MiB");
    Ok(Some(read_bounded_state(file)?))
}

fn read_bounded_state(reader: impl std::io::Read) -> Result<StateFile> {
    let mut text = String::new();
    reader.take(STATE_LIMIT + 1).read_to_string(&mut text)?;
    ensure!(
        text.len() as u64 <= STATE_LIMIT,
        "file is larger than 1 MiB"
    );
    toml::from_str(&text).context("invalid TOML")
}

fn write_state(path: &Path, state: &StateFile) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let rendered = toml::to_string(state).context("render backup state")?;
    replace(path, rendered.as_bytes(), AtomicWrite::private())
        .with_context(|| format!("write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    #[test]
    fn refuses_config_path_colliding_with_backup_state_toml() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("backup-state.toml");
        fs::write(&cfg, "backup_keep_local = \"0\"\n").unwrap();
        let config = Config::load_from(cfg, |_| None).unwrap();
        let err = check_state_path(&config).unwrap_err().to_string();
        assert!(err.contains("backup-state.toml"), "{err}");
    }

    #[test]
    fn separates_prior_was_pending_from_current_write_ahead_flag() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        // First clean run starts with was_pending = false, sets true write-ahead.
        assert!(!mark_prune_pending(&config, false).unwrap());
        assert!(is_prune_pending(&config, false));
        // Clean finish with !was_pending clears it without pruning.
        clear_prune_pending(&config, false).unwrap();
        assert!(!is_prune_pending(&config, false));

        // Simulate SIGKILL mid-write: flag remains true on disk.
        assert!(!mark_prune_pending(&config, true).unwrap());
        // Next run reads was_pending = true so maintenance prunes once and clears.
        assert!(mark_prune_pending(&config, true).unwrap());
        clear_prune_pending(&config, true).unwrap();
        assert!(!is_prune_pending(&config, true));

        let mode = fs::metadata(state_path(&config))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn corrupt_or_symlinked_state_file_is_ignored_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let path = state_path(&config);
        fs::write(&path, "not valid toml [[[").unwrap();
        assert_eq!(read_host(&config, "nuc"), HostState::default());

        fs::remove_file(&path).unwrap();
        let outside = dir.path().join("outside.toml");
        fs::write(&outside, "local_prune_pending = true\n").unwrap();
        symlink(&outside, &path).unwrap();
        assert!(!is_prune_pending(&config, false));
        assert_eq!(read_verify(&config, "nuc", true), None);
    }

    #[test]
    fn save_host_healthy_preserves_verify_state_and_legacy_files_load() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let path = state_path(&config);

        fs::write(
            &path,
            "local_prune_pending = true\n[hosts.other]\nrun = \"20261201T030000Z\"\nstacks = true\napps = [\"radarr\"]\n",
        )
        .unwrap();
        assert_eq!(read_verify(&config, "other", false), None);

        let local_v = sample_verify("aaaa", "2026-12-19", 2);
        let remote_v = sample_verify("bbbb", "2026-12-19", 5);
        save_verify(&config, "nuc", false, local_v.clone());
        save_verify(&config, "nuc", true, remote_v.clone());

        save_host_healthy(
            &config,
            "nuc",
            "20261220T030000Z".to_owned(),
            true,
            vec!["plex".to_owned()],
        );
        assert!(is_prune_pending(&config, false));
        assert_eq!(read_host(&config, "other").apps, vec!["radarr"]);
        assert_eq!(read_verify(&config, "nuc", false), Some(local_v));
        assert_eq!(read_verify(&config, "nuc", true), Some(remote_v));
    }

    #[test]
    fn save_verify_updates_in_place_with_mode_0600() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let local_v = sample_verify("aaaa", "2026-12-19", 2);
        let remote_v = sample_verify("bbbb", "2026-12-26", 6);

        save_host_healthy(
            &config,
            "nuc",
            "20261220T030000Z".to_owned(),
            true,
            vec!["plex".to_owned()],
        );
        save_verify(&config, "nuc", false, local_v.clone());
        save_verify(&config, "nuc", true, remote_v.clone());

        let host = read_host(&config, "nuc");
        assert_eq!(host.run.as_deref(), Some("20261220T030000Z"));
        assert_eq!(host.apps, vec!["plex"]);
        assert_eq!(host.local_verify, Some(local_v));
        assert_eq!(host.remote_verify, Some(remote_v));
        assert_eq!(
            fs::metadata(state_path(&config))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    fn sample_verify(repo_id: &str, date: &str, next_slice: u16) -> VerifyState {
        VerifyState {
            repo_id: Some(repo_id.to_owned()),
            last_date: Some(date.to_owned()),
            next_slice: Some(next_slice),
            slice_total: Some(20),
        }
    }

    #[test]
    fn invalid_slice_integers_reset_to_none_without_erasing_unrelated_state() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let path = state_path(&config);
        fs::write(
            &path,
            "remote_prune_pending = true\n\
             [hosts.other]\n\
             run = \"20261201T030000Z\"\n\
             stacks = true\n\
             apps = [\"radarr\"]\n\
             [hosts.nuc.local_verify]\n\
             repo_id = \"bbbb\"\n\
             last_date = 2026-12-19\n\
             [hosts.nuc.remote_verify]\n\
             repo_id = \"aaaa\"\n\
             last_date = \"2026-12-19\"\n\
             next_slice = -1\n\
             slice_total = 99999\n",
        )
        .unwrap();

        // mark_prune_pending reads and preserves existing remote flag and sibling host.
        assert!(!mark_prune_pending(&config, false).unwrap());
        assert!(is_prune_pending(&config, true));
        assert_eq!(read_host(&config, "other").apps, vec!["radarr"]);
        assert_eq!(
            read_verify(&config, "nuc", false),
            Some(VerifyState {
                repo_id: Some("bbbb".to_owned()),
                last_date: None,
                next_slice: None,
                slice_total: None,
            })
        );
        assert_eq!(
            read_verify(&config, "nuc", true),
            Some(VerifyState {
                repo_id: Some("aaaa".to_owned()),
                last_date: Some("2026-12-19".to_owned()),
                next_slice: None,
                slice_total: None,
            })
        );
    }

    #[test]
    fn non_table_verify_records_reset_to_none_without_erasing_unrelated_state() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let path = state_path(&config);
        fs::write(
            &path,
            "remote_prune_pending = true\n\
             [hosts.other]\n\
             run = \"20261201T030000Z\"\n\
             stacks = true\n\
             apps = [\"radarr\"]\n\
             [hosts.nuc]\n\
             run = \"20261219T030000Z\"\n\
             stacks = true\n\
             apps = [\"plex\"]\n\
             local_verify = \"bad\"\n\
             remote_verify = [1, 2]\n",
        )
        .unwrap();

        assert!(!mark_prune_pending(&config, false).unwrap());
        assert!(is_prune_pending(&config, true));
        assert_eq!(read_host(&config, "other").apps, vec!["radarr"]);
        assert_eq!(read_host(&config, "nuc").apps, vec!["plex"]);
        assert_eq!(read_verify(&config, "nuc", false), None);
        assert_eq!(read_verify(&config, "nuc", true), None);
    }

    #[test]
    fn collides_with_config_detects_hardlinks_and_allows_distinct_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        fs::write(&cfg_path, "backup_keep_local = \"1\"\n").unwrap();
        let config = Config::load_from(cfg_path.clone(), |_| None).unwrap();
        let sibling = state_path(&config);
        fs::write(&sibling, "local_prune_pending = false\n").unwrap();
        assert!(!collides_with_config(&config, &sibling));

        fs::remove_file(&sibling).unwrap();
        fs::hard_link(&cfg_path, &sibling).unwrap();
        assert!(collides_with_config(&config, &sibling));
        assert!(check_state_path(&config).is_err());

        // Missing config file named `backup-state.toml` collides even against a different target path.
        let missing_cfg =
            Config::load_from(dir.path().join("sub").join("backup-state.toml"), |_| None).unwrap();
        assert!(collides_with_config(
            &missing_cfg,
            &dir.path().join("other.toml")
        ));
        // A regular config.toml collides when target points at the exact config path itself.
        let missing_regular =
            Config::load_from(dir.path().join("missing-dir").join("config.toml"), |_| None)
                .unwrap();
        assert!(collides_with_config(
            &missing_regular,
            missing_regular.path()
        ));
    }

    #[test]
    fn host_state_check_app_data_flags_only_missing_recorded_apps() {
        let state = HostState {
            run: Some("20261220T030000Z".to_owned()),
            stacks: true,
            apps: vec!["plex".to_owned()],
            local_verify: None,
            remote_verify: None,
        };
        let data = Path::new("/srv/data");
        let missing_recorded = Resolved {
            apps: Vec::new(),
            missing: vec!["plex".to_owned()],
        };
        let err = state
            .check_app_data(&missing_recorded, data)
            .unwrap_err()
            .to_string();
        assert!(err.contains("20261220T030000Z"), "{err}");

        let missing_other = Resolved {
            apps: Vec::new(),
            missing: vec!["sonarr".to_owned()],
        };
        state.check_app_data(&missing_other, data).unwrap();
    }

    #[test]
    fn mask_state_text_masks_env_secrets() {
        const PROBE_ENV: &str = "HOLO_TEST_STATE_MASK_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let dir = crate::test_support::clean_tempdir();
            fs::write(dir.path().join("env.toml"), "TOKEN = \"s3cr3t-state\"\n").unwrap();
            let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
            assert_eq!(
                mask_state_text(&config, "failed at /cfg/s3cr3t-state/file"),
                "failed at /cfg/********/file"
            );
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "run::state::tests::mask_state_text_masks_env_secrets",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn load_state_file_enforces_exact_one_mib_limit_and_nonblocking_fifo_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STATE_FILE);

        // > 2 KiB valid TOML loads cleanly (rules out 1024 + 1024 mutation).
        let medium = format!("local_prune_pending = true\n# {}\n", "x".repeat(4096));
        fs::write(&path, &medium).unwrap();
        let loaded = load_state_file(&path).unwrap().unwrap();
        assert!(loaded.local_prune_pending);

        // Exact 1 MiB TOML whose final byte closes a string catches `STATE_LIMIT - 1` truncation;
        // 1 MiB + 1 byte fed via read_bounded_state catches `STATE_LIMIT * 1` over-read suppression.
        let expected_one_mib: usize = 1024 * 1024;
        let tail = "\n[hosts.nuc]\nrun = \"20261220T030000Z\"";
        let prefix = "local_prune_pending = true\n# ";
        let pad_exact = expected_one_mib - prefix.len() - tail.len();
        let exact_toml = format!("{prefix}{}{tail}", "a".repeat(pad_exact));
        assert_eq!(exact_toml.len(), expected_one_mib);
        fs::write(&path, &exact_toml).unwrap();
        assert!(load_state_file(&path).unwrap().unwrap().local_prune_pending);

        let over_toml = format!("{prefix}a{}{tail}", "a".repeat(pad_exact));
        assert_eq!(over_toml.len(), expected_one_mib + 1);
        let bounded_err = read_bounded_state(over_toml.as_bytes())
            .unwrap_err()
            .to_string();
        assert!(bounded_err.contains("larger than 1 MiB"), "{bounded_err}");

        fs::write(&path, &over_toml).unwrap();
        let err = load_state_file(&path).unwrap_err().to_string();
        assert!(err.contains("larger than 1 MiB"), "{err}");

        // FIFO must fail immediately without blocking on a writer.
        let fifo = dir.path().join("state.fifo");
        rustix::fs::mkfifoat(rustix::fs::CWD, &fifo, Mode::RUSR | Mode::WUSR).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let fifo_clone = fifo.clone();
        let worker = std::thread::spawn(move || {
            let res = load_state_file(&fifo_clone).map(|_| ());
            let _ = tx.send(res);
        });
        let res = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("load_state_file blocked on FIFO");
        worker.join().unwrap();
        let fifo_err = res.unwrap_err().to_string();
        assert!(fifo_err.contains("not a regular file"), "{fifo_err}");
    }
}

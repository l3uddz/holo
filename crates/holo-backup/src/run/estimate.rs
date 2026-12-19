//! Run-size estimation from local healthy runs and the persistent per-host
//! `<config_dir>/backup-last-run.toml` cache used when `backup_keep_local` is
//! `0`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::{Config, Key};
use holo_sys::fs::{AtomicWrite, replace};
use rustix::fs::{Mode, OFlags, open};
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::retention_run::keep_count;
use crate::apps::{App, Resolved};
use crate::manifest::{Kind, Manifest, is_timestamp};
use crate::overview::{is_partial, run_folders};

/// Maximum size accepted when reading `<config_dir>/backup-last-run.toml`.
const CACHE_LIMIT: u64 = 1024 * 1024;
const CACHE_FILE: &str = "backup-last-run.toml";

/// Path of the per-host last healthy run estimate cache beside `config.toml`.
pub(crate) fn cache_path(config: &Config) -> PathBuf {
    config.path().with_file_name(CACHE_FILE)
}

fn collides_with_config(config: &Config, cache: &Path) -> bool {
    if config
        .path()
        .file_name()
        .is_some_and(|name| name == CACHE_FILE)
        || cache == config.path()
    {
        return true;
    }
    let (Ok(cfg), Ok(target)) = (fs::metadata(config.path()), fs::metadata(cache)) else {
        return false;
    };
    cfg.dev() == target.dev() && cfg.ino() == target.ino()
}

/// Refuses a configuration path that would be overwritten by
/// `backup-last-run.toml` when `backup_keep_local` is `0`.
pub(crate) fn check_cache_path(config: &Config) -> Result<()> {
    let cache = cache_path(config);
    ensure!(
        !collides_with_config(config, &cache),
        "the config file {} cannot be named or share a file with {CACHE_FILE}, which holds the backup estimate cache when backup_keep_local is 0; rename the config file",
        config.path().display(),
    );
    Ok(())
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct Estimate {
    pub(super) run: Option<String>,
    pub(super) stacks: bool,
    pub(super) config: Option<u64>,
    pub(super) apps: BTreeMap<String, u64>,
}

#[derive(Default, Debug, Deserialize, Serialize)]
struct CacheFile {
    #[serde(default)]
    hosts: BTreeMap<String, HostEstimate>,
}

#[derive(Debug, Deserialize, Serialize)]
struct HostEstimate {
    run: String,
    stacks: bool,
    #[serde(default)]
    config: Option<u64>,
    #[serde(default)]
    apps: BTreeMap<String, u64>,
}

impl Estimate {
    /// Reads the newest healthy local run for `host` from `backup_dir` only,
    /// without consulting `backup-last-run.toml`.
    pub(super) fn read_local(base: &Path, host: &str) -> Result<Option<Self>> {
        for (name, dir) in run_folders(base)? {
            if is_partial(&dir) {
                continue;
            }
            if let Ok(manifest) = Manifest::read(&dir)
                && manifest.host == host
                && manifest.healthy()
            {
                return Ok(Some(Self::from_manifest(name, &manifest)));
            }
        }
        Ok(None)
    }

    /// Reads the newest healthy local run for `host` from `backup_dir`, falling
    /// back to `<config_dir>/backup-last-run.toml` only when `backup_dir` holds
    /// no healthy run for `host`.
    pub(super) fn read(base: &Path, config: &Config, host: &str) -> Result<Self> {
        if let Some(local) = Self::read_local(base, host)? {
            return Ok(local);
        }
        let path = cache_path(config);
        if collides_with_config(config, &path) {
            return Ok(Self::default());
        }
        Ok(read_cache(&path, host))
    }

    fn from_manifest(name: String, manifest: &Manifest) -> Self {
        let mut estimate = Self {
            run: Some(name),
            stacks: !manifest.stacks.is_empty(),
            ..Self::default()
        };
        for archive in &manifest.archives {
            match archive.kind {
                Kind::Config => estimate.config = Some(archive.size),
                Kind::App => {
                    estimate.apps.insert(archive.name.clone(), archive.size);
                }
            }
        }
        estimate
    }

    pub(super) fn check_app_data(&self, resolved: &Resolved, data: &Path) -> Result<()> {
        if let Some(time) = &self.run
            && resolved.apps.is_empty()
            && resolved
                .missing
                .iter()
                .any(|name| self.apps.contains_key(name))
        {
            anyhow::bail!(
                "no app has a data folder in data_dir {}, but run {time} holds app data; if data_dir is on another filesystem, mount it; if the data is gone for good, create the app folders again (holo docker up does it for enabled services)",
                data.display()
            );
        }
        Ok(())
    }

    pub(super) fn run_size(&self, apps: &[App]) -> Option<u64> {
        self.config
            .into_iter()
            .chain(
                apps.iter()
                    .filter_map(|app| self.apps.get(&app.name).copied()),
            )
            .reduce(u64::saturating_add)
    }
}

/// Saves the healthy run's non-secret estimate metadata to
/// `<config_dir>/backup-last-run.toml` when `backup_keep_local` is `0`.
/// Default (`>= 1`) hosts never create the file. Write errors only warn.
pub(super) fn save_for_manifest(config: &Config, manifest: &Manifest) {
    if !manifest.healthy() || !is_zero_local(config) {
        return;
    }
    if let Err(err) = check_cache_path(config) {
        warn!("{err:#}");
        return;
    }
    let estimate = Estimate::from_manifest(manifest.time.clone(), manifest);
    let path = cache_path(config);
    if let Err(err) = write_cache(&path, &manifest.host, &estimate) {
        warn!(
            "cannot save backup estimate cache {}: {err:#}",
            path.display()
        );
    }
}

/// Refreshes `<config_dir>/backup-last-run.toml` from the newest healthy local
/// run in `base` for `host` when `backup_keep_local` is `0`, before local
/// retention deletes runs.
pub(crate) fn refresh_from_local(config: &Config, base: &Path, host: &str) {
    if !is_zero_local(config) {
        return;
    }
    if let Err(err) = check_cache_path(config) {
        warn!("{err:#}");
        return;
    }
    let local = match Estimate::read_local(base, host) {
        Ok(Some(local)) => local,
        Ok(None) => return,
        Err(err) => {
            warn!("cannot read local runs to update backup estimate cache: {err:#}");
            return;
        }
    };
    let path = cache_path(config);
    if let Err(err) = write_cache(&path, host, &local) {
        warn!(
            "cannot save backup estimate cache {}: {err:#}",
            path.display()
        );
    }
}

fn is_zero_local(config: &Config) -> bool {
    keep_count(config, Key::BackupKeepLocal).is_ok_and(|keep| keep == 0)
}

fn read_cache(path: &Path, host: &str) -> Estimate {
    match load_cache_file(path) {
        Ok(Some(cache)) => entry_for_host(path, cache, host),
        Ok(None) => Estimate::default(),
        Err(err) => {
            warn!(
                "ignoring unreadable backup estimate cache {}: {err:#}",
                path.display()
            );
            Estimate::default()
        }
    }
}

fn entry_for_host(path: &Path, mut cache: CacheFile, host: &str) -> Estimate {
    let Some(entry) = cache.hosts.remove(host) else {
        return Estimate::default();
    };
    if !is_timestamp(entry.run.as_bytes()) {
        warn!(
            "ignoring backup estimate cache {}: invalid run timestamp",
            path.display()
        );
        return Estimate::default();
    }
    Estimate {
        run: Some(entry.run),
        stacks: entry.stacks,
        config: entry.config,
        apps: entry.apps,
    }
}

fn load_cache_file(path: &Path) -> Result<Option<CacheFile>> {
    let fd = match open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(err) if err == rustix::io::Errno::NOENT => return Ok(None),
        Err(err) if err == rustix::io::Errno::LOOP => {
            anyhow::bail!("file is a symbolic link")
        }
        Err(err) => return Err(std::io::Error::from(err)).context("open cache file"),
    };
    let file = File::from(fd);
    let meta = file.metadata().context("stat cache file")?;
    ensure!(meta.is_file(), "not a regular file");
    let mut bytes = Vec::new();
    file.take(CACHE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .context("read cache file")?;
    ensure!(
        u64::try_from(bytes.len()).unwrap_or(u64::MAX) <= CACHE_LIMIT,
        "file exceeds 1 MiB"
    );
    let text = String::from_utf8(bytes).context("file is not UTF-8")?;
    let parsed: CacheFile = toml::from_str(&text).map_err(|_| anyhow::anyhow!("invalid TOML"))?;
    Ok(Some(parsed))
}

fn write_cache(path: &Path, host: &str, estimate: &Estimate) -> Result<()> {
    let Some(run) = &estimate.run else {
        return Ok(());
    };
    let mut cache = match load_cache_file(path) {
        Ok(Some(cache)) => cache,
        Ok(None) => CacheFile::default(),
        Err(err) => {
            warn!(
                "replacing unreadable backup estimate cache {}: {err:#}",
                path.display()
            );
            CacheFile::default()
        }
    };
    cache.hosts.insert(
        host.to_owned(),
        HostEstimate {
            run: run.clone(),
            stacks: estimate.stacks,
            config: estimate.config,
            apps: estimate.apps.clone(),
        },
    );
    let text = toml::to_string(&cache).context("serialize backup estimate cache")?;
    replace(path, text.as_bytes(), AtomicWrite::private())
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::manifest::{Archive, Status};

    fn test_config(dir: &Path, keep_local: &str) -> Config {
        let path = dir.join("config.toml");
        fs::write(&path, format!("backup_keep_local = \"{keep_local}\"\n")).unwrap();
        Config::load_from(path, |_| None).unwrap()
    }

    fn healthy_manifest(time: &str, host: &str, app_size: u64) -> Manifest {
        let tmp = tempfile::tempdir().unwrap();
        let cfg_path = tmp.path().join("config.toml");
        fs::write(
            &cfg_path,
            format!("hostname = \"{host}\"\n[stacks]\nmedia = \"/srv/media\"\n"),
        )
        .unwrap();
        let cfg = Config::load_from(cfg_path, |_| None).unwrap();
        let mut manifest = Manifest::new(&cfg, "0.26.0", time.to_owned()).unwrap();
        let mut cfg_archive = Archive::new(Kind::Config, "holo".to_owned(), None, "live");
        cfg_archive.status = Status::Complete;
        cfg_archive.size = 4096;
        let mut app_archive = Archive::new(
            Kind::App,
            "plex".to_owned(),
            Some("media".to_owned()),
            "snapshot",
        );
        app_archive.status = Status::Complete;
        app_archive.size = app_size;
        manifest.archives = vec![cfg_archive, app_archive];
        manifest
    }

    fn write_local_run(base: &Path, manifest: &Manifest) {
        let dir = base.join(&manifest.time);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(crate::manifest::MANIFEST_FILE),
            toml::to_string(manifest).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn saves_mode_0600_cache_only_for_zero_local_and_falls_back_when_backup_dir_is_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let backups = tmp.path().join("backups");
        fs::create_dir_all(&backups).unwrap();

        // Default keep_local = 1 never creates the cache file.
        let default_cfg = test_config(tmp.path(), "1");
        let manifest = healthy_manifest("20261201T030000Z", "nuc", 250_000);
        save_for_manifest(&default_cfg, &manifest);
        assert!(!cache_path(&default_cfg).exists());

        // keep_local = 0 writes mode 0600 cache and Estimate::read uses it when backup_dir is empty.
        let zero_cfg = test_config(tmp.path(), "0");
        save_for_manifest(&zero_cfg, &manifest);
        let cache = cache_path(&zero_cfg);
        assert!(cache.is_file());
        assert_eq!(
            fs::metadata(&cache).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let estimate = Estimate::read(&backups, &zero_cfg, "nuc").unwrap();
        assert_eq!(estimate.run.as_deref(), Some("20261201T030000Z"));
        assert!(estimate.stacks);
        assert_eq!(estimate.config, Some(4096));
        assert_eq!(estimate.apps.get("plex"), Some(&250_000));
        // Another host sees no estimate.
        assert_eq!(
            Estimate::read(&backups, &zero_cfg, "other").unwrap(),
            Estimate::default()
        );
    }

    #[test]
    fn local_healthy_run_always_takes_precedence_over_cached_estimate() {
        let tmp = tempfile::tempdir().unwrap();
        let backups = tmp.path().join("backups");
        fs::create_dir_all(&backups).unwrap();
        let cfg = test_config(tmp.path(), "0");

        // Cache has a newer timestamp than the local run (like renamed seed runs).
        let cached = healthy_manifest("20261209T030000Z", "nuc", 999_999);
        save_for_manifest(&cfg, &cached);
        let local = healthy_manifest("20000101T000000Z", "nuc", 12_345);
        write_local_run(&backups, &local);

        let estimate = Estimate::read(&backups, &cfg, "nuc").unwrap();
        assert_eq!(estimate.run.as_deref(), Some("20000101T000000Z"));
        assert_eq!(estimate.apps.get("plex"), Some(&12_345));
    }

    #[test]
    fn corrupt_or_symlinked_cache_is_ignored_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let backups = tmp.path().join("backups");
        fs::create_dir_all(&backups).unwrap();
        let cfg = test_config(tmp.path(), "0");
        let path = cache_path(&cfg);

        // Corrupt TOML falls back to empty estimate without failing.
        fs::write(&path, "not valid = [toml").unwrap();
        assert_eq!(
            Estimate::read(&backups, &cfg, "nuc").unwrap(),
            Estimate::default()
        );

        // Symlinked cache is ignored on read and atomically replaced on write.
        fs::remove_file(&path).unwrap();
        let target = tmp.path().join("target.toml");
        fs::write(
            &target,
            "[hosts.nuc]\nrun = \"20261201T030000Z\"\nstacks = true\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert_eq!(
            Estimate::read(&backups, &cfg, "nuc").unwrap(),
            Estimate::default()
        );

        let manifest = healthy_manifest("20261202T030000Z", "nuc", 55_555);
        save_for_manifest(&cfg, &manifest);
        assert!(
            !fs::symlink_metadata(&path)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            Estimate::read(&backups, &cfg, "nuc")
                .unwrap()
                .apps
                .get("plex"),
            Some(&55_555)
        );
    }

    #[test]
    fn refuses_cache_path_colliding_with_config_file() {
        let tmp = tempfile::tempdir().unwrap();
        let backups = tmp.path().join("backups");
        fs::create_dir_all(&backups).unwrap();

        let direct_path = tmp.path().join("backup-last-run.toml");
        let original = "backup_keep_local = \"0\"\n";
        fs::write(&direct_path, original).unwrap();
        let direct = Config::load_from(direct_path.clone(), |_| None).unwrap();
        let err = check_cache_path(&direct).unwrap_err().to_string();
        assert!(err.contains("backup-last-run.toml"), "{err}");

        let manifest = healthy_manifest("20261201T030000Z", "nuc", 12_345);
        save_for_manifest(&direct, &manifest);
        assert_eq!(fs::read_to_string(&direct_path).unwrap(), original);
        assert_eq!(
            Estimate::read(&backups, &direct, "nuc").unwrap(),
            Estimate::default()
        );

        // A config symlink pointing at backup-last-run.toml is also refused.
        let alias_path = tmp.path().join("my-config.toml");
        std::os::unix::fs::symlink(&direct_path, &alias_path).unwrap();
        let aliased = Config::load_from(alias_path, |_| None).unwrap();
        assert!(check_cache_path(&aliased).is_err());
        save_for_manifest(&aliased, &manifest);
        assert_eq!(fs::read_to_string(&direct_path).unwrap(), original);
    }
}

use std::env;
use std::fs::{self, Metadata};
use std::os::unix::fs::{MetadataExt, PermissionsExt as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_log::{detail, note};
use holo_sys::btrfs::is_btrfs_magic;
use holo_sys::mountinfo::Mount;
use tracing::{debug, warn};

use crate::manifest::is_timestamp;

const PREFIX: &str = ".holo-snapshot-";

pub(crate) struct Snapshot {
    path: PathBuf,
    delete: bool,
    secrets: Vec<String>,
}

impl Snapshot {
    pub(crate) fn take(config: &Config, password: &str, data: &Path, time: &str) -> Option<Self> {
        let path = data.join(format!("{PREFIX}{time}"));
        let mask = |text: &str| crate::restic::sanitize(config, None, password, text);
        match btrfs([
            "subvolume".as_ref(),
            "snapshot".as_ref(),
            "-r".as_ref(),
            data.as_os_str(),
            path.as_os_str(),
        ]) {
            Ok(stderr) => {
                log_stderr(&stderr, mask);
                let mut secrets: Vec<String> = config
                    .variable_names()
                    .filter_map(|name| config.variable(name).map(|(value, _)| value))
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
                    .collect();
                if !password.is_empty() {
                    secrets.push(password.to_owned());
                }
                Some(Self {
                    path,
                    delete: true,
                    secrets,
                })
            }
            Err(err) => {
                note!(
                    "snapshot failed: {}; stopping per app instead",
                    mask(&format!("{err:#}"))
                );
                None
            }
        }
    }

    pub(crate) fn app_source(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    pub(crate) fn clean(&mut self) -> Result<()> {
        self.delete = false;
        remove(&self.path, |text| mask_list(&self.secrets, text))
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if self.delete
            && let Err(err) = self.clean()
        {
            warn!("{}", mask_list(&self.secrets, &format!("{err:#}")));
        }
    }
}

fn mask_list(secrets: &[String], text: &str) -> String {
    let mut out = text.to_owned();
    let mut ordered: Vec<&str> = secrets
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    ordered.sort_by_key(|s| std::cmp::Reverse(s.len()));
    for secret in ordered {
        out = out.replace(secret, "********");
    }
    out
}

pub(crate) struct Host {
    mounts: Vec<Mount>,
    data: PathBuf,
    device: Option<u64>,
    eligible: std::result::Result<(), String>,
}

impl Host {
    pub(crate) fn read(data: &Path) -> Result<Self> {
        let data = crate::manifest::existing_prefix(data)?;
        let mounts = holo_sys::mountinfo::parse(&holo_sys::mountinfo::read()?);
        let info = fs::metadata(&data);
        let device = info.as_ref().ok().map(MetadataExt::dev);
        let eligible = check(&data, &mounts, info.as_ref().ok()).map_err(|err| err.to_string());
        Ok(Self {
            mounts,
            data,
            device,
            eligible,
        })
    }

    pub(crate) fn data(&self) -> &Path {
        &self.data
    }

    pub(crate) fn mounts(&self) -> &[Mount] {
        &self.mounts
    }

    pub(crate) fn is_mount_point(&self, path: &Path) -> bool {
        self.mounts.iter().any(|mount| mount.path == path)
    }

    pub(crate) fn eligible(&self) -> std::result::Result<(), &str> {
        self.eligible.as_ref().copied().map_err(String::as_str)
    }

    pub(crate) fn has_app_root(&self, path: &Path) -> Result<bool> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err).with_context(|| format!("inspect {}", path.display())),
        };
        let mounted = self.mounts.iter().any(|mount| mount.path == path);
        let different_device = self.device.is_some_and(|dev| dev != meta.dev());
        let own_subvolume = subvolume(&meta) && is_btrfs(rustix::fs::statfs(path)?.f_type);
        Ok(mounted || different_device || own_subvolume)
    }

    pub(crate) fn has_mount_below(&self, path: &Path) -> bool {
        self.mounts
            .iter()
            .any(|mount| mount.path != path && mount.path.starts_with(path))
    }

    pub(crate) fn sweep(&self, config: &Config, password: &str, dry_run: bool) -> Result<()> {
        if !self.data.try_exists()? {
            return Ok(());
        }
        if !fake() && !is_btrfs(rustix::fs::statfs(&self.data)?.f_type) {
            return Ok(());
        }
        for entry in fs::read_dir(&self.data)? {
            let entry = entry?;
            if is_stale(&entry)? {
                sweep_one(config, password, &entry.path(), dry_run)?;
            }
        }
        Ok(())
    }
}

fn sweep_one(config: &Config, password: &str, path: &Path, dry_run: bool) -> Result<()> {
    let available = btrfs_available();
    let mask = |text: &str| crate::restic::sanitize(config, None, password, text);
    let shown = mask(&path.display().to_string());
    if dry_run {
        if available {
            note!("would remove stale snapshot {shown}");
        } else {
            warn!("stale snapshot {shown} requires btrfs on PATH to be removed");
        }
        return Ok(());
    }
    ensure!(available, "stale snapshot {shown} requires btrfs on PATH");
    remove(path, mask)?;
    note!("removed stale snapshot {shown}");
    Ok(())
}

fn is_stale(entry: &fs::DirEntry) -> Result<bool> {
    let name = entry.file_name();
    let stamp = name.as_encoded_bytes().strip_prefix(PREFIX.as_bytes());
    if !stamp.is_some_and(is_timestamp) {
        return Ok(false);
    }
    let meta = fs::symlink_metadata(entry.path())?;
    Ok(meta.is_dir() && (fake() || subvolume(&meta)))
}

fn subvolume(meta: &Metadata) -> bool {
    meta.is_dir() && meta.ino() == 256
}

fn check(data: &Path, mounts: &[Mount], meta: Option<&Metadata>) -> Result<()> {
    if fake() {
        ensure!(meta.is_some_and(Metadata::is_dir), "data_dir is missing");
        #[cfg(debug_assertions)]
        if env::var_os("HOLO_TEST_MOUNTINFO").is_some() {
            check_mount_option(data, mounts)?;
        }
        return Ok(());
    }
    let stat =
        rustix::fs::statfs(data).context("could not determine the filesystem of data_dir")?;
    ensure!(is_btrfs(stat.f_type), "data_dir is not on btrfs");
    let meta = meta.context("could not inspect data_dir")?;
    ensure!(
        subvolume(meta),
        "data_dir is not the root of a btrfs subvolume"
    );
    ensure!(
        meta.uid() == rustix::process::geteuid().as_raw(),
        "you do not own data_dir"
    );
    ensure!(btrfs_available(), "btrfs is not on PATH");
    check_mount_option(data, mounts)
}

fn check_mount_option(data: &Path, mounts: &[Mount]) -> Result<()> {
    ensure!(
        mount_allows_delete(data, mounts),
        "the btrfs mount lacks user_subvol_rm_allowed"
    );
    Ok(())
}

fn btrfs_available() -> bool {
    env::var_os("PATH").is_some_and(|path| {
        env::split_paths(&path).any(|dir| {
            fs::metadata(dir.join("btrfs"))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

fn mount_allows_delete(data: &Path, mounts: &[Mount]) -> bool {
    holo_sys::mountinfo::containing(mounts, data).is_some_and(|mount| mount.user_delete)
}

fn remove(path: &Path, mask: impl Fn(&str) -> String) -> Result<()> {
    let path_arg = path.as_os_str();
    btrfs([
        "property".as_ref(),
        "set".as_ref(),
        "-ts".as_ref(),
        path_arg,
        "ro".as_ref(),
        "false".as_ref(),
    ])
    .and_then(|property| {
        let deleted = btrfs(["subvolume".as_ref(), "delete".as_ref(), path_arg])?;
        log_stderr(&property, &mask);
        log_stderr(&deleted, &mask);
        Ok(())
    })
    .with_context(|| {
        mask(&format!(
            "could not remove snapshot {}\n  btrfs property set -ts {quoted} ro false\n  btrfs subvolume delete {quoted}",
            path.display(),
            quoted = shell_path(path)
        ))
    })
}

/// btrfs-progs prints this on every `subvolume delete` by a user, even
/// when the delete works, because only root can read the default subvolume.
const DEFAULT_SUBVOLUME_WARNING: &str =
    "WARNING: cannot read default subvolume id: Operation not permitted";

fn log_stderr(stderr: &str, mask: impl Fn(&str) -> String) {
    for line in stderr.lines() {
        if expected(line) {
            debug!("{}", mask(line));
        } else {
            detail!("{}", mask(line));
        }
    }
}

fn expected(line: &str) -> bool {
    line.trim() == DEFAULT_SUBVOLUME_WARNING
}

use holo_sys::fs::shell_path;

fn btrfs(args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>) -> Result<String> {
    let output = Command::new("btrfs")
        .args(args)
        .process_group(0)
        .output()
        .context("run btrfs")?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success(),
        "btrfs failed ({}): {}",
        output.status,
        stderr.trim()
    );
    Ok(stderr.into_owned())
}

fn is_btrfs(magic: rustix::fs::FsWord) -> bool {
    is_btrfs_magic(magic)
}

#[cfg(debug_assertions)]
fn fake() -> bool {
    env::var_os("HOLO_TEST_SNAPSHOT").is_some_and(|value| value == "1")
}

#[cfg(not(debug_assertions))]
const fn fake() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_default_subvolume_warning_is_hidden() {
        assert!(expected(DEFAULT_SUBVOLUME_WARNING));
        assert!(expected(&format!("{DEFAULT_SUBVOLUME_WARNING}\r")));
        assert!(!expected(
            "WARNING: cannot read default subvolume id: No such file"
        ));
        assert!(!expected("ERROR: Could not destroy subvolume/snapshot"));
    }

    #[test]
    fn a_nested_mount_is_an_independent_app_root() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested");
        fs::create_dir(&path).unwrap();
        let host = Host {
            mounts: vec![Mount {
                path: path.clone(),
                root: PathBuf::from("/"),
                fstype: "btrfs".to_owned(),
                source: PathBuf::from("/dev/example"),
                user_delete: false,
            }],
            data: dir.path().to_path_buf(),
            device: Some(fs::metadata(dir.path()).unwrap().dev()),
            eligible: Ok(()),
        };
        assert!(host.has_app_root(&path).unwrap());
        assert!(!host.has_app_root(dir.path()).unwrap());
    }

    #[test]
    fn snapshot_requires_the_option_on_the_deepest_mount() {
        let mounts = holo_sys::mountinfo::parse(b"1 0 0:1 / / rw,user_subvol_rm_allowed - btrfs /dev/example rw\n2 1 0:2 / /app rw - btrfs /dev/example rw\n3 2 0:3 / /app/data rw - btrfs /dev/example rw,user_subvol_rm_allowed\n");
        assert!(mount_allows_delete(Path::new("/app/data/store"), &mounts));
        assert!(!mount_allows_delete(Path::new("/app/store"), &mounts));
        assert!(mount_allows_delete(Path::new("/appdata"), &mounts));
    }
}

//! The lock that makes changes to the config file and `env.toml` run one at
//! a time.
//!
//! The lock is an exclusive `flock` on `.<config file name>.lock` next to the
//! config file. One lock covers both files, since `env.toml` always lives
//! there too. The lock file holds nothing, is never removed (a removed lock
//! file would let two commands lock different files), and is never reached
//! through a link. The kernel releases the lock when its process ends.

use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::Result;
use holo_log::note;
use holo_sys::fs::hidden_sibling;
use holo_sys::lock::{lock_waiting, open_lock, try_lock};

/// Exclusive lock shared by backups, restores, updates, and plugin changes.
#[derive(Debug)]
pub struct BackupLock {
    _file: File,
}

impl BackupLock {
    /// Locks `backup.lock` next to the configuration file.
    ///
    /// # Errors
    ///
    /// Returns immediately if another operation holds the lock, or if
    /// the lock file cannot be opened or locked.
    pub fn take(config: &Path) -> Result<Self> {
        let path = backup_path(config);
        let file = open_lock(&path)?;
        if try_lock(&file, &path)? {
            Ok(Self { _file: file })
        } else {
            Err(BackupLockHeld.into())
        }
    }
}

fn backup_path(config: &Path) -> PathBuf {
    config.with_file_name("backup.lock")
}

/// The config and backup lock files that must stay in place during a restore.
///
/// # Errors
///
/// Fails when the configuration path has no file name.
pub fn lock_paths(config: &Path) -> Result<[PathBuf; 2]> {
    Ok([path_for(config)?, backup_path(config)])
}

/// Another command already holds the backup lock.
#[derive(Debug)]
pub struct BackupLockHeld;

impl fmt::Display for BackupLockHeld {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("another holo command holds the backup lock (a backup, restore, update or plugin change); try again when it ends")
    }
}

impl std::error::Error for BackupLockHeld {}

/// Holds the lock until it is dropped.
#[derive(Debug)]
pub(crate) struct Lock {
    _file: File,
}

impl Lock {
    /// Takes the lock of the config file at `config`, waiting while another
    /// process holds it. `changing` is the file this command changes, which
    /// the waiting line names.
    ///
    /// # Errors
    ///
    /// Returns an error when the lock file cannot be created or opened (for
    /// example because it is a link), or cannot be locked.
    pub(crate) fn take(config: &Path, changing: &Path) -> Result<Self> {
        let path = path_for(config)?;
        let file = open_lock(&path)?;
        lock_waiting(&file, &path, || {
            note!(
                "waiting for another holo command to finish changing {}",
                changing.display()
            );
        })?;
        Ok(Self { _file: file })
    }
}

/// `.<config file name>.lock` next to the config file.
pub(crate) fn path_for(config: &Path) -> Result<PathBuf> {
    hidden_sibling(config, ".lock")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;
    use std::time::Duration;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn a_second_lock_waits_until_the_first_is_released() {
        let tmp = TempDir::new().unwrap();
        let config = tmp.path().join("holo/config.toml");
        let first = Lock::take(&config, &config).unwrap();
        let (sent, received) = mpsc::channel();
        let waiter = {
            let config = config.clone();
            std::thread::spawn(move || {
                let second = Lock::take(&config, &config).unwrap();
                sent.send(()).unwrap();
                drop(second);
            })
        };
        assert!(
            received.recv_timeout(Duration::from_millis(200)).is_err(),
            "the second lock did not wait"
        );
        drop(first);
        received.recv_timeout(Duration::from_secs(10)).unwrap();
        waiter.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_lock_file_is_private_and_stays() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = TempDir::new().unwrap();
        let config = tmp.path().join("config.toml");
        drop(Lock::take(&config, &config).unwrap());
        let meta = fs::symlink_metadata(tmp.path().join(".config.toml.lock")).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_link_as_the_lock_file() {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new().unwrap();
        let config = tmp.path().join("config.toml");
        let target = tmp.path().join("elsewhere");
        fs::write(&target, "").unwrap();
        symlink(&target, tmp.path().join(".config.toml.lock")).unwrap();
        let err = Lock::take(&config, &config).unwrap_err();
        assert!(format!("{err:#}").contains("not a link"), "{err:#}");
    }
}

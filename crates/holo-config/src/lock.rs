//! The lock that makes changes to the config file and `env.toml` run one at
//! a time.
//!
//! The lock is an exclusive `flock` on `.<config file name>.lock` next to the
//! config file. One lock covers both files, since `env.toml` always lives
//! there too. The lock file holds nothing, is never removed (a removed lock
//! file would let two commands lock different files), and is never reached
//! through a link. The kernel releases the lock when its process ends.

use std::fmt;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use holo_log::note;
use rustix::fs::{Mode, OFlags};

use crate::save;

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
        let path = config.with_file_name("backup.lock");
        let file = open(&path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(BackupLockHeld.into()),
            Err(TryLockError::Error(err)) => {
                Err(err).with_context(|| format!("failed to lock {}", path.display()))
            }
        }
    }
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
        let file = open(&path)?;
        acquire(&file, &path, changing)?;
        Ok(Self { _file: file })
    }
}

/// `.<config file name>.lock` next to the config file.
pub(crate) fn path_for(config: &Path) -> Result<PathBuf> {
    save::hidden_sibling(config, ".lock")
}

/// Opens the lock file, creating it and its directory when missing. A link
/// at its path fails.
fn open(path: &Path) -> Result<File> {
    if let Some(dir) = save::parent(path) {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = rustix::fs::open(path, flags, Mode::from_raw_mode(0o600))
        .map_err(std::io::Error::from)
        .with_context(|| {
            format!(
                "failed to open the lock file {}, which must be a regular file and not a link",
                path.display()
            )
        })?;
    Ok(File::from(fd))
}

/// Locks `file`, and says so first when another process holds the lock.
fn acquire(file: &File, path: &Path, changing: &Path) -> Result<()> {
    match file.try_lock() {
        Ok(()) => return Ok(()),
        Err(TryLockError::WouldBlock) => note!(
            "waiting for another holo command to finish changing {}",
            changing.display()
        ),
        Err(TryLockError::Error(err)) => {
            return Err(err).with_context(|| format!("failed to lock {}", path.display()));
        }
    }
    file.lock()
        .with_context(|| format!("failed to lock {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;
    use tempfile::TempDir;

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
    fn a_link_at_the_lock_path_fails() {
        let tmp = TempDir::new().unwrap();
        let config = tmp.path().join("config.toml");
        let target = tmp.path().join("target");
        std::os::unix::fs::symlink(&target, tmp.path().join(".config.toml.lock")).unwrap();
        let err = Lock::take(&config, &config).unwrap_err();
        assert!(format!("{err:#}").contains(".config.toml.lock"), "{err:#}");
        assert!(!target.exists());
    }
}

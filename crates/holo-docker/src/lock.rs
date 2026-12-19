//! Advisory locks for `holo docker up`, `down`, and `config`:
//!
//! - [`StackLock`]: exclusive non-blocking per-stack lock at
//!   `<config_dir>/locks/stack-<name>.lock`.
//! - [`NetworksLock`]: cross-stack shared/exclusive lock at
//!   `<config_dir>/locks/networks.lock`, coordinating network creation during
//!   `up` with unused-network removal in `cleanup::remove_unused`.
//!
//! Lock files live strictly outside stack repositories so git working trees
//! and backups stay clean. The `locks` directory is created with mode `0700`
//! (never following a symbolic link), each lock file is created with mode
//! `0600` (never following a symbolic link), and lock files are never removed.

use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_sys::fs::parent_dir;
use holo_sys::lock::{open_lock, try_lock, try_lock_shared};
use tracing::debug;

use crate::interrupt::Interrupt;

const NETWORKS_LOCK_POLL: Duration = Duration::from_millis(20);

/// Exclusive advisory lock for one registered stack. Released on drop.
#[derive(Debug)]
pub(crate) struct StackLock {
    file: File,
}

impl Drop for StackLock {
    fn drop(&mut self) {
        // Explicitly unlock before closing so a concurrent thread mid-fork/exec
        // cannot briefly keep the flock alive via the inherited open file
        // description.
        let _ = self.file.unlock();
    }
}

impl StackLock {
    /// Takes the exclusive non-blocking lock for stack `name` under `config`'s
    /// directory.
    ///
    /// # Errors
    ///
    /// Returns [`StackLockHeld`] when another holo command already holds the
    /// lock, or an error when `name` is invalid or the lock file cannot be
    /// opened (for example when it is a symbolic link).
    pub(crate) fn take(config: &Config, name: &str) -> Result<Self> {
        let path = path_for(config, name)?;
        ensure_locks_dir(parent_dir(&path))?;
        let file = open_lock(&path)?;
        if try_lock(&file, &path)? {
            Ok(Self { file })
        } else {
            Err(StackLockHeld(name.to_owned()).into())
        }
    }
}

/// Cross-stack advisory lock for network creation (`shared`) and unused
/// network cleanup (`try_exclusive`). Released on drop.
#[derive(Debug)]
pub(crate) struct NetworksLock {
    file: File,
}

impl Drop for NetworksLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl NetworksLock {
    /// Acquires a shared lock on `locks/networks.lock`, checking `interrupt`
    /// while waiting so Ctrl-C cancels a waiting deploy cleanly.
    ///
    /// # Errors
    ///
    /// Fails when `locks` or `locks/networks.lock` cannot be opened safely,
    /// when `interrupt` fires while waiting, or when locking fails.
    pub(crate) fn shared(config: &Config, interrupt: &Interrupt) -> Result<Self> {
        let path = networks_lock_path(config);
        ensure_locks_dir(parent_dir(&path))?;
        let file = open_lock(&path)?;
        let mut logged = false;
        loop {
            interrupt.check()?;
            if try_lock_shared(&file, &path)? {
                return Ok(Self { file });
            }
            if !logged {
                debug!("waiting for {}", path.display());
                logged = true;
            }
            thread::sleep(NETWORKS_LOCK_POLL);
        }
    }

    /// Attempts to take an exclusive non-blocking lock on `locks/networks.lock`.
    /// Returns `Ok(None)` when another deploy holds a shared lock or another
    /// cleanup holds the exclusive lock.
    ///
    /// # Errors
    ///
    /// Fails when `locks` or `locks/networks.lock` cannot be opened safely,
    /// or when locking returns an unexpected error.
    pub(crate) fn try_exclusive(config: &Config) -> Result<Option<Self>> {
        let path = networks_lock_path(config);
        ensure_locks_dir(parent_dir(&path))?;
        let file = open_lock(&path)?;
        if try_lock(&file, &path)? {
            Ok(Some(Self { file }))
        } else {
            Ok(None)
        }
    }
}

/// Another holo command already holds the lock for this stack.
#[derive(Debug)]
pub(crate) struct StackLockHeld(String);

impl fmt::Display for StackLockHeld {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "another holo command is already running on stack `{}`; try again when it ends",
            self.0
        )
    }
}

impl std::error::Error for StackLockHeld {}

/// The per-stack lock folder beside the active configuration.
#[must_use]
pub fn stack_locks_dir(config: &Config) -> PathBuf {
    parent_dir(config.path()).join("locks")
}

fn networks_lock_path(config: &Config) -> PathBuf {
    stack_locks_dir(config).join("networks.lock")
}

fn path_for(config: &Config, name: &str) -> Result<PathBuf> {
    ensure!(
        holo_config::is_stack_name(name),
        "invalid stack name `{name}`"
    );
    Ok(stack_locks_dir(config).join(format!("stack-{name}.lock")))
}

fn ensure_locks_dir(dir: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    let config_dir = parent_dir(dir);
    fs::create_dir_all(config_dir)
        .with_context(|| format!("failed to create {}", config_dir.display()))?;
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
            let meta = fs::symlink_metadata(dir)
                .with_context(|| format!("failed to inspect {}", dir.display()))?;
            ensure!(
                meta.file_type().is_dir(),
                "locks folder {} must be a directory and not a link",
                dir.display()
            );
            Ok(())
        }
        Err(err) => Err(err).with_context(|| format!("failed to create {}", dir.display())),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use tempfile::TempDir;

    use super::*;

    fn config_in(tmp: &TempDir) -> Config {
        Config::load_from(tmp.path().join("holo/config.toml"), |_| None).unwrap()
    }

    #[test]
    fn creates_private_locks_dir_and_file_and_rejects_contention() {
        let tmp = TempDir::new().unwrap();
        let config = config_in(&tmp);
        let first = StackLock::take(&config, "apps").unwrap();

        let err = StackLock::take(&config, "apps").unwrap_err();
        assert!(err.is::<StackLockHeld>(), "{err:#}");
        assert_eq!(
            err.to_string(),
            "another holo command is already running on stack `apps`; try again when it ends"
        );

        let other = StackLock::take(&config, "media").unwrap();
        drop(other);
        drop(first);

        let reacquired = StackLock::take(&config, "apps").unwrap();
        drop(reacquired);

        let locks_dir = tmp.path().join("holo/locks");
        let dir_meta = fs::symlink_metadata(&locks_dir).unwrap();
        assert!(dir_meta.is_dir());
        assert_eq!(dir_meta.permissions().mode() & 0o777, 0o700);

        let lock_file = locks_dir.join("stack-apps.lock");
        let file_meta = fs::symlink_metadata(&lock_file).unwrap();
        assert!(file_meta.file_type().is_file());
        assert_eq!(file_meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn rejects_invalid_stack_names() {
        let tmp = TempDir::new().unwrap();
        let config = config_in(&tmp);
        for bad in ["", "../escape", "a/b", ".hidden"] {
            let err = StackLock::take(&config, bad).unwrap_err();
            assert!(
                err.to_string().contains("invalid stack name"),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn refuses_a_symlink_at_the_lock_path() {
        let tmp = TempDir::new().unwrap();
        let config = config_in(&tmp);
        let locks_dir = tmp.path().join("holo/locks");
        fs::create_dir_all(&locks_dir).unwrap();
        let target = tmp.path().join("elsewhere");
        symlink(&target, locks_dir.join("stack-apps.lock")).unwrap();

        let err = StackLock::take(&config, "apps").unwrap_err();
        assert!(format!("{err:#}").contains("not a link"), "{err:#}");
        assert!(!target.exists());
    }

    #[test]
    fn refuses_a_symlink_at_the_locks_directory() {
        let tmp = TempDir::new().unwrap();
        let config = config_in(&tmp);
        let target = tmp.path().join("elsewhere");
        fs::create_dir_all(&target).unwrap();
        fs::create_dir_all(tmp.path().join("holo")).unwrap();
        symlink(&target, tmp.path().join("holo/locks")).unwrap();

        let err = StackLock::take(&config, "apps").unwrap_err();
        assert!(format!("{err:#}").contains("not a link"), "{err:#}");
        assert!(!target.join("stack-apps.lock").exists());

        let err = NetworksLock::try_exclusive(&config).unwrap_err();
        assert!(format!("{err:#}").contains("not a link"), "{err:#}");
    }

    #[test]
    fn networks_lock_coordinates_shared_and_exclusive_holders() {
        let tmp = TempDir::new().unwrap();
        let config = config_in(&tmp);
        let noop = Interrupt::noop();

        let first = NetworksLock::shared(&config, &noop).unwrap();
        let second = NetworksLock::shared(&config, &noop).unwrap();
        assert!(NetworksLock::try_exclusive(&config).unwrap().is_none());

        drop(first);
        assert!(NetworksLock::try_exclusive(&config).unwrap().is_none());

        drop(second);
        let exclusive = NetworksLock::try_exclusive(&config).unwrap();
        assert!(exclusive.is_some());
        drop(exclusive);

        let lock_file = tmp.path().join("holo/locks/networks.lock");
        let meta = fs::symlink_metadata(&lock_file).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
}

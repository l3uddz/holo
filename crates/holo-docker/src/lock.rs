//! Exclusive non-blocking per-stack advisory lock for `holo docker up`,
//! `down`, and `config`.
//!
//! Each lock file lives at `<config_dir>/locks/stack-<name>.lock`, strictly
//! outside stack repositories so git working trees and backups stay clean.
//! The file is created with mode `0600` (inside a `0700` `locks` directory),
//! never follows a symbolic link, and is never removed.

use std::fmt;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_sys::fs::parent_dir;
use holo_sys::lock::{open_lock, try_lock};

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
    fs::DirBuilder::new()
        .mode(0o700)
        .create(dir)
        .or_else(|err| {
            if err.kind() == io::ErrorKind::AlreadyExists {
                Ok(())
            } else {
                Err(err)
            }
        })
        .with_context(|| format!("failed to create {}", dir.display()))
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
}

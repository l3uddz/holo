//! Symlink-safe advisory file locking (`flock`).

use std::fs::{self, File, TryLockError};
use std::path::Path;

use anyhow::{Context as _, Result, bail};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use crate::fs::parent;

/// Opens or creates a private (`0600`) lock file at `path` without following a
/// symbolic link, creating missing parent directories first. Newly created
/// lock files are explicitly chmodded to `0600` regardless of process umask,
/// without replacing an existing lock inode.
///
/// # Errors
///
/// Fails when parent directories cannot be created or `path` cannot be opened
/// as a non-symlink file.
pub fn open_lock(path: &Path) -> Result<File> {
    const ATTEMPTS: u32 = 8;
    if let Some(dir) = parent(path) {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let open_existing = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let create_new = open_existing | OFlags::CREATE | OFlags::EXCL;
    let private = Mode::from_raw_mode(0o600);
    for _ in 0..ATTEMPTS {
        match rustix::fs::open(path, open_existing, Mode::empty()) {
            Ok(fd) => return Ok(File::from(fd)),
            Err(Errno::NOENT) => {}
            Err(err) => return Err(open_lock_error(path, err)),
        }
        match rustix::fs::open(path, create_new, private) {
            Ok(fd) => {
                rustix::fs::fchmod(&fd, private)
                    .map_err(std::io::Error::from)
                    .with_context(|| format!("failed to restrict {}", path.display()))?;
                return Ok(File::from(fd));
            }
            Err(Errno::EXIST) => {}
            Err(err) => return Err(open_lock_error(path, err)),
        }
    }
    bail!(
        "failed to open the lock file {} after concurrent updates",
        path.display()
    )
}

fn open_lock_error(path: &Path, err: Errno) -> anyhow::Error {
    anyhow::Error::from(std::io::Error::from(err)).context(format!(
        "failed to open the lock file {}, which must be a regular file and not a link",
        path.display()
    ))
}

/// Attempts to acquire an exclusive non-blocking lock on `file`.
///
/// Returns `Ok(true)` if acquired, `Ok(false)` if another holder currently
/// holds the lock.
///
/// # Errors
///
/// Fails when the OS returns a locking error other than `WouldBlock`.
pub fn try_lock(file: &File, path: &Path) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("failed to lock {}", path.display()))
        }
    }
}

/// Acquires an exclusive lock on `file`, invoking `on_wait` once before
/// blocking if another process currently holds the lock.
///
/// # Errors
///
/// Fails when locking `file` fails.
pub fn lock_waiting(file: &File, path: &Path, on_wait: impl FnOnce()) -> Result<()> {
    if try_lock(file, path)? {
        return Ok(());
    }
    on_wait();
    file.lock()
        .with_context(|| format!("failed to lock {}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::sync::mpsc;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn nonblocking_lock_reports_contention_and_mode_0600() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("locks/test.lock");
        let first = open_lock(&path).unwrap();
        assert!(try_lock(&first, &path).unwrap());

        let second = open_lock(&path).unwrap();
        assert!(!try_lock(&second, &path).unwrap());

        drop(first);
        assert!(try_lock(&second, &path).unwrap());

        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn refuses_a_symlink_lock_file() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("target");
        let link = tmp.path().join("test.lock");
        fs::write(&target, "").unwrap();
        symlink(&target, &link).unwrap();

        let err = open_lock(&link).unwrap_err();
        assert!(err.to_string().contains("not a link"), "{err}");
    }

    #[test]
    fn waiting_lock_invokes_callback_and_unblocks_on_release() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("wait.lock");
        let first = open_lock(&path).unwrap();
        assert!(try_lock(&first, &path).unwrap());

        let (wait_tx, wait_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = {
            let path = path.clone();
            std::thread::spawn(move || {
                let file = open_lock(&path).unwrap();
                lock_waiting(&file, &path, || {
                    wait_tx.send(()).unwrap();
                })
                .unwrap();
                done_tx.send(()).unwrap();
            })
        };
        wait_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(done_rx.try_recv().is_err());
        drop(first);
        done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        worker.join().unwrap();
    }
}

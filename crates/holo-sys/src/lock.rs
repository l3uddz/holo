//! Symlink-safe advisory file locking (`flock`).

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, bail, ensure};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, RenameFlags};
use rustix::io::Errno;

use crate::fs::{create_unique_temp, parent};

/// Advisory file lock (`flock`) that explicitly unlocks on drop so a
/// concurrent thread mid-fork/exec cannot briefly keep the lock alive via an
/// inherited open file description.
#[derive(Debug)]
pub struct FileLock {
    file: File,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl FileLock {
    /// Opens `path` safely and tries to acquire an exclusive non-blocking lock.
    /// Returns `Ok(None)` when another holder already holds the lock.
    ///
    /// # Errors
    ///
    /// Fails when `path` cannot be opened safely or locking returns an error
    /// other than `WouldBlock`.
    pub fn try_exclusive(path: &Path) -> Result<Option<Self>> {
        let file = open_lock(path)?;
        Ok(try_lock(&file, path)?.then_some(Self { file }))
    }

    /// Opens `path` safely and acquires an exclusive lock, invoking `on_wait`
    /// once before blocking when another holder currently holds the lock.
    ///
    /// # Errors
    ///
    /// Fails when `path` cannot be opened safely or locking fails.
    pub fn lock_waiting(path: &Path, on_wait: impl FnOnce()) -> Result<Self> {
        let file = open_lock(path)?;
        lock_waiting(&file, path, on_wait)?;
        Ok(Self { file })
    }

    /// Opens `path` safely and tries to acquire a shared non-blocking lock.
    /// Returns `Ok(None)` when another holder currently holds an exclusive lock.
    ///
    /// # Errors
    ///
    /// Fails when `path` cannot be opened safely or locking returns an error
    /// other than `WouldBlock`.
    pub fn try_shared(path: &Path) -> Result<Option<Self>> {
        let file = open_lock(path)?;
        Ok(try_lock_shared(&file, path)?.then_some(Self { file }))
    }

    /// Opens `path` safely and polls for a shared lock every `poll` interval,
    /// calling `check` before each attempt (so an interrupt stops waiting) and
    /// invoking `on_wait` once on the first contention.
    ///
    /// # Errors
    ///
    /// Fails when `path` cannot be opened safely, `check` returns an error, or
    /// locking returns an error other than `WouldBlock`.
    pub fn lock_shared_until(
        path: &Path,
        poll: Duration,
        mut check: impl FnMut() -> Result<()>,
        on_wait: impl FnOnce(),
    ) -> Result<Self> {
        let file = open_lock(path)?;
        let mut on_wait = Some(on_wait);
        loop {
            check()?;
            if try_lock_shared(&file, path)? {
                return Ok(Self { file });
            }
            if let Some(notify) = on_wait.take() {
                notify();
            }
            thread::sleep(poll);
        }
    }
}

/// Opens or creates a private (`0600`) regular lock file at `path` without
/// following a symbolic link, creating missing parent directories first.
///
/// Newly created lock files are initialized to mode `0600` via `fchmod` before
/// being published atomically without replacing any existing lock inode.
/// Existing paths are opened with `O_NONBLOCK` and checked to be regular files,
/// so FIFOs and other special files are refused without blocking.
///
/// # Errors
///
/// Fails when parent directories cannot be created or `path` cannot be opened
/// as a regular, non-symlink file.
const OPEN_EXISTING_FLAGS: OFlags = OFlags::RDWR
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);

const CREATE_TEMP_FLAGS: OFlags = OFlags::RDWR
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn open_lock(path: &Path) -> Result<File> {
    const ATTEMPTS: u32 = 8;
    if let Some(dir) = parent(path) {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    for _ in 0..ATTEMPTS {
        match rustix::fs::open(path, OPEN_EXISTING_FLAGS, Mode::empty()) {
            Ok(fd) => return regular_lock_file(File::from(fd), path),
            Err(Errno::NOENT) => {}
            Err(err) => return Err(open_lock_error(path, err)),
        }
        if let Some(file) = create_private_lock(path)? {
            return Ok(file);
        }
    }
    bail!(
        "failed to open the lock file {} after concurrent updates",
        path.display()
    )
}

fn regular_lock_file(file: File, path: &Path) -> Result<File> {
    let meta = file
        .metadata()
        .with_context(|| format!("failed to inspect the lock file {}", path.display()))?;
    ensure!(
        meta.file_type().is_file(),
        "failed to open the lock file {}, which must be a regular file and not a link",
        path.display()
    );
    Ok(file)
}

/// Creates a private (`0600`) temporary sibling, applies `fchmod(0600)` before
/// making it visible, and publishes it at `path` only if `path` does not yet
/// exist. Returns `Ok(None)` when another process created `path` first.
fn create_private_lock(path: &Path) -> Result<Option<File>> {
    let private = Mode::from_raw_mode(0o600);
    let (tmp, fd) = create_temp_lock(path, private)?;
    if let Err(err) = rustix::fs::fchmod(&fd, private) {
        let _ = fs::remove_file(&tmp);
        return Err(std::io::Error::from(err))
            .with_context(|| format!("failed to restrict {}", path.display()));
    }
    match publish_new_lock(&tmp, path) {
        Ok(true) => Ok(Some(File::from(fd))),
        Ok(false) => Ok(None),
        Err(err) => Err(err),
    }
}

fn create_temp_lock(path: &Path, mode: Mode) -> Result<(PathBuf, rustix::fd::OwnedFd)> {
    create_unique_temp(
        path,
        true,
        ".holo-lock",
        "temporary lock file",
        |tmp| match rustix::fs::open(tmp, CREATE_TEMP_FLAGS, mode) {
            Ok(fd) => Ok(Some(fd)),
            Err(Errno::EXIST) => Ok(None),
            Err(err) => Err(std::io::Error::from(err))
                .with_context(|| format!("failed to create {}", tmp.display())),
        },
    )
}

/// Publishes `tmp` at `path` without overwriting an existing entry, cleaning up
/// `tmp` whenever it was not moved away. Returns `Ok(true)` if published or
/// `Ok(false)` if `path` already exists.
fn publish_new_lock(tmp: &Path, path: &Path) -> Result<bool> {
    match rustix::fs::renameat_with(CWD, tmp, CWD, path, RenameFlags::NOREPLACE) {
        Ok(()) => return Ok(true),
        Err(Errno::EXIST) => {
            let _ = fs::remove_file(tmp);
            return Ok(false);
        }
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {}
        Err(err) => {
            let _ = fs::remove_file(tmp);
            return Err(open_lock_error(path, err));
        }
    }
    let linked = rustix::fs::linkat(CWD, tmp, CWD, path, AtFlags::empty());
    let _ = fs::remove_file(tmp);
    match linked {
        Ok(()) => Ok(true),
        Err(Errno::EXIST) => Ok(false),
        Err(err) => Err(open_lock_error(path, err)),
    }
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
fn try_lock(file: &File, path: &Path) -> Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(TryLockError::WouldBlock) => Ok(false),
        Err(TryLockError::Error(err)) => {
            Err(err).with_context(|| format!("failed to lock {}", path.display()))
        }
    }
}

/// Attempts to acquire a shared non-blocking lock on `file`.
///
/// Returns `Ok(true)` if acquired, `Ok(false)` if another holder currently
/// holds an exclusive lock.
///
/// # Errors
///
/// Fails when the OS returns a locking error other than `WouldBlock`.
fn try_lock_shared(file: &File, path: &Path) -> Result<bool> {
    match file.try_lock_shared() {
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
fn lock_waiting(file: &File, path: &Path, on_wait: impl FnOnce()) -> Result<()> {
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
        let first = FileLock::try_exclusive(&path).unwrap().unwrap();
        assert!(
            rustix::io::fcntl_getfd(&first.file)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        assert!(FileLock::try_exclusive(&path).unwrap().is_none());

        drop(first);
        let second = FileLock::try_exclusive(&path).unwrap().unwrap();
        assert!(
            rustix::io::fcntl_getfd(&second.file)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );

        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn drop_unlocks_even_while_a_cloned_descriptor_remains_open() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("cloned.lock");
        let first = FileLock::try_exclusive(&path).unwrap().unwrap();
        let cloned = first.file.try_clone().unwrap();
        drop(first);

        let second = FileLock::try_exclusive(&path).unwrap();
        assert!(second.is_some());
        drop(cloned);
    }

    #[test]
    fn refuses_a_symlink_lock_file() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("target");
        let link = tmp.path().join("test.lock");
        fs::write(&target, "").unwrap();
        symlink(&target, &link).unwrap();

        let err = FileLock::try_exclusive(&link).unwrap_err();
        assert!(err.to_string().contains("not a link"), "{err}");
    }

    #[test]
    fn refuses_a_fifo_lock_file_without_blocking() {
        let tmp = TempDir::new().unwrap();
        let fifo = tmp.path().join("fifo.lock");
        rustix::fs::mknodat(
            CWD,
            &fifo,
            rustix::fs::FileType::Fifo,
            Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();

        let err = FileLock::try_exclusive(&fifo).unwrap_err();
        assert!(err.to_string().contains("regular file"), "{err}");
    }

    #[test]
    fn waiting_lock_invokes_callback_and_unblocks_on_release() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("wait.lock");
        let first = FileLock::try_exclusive(&path).unwrap().unwrap();

        let (wait_tx, wait_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = {
            let path = path.clone();
            thread::spawn(move || {
                let _lock = FileLock::lock_waiting(&path, || {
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

    #[test]
    fn shared_locks_allow_multiple_readers_and_block_exclusive() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("locks/shared.lock");
        let first = FileLock::try_shared(&path).unwrap().unwrap();
        let second = FileLock::try_shared(&path).unwrap().unwrap();
        assert!(FileLock::try_exclusive(&path).unwrap().is_none());

        drop(first);
        assert!(FileLock::try_exclusive(&path).unwrap().is_none());

        drop(second);
        let writer = FileLock::try_exclusive(&path).unwrap().unwrap();

        assert!(FileLock::try_shared(&path).unwrap().is_none());
        drop(writer);
        assert!(FileLock::try_shared(&path).unwrap().is_some());
    }
}

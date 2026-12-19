//! Symlink-safe advisory file locking (`flock`).

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context as _, Result, bail, ensure};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, RenameFlags};
use rustix::io::Errno;

use crate::fs::{hidden_sibling, parent, parent_dir};

static LOCK_TEMP_COUNTER: AtomicU32 = AtomicU32::new(0);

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
pub fn open_lock(path: &Path) -> Result<File> {
    const ATTEMPTS: u32 = 8;
    if let Some(dir) = parent(path) {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let open_existing = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
    for _ in 0..ATTEMPTS {
        match rustix::fs::open(path, open_existing, Mode::empty()) {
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
    const ATTEMPTS: u32 = 100;
    const NAME_MAX: usize = 255;
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    for _ in 0..ATTEMPTS {
        let n = LOCK_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let suffix = format!(".{}.{n}.tmp", std::process::id());
        let candidate = hidden_sibling(path, &suffix)?;
        let tmp = if candidate
            .file_name()
            .is_some_and(|name| name.as_encoded_bytes().len() > NAME_MAX)
        {
            parent_dir(path).join(format!(".holo-lock{suffix}"))
        } else {
            candidate
        };
        match rustix::fs::open(&tmp, flags, mode) {
            Ok(fd) => return Ok((tmp, fd)),
            Err(Errno::EXIST) => {}
            Err(err) => {
                return Err(std::io::Error::from(err))
                    .with_context(|| format!("failed to create {}", tmp.display()));
            }
        }
    }
    bail!(
        "failed to create a temporary lock file next to {}",
        path.display()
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
pub fn try_lock(file: &File, path: &Path) -> Result<bool> {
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
pub fn try_lock_shared(file: &File, path: &Path) -> Result<bool> {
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

        let err = open_lock(&fifo).unwrap_err();
        assert!(err.to_string().contains("regular file"), "{err}");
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

    #[test]
    fn shared_locks_allow_multiple_readers_and_block_exclusive() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("locks/shared.lock");
        let first = open_lock(&path).unwrap();
        let second = open_lock(&path).unwrap();
        let writer = open_lock(&path).unwrap();

        assert!(try_lock_shared(&first, &path).unwrap());
        assert!(try_lock_shared(&second, &path).unwrap());
        assert!(!try_lock(&writer, &path).unwrap());

        drop(first);
        assert!(!try_lock(&writer, &path).unwrap());

        drop(second);
        assert!(try_lock(&writer, &path).unwrap());

        let reader = open_lock(&path).unwrap();
        assert!(!try_lock_shared(&reader, &path).unwrap());
        drop(writer);
        assert!(try_lock_shared(&reader, &path).unwrap());
    }
}

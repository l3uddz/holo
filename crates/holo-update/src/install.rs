//! Atomic file installs: a new temporary file in the target's directory,
//! renamed over the target, so the target is always the old or the new file.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use holo_sys::fs::{AtomicWrite, parent_dir};

/// Mode of an installed binary.
pub(crate) const EXECUTABLE: u32 = 0o755;

/// Mode of an installed record, such as `release.toml`.
pub(crate) const RECORD: u32 = 0o644;

/// Writes `bytes` to `path` with `mode`, through a temporary file in the same
/// directory and a rename, and then syncs the directory.
pub(crate) fn write(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let dir = parent_dir(path);
    holo_sys::fs::replace(path, bytes, AtomicWrite::exact(mode)).map_err(|err| {
        let denied = err.chain().any(|cause| {
            cause
                .downcast_ref::<io::Error>()
                .is_some_and(|io_err| io_err.kind() == io::ErrorKind::PermissionDenied)
        });
        if denied {
            err.context(not_writable(dir))
        } else {
            err
        }
    })
}

pub(crate) fn not_writable(dir: &Path) -> String {
    format!(
        "cannot write to {}; run holo as a user who can write to it",
        dir.display()
    )
}

/// A file or directory by device and inode, which a rename keeps and a new
/// file doesn't.
pub(crate) type FileId = (u64, u64);

pub(crate) fn identity(meta: &fs::Metadata) -> FileId {
    (meta.dev(), meta.ino())
}

/// The identity of `path` itself, without following a link.
pub(crate) fn file_id(path: &Path) -> io::Result<FileId> {
    fs::symlink_metadata(path).map(|meta| identity(&meta))
}

/// Fails unless `path` is still the file or directory `id`, so holo never
/// writes over something that another process put there meanwhile.
pub(crate) fn check_unchanged(path: &Path, id: FileId, what: &str) -> Result<()> {
    match file_id(path) {
        Ok(current) if current == id => Ok(()),
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            Err(err).with_context(|| format!("cannot read {}", path.display()))
        }
        _ => bail!("{what} was replaced while this command ran; run `holo update` again"),
    }
}

/// The file holo runs from, which `holo update` replaces.
#[derive(Debug)]
pub(crate) struct Exe {
    pub(crate) path: PathBuf,
    pub(crate) id: FileId,
}

/// The file holo runs from, taken before any download, so a later check can
/// tell whether another process replaced it.
pub(crate) fn current_exe() -> Result<Exe> {
    let path = std::env::current_exe().context("cannot find holo's own binary")?;
    check_exe(&path, fs::exists(&path).unwrap_or(false))?;
    let id = file_id(&path).with_context(|| format!("cannot read {}", path.display()))?;
    // `/proc/self/exe` follows to the file this process runs, even after a
    // rename, so a different file at `path` means holo was replaced.
    let running = fs::metadata("/proc/self/exe").map(|meta| identity(&meta));
    if running.is_ok_and(|running| running != id) {
        bail!("holo was replaced while this command ran; run `holo update` again");
    }
    Ok(Exe { path, id })
}

/// On Linux, `current_exe` reads `/proc/self/exe`, which names a file that
/// another process replaced or removed as `<path> (deleted)`.
fn check_exe(path: &Path, exists: bool) -> Result<()> {
    let deleted = path
        .to_str()
        .is_some_and(|path| path.ends_with(" (deleted)"));
    if deleted || !exists {
        bail!("holo was replaced while this command ran; run `holo update` again");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{File, Permissions};
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn writes_and_replaces_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("holo");
        write(&path, b"old", EXECUTABLE).unwrap();
        write(&path, b"new", EXECUTABLE).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o755);
        assert_eq!(entries(tmp.path()), ["holo"]);

        let record = tmp.path().join("release.toml");
        write(&record, b"x", RECORD).unwrap();
        assert_eq!(fs::metadata(&record).unwrap().mode() & 0o777, 0o644);
    }

    #[test]
    fn names_a_directory_it_cannot_write() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("holo");
        write(&path, b"old", EXECUTABLE).unwrap();
        fs::set_permissions(tmp.path(), Permissions::from_mode(0o555)).unwrap();
        // Root can write anyway, so there is nothing to check.
        if File::create(tmp.path().join("probe")).is_ok() {
            return;
        }
        let err = write(&path, b"new", EXECUTABLE).unwrap_err();
        fs::set_permissions(tmp.path(), Permissions::from_mode(0o755)).unwrap();
        assert!(
            format!("{err:#}").contains(&format!("cannot write to {}", tmp.path().display())),
            "{err:#}"
        );
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(entries(tmp.path()), ["holo"]);
    }

    #[test]
    fn refuses_a_replaced_binary() {
        check_exe(Path::new("/usr/local/bin/holo"), true).unwrap();
        for (path, exists) in [
            ("/usr/local/bin/holo (deleted)", true),
            ("/usr/local/bin/holo", false),
        ] {
            let err = check_exe(Path::new(path), exists).unwrap_err();
            assert!(err.to_string().contains("run `holo update` again"), "{err}");
        }
    }

    #[test]
    fn notices_a_replaced_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("holo");
        write(&path, b"old", EXECUTABLE).unwrap();
        let id = file_id(&path).unwrap();
        check_unchanged(&path, id, "holo").unwrap();
        fs::rename(&path, tmp.path().join("holo.previous")).unwrap();
        write(&path, b"new", EXECUTABLE).unwrap();
        let err = check_unchanged(&path, id, "holo").unwrap_err();
        assert!(err.to_string().contains("holo was replaced"), "{err}");
        fs::remove_file(&path).unwrap();
        let err = check_unchanged(&path, id, "holo").unwrap_err();
        assert!(err.to_string().contains("holo was replaced"), "{err}");
    }

    #[test]
    fn identity_check_reports_lost_search_permission() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("beta");
        fs::create_dir(&path).unwrap();
        let id = file_id(&path).unwrap();
        fs::set_permissions(tmp.path(), Permissions::from_mode(0o600)).unwrap();
        let accessible = fs::symlink_metadata(&path).is_ok();
        let result = check_unchanged(&path, id, "plugin `beta`");
        fs::set_permissions(tmp.path(), Permissions::from_mode(0o700)).unwrap();
        if accessible {
            // Root can still enter the directory.
            return;
        }
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains(&path.display().to_string()),
            "{err:#}"
        );
        assert_eq!(
            err.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn finds_the_running_binary() {
        let exe = current_exe().unwrap();
        assert_eq!(file_id(&exe.path).unwrap(), exe.id);
    }
}

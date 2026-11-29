//! Atomic file installs: a new temporary file in the target's directory,
//! renamed over the target, so the target is always the old or the new file.

use std::fs::{self, File, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};

/// Mode of an installed binary.
pub(crate) const EXECUTABLE: u32 = 0o755;

/// Mode of an installed record, such as `release.toml`.
pub(crate) const RECORD: u32 = 0o644;

/// Writes `bytes` to `path` with `mode`, through a temporary file in the same
/// directory and a rename, and then syncs the directory.
pub(crate) fn write(path: &Path, bytes: &[u8], mode: u32) -> Result<()> {
    let dir = parent(path);
    let mut tmp = tempfile::Builder::new()
        .prefix(".holo-")
        .tempfile_in(dir)
        .with_context(|| not_writable(dir))?;
    tmp.write_all(bytes)
        .and_then(|()| tmp.as_file().set_permissions(Permissions::from_mode(mode)))
        .and_then(|()| tmp.as_file().sync_all())
        .with_context(|| format!("failed to write a new file in {}", dir.display()))?;
    tmp.persist(path)
        .map_err(|err| err.error)
        .with_context(|| format!("failed to replace {}", path.display()))?;
    sync_dir(dir)
}

/// Syncs `dir`, so a rename in it survives a power loss.
pub(crate) fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("failed to sync {}", dir.display()))
}

/// The directory of `path`; `.` for a bare file name.
pub(crate) fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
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

/// The identity of `path` itself, without following a link.
pub(crate) fn file_id(path: &Path) -> io::Result<FileId> {
    fs::symlink_metadata(path).map(|meta| (meta.dev(), meta.ino()))
}

/// Fails unless `path` is still the file or directory `id`, so holo never
/// writes over something that another process put there meanwhile.
pub(crate) fn check_unchanged(path: &Path, id: FileId, what: &str) -> Result<()> {
    if file_id(path).ok() != Some(id) {
        bail!("{what} was replaced while this command ran; run `holo update` again");
    }
    Ok(())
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
    let running = fs::metadata("/proc/self/exe").map(|meta| (meta.dev(), meta.ino()));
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
        assert!(check_unchanged(&path, id, "holo").is_err());
    }

    #[test]
    fn finds_the_running_binary() {
        let exe = current_exe().unwrap();
        assert_eq!(file_id(&exe.path).unwrap(), exe.id);
    }

    #[test]
    fn a_bare_name_lives_in_the_current_directory() {
        assert_eq!(parent(Path::new("holo")), Path::new("."));
        assert_eq!(parent(Path::new("/bin/holo")), Path::new("/bin"));
    }
}

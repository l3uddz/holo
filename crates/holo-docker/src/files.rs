//! Writing files: generated files, written atomically through unique
//! symlink-safe temporary files, and directory-relative operations backed by
//! [`holo_sys`].

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use holo_sys::fs::AtomicWrite;

#[cfg(test)]
pub(crate) use holo_sys::dir::{ACL, read_acl};
pub(crate) use holo_sys::dir::{
    Dir, Entry, FILE_LIMIT, Published, Version, cannot_read, read_rest,
};
pub(crate) use holo_sys::fs::{is_regular, remove_existing, remove_if_present};

/// Writes `contents` to a unique sibling temporary file (never following a
/// symbolic link) and renames it into place, cleaning up on error.
pub(crate) fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    holo_sys::fs::replace(path, contents.as_ref(), AtomicWrite::ephemeral())
}

/// Writes `contents` durably (syncing file and parent directory) through a
/// unique sibling temporary file.
pub(crate) fn write_durable(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    holo_sys::fs::replace(path, contents.as_ref(), AtomicWrite::durable())
}

/// The contents of some generated files, to put back after a refusal.
pub(crate) struct Snapshot(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Snapshot {
    /// Reads each of `paths`. A missing file is recorded as missing.
    pub(crate) fn take(paths: impl IntoIterator<Item = PathBuf>) -> Result<Self> {
        paths
            .into_iter()
            .map(|path| match fs::read(&path) {
                Ok(contents) => Ok((path, Some(contents))),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok((path, None)),
                Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    /// Records `path` as missing whatever it holds now, so [`Self::restore`]
    /// removes it. Restoring stops at the first error, so add it last.
    pub(crate) fn and_missing(mut self, path: PathBuf) -> Self {
        self.0.push((path, None));
        self
    }

    /// Puts each file back as it was, and removes one that was missing.
    pub(crate) fn restore(&self) -> Result<()> {
        for (path, contents) in &self.0 {
            match contents {
                Some(contents) if fs::read(path).as_ref().is_ok_and(|bytes| bytes == contents) => {}
                Some(contents) => write_atomic(path, contents)?,
                None => remove_if_present(path)?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    pub(crate) use holo_sys::dir::on_commit;

    pub(crate) fn entries(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn a_snapshot_puts_files_back_and_removes_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        let (kept, new) = (dir.path().join("kept.yml"), dir.path().join("new.yml"));
        fs::write(&kept, "old\n").unwrap();
        let snapshot = Snapshot::take([kept.clone(), new.clone()]).unwrap();
        fs::write(&kept, "changed\n").unwrap();
        fs::write(&new, "made\n").unwrap();
        snapshot.restore().unwrap();
        assert_eq!(fs::read_to_string(&kept).unwrap(), "old\n");
        assert!(!new.exists());
        snapshot.restore().unwrap();
        assert!(!new.exists());
    }

    #[test]
    fn replaces_the_file_and_leaves_no_temporary_file() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("out.yml");
        fs::write(&path, "old").unwrap();

        write_atomic(&path, "new").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(entries(tmp.path()), 1);
    }

    #[test]
    fn atomic_write_ignores_a_symlink_at_the_old_tmp_path_and_cleans_up_on_error() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("secret.txt");
        fs::write(&target, "untouched").unwrap();
        symlink(&target, tmp.path().join("..compose.auto.labels.yml.tmp")).unwrap();

        let labels = tmp.path().join(".compose.auto.labels.yml");
        write_atomic(&labels, "services: {}\n").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "untouched");
        assert_eq!(fs::read_to_string(&labels).unwrap(), "services: {}\n");

        // Failing to rename over a non-empty directory leaves no temp file.
        let dir_target = tmp.path().join("blocked.yml");
        fs::create_dir(&dir_target).unwrap();
        fs::write(dir_target.join("keep"), "").unwrap();
        assert!(write_atomic(&dir_target, "x").is_err());
        assert_eq!(entries(tmp.path()), 4);
    }
}

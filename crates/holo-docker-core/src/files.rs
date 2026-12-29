//! Writing files: generated files, written atomically through unique
//! symlink-safe temporary files, and directory-relative operations backed by
//! [`holo_sys`].

use std::fs;
use std::io;
use std::os::unix::fs as unix_fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context as _, Result, bail};
use holo_sys::fs::AtomicWrite;
use tracing::warn;

pub use holo_sys::dir::{Dir, Entry, Published, Version, cannot_read, read_rest};
pub use holo_sys::fs::{is_regular, remove_existing, remove_if_present};

/// Counter keeping temporary symlink names unique within one process.
static LINK_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Writes `contents` to a unique sibling temporary file (never following a
/// symbolic link) and renames it into place, cleaning up on error.
///
/// # Errors
///
/// Fails when creating, writing, or renaming the temporary file fails.
pub fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    holo_sys::fs::replace(path, contents.as_ref(), AtomicWrite::ephemeral())
}

/// Writes `contents` durably (syncing file and parent directory) through a
/// unique sibling temporary file.
///
/// # Errors
///
/// Fails when creating, writing, syncing, or renaming the temporary file fails.
pub fn write_durable(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    holo_sys::fs::replace(path, contents.as_ref(), AtomicWrite::durable())
}

enum Saved {
    Missing,
    File(Vec<u8>),
    Symlink(PathBuf),
}

/// The state of some generated paths, to put back after a refusal or interrupt.
pub struct Snapshot(Vec<(PathBuf, Saved)>);

impl Snapshot {
    /// Inspects each of `paths` without following links. Directories are
    /// skipped so a directory at a generated path is left for the publishing
    /// step to report; symbolic links record their target; missing files are
    /// recorded as missing.
    ///
    /// # Errors
    ///
    /// Fails when inspecting or reading any of `paths` fails.
    pub fn take(paths: impl IntoIterator<Item = PathBuf>) -> Result<Self> {
        let mut entries = Vec::new();
        for path in paths {
            if let Some(saved) = inspect_one(&path)? {
                entries.push((path, saved));
            }
        }
        Ok(Self(entries))
    }

    /// Records `path` as missing whatever it holds now, so [`Self::restore`]
    /// removes a regular file written there.
    #[must_use]
    pub fn and_missing(mut self, path: PathBuf) -> Self {
        self.0.push((path, Saved::Missing));
        self
    }

    /// Puts every recorded entry back as it was, and removes regular files
    /// that were missing. Attempts every entry even when an earlier one fails,
    /// warning on later failures and returning the first error.
    ///
    /// # Errors
    ///
    /// Returns the first restoration error encountered, after trying every entry.
    pub fn restore(&self) -> Result<()> {
        let mut first = None;
        for (path, saved) in &self.0 {
            if let Err(err) = restore_one(path, saved) {
                if first.is_none() {
                    first = Some(err);
                } else {
                    warn!("could not restore {}: {err:#}", path.display());
                }
            }
        }
        first.map_or(Ok(()), Err)
    }
}

fn inspect_one(path: &Path) -> Result<Option<Saved>> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Some(Saved::Missing)),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to inspect {}", path.display()));
        }
    };
    let kind = meta.file_type();
    if kind.is_dir() {
        return Ok(None);
    }
    if kind.is_symlink() {
        let target = fs::read_link(path)
            .with_context(|| format!("failed to read link {}", path.display()))?;
        return Ok(Some(Saved::Symlink(target)));
    }
    classify_read(path, fs::read(path))
}

fn classify_read(path: &Path, res: io::Result<Vec<u8>>) -> Result<Option<Saved>> {
    match res {
        Ok(contents) => Ok(Some(Saved::File(contents))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Some(Saved::Missing)),
        Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
    }
}

fn restore_one(path: &Path, saved: &Saved) -> Result<()> {
    match saved {
        Saved::File(contents) => {
            let unchanged = fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
                && fs::read(path).as_ref().is_ok_and(|bytes| bytes == contents);
            if !unchanged {
                write_atomic(path, contents)?;
            }
            Ok(())
        }
        Saved::Symlink(target) => {
            let unchanged = fs::symlink_metadata(path)
                .is_ok_and(|meta| meta.file_type().is_symlink())
                && fs::read_link(path)
                    .as_deref()
                    .is_ok_and(|link| link == target);
            if !unchanged {
                restore_symlink(path, target)?;
            }
            Ok(())
        }
        Saved::Missing => match fs::symlink_metadata(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
            Ok(meta) if meta.file_type().is_symlink() => {
                bail!("refusing to remove symbolic link {}", path.display())
            }
            Ok(_) => remove_if_present(path),
        },
    }
}

fn restore_symlink(path: &Path, target: &Path) -> Result<()> {
    restore_symlink_with_counter(path, target, &LINK_COUNTER)
}

fn restore_symlink_with_counter(path: &Path, target: &Path, counter: &AtomicU32) -> Result<()> {
    let dir = holo_sys::fs::parent_dir(path);
    let pid = std::process::id();
    for _ in 0..64 {
        let n = counter.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".holo.restore.{pid}.{n}.tmp"));
        match unix_fs::symlink(target, &tmp) {
            Ok(()) => {
                return fs::rename(&tmp, path)
                    .inspect_err(|_| {
                        let _ = fs::remove_file(&tmp);
                    })
                    .with_context(|| format!("failed to restore symlink {}", path.display()));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to restore symlink {}", path.display()));
            }
        }
    }
    bail!(
        "failed to allocate a temporary symlink for {}",
        path.display()
    )
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    fn entries(dir: &Path) -> usize {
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

    #[test]
    fn snapshot_skips_directories_and_preserves_symlinks() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("dir.yml");
        let dangling = tmp.path().join("dangling.yml");
        let live = tmp.path().join("live.yml");
        let target = tmp.path().join("real.yml");
        let regular = tmp.path().join("regular.yml");
        let missing = tmp.path().join("missing.yml");

        fs::create_dir(&dir).unwrap();
        fs::write(&target, "real\n").unwrap();
        fs::write(&regular, "orig\n").unwrap();
        symlink(tmp.path().join("nowhere"), &dangling).unwrap();
        symlink(&target, &live).unwrap();

        let snapshot = Snapshot::take([
            dir.clone(),
            dangling.clone(),
            live.clone(),
            regular.clone(),
            missing.clone(),
        ])
        .unwrap();

        // Replace live symlink with a file, regular file with a symlink, and create missing.
        fs::remove_file(&live).unwrap();
        fs::write(&live, "overwritten\n").unwrap();
        fs::remove_file(&regular).unwrap();
        symlink(&target, &regular).unwrap();
        fs::write(&missing, "created\n").unwrap();

        snapshot.restore().unwrap();

        assert!(dir.is_dir());
        assert_eq!(
            fs::read_link(&dangling).unwrap(),
            tmp.path().join("nowhere")
        );
        assert_eq!(fs::read_link(&live).unwrap(), target);
        assert!(
            fs::symlink_metadata(&regular)
                .unwrap()
                .file_type()
                .is_file()
        );
        assert_eq!(fs::read_to_string(&regular).unwrap(), "orig\n");
        assert!(!missing.exists());
    }

    #[test]
    fn snapshot_refuses_to_remove_a_symlink_at_a_missing_path() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("real.yml");
        let missing = tmp.path().join("missing.yml");
        fs::write(&target, "real\n").unwrap();

        let snapshot = Snapshot::take([missing.clone()]).unwrap();
        symlink(&target, &missing).unwrap();
        assert!(snapshot.restore().is_err());
        assert_eq!(fs::read_link(&missing).unwrap(), target);
    }

    #[test]
    fn snapshot_restore_attempts_all_entries_after_an_error() {
        let tmp = TempDir::new().unwrap();
        let first = tmp.path().join("first.yml");
        let second = tmp.path().join("second.yml");
        fs::write(&first, "one\n").unwrap();
        fs::write(&second, "two\n").unwrap();

        let snapshot = Snapshot::take([first.clone(), second.clone()]).unwrap();

        // Replace `first` with a non-empty directory so restoring it fails.
        fs::remove_file(&first).unwrap();
        fs::create_dir(&first).unwrap();
        fs::write(first.join("blocker"), "x").unwrap();
        fs::write(&second, "changed\n").unwrap();

        assert!(snapshot.restore().is_err());
        assert_eq!(fs::read_to_string(&second).unwrap(), "two\n");
    }

    #[test]
    fn inspect_and_restore_report_non_not_found_errors_and_retargeted_symlinks() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("file");
        fs::write(&file, "x").unwrap();

        // ENOTDIR is neither missing nor ignorable during take or restore.
        assert!(Snapshot::take([file.join("child")]).is_err());
        let missing_under_file = Snapshot::take([]).unwrap().and_missing(file.join("child"));
        assert!(missing_under_file.restore().is_err());

        // `classify_read` maps NotFound to Missing and propagates other I/O errors.
        assert!(matches!(
            classify_read(&file, Err(io::Error::from(io::ErrorKind::NotFound))).unwrap(),
            Some(Saved::Missing)
        ));
        assert!(
            classify_read(&file, Err(io::Error::from(io::ErrorKind::PermissionDenied))).is_err()
        );

        // Retargeting an existing symlink to another target must be restored.
        let target_a = tmp.path().join("a");
        let target_b = tmp.path().join("b");
        let link = tmp.path().join("live.yml");
        symlink(&target_a, &link).unwrap();
        let snap = Snapshot::take([link.clone()]).unwrap();
        fs::remove_file(&link).unwrap();
        symlink(&target_b, &link).unwrap();
        snap.restore().unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), target_a);
    }

    #[test]
    fn restore_symlink_skips_occupied_temp_name_and_fails_fast_on_other_errors() {
        let tmp = TempDir::new().unwrap();
        let pid = std::process::id();
        let occupied = tmp.path().join(format!(".holo.restore.{pid}.0.tmp"));
        fs::write(&occupied, "occupied").unwrap();
        let link = tmp.path().join("restored.yml");
        let target = tmp.path().join("target.yml");
        let counter = AtomicU32::new(0);
        restore_symlink_with_counter(&link, &target, &counter).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), target);
        assert_eq!(counter.load(Ordering::Relaxed), 2);

        let missing_dir = tmp.path().join("nope/link.yml");
        let fail_counter = AtomicU32::new(0);
        let err = restore_symlink_with_counter(&missing_dir, &target, &fail_counter).unwrap_err();
        assert!(
            err.to_string().contains("failed to restore symlink"),
            "{err:#}"
        );
        assert_eq!(fail_counter.load(Ordering::Relaxed), 1);
    }
}

//! Owner identity, inherited ACL clearing, atomic directory exchange, and
//! mount-safe recursive removal shared by restore and `btrfs nocow`.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context as _, Result, ensure};
use rustix::fs::{self as at, AtFlags, CWD, Mode, RenameFlags};
use rustix::io::Errno;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Owner {
    pub uid: u32,
    pub gid: u32,
}

impl Owner {
    pub(crate) fn current(config: &holo_config::Config) -> Self {
        let value = |key, fallback| {
            config
                .get(key)
                .and_then(|value| value.parse().ok())
                .unwrap_or(fallback)
        };
        Self {
            uid: value(holo_config::Key::Uid, rustix::process::geteuid().as_raw()),
            gid: value(holo_config::Key::Gid, rustix::process::getegid().as_raw()),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Remap {
    pub from: Owner,
    pub to: Owner,
}

/// Clears any POSIX ACL inherited from `data_dir` on a freshly created private
/// directory and restores mode `0700`.
pub(crate) fn clear_inherited_acl(dest: &Path) -> Result<()> {
    for name in ["system.posix_acl_access", "system.posix_acl_default"] {
        match at::lremovexattr(dest, name) {
            Ok(()) | Err(Errno::NODATA | Errno::NOTSUP) => (),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("clear the inherited ACL of {}", dest.display()));
            }
        }
    }
    at::chmodat(CWD, dest, Mode::RWXU, AtFlags::empty())
        .with_context(|| format!("set private permissions on {}", dest.display()))
}

/// Atomically exchanges `stage` with `live` and moves the swapped-out original
/// copy to `old` (or renames `stage` directly to `live` when `live` is absent).
pub(crate) fn exchange(stage: &Path, live: &Path, old: &Path) -> Result<()> {
    ensure!(directory(stage)?, "restore staging folder is missing");
    ensure!(
        !old.try_exists()?,
        "replacement folder {} already exists",
        old.display()
    );
    if directory(live)? {
        at::renameat_with(CWD, stage, CWD, live, RenameFlags::EXCHANGE)
            .with_context(|| format!("exchange {}", live.display()))?;
        rename(stage, old)
            .context("the restored data is live; the original is still in the staging folder")?;
    } else {
        rename(stage, live)?;
    }
    Ok(())
}

fn rename(src: &Path, dst: &Path) -> Result<()> {
    at::renameat_with(CWD, src, CWD, dst, RenameFlags::NOREPLACE)
        .with_context(|| format!("rename {} to {}", src.display(), dst.display()))
}

pub(crate) fn directory(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(meta.is_dir(), "{} must be a real directory", path.display());
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("inspect {}", path.display())),
    }
}

/// Recursively removes `path` after verifying no mount point lies inside it.
pub(crate) fn remove(path: &Path) -> Result<()> {
    if directory(path)? {
        let raw = holo_sys::mountinfo::read()?;
        let mounts = holo_sys::mountinfo::parse(&raw);
        ensure!(
            !mounts.iter().any(|mount| mount.path.starts_with(path)),
            "refuse to delete a mount point inside {}",
            path.display()
        );
        fs::remove_dir_all(path).with_context(|| format!("remove {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_keeps_old_data_and_uses_rename_when_live_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let stage = dir.path().join("stage");
        let live = dir.path().join("live");
        let old = dir.path().join("old");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("f"), "first").unwrap();
        exchange(&stage, &live, &old).unwrap();
        assert_eq!(fs::read_to_string(live.join("f")).unwrap(), "first");
        assert!(!old.exists());

        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("f"), "second").unwrap();
        exchange(&stage, &live, &old).unwrap();
        assert_eq!(fs::read_to_string(live.join("f")).unwrap(), "second");
        assert_eq!(fs::read_to_string(old.join("f")).unwrap(), "first");
    }

    #[test]
    fn clear_inherited_acl_sets_private_mode_and_errors_on_missing_path() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("private");
        fs::create_dir(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
        clear_inherited_acl(&target).unwrap();
        assert_eq!(
            fs::metadata(&target).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(clear_inherited_acl(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn directory_reports_non_not_found_errors_and_remove_guards_mounts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("regular");
        fs::write(&file, "x").unwrap();
        // ENOTDIR must surface as Err rather than Ok(false).
        assert!(directory(&file.join("child")).is_err());
        assert!(!directory(&dir.path().join("absent")).unwrap());

        let removable = dir.path().join("old-copy");
        fs::create_dir_all(removable.join("nested")).unwrap();
        fs::write(removable.join("nested/f"), "bye").unwrap();
        remove(&removable).unwrap();
        assert!(!removable.exists());
        // Removing an already-absent directory is a no-op.
        remove(&removable).unwrap();

        // Refuses to remove a directory containing a mount point (root `/` is always mounted).
        let err = remove(Path::new("/")).unwrap_err().to_string();
        assert!(err.contains("refuse to delete a mount point"), "{err}");
    }
}

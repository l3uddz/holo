//! Post-restore and pre-restore helpers for Restic app restoration:
//! - verified btrfs `holo.btrfs.nocow` (`+C`) directory pre-creation
//! - UID/GID remapping preserving `security.capability`, setuid/setgid, and timestamps
//! - non-recursive `rmdir` cleanup of post-exchange wrapper directories

use std::collections::BTreeSet;
use std::fs;
use std::os::fd::AsFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};
use rustix::fs::{
    self as at, AtFlags, CWD, Gid, Mode, OFlags, Timespec, Timestamps, Uid, XattrFlags,
};

use crate::extract::{Owner, Remap};
use crate::restic::RawLsNode;
use crate::xattr;

/// Filters declared `holo.btrfs.nocow` relative paths against the lossless
/// raw-byte snapshot entries from `ls_exact_app_nodes`, keeping only paths
/// that exist as real directories (`kind == "dir"`).
pub(crate) fn verified_nocow_dirs(nodes: &[RawLsNode], declared: &[PathBuf]) -> Vec<PathBuf> {
    if declared.is_empty() {
        return Vec::new();
    }
    let dirs: BTreeSet<&[u8]> = nodes
        .iter()
        .filter(|node| node.kind == "dir")
        .map(|node| node.raw_rel.as_slice())
        .collect();
    declared
        .iter()
        .filter(|rel| {
            let key: &[u8] = if *rel == Path::new(".") {
                &[]
            } else {
                rel.as_os_str().as_bytes()
            };
            dirs.contains(key)
        })
        .cloned()
        .collect()
}

/// Pre-creates verified `holo.btrfs.nocow` directories under `<wrap>/apps/<app>`
/// and marks them `+C` before `restic restore` extracts files into them.
pub(crate) fn prepare_nocow_dirs(
    wrap_dir: &Path,
    app_name: &str,
    verified_rel_dirs: &[PathBuf],
) -> Result<()> {
    if verified_rel_dirs.is_empty() || !holo_sys::btrfs::is_btrfs_path(wrap_dir).unwrap_or(false) {
        return Ok(());
    }
    let app_root = wrap_dir.join("apps").join(app_name);
    fs::create_dir_all(&app_root)
        .with_context(|| format!("create restore app root {}", app_root.display()))?;
    for rel in verified_rel_dirs {
        let target = if rel == Path::new(".") {
            app_root.clone()
        } else {
            let full = app_root.join(rel);
            fs::create_dir_all(&full)
                .with_context(|| format!("create nodatacow restore dir {}", full.display()))?;
            full
        };
        set_dir_nocow(&target)?;
    }
    Ok(())
}

fn set_dir_nocow(path: &Path) -> Result<()> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = at::openat(CWD, path, flags, Mode::empty())
        .with_context(|| format!("open {} to set nodatacow", path.display()))?;
    holo_sys::btrfs::set_nocow(fd.as_fd())
        .with_context(|| format!("set nodatacow on {}", path.display()))?;
    Ok(())
}

/// Propagates `+C` inheritance under the debug-only `HOLO_TEST_BTRFS_NOCOW`
/// seam onto files created by external `restic restore` inside pre-marked
/// directories. No-op in release builds and on real btrfs.
pub(crate) fn note_restored_nocow_children(
    app_root: &Path,
    verified_rel_dirs: &[PathBuf],
) -> Result<()> {
    #[cfg(debug_assertions)]
    {
        if verified_rel_dirs.is_empty()
            || std::env::var_os("HOLO_TEST_BTRFS_NOCOW").is_none_or(|v| v.is_empty())
        {
            return Ok(());
        }
        for rel in verified_rel_dirs {
            let dir = if rel == Path::new(".") {
                app_root.to_path_buf()
            } else {
                app_root.join(rel)
            };
            propagate_fake_nocow(&dir)?;
        }
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (app_root, verified_rel_dirs);
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn propagate_fake_nocow(dir: &Path) -> Result<()> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry?;
        let child = entry.path();
        holo_sys::btrfs::note_created_at_path(dir, &child)?;
        if entry.file_type()?.is_dir() {
            propagate_fake_nocow(&child)?;
        }
    }
    Ok(())
}

struct SavedDirTimes {
    path: PathBuf,
    atime: Timespec,
    mtime: Timespec,
}

/// Remaps recorded `from.uid -> to.uid` and `from.gid -> to.gid` across
/// `app_root` (keeping root `0` and all other owners unchanged), preserving
/// `security.capability`, setuid/setgid mode bits, and exact `atime`/`mtime`.
///
/// Returns `Ok(true)` if stopped early because `interrupted` was raised.
pub(crate) fn remap_owners(
    app_root: &Path,
    remap: Remap,
    interrupted: &AtomicBool,
) -> Result<bool> {
    if remap.from == remap.to {
        return Ok(interrupted.load(Ordering::Acquire));
    }
    if interrupted.load(Ordering::Acquire) {
        return Ok(true);
    }
    let mut dirs = Vec::new();
    remap_entry(app_root, remap, &mut dirs)?;
    if walk_remap_dir(app_root, remap, &mut dirs, interrupted)? {
        return Ok(true);
    }
    for dir in dirs.into_iter().rev() {
        if interrupted.load(Ordering::Acquire) {
            return Ok(true);
        }
        apply_times(&dir.path, dir.atime, dir.mtime)?;
    }
    Ok(false)
}

fn walk_remap_dir(
    dir: &Path,
    remap: Remap,
    dirs: &mut Vec<SavedDirTimes>,
    interrupted: &AtomicBool,
) -> Result<bool> {
    for entry in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        if interrupted.load(Ordering::Acquire) {
            return Ok(true);
        }
        let entry = entry.with_context(|| format!("read entry in {}", dir.display()))?;
        let path = entry.path();
        let is_dir = remap_entry(&path, remap, dirs)?;
        if is_dir && walk_remap_dir(&path, remap, dirs, interrupted)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn remap_entry(path: &Path, remap: Remap, dirs: &mut Vec<SavedDirTimes>) -> Result<bool> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("inspect {}", path.display()))?;
    let is_dir = meta.is_dir();
    let is_symlink = meta.file_type().is_symlink();
    let atime = Timespec {
        tv_sec: meta.atime(),
        tv_nsec: meta.atime_nsec(),
    };
    let mtime = Timespec {
        tv_sec: meta.mtime(),
        tv_nsec: meta.mtime_nsec(),
    };
    let owner = map_owner_ids(meta.uid(), meta.gid(), remap);
    if (owner.uid, owner.gid) != (meta.uid(), meta.gid()) {
        let cap = if is_symlink {
            None
        } else {
            xattr::read_xattr_value(path, "security.capability")?
        };
        at::chownat(
            CWD,
            path,
            Some(Uid::from_raw(owner.uid)),
            Some(Gid::from_raw(owner.gid)),
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .with_context(|| format!("remap owner of {}", path.display()))?;
        if !is_symlink {
            let mode = Mode::from_raw_mode(meta.mode() & 0o7777);
            at::chmodat(CWD, path, mode, AtFlags::empty())
                .with_context(|| format!("restore mode of {}", path.display()))?;
            if let Some(cap_bytes) = cap {
                at::lsetxattr(path, "security.capability", &cap_bytes, XattrFlags::empty())
                    .with_context(|| {
                        format!("restore security.capability of {}", path.display())
                    })?;
            }
        }
        if !is_dir {
            apply_times(path, atime, mtime)?;
        }
    }
    if is_dir {
        dirs.push(SavedDirTimes {
            path: path.to_path_buf(),
            atime,
            mtime,
        });
    }
    Ok(is_dir)
}

fn map_owner_ids(uid: u32, gid: u32, remap: Remap) -> Owner {
    Owner {
        uid: if uid != 0 && uid == remap.from.uid {
            remap.to.uid
        } else {
            uid
        },
        gid: if gid != 0 && gid == remap.from.gid {
            remap.to.gid
        } else {
            gid
        },
    }
}

fn apply_times(path: &Path, atime: Timespec, mtime: Timespec) -> Result<()> {
    at::utimensat(
        CWD,
        path,
        &Timestamps {
            last_access: atime,
            last_modification: mtime,
        },
        AtFlags::SYMLINK_NOFOLLOW,
    )
    .with_context(|| format!("restore timestamps of {}", path.display()))
}

/// Removes an empty restore wrapper (`<wrap>/apps` and `<wrap>`) strictly via
/// non-recursive `rmdir`. If post-exchange renaming failed and original live
/// data still lives inside `<wrap>/apps/<app>`, `rmdir` refuses to delete it.
pub(crate) fn remove_empty_wrapper(wrap_dir: &Path) -> Result<()> {
    let apps_dir = wrap_dir.join("apps");
    if apps_dir.exists() {
        fs::remove_dir(&apps_dir)
            .with_context(|| format!("remove empty restore dir {}", apps_dir.display()))?;
    }
    if wrap_dir.exists() {
        fs::remove_dir(wrap_dir)
            .with_context(|| format!("remove empty restore wrapper {}", wrap_dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_nocow_dirs_skips_missing_symlink_and_lossy_non_utf8_entries() {
        let nodes = vec![
            RawLsNode {
                raw_rel: Vec::new(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"db".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"bad\xff".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: "literal\u{FFFD}".as_bytes().to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"link".to_vec(),
                kind: "symlink".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"file".to_vec(),
                kind: "file".into(),
                size: 1,
            },
        ];
        let declared = vec![
            PathBuf::from("."),
            PathBuf::from("db"),
            PathBuf::from("bad\u{FFFD}"),
            PathBuf::from("literal\u{FFFD}"),
            PathBuf::from("link"),
            PathBuf::from("file"),
            PathBuf::from("missing"),
        ];
        assert_eq!(
            verified_nocow_dirs(&nodes, &declared),
            vec![
                PathBuf::from("."),
                PathBuf::from("db"),
                PathBuf::from("literal\u{FFFD}"),
            ]
        );
    }

    #[test]
    fn owner_mapping_remaps_only_matching_non_root_ids() {
        let remap = Remap {
            from: Owner {
                uid: 1000,
                gid: 1000,
            },
            to: Owner {
                uid: 1001,
                gid: 1002,
            },
        };
        assert_eq!(
            map_owner_ids(1000, 1000, remap),
            Owner {
                uid: 1001,
                gid: 1002
            }
        );
        assert_eq!(map_owner_ids(0, 0, remap), Owner { uid: 0, gid: 0 });
        assert_eq!(
            map_owner_ids(999, 1000, remap),
            Owner {
                uid: 999,
                gid: 1002
            }
        );
        assert_eq!(
            map_owner_ids(1000, 500, remap),
            Owner {
                uid: 1001,
                gid: 500
            }
        );
    }

    #[test]
    fn remove_empty_wrapper_preserves_non_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        let wrap = dir.path().join(".plex.restore-1");
        let app = wrap.join("apps/plex");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("live.db"), b"precious").unwrap();

        // Must refuse to delete non-empty wrapper holding swapped-out live data.
        assert!(remove_empty_wrapper(&wrap).is_err());
        assert_eq!(fs::read(app.join("live.db")).unwrap(), b"precious");

        // Once moved aside, empty wrapper cleans up cleanly.
        fs::remove_dir_all(&app).unwrap();
        remove_empty_wrapper(&wrap).unwrap();
        assert!(!wrap.exists());
    }

    #[test]
    fn remap_owners_and_walk_stop_promptly_when_interrupted() {
        let dir = tempfile::tempdir().unwrap();
        let app_root = dir.path().join("app");
        fs::create_dir_all(app_root.join("child")).unwrap();
        fs::write(app_root.join("child/leaf.txt"), b"data").unwrap();
        // Differing non-matching owner IDs exercise the full walk without chown.
        let remap = Remap {
            from: Owner {
                uid: u32::MAX - 2,
                gid: u32::MAX - 2,
            },
            to: Owner {
                uid: u32::MAX - 1,
                gid: u32::MAX - 1,
            },
        };

        let mut dirs = Vec::new();
        assert!(
            !walk_remap_dir(&app_root, remap, &mut dirs, &AtomicBool::new(false)).unwrap(),
            "uninterrupted walk must complete"
        );
        assert_eq!(dirs.len(), 1);

        let mut interrupted_dirs = Vec::new();
        assert!(
            walk_remap_dir(
                &app_root,
                remap,
                &mut interrupted_dirs,
                &AtomicBool::new(true)
            )
            .unwrap(),
            "walk_remap_dir must return true immediately when interrupted"
        );
        assert!(
            interrupted_dirs.is_empty(),
            "interrupted walk must not descend into child directories"
        );
        assert!(remap_owners(&app_root, remap, &AtomicBool::new(true)).unwrap());
        assert!(!remap_owners(&app_root, remap, &AtomicBool::new(false)).unwrap());
    }
}

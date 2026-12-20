//! Read-only btrfs `nodatacow` target scanner executed inside the backup
//! helper (`DAC_READ_SEARCH` only).

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use holo_sys::btrfs::{
    Ancestor, deepest_existing_ancestor, is_btrfs_fd, is_subvolume_root, same_mount_fd,
    scan_cow_tree,
};
use rustix::fs::{self as at, AtFlags, Mode, OFlags, RawDir, fstat, fstatvfs};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};

/// Existence and type state of a target path below its bind source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ScanStatus {
    Ok,
    Missing,
    Symlink,
    NotDir,
    Unreadable,
}

/// Mount-point or btrfs-subvolume boundary found at or beneath a target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Boundary {
    None,
    TargetRoot,
    Nested,
}

/// Complete read-only inspection of one `holo.btrfs.nocow` target directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ScanReport {
    pub status: ScanStatus,
    pub on_btrfs: bool,
    pub dev: u64,
    pub boundary: Boundary,
    pub leftover_stages: Vec<String>,
    pub dirs_missing_nocow: usize,
    pub cow_files: usize,
    pub cow_bytes: u64,
    pub total_files: usize,
    pub total_bytes: u64,
    pub immutable_or_append: usize,
    pub special_files: usize,
    pub unreadable: usize,
    pub free_bytes: Option<u64>,
}

impl ScanReport {
    fn from_status(status: ScanStatus) -> Self {
        Self {
            status,
            on_btrfs: false,
            dev: 0,
            boundary: Boundary::None,
            leftover_stages: Vec::new(),
            dirs_missing_nocow: 0,
            cow_files: 0,
            cow_bytes: 0,
            total_files: 0,
            total_bytes: 0,
            immutable_or_append: 0,
            special_files: 0,
            unreadable: 0,
            free_bytes: None,
        }
    }

    /// Whether every directory and regular file in this btrfs target already
    /// carries `+C` with nothing left unreadable.
    pub(crate) const fn is_already_nocow(&self) -> bool {
        self.on_btrfs && self.dirs_missing_nocow == 0 && self.cow_files == 0 && self.unreadable == 0
    }
}

/// Scans `target` below canonical `bind_source` without following symlinks or
/// modifying any file.
pub(crate) fn scan_target(bind_source: &Path, target: &Path) -> Result<ScanReport> {
    let fd = match deepest_existing_ancestor(bind_source, target)? {
        Ancestor::Exists(fd) => fd,
        Ancestor::Missing { fd, path, .. } => {
            let mut report = ScanReport::from_status(ScanStatus::Missing);
            report.on_btrfs = is_btrfs_fd(fd.as_fd(), &path)?;
            return Ok(report);
        }
        Ancestor::Symlink(_) => return Ok(ScanReport::from_status(ScanStatus::Symlink)),
        Ancestor::NotDir(_) => return Ok(ScanReport::from_status(ScanStatus::NotDir)),
        Ancestor::Unreadable { .. } => return Ok(ScanReport::from_status(ScanStatus::Unreadable)),
    };
    scan_open_target(fd.as_fd(), target)
}

fn scan_open_target(fd: BorrowedFd<'_>, target: &Path) -> Result<ScanReport> {
    if !is_btrfs_fd(fd, target)? {
        return Ok(ScanReport::from_status(ScanStatus::Ok));
    }
    let stat = fstat(fd).context("stat target directory")?;
    let parent = holo_sys::fs::parent_dir(target);
    let boundary = classify_boundary(fd, target, parent, stat.st_dev)?;
    let leftover_stages = find_leftover_stages(parent, target)?;
    let cow = scan_cow_tree(fd, None).with_context(|| format!("scan {}", target.display()))?;
    let free_bytes = Some(free_space_fd(fd, target)?);

    Ok(ScanReport {
        status: ScanStatus::Ok,
        on_btrfs: true,
        dev: stat.st_dev,
        boundary,
        leftover_stages,
        dirs_missing_nocow: cow.dirs_missing_nocow,
        cow_files: cow.cow_files,
        cow_bytes: cow.cow_bytes,
        total_files: cow.total_files,
        total_bytes: cow.total_bytes,
        immutable_or_append: cow.immutable_or_append,
        special_files: cow.special_files,
        unreadable: cow.unreadable,
        free_bytes,
    })
}

fn classify_boundary(
    fd: BorrowedFd<'_>,
    target: &Path,
    parent: &Path,
    dev: u64,
) -> Result<Boundary> {
    let parent_meta = fs::symlink_metadata(parent)
        .with_context(|| format!("inspect parent {}", parent.display()))?;
    let target_meta =
        fs::symlink_metadata(target).with_context(|| format!("inspect {}", target.display()))?;
    let same_mount_as_parent = fs::File::open(parent)
        .and_then(|parent_file| same_mount_fd(parent_file.as_fd(), fd))
        .unwrap_or(dev == parent_meta.dev());
    if !same_mount_as_parent || is_subvolume_root(&target_meta, fd, target)? {
        return Ok(Boundary::TargetRoot);
    }
    let (nested_mount, nested_subvol) = detect_nested_boundaries(fd, target, dev)?;
    if nested_mount || nested_subvol {
        return Ok(Boundary::Nested);
    }
    Ok(Boundary::None)
}

/// Lists any `.<basename>.nocow-stage-*` siblings in `parent` using raw
/// `OsStr` byte matching so non-UTF-8 target basenames are still detected.
pub(crate) fn find_leftover_stages(parent: &Path, target: &Path) -> Result<Vec<String>> {
    let Some(base) = target.file_name() else {
        return Ok(Vec::new());
    };
    let mut prefix = Vec::with_capacity(base.as_bytes().len() + 14);
    prefix.push(b'.');
    prefix.extend_from_slice(base.as_bytes());
    prefix.extend_from_slice(b".nocow-stage-");
    let mut found = Vec::new();
    for entry in fs::read_dir(parent).with_context(|| format!("list {}", parent.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if name.as_bytes().starts_with(&prefix) {
            found.push(name.to_string_lossy().into_owned());
        }
    }
    found.sort();
    Ok(found)
}

/// Checks recursively for any nested mount point (`st_dev != root_dev`) or
/// nested btrfs subvolume root inside `dir`.
pub(crate) fn detect_nested_boundaries(
    dir: BorrowedFd<'_>,
    path: &Path,
    root_dev: u64,
) -> Result<(bool, bool)> {
    let mut nested_mount = false;
    let mut nested_subvol = false;
    walk_boundaries(dir, path, root_dev, &mut nested_mount, &mut nested_subvol)?;
    Ok((nested_mount, nested_subvol))
}

fn walk_boundaries(
    dir: BorrowedFd<'_>,
    path: &Path,
    root_dev: u64,
    nested_mount: &mut bool,
    nested_subvol: &mut bool,
) -> Result<()> {
    if *nested_mount && *nested_subvol {
        return Ok(());
    }
    for name in read_entry_names(dir)? {
        let stat = match at::statat(dir, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("stat {}", path.join(&name).display()));
            }
        };
        if at::FileType::from_raw_mode(stat.st_mode) != at::FileType::Directory {
            continue;
        }
        let child_path = path.join(&name);
        if stat.st_dev != root_dev {
            *nested_mount = true;
            if stat.st_ino == 256 {
                *nested_subvol = true;
            }
            continue;
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let child = match at::openat(dir, &name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT | Errno::LOOP | Errno::NOTDIR) => continue,
            Err(err) => return Err(err).with_context(|| format!("open {}", child_path.display())),
        };
        if !same_mount_fd(dir, child.as_fd())? {
            *nested_mount = true;
            continue;
        }
        let meta = fs::symlink_metadata(&child_path)?;
        if is_subvolume_root(&meta, child.as_fd(), &child_path)? {
            *nested_subvol = true;
            continue;
        }
        walk_boundaries(
            child.as_fd(),
            &child_path,
            root_dev,
            nested_mount,
            nested_subvol,
        )?;
    }
    Ok(())
}

pub(crate) fn read_entry_names(dir: BorrowedFd<'_>) -> io::Result<Vec<PathBuf>> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let stream = at::openat(dir, ".", flags, Mode::empty()).map_err(io::Error::from)?;
    let mut buf = [MaybeUninit::<u8>::uninit(); 8192];
    let mut iter = RawDir::new(&stream, &mut buf);
    let mut names = Vec::new();
    while let Some(entry) = iter.next() {
        let entry = entry.map_err(io::Error::from)?;
        let bytes = entry.file_name().to_bytes();
        if bytes != b"." && bytes != b".." {
            names.push(PathBuf::from(OsStr::from_bytes(bytes)));
        }
    }
    names.sort();
    Ok(names)
}

fn free_space_fd(fd: BorrowedFd<'_>, path: &Path) -> Result<u64> {
    #[cfg(debug_assertions)]
    if let Ok(bytes) = std::env::var("HOLO_TEST_FREE_SPACE") {
        return bytes.parse().context("read HOLO_TEST_FREE_SPACE");
    }
    let stat = fstatvfs(fd).with_context(|| format!("read free space at {}", path.display()))?;
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

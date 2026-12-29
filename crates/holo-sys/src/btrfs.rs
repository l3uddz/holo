//! Safe Linux btrfs detection, `FS_NOCOW_FL` (`+C`) ioctls, symlink-safe
//! directory preparation, and bounded Copy-on-Write file scanning.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::Metadata;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result};
use rustix::fs::{
    self as sys, AtFlags, CWD, FileType, FsWord, IFlags, Mode, OFlags, RawDir, StatxFlags, fstat,
    fstatfs, ioctl_ficlone, ioctl_getflags, ioctl_setflags,
};
use rustix::io::Errno;

#[cfg(debug_assertions)]
#[path = "btrfs_fake.rs"]
mod fake;

/// Linux `BTRFS_SUPER_MAGIC`.
pub const BTRFS_SUPER_MAGIC: u32 = 0x9123_683e;

/// Linux `FS_NOCOMP_FL` (`chattr +m`), not named in `rustix::fs::IFlags`.
pub const FS_NOCOMP_FL: u32 = 0x0000_0400;

/// Default upper bound on directory entries inspected during `up` and `doctor`.
pub const DEFAULT_SCAN_CAP: usize = 10_000;

/// Mode of newly created `nodatacow` directories, matching bind-mount defaults.
pub const DIR_MODE: u32 = 0o750;

/// Linux btrfs subvolume root inode number (`BTRFS_FIRST_FREE_OBJECTID`).
const BTRFS_SUBVOL_ROOT_INO: u64 = 256;

const COMPR_MASK: IFlags = IFlags::COMPRESSED.union(IFlags::from_bits_retain(FS_NOCOMP_FL));
const LOCKED_MASK: IFlags = IFlags::IMMUTABLE.union(IFlags::APPEND);

/// Flags to open an existing root directory (allowing symlinks on the root).
const ROOT_DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// Flags to open a directory below a root without following symlinks.
const SUBDIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Flags to open a regular file for reading flags without following symlinks
/// or blocking on FIFOs.
const FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// Whether a `statfs` magic value identifies a btrfs filesystem.
#[must_use]
pub fn is_btrfs_magic(magic: FsWord) -> bool {
    magic == FsWord::from(BTRFS_SUPER_MAGIC)
}

/// Whether the open file descriptor `fd` (at `path` for debug-only test hooks)
/// sits on a btrfs filesystem.
///
/// # Errors
///
/// Fails when `fstatfs` fails.
pub fn is_btrfs_fd(fd: BorrowedFd<'_>, path: &Path) -> io::Result<bool> {
    #[cfg(debug_assertions)]
    if let Some(result) = fake::is_btrfs(path) {
        return result;
    }
    let _ = path;
    Ok(is_btrfs_magic(fstatfs(fd).map_err(io::Error::from)?.f_type))
}

/// Whether `path` sits on a btrfs filesystem, checked on its open descriptor.
///
/// # Errors
///
/// Fails when `path` cannot be opened or `fstatfs` fails.
pub fn is_btrfs_path(path: &Path) -> io::Result<bool> {
    let fd = sys::openat(CWD, path, FILE_FLAGS, Mode::empty()).map_err(io::Error::from)?;
    is_btrfs_fd(fd.as_fd(), path)
}

/// Whether `path` sits on a btrfs filesystem using `statfs(path)`, which needs
/// only search permission on parent directories and does not open `path`.
///
/// # Errors
///
/// Fails when `statfs` fails (for example `ENOENT` or `EACCES` on a parent).
pub fn is_btrfs_statfs(path: &Path) -> io::Result<bool> {
    #[cfg(debug_assertions)]
    if let Some(result) = fake::is_btrfs(path) {
        return result;
    }
    Ok(is_btrfs_magic(
        sys::statfs(path).map_err(io::Error::from)?.f_type,
    ))
}

fn is_subvolume_ino(ino: u64) -> bool {
    ino == BTRFS_SUBVOL_ROOT_INO
}

/// Whether `meta` and `fd` represent a btrfs subvolume root (inode 256 on btrfs).
///
/// # Errors
///
/// Fails when `fstatfs` fails.
pub fn is_subvolume_root(meta: &Metadata, fd: BorrowedFd<'_>, path: &Path) -> io::Result<bool> {
    if !meta.is_dir() || !is_btrfs_fd(fd, path)? {
        return Ok(false);
    }
    #[cfg(debug_assertions)]
    if let Some(result) = fake::is_subvolume(meta) {
        return result;
    }
    Ok(is_subvolume_ino(meta.ino()))
}

/// Reads the Linux inode flags (`FS_IOC_GETFLAGS`) of `fd`.
///
/// # Errors
///
/// Fails when the ioctl fails.
pub fn get_flags(fd: BorrowedFd<'_>) -> io::Result<IFlags> {
    #[cfg(debug_assertions)]
    if let Some(result) = fake::get_flags(fd) {
        return result;
    }
    ioctl_getflags(fd).map_err(io::Error::from)
}

fn set_flags(fd: BorrowedFd<'_>, flags: IFlags) -> io::Result<()> {
    #[cfg(debug_assertions)]
    if let Some(result) = fake::set_flags(fd, flags) {
        return result;
    }
    ioctl_setflags(fd, flags).map_err(io::Error::from)
}

/// Whether `fd` has `FS_NOCOW_FL` (`+C`) set.
///
/// # Errors
///
/// Fails when reading inode flags fails.
pub fn has_nocow(fd: BorrowedFd<'_>) -> io::Result<bool> {
    Ok(get_flags(fd)?.contains(IFlags::NOCOW))
}

/// Whether `fd` has `FS_IMMUTABLE_FL` (`+i`) or `FS_APPEND_FL` (`+a`) set.
///
/// # Errors
///
/// Fails when reading inode flags fails.
pub fn has_immutable_or_append(fd: BorrowedFd<'_>) -> io::Result<bool> {
    Ok(get_flags(fd)?.intersects(LOCKED_MASK))
}

/// Sets `FS_NOCOW_FL` (`+C`) on `fd`, returning `Ok(true)` if the flag was
/// added or `Ok(false)` if it was already set.
///
/// On btrfs, `check_fsflags` rejects setting `FS_NOCOW_FL` while the existing
/// flags hold `FS_COMPR_FL` or `FS_NOCOMP_FL`. When either bit is present,
/// this clears both bits in a first `FS_IOC_SETFLAGS` call before setting
/// `FS_NOCOW_FL` in a second call.
///
/// # Errors
///
/// Fails when reading or updating inode flags fails.
pub fn set_nocow(fd: BorrowedFd<'_>) -> io::Result<bool> {
    let old = get_flags(fd)?;
    if old.contains(IFlags::NOCOW) {
        return Ok(false);
    }
    let cleared = old.difference(COMPR_MASK);
    if old.intersects(COMPR_MASK) {
        set_flags(fd, cleared)?;
    }
    if let Err(err) = set_flags(fd, cleared.union(IFlags::NOCOW)) {
        if old.intersects(COMPR_MASK) {
            let _ = set_flags(fd, old);
        }
        return Err(err);
    }
    Ok(true)
}

/// Runs `f` with the thread-local simulated btrfs state file set to `path`.
/// Available only in debug builds with `test-hooks`.
#[cfg(all(debug_assertions, any(test, feature = "test-hooks")))]
pub fn with_test_state<T>(path: &Path, f: impl FnOnce() -> T) -> T {
    fake::with_state(path, f)
}

/// Reflink-clones the full contents of `src` into `dst` using Linux `FICLONE`.
///
/// Both descriptors must refer to regular files on the same reflink-capable
/// filesystem mount (`src` opened for reading, `dst` opened for writing).
///
/// # Errors
///
/// Fails when the `FICLONE` ioctl fails (for example `EOPNOTSUPP`, `EXDEV`,
/// `EINVAL`, or `ENOSPC`).
pub fn reflink_file(src: BorrowedFd<'_>, dst: BorrowedFd<'_>) -> io::Result<()> {
    #[cfg(debug_assertions)]
    if let Some(result) = fake::reflink_file(src, dst) {
        return result;
    }
    ioctl_ficlone(dst, src).map_err(io::Error::from)
}

/// Records `+C` inheritance from `parent` onto `child` when the debug-only
/// `HOLO_TEST_BTRFS_NOCOW` seam is active. No-op in release builds.
///
/// # Errors
///
/// Fails only in debug builds when updating the test state file fails.
pub fn note_created_in_dir(parent: BorrowedFd<'_>, child: BorrowedFd<'_>) -> io::Result<()> {
    #[cfg(debug_assertions)]
    {
        fake::inherit_nocow(parent, child)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (parent, child);
        Ok(())
    }
}

/// Records `+C` inheritance from `parent` path onto `child` path when the
/// debug-only `HOLO_TEST_BTRFS_NOCOW` seam is active. No-op in release builds.
///
/// # Errors
///
/// Fails only in debug builds when inspecting paths or updating the test state
/// file fails.
pub fn note_created_at_path(parent: &Path, child: &Path) -> io::Result<()> {
    #[cfg(debug_assertions)]
    {
        fake::inherit_nocow_path(parent, child)
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = (parent, child);
        Ok(())
    }
}

/// Result of walking from a canonical bind-mount `base` toward `target`
/// without following symlinks below `base`.
#[derive(Debug)]
pub enum Ancestor {
    /// `target` already exists as a real directory below `base`.
    Exists(OwnedFd),
    /// `target` does not exist yet; `fd` is the deepest existing directory
    /// ancestor at `path`, and `missing` holds the remaining components.
    Missing {
        /// Open descriptor of the deepest existing directory ancestor.
        fd: OwnedFd,
        /// Path of the deepest existing directory ancestor.
        path: PathBuf,
        /// Relative components below `path` that do not exist yet.
        missing: Vec<OsString>,
    },
    /// A component at or below `base` is a symbolic link.
    Symlink(PathBuf),
    /// A component at or below `base` is a non-directory entry (not a symlink).
    NotDir(PathBuf),
    /// A component could not be opened due to permissions.
    Unreadable {
        /// Path that failed to open.
        path: PathBuf,
        /// Underlying OS error.
        err: io::Error,
    },
}

/// Walks from existing directory `base` toward `target` (`target` must equal
/// or lie beneath `base`) using `O_NOFOLLOW` on every component below `base`.
///
/// # Errors
///
/// Fails when `target` is not inside `base`, contains non-normal components
/// below `base`, or an unexpected OS error occurs.
pub fn deepest_existing_ancestor(base: &Path, target: &Path) -> Result<Ancestor> {
    let rel = target
        .strip_prefix(base)
        .with_context(|| format!("{} is not inside {}", target.display(), base.display()))?;
    let mut current_fd = match open_root_dir(base) {
        Ok(fd) => fd,
        Err(err) if is_permission(&err) => {
            return Ok(Ancestor::Unreadable {
                path: base.to_path_buf(),
                err,
            });
        }
        Err(err) => {
            return Err(err).with_context(|| format!("failed to open {}", base.display()));
        }
    };
    let mut current_path = base.to_path_buf();
    let components = relative_components(rel, target)?;
    for (index, comp) in components.iter().enumerate() {
        let next_path = current_path.join(comp);
        match open_subdir_nofollow(&current_fd, comp) {
            SubdirOpen::Dir(fd) => {
                current_fd = fd;
                current_path = next_path;
            }
            SubdirOpen::Missing => {
                return Ok(Ancestor::Missing {
                    fd: current_fd,
                    path: current_path,
                    missing: components[index..].to_vec(),
                });
            }
            SubdirOpen::Symlink => return Ok(Ancestor::Symlink(next_path)),
            SubdirOpen::NotDir => return Ok(Ancestor::NotDir(next_path)),
            SubdirOpen::Unreadable(err) => {
                return Ok(Ancestor::Unreadable {
                    path: next_path,
                    err,
                });
            }
            SubdirOpen::Other(err) => {
                return Err(err)
                    .with_context(|| format!("failed to inspect {}", next_path.display()));
            }
        }
    }
    Ok(Ancestor::Exists(current_fd))
}

fn open_root_dir(base: &Path) -> io::Result<OwnedFd> {
    sys::openat(CWD, base, ROOT_DIR_FLAGS, Mode::empty()).map_err(io::Error::from)
}

fn relative_components(rel: &Path, target: &Path) -> Result<Vec<OsString>> {
    let mut out = Vec::new();
    for part in rel.components() {
        match part {
            Component::Normal(name) => out.push(name.to_os_string()),
            Component::CurDir => {}
            _ => anyhow::bail!("invalid relative path component in {}", target.display()),
        }
    }
    Ok(out)
}

enum SubdirOpen {
    Dir(OwnedFd),
    Missing,
    Symlink,
    NotDir,
    Unreadable(io::Error),
    Other(io::Error),
}

fn open_subdir_nofollow(parent: &OwnedFd, name: &OsStr) -> SubdirOpen {
    match sys::openat(parent, name, SUBDIR_FLAGS, Mode::empty()) {
        Ok(fd) => SubdirOpen::Dir(fd),
        Err(Errno::NOENT) => SubdirOpen::Missing,
        Err(Errno::LOOP) => SubdirOpen::Symlink,
        Err(Errno::NOTDIR) => classify_notdir(parent, name),
        Err(err @ (Errno::ACCESS | Errno::PERM)) => SubdirOpen::Unreadable(io::Error::from(err)),
        Err(err) => SubdirOpen::Other(io::Error::from(err)),
    }
}

fn classify_notdir(parent: &OwnedFd, name: &OsStr) -> SubdirOpen {
    let is_link = sys::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
        .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink);
    if is_link {
        SubdirOpen::Symlink
    } else {
        SubdirOpen::NotDir
    }
}

fn is_permission(err: &io::Error) -> bool {
    matches!(err.kind(), io::ErrorKind::PermissionDenied)
}

/// Creates each directory in `missing` under `ancestor_fd` with `mode`
/// (preserving parent setgid) without following symlinks, and returns the open
/// descriptor of the final directory.
///
/// # Errors
///
/// Fails when `mkdirat` or `openat` fails.
pub fn create_dirs_under(
    ancestor_fd: OwnedFd,
    missing: &[OsString],
    mode: u32,
) -> io::Result<OwnedFd> {
    let mut cur_fd = ancestor_fd;
    for name in missing {
        match sys::mkdirat(&cur_fd, name.as_os_str(), Mode::from_raw_mode(mode)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(err) => return Err(io::Error::from(err)),
        }
        let next_fd = sys::openat(&cur_fd, name.as_os_str(), SUBDIR_FLAGS, Mode::empty())
            .map_err(io::Error::from)?;
        note_created_in_dir(cur_fd.as_fd(), next_fd.as_fd())?;
        cur_fd = next_fd;
    }
    Ok(cur_fd)
}

/// Outcome of applying `+C` to a target directory and its existing
/// subdirectories on the same device.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FlagReport {
    /// Directories that newly received `+C`.
    pub updated: usize,
    /// Directories that already carried `+C`.
    pub already_set: usize,
    /// Subdirectories that could not be opened or flagged due to permissions.
    pub unreadable: usize,
}

#[derive(Clone, Copy)]
struct MountScope {
    dev: u64,
    mnt_id: Option<u64>,
}

impl MountScope {
    fn of(fd: BorrowedFd<'_>) -> io::Result<Self> {
        let dev = fstat(fd).map_err(io::Error::from)?.st_dev;
        Ok(Self {
            dev,
            mnt_id: mount_id(fd),
        })
    }

    fn contains(self, fd: BorrowedFd<'_>) -> io::Result<bool> {
        if fstat(fd).map_err(io::Error::from)?.st_dev != self.dev {
            return Ok(false);
        }
        Ok(match (self.mnt_id, mount_id(fd)) {
            (Some(root), Some(child)) => root == child,
            _ => true,
        })
    }
}

fn extract_mount_id(stx_mask: u32, stx_mnt_id: u64) -> Option<u64> {
    ((stx_mask & StatxFlags::MNT_ID.bits()) != 0).then_some(stx_mnt_id)
}

fn mount_id(fd: BorrowedFd<'_>) -> Option<u64> {
    let stx = sys::statx(fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).ok()?;
    extract_mount_id(stx.stx_mask, stx.stx_mnt_id)
}

/// Whether two open file descriptors belong to the same filesystem device and
/// (when the kernel exposes `STATX_MNT_ID`) the same mount ID.
///
/// # Errors
///
/// Fails when `fstat` fails on either descriptor.
pub fn same_mount_fd(a: BorrowedFd<'_>, b: BorrowedFd<'_>) -> io::Result<bool> {
    MountScope::of(a)?.contains(b)
}

/// Sets `+C` on `target_fd` and any existing subdirectories on the same
/// filesystem mount (`st_dev` and, when available, `STATX_MNT_ID`) without
/// following symlinks.
///
/// Fails if flagging `target_fd` itself fails; permission failures on nested
/// subdirectories are counted in [`FlagReport::unreadable`].
///
/// # Errors
///
/// Fails when inspecting or flagging `target_fd` fails.
pub fn set_nocow_tree(target_fd: BorrowedFd<'_>) -> io::Result<FlagReport> {
    set_nocow_tree_until(target_fd, || false)
}

/// Like [`set_nocow_tree`], stopping early with [`io::ErrorKind::Interrupted`]
/// whenever `cancelled` returns `true` between directory updates.
///
/// # Errors
///
/// Fails when inspecting or flagging `target_fd` fails, or with
/// [`io::ErrorKind::Interrupted`] if `cancelled` returns `true`.
pub fn set_nocow_tree_until(
    target_fd: BorrowedFd<'_>,
    cancelled: impl Fn() -> bool,
) -> io::Result<FlagReport> {
    check_cancelled(&cancelled)?;
    let scope = MountScope::of(target_fd)?;
    let mut report = FlagReport::default();
    if set_nocow(target_fd)? {
        report.updated += 1;
    } else {
        report.already_set += 1;
    }
    flag_children(target_fd, scope, &mut report, &cancelled)?;
    Ok(report)
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
    }
    Ok(())
}

fn flag_children(
    dir: BorrowedFd<'_>,
    scope: MountScope,
    report: &mut FlagReport,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<()> {
    check_cancelled(cancelled)?;
    let names = match read_dir_names(dir) {
        Ok(names) => names,
        Err(err) if is_permission(&err) => {
            report.unreadable += 1;
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    for name in names {
        check_cancelled(cancelled)?;
        let Some(child) = open_same_mount_subdir(dir, &name, scope, &mut report.unreadable)? else {
            continue;
        };
        match set_nocow(child.as_fd()) {
            Ok(true) => report.updated += 1,
            Ok(false) => report.already_set += 1,
            Err(err) if is_permission(&err) => report.unreadable += 1,
            Err(err) => return Err(err),
        }
        flag_children(child.as_fd(), scope, report, cancelled)?;
    }
    Ok(())
}

/// Summary of scanning a btrfs `nodatacow` directory tree without modifying any
/// files.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CowScan {
    /// Target directory or nested subdirectories lacking `+C`.
    pub dirs_missing_nocow: usize,
    /// Regular files lacking `+C`.
    pub cow_files: usize,
    /// Deduplicated apparent byte size of regular files lacking `+C`.
    pub cow_bytes: u64,
    /// Total regular files inspected.
    pub total_files: usize,
    /// Deduplicated apparent byte size of all regular files inspected.
    pub total_bytes: u64,
    /// Entries skipped because of permission errors (`EACCES`/`EPERM`).
    pub unreadable: usize,
    /// Directories or regular files carrying `FS_IMMUTABLE_FL` or
    /// `FS_APPEND_FL`.
    pub immutable_or_append: usize,
    /// Non-regular, non-directory, non-symlink entries (sockets, FIFOs,
    /// device nodes) that migration cannot copy.
    pub special_files: usize,
    /// Whether `cap` was reached before finishing the tree.
    pub capped: bool,
    /// Total directory and file entries checked.
    pub entries_checked: usize,
}

impl CowScan {
    /// Whether every inspected directory and regular file has `+C` with no
    /// unreadable entries and without hitting a scan cap.
    #[must_use]
    pub const fn is_clean(&self) -> bool {
        self.dirs_missing_nocow == 0 && self.cow_files == 0 && self.unreadable == 0 && !self.capped
    }
}

/// Recursively inspects `target_fd` on the same mount (`st_dev` and, when
/// available, `STATX_MNT_ID`) without following symlinks or modifying files.
/// When `cap` is `Some(limit)`, stops after checking `limit` entries and sets
/// [`CowScan::capped`].
///
/// # Errors
///
/// Fails when inspecting `target_fd` itself fails with a non-permission error.
pub fn scan_cow_tree(target_fd: BorrowedFd<'_>, cap: Option<usize>) -> io::Result<CowScan> {
    scan_cow_tree_until(target_fd, cap, || false)
}

/// Like [`scan_cow_tree`], stopping early with [`io::ErrorKind::Interrupted`]
/// whenever `cancelled` returns `true`.
///
/// # Errors
///
/// Fails when inspecting `target_fd` itself fails with a non-permission error,
/// or with [`io::ErrorKind::Interrupted`] if `cancelled` returns `true`.
pub fn scan_cow_tree_until(
    target_fd: BorrowedFd<'_>,
    cap: Option<usize>,
    cancelled: impl Fn() -> bool,
) -> io::Result<CowScan> {
    check_cancelled(&cancelled)?;
    let scope = MountScope::of(target_fd)?;
    let mut state = ScanState {
        scope,
        cap,
        cancelled: &cancelled,
        seen_inodes: HashSet::new(),
        scan: CowScan::default(),
    };
    state.check_dir_flags(target_fd)?;
    // Open one independent stream at the root so the caller's descriptor
    // offset is untouched; subdirectories reuse their own open descriptor.
    match sys::openat(target_fd, ".", ROOT_DIR_FLAGS, Mode::empty()) {
        Ok(stream) => state.walk_dir(stream.as_fd())?,
        Err(Errno::ACCESS | Errno::PERM) => state.scan.unreadable += 1,
        Err(err) => return Err(io::Error::from(err)),
    }
    Ok(state.scan)
}

struct ScanState<'a> {
    scope: MountScope,
    cap: Option<usize>,
    cancelled: &'a dyn Fn() -> bool,
    seen_inodes: HashSet<(u64, u64)>,
    scan: CowScan,
}

impl ScanState<'_> {
    fn hit_cap(&mut self) -> bool {
        if self
            .cap
            .is_some_and(|limit| self.scan.entries_checked >= limit)
        {
            self.scan.capped = true;
            return true;
        }
        false
    }

    fn check_dir_flags(&mut self, fd: BorrowedFd<'_>) -> io::Result<()> {
        match get_flags(fd) {
            Ok(flags) => {
                if !flags.contains(IFlags::NOCOW) {
                    self.scan.dirs_missing_nocow += 1;
                }
                if flags.intersects(LOCKED_MASK) {
                    self.scan.immutable_or_append += 1;
                }
            }
            Err(err) if is_permission(&err) => self.scan.unreadable += 1,
            Err(err) => return Err(err),
        }
        Ok(())
    }

    fn walk_dir(&mut self, dir: BorrowedFd<'_>) -> io::Result<()> {
        let mut buf = [MaybeUninit::<u8>::uninit(); 8192];
        let mut iter = RawDir::new(dir, &mut buf);
        while let Some(entry) = iter.next() {
            check_cancelled(self.cancelled)?;
            let entry = entry.map_err(io::Error::from)?;
            let bytes = entry.file_name().to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            if self.hit_cap() {
                return Ok(());
            }
            self.scan.entries_checked += 1;
            self.visit_entry(dir, OsStr::from_bytes(bytes))?;
        }
        Ok(())
    }

    fn visit_entry(&mut self, dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<()> {
        let stat = match sys::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return Ok(()),
            Err(Errno::ACCESS | Errno::PERM) => {
                self.scan.unreadable += 1;
                return Ok(());
            }
            Err(err) => return Err(io::Error::from(err)),
        };
        if stat.st_dev != self.scope.dev {
            return Ok(());
        }
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => self.visit_subdir(dir, name),
            FileType::RegularFile => self.visit_file(dir, name),
            FileType::Symlink => Ok(()),
            _ => {
                self.scan.special_files += 1;
                Ok(())
            }
        }
    }

    fn visit_subdir(&mut self, dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<()> {
        let child = match sys::openat(dir, name, SUBDIR_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT | Errno::LOOP | Errno::NOTDIR) => return Ok(()),
            Err(Errno::ACCESS | Errno::PERM) => {
                self.scan.unreadable += 1;
                return Ok(());
            }
            Err(err) => return Err(io::Error::from(err)),
        };
        if !self.scope.contains(child.as_fd())? {
            return Ok(());
        }
        self.check_dir_flags(child.as_fd())?;
        self.walk_dir(child.as_fd())
    }

    fn visit_file(&mut self, dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<()> {
        let file = match sys::openat(dir, name, FILE_FLAGS, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT | Errno::LOOP) => return Ok(()),
            Err(Errno::ACCESS | Errno::PERM) => {
                self.scan.unreadable += 1;
                return Ok(());
            }
            Err(err) => return Err(io::Error::from(err)),
        };
        let stat = fstat(&file).map_err(io::Error::from)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || !self.scope.contains(file.as_fd())?
        {
            return Ok(());
        }
        let len = u64::try_from(stat.st_size).unwrap_or(0);
        let first_link = self.seen_inodes.insert((stat.st_dev, stat.st_ino));
        self.scan.total_files += 1;
        if first_link {
            self.scan.total_bytes = self.scan.total_bytes.saturating_add(len);
        }
        self.record_file_flags(file.as_fd(), len, first_link)
    }

    fn record_file_flags(
        &mut self,
        file: BorrowedFd<'_>,
        len: u64,
        first_link: bool,
    ) -> io::Result<()> {
        match get_flags(file) {
            Ok(flags) => {
                if !flags.contains(IFlags::NOCOW) {
                    self.scan.cow_files += 1;
                    if first_link {
                        self.scan.cow_bytes = self.scan.cow_bytes.saturating_add(len);
                    }
                }
                if flags.intersects(LOCKED_MASK) {
                    self.scan.immutable_or_append += 1;
                }
            }
            Err(err) if is_permission(&err) => self.scan.unreadable += 1,
            Err(err) => return Err(err),
        }
        Ok(())
    }
}

fn open_same_mount_subdir(
    dir: BorrowedFd<'_>,
    name: &OsStr,
    scope: MountScope,
    unreadable: &mut usize,
) -> io::Result<Option<OwnedFd>> {
    let stat = match sys::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::ACCESS | Errno::PERM) => {
            *unreadable += 1;
            return Ok(None);
        }
        Err(err) => return Err(io::Error::from(err)),
    };
    if stat.st_dev != scope.dev || FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
        return Ok(None);
    }
    match sys::openat(dir, name, SUBDIR_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(scope.contains(fd.as_fd())?.then_some(fd)),
        Err(Errno::NOENT | Errno::LOOP | Errno::NOTDIR) => Ok(None),
        Err(Errno::ACCESS | Errno::PERM) => {
            *unreadable += 1;
            Ok(None)
        }
        Err(err) => Err(io::Error::from(err)),
    }
}

/// Reads entry names of `dir` (excluding `.` and `..`) using a fresh
/// directory descriptor opened at `.` so the caller's fd offset stays untouched.
fn read_dir_names(dir: BorrowedFd<'_>) -> io::Result<Vec<OsString>> {
    let stream = sys::openat(dir, ".", ROOT_DIR_FLAGS, Mode::empty()).map_err(io::Error::from)?;
    let mut buf = [MaybeUninit::<u8>::uninit(); 8192];
    let mut iter = RawDir::new(&stream, &mut buf);
    let mut names = Vec::new();
    while let Some(entry) = iter.next() {
        let entry = entry.map_err(io::Error::from)?;
        let bytes = entry.file_name().to_bytes();
        if bytes != b"." && bytes != b".." {
            names.push(OsStr::from_bytes(bytes).to_os_string());
        }
    }
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn btrfs_magic_matches_linux_constant() {
        assert!(is_btrfs_magic(FsWord::from(0x9123_683e_u32)));
        assert!(!is_btrfs_magic(FsWord::from(0xef53_u32)));
    }

    #[test]
    fn deepest_ancestor_reports_missing_and_existing() {
        let tmp = TempDir::new().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(base.join("a/b")).unwrap();

        match deepest_existing_ancestor(&base, &base.join("a/b/c/d")).unwrap() {
            Ancestor::Missing { path, missing, .. } => {
                assert_eq!(path, base.join("a/b"));
                assert_eq!(missing, [OsString::from("c"), OsString::from("d")]);
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert!(matches!(
            deepest_existing_ancestor(&base, &base.join("a/b")).unwrap(),
            Ancestor::Exists(_)
        ));
    }

    #[test]
    fn deepest_ancestor_stops_at_symlink_and_non_dir() {
        let tmp = TempDir::new().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(base.join("a/b")).unwrap();
        let link = base.join("a/link");
        symlink(base.join("a/b"), &link).unwrap();
        fs::write(base.join("a/file"), "x").unwrap();

        assert!(matches!(
            deepest_existing_ancestor(&base, &base.join("a/link/sub")).unwrap(),
            Ancestor::Symlink(path) if path == link
        ));
        assert!(matches!(
            deepest_existing_ancestor(&base, &base.join("a/file/sub")).unwrap(),
            Ancestor::NotDir(path) if path == base.join("a/file")
        ));
    }

    #[test]
    fn create_dirs_under_creates_private_nested_directories() {
        let tmp = TempDir::new().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let Ancestor::Missing { fd, missing, .. } =
            deepest_existing_ancestor(&base, &base.join("nested/db/wal")).unwrap()
        else {
            panic!("expected Missing");
        };
        let created = create_dirs_under(fd, &missing, DIR_MODE).unwrap();
        assert!(base.join("nested/db/wal").is_dir());
        let mode = fstat(&created).unwrap().st_mode & 0o777;
        assert_eq!(mode & 0o027, 0, "mode {mode:o}");
        assert_eq!(mode & 0o700, 0o700, "mode {mode:o}");
    }

    #[test]
    fn deepest_ancestor_reports_unreadable_without_failing() {
        let tmp = TempDir::new().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let locked = base.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&locked).is_ok() {
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let outcome = deepest_existing_ancestor(&base, &locked.join("child")).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(outcome, Ancestor::Unreadable { path, .. } if path == locked));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn set_nocow_clears_compr_and_nocomp_in_two_ioctls_and_is_idempotent() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let dir = tmp.path().join("db");
        fs::create_dir(&dir).unwrap();
        fake::mark_test_flag(&state, "compr", &dir);
        fake::mark_test_flag(&state, "nocomp", &dir);

        fake::with_state(&state, || {
            let file = fs::File::open(&dir).unwrap();
            // Single ioctl setting NOCOW while COMPR/NOCOMP exist must fail with EINVAL.
            let single = set_flags(file.as_fd(), IFlags::NOCOW).unwrap_err();
            assert_eq!(single.raw_os_error(), Some(Errno::INVAL.raw_os_error()));

            // Two-ioctl helper clears COMPR/NOCOMP then sets NOCOW cleanly.
            assert!(!has_nocow(file.as_fd()).unwrap());
            assert!(set_nocow(file.as_fd()).unwrap());
            assert!(has_nocow(file.as_fd()).unwrap());
            assert!(!set_nocow(file.as_fd()).unwrap());
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn set_nocow_restores_compression_flags_when_second_ioctl_fails() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let dir = tmp.path().join("zoned");
        fs::create_dir(&dir).unwrap();
        fake::mark_test_flag(&state, "compr", &dir);
        fake::mark_test_flag(&state, "fail_nocow_eperm", &dir);

        fake::with_state(&state, || {
            let file = fs::File::open(&dir).unwrap();
            let err = set_nocow(file.as_fd()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            let restored = get_flags(file.as_fd()).unwrap();
            assert!(restored.contains(IFlags::COMPRESSED));
            assert!(!restored.contains(IFlags::NOCOW));
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn per_target_btrfs_respects_nonbtrfs_submount_and_subvolume_root() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let sub = root.join("ext4-mount");
        let subvol = root.join("subvol");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir_all(&subvol).unwrap();
        let state = root.join("state");
        fs::write(
            &state,
            format!("root {}\nnonbtrfs {}\n", root.display(), sub.display()),
        )
        .unwrap();
        fake::mark_test_flag(&state, "subvol", &subvol);

        fake::with_state(&state, || {
            assert!(is_btrfs_path(&root).unwrap());
            assert!(is_btrfs_statfs(&root).unwrap());
            assert!(!is_btrfs_path(&sub).unwrap());
            assert!(!is_btrfs_statfs(&sub).unwrap());
            let fd = fs::File::open(&subvol).unwrap();
            let meta = fs::symlink_metadata(&subvol).unwrap();
            assert!(is_subvolume_root(&meta, fd.as_fd(), &subvol).unwrap());

            let file_path = root.join("not-a-dir");
            fs::write(&file_path, "x").unwrap();
            fake::mark_test_flag(&state, "subvol", &file_path);
            let file_fd = fs::File::open(&file_path).unwrap();
            let file_meta = fs::symlink_metadata(&file_path).unwrap();
            assert!(!is_subvolume_root(&file_meta, file_fd.as_fd(), &file_path).unwrap());

            fake::mark_test_flag(&state, "subvol", &sub);
            let sub_fd = fs::File::open(&sub).unwrap();
            let sub_meta = fs::symlink_metadata(&sub).unwrap();
            assert!(!is_subvolume_root(&sub_meta, sub_fd.as_fd(), &sub).unwrap());
        });
    }

    #[cfg(debug_assertions)]
    fn setup_scan_fixture(tmp: &Path) -> (PathBuf, PathBuf) {
        let state = tmp.join("state");
        let db = tmp.join("db");
        let sub = db.join("wal");
        fs::create_dir_all(&sub).unwrap();
        let cow_a = db.join("library.db");
        let cow_link = db.join("library.hardlink");
        let nocow_b = sub.join("clean.db");
        let immut = sub.join("locked.db");
        fs::write(&cow_a, "1234567890").unwrap();
        fs::hard_link(&cow_a, &cow_link).unwrap();
        fs::write(&nocow_b, "abcd").unwrap();
        fs::write(&immut, "ef").unwrap();
        symlink(&cow_a, db.join("sym.db")).unwrap();

        fake::mark_test_flag(&state, "nocow", &db);
        fake::mark_test_flag(&state, "nocow", &nocow_b);
        fake::mark_test_flag(&state, "immut", &immut);
        (state, db)
    }

    #[cfg(debug_assertions)]
    #[test]
    fn scan_cow_tree_counts_cow_hardlinks_and_immutable() {
        let tmp = TempDir::new().unwrap();
        let (state, db) = setup_scan_fixture(tmp.path());

        fake::with_state(&state, || {
            let fd = fs::File::open(&db).unwrap();
            let full = scan_cow_tree(fd.as_fd(), None).unwrap();
            // `sub` lacks +C; cow_a, cow_link, immut lack +C (3 files);
            // deduplicated cow bytes = 10 (cow_a+hardlink) + 2 (immut) = 12.
            assert_eq!(
                full,
                CowScan {
                    dirs_missing_nocow: 1,
                    cow_files: 3,
                    cow_bytes: 12,
                    total_files: 4,
                    total_bytes: 16,
                    unreadable: 0,
                    immutable_or_append: 1,
                    special_files: 0,
                    capped: false,
                    entries_checked: 6,
                }
            );
            assert!(!full.is_clean());
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn scan_cow_tree_counts_special_files() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let db = tmp.path().join("db");
        fs::create_dir(&db).unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(db.join("pg.sock")).unwrap();
        fake::mark_test_flag(&state, "nocow", &db);

        fake::with_state(&state, || {
            let fd = fs::File::open(&db).unwrap();
            let scan = scan_cow_tree(fd.as_fd(), None).unwrap();
            assert_eq!(scan.special_files, 1);
            assert!(scan.is_clean());
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn scan_cow_tree_respects_cap_and_set_nocow_tree_flags_subdirs() {
        let tmp = TempDir::new().unwrap();
        let (state, db) = setup_scan_fixture(tmp.path());

        fake::with_state(&state, || {
            let fd = fs::File::open(&db).unwrap();
            let capped = scan_cow_tree(fd.as_fd(), Some(2)).unwrap();
            assert!(capped.capped);
            assert!(!capped.is_clean());

            let flagged = set_nocow_tree(fd.as_fd()).unwrap();
            assert_eq!(
                flagged,
                FlagReport {
                    updated: 1,
                    already_set: 1,
                    unreadable: 0,
                }
            );
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn set_nocow_tree_continues_into_readable_dir_after_flag_eperm() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let db = tmp.path().join("db");
        let foreign = db.join("foreign");
        let owned = foreign.join("owned");
        fs::create_dir_all(&owned).unwrap();
        fake::mark_test_flag(&state, "fail_eperm", &foreign);

        fake::with_state(&state, || {
            let fd = fs::File::open(&db).unwrap();
            let report = set_nocow_tree(fd.as_fd()).unwrap();
            assert_eq!(
                report,
                FlagReport {
                    updated: 2,
                    already_set: 0,
                    unreadable: 1,
                }
            );
            let owned_fd = fs::File::open(&owned).unwrap();
            assert!(has_nocow(owned_fd.as_fd()).unwrap());
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn set_nocow_propagates_injected_eperm() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let dir = tmp.path().join("zoned");
        fs::create_dir(&dir).unwrap();
        fake::mark_test_flag(&state, "fail_eperm", &dir);
        fake::with_state(&state, || {
            let file = fs::File::open(&dir).unwrap();
            let err = set_nocow(file.as_fd()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn set_nocow_tree_until_and_scan_cow_tree_until_stop_on_cancellation() {
        use std::cell::Cell;

        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let db = tmp.path().join("db");
        fs::create_dir_all(db.join("a")).unwrap();
        fs::create_dir_all(db.join("b")).unwrap();
        fs::write(db.join("a/one.db"), b"1234").unwrap();

        fake::with_state(&state, || {
            let fd = fs::File::open(&db).unwrap();
            let checks = Cell::new(0_usize);
            let err = set_nocow_tree_until(fd.as_fd(), || {
                let n = checks.get();
                checks.set(n + 1);
                n >= 2
            })
            .unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::Interrupted);

            let scan_checks = Cell::new(0_usize);
            let scan_err = scan_cow_tree_until(fd.as_fd(), None, || {
                let n = scan_checks.get();
                scan_checks.set(n + 1);
                n >= 2
            })
            .unwrap_err();
            assert_eq!(scan_err.kind(), io::ErrorKind::Interrupted);
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn reflink_file_simulates_clone_rejects_nonbtrfs_and_injects_errnos() {
        use std::io::Seek as _;

        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let non_btrfs = root.join("ext4");
        fs::create_dir(&non_btrfs).unwrap();
        let state = root.join("state");
        fs::write(
            &state,
            format!(
                "root {}\nnonbtrfs {}\n",
                root.display(),
                non_btrfs.display()
            ),
        )
        .unwrap();

        let src_path = root.join("src.bin");
        let dst_path = root.join("dst.bin");
        fs::write(&src_path, b"reflink-payload-data").unwrap();
        let non_btrfs_dst = non_btrfs.join("dst.bin");

        fake::with_state(&state, || {
            let mut src = fs::File::open(&src_path).unwrap();
            let mut dst = fs::File::create(&dst_path).unwrap();
            reflink_file(src.as_fd(), dst.as_fd()).unwrap();
            assert_eq!(src.stream_position().unwrap(), 0);
            assert_eq!(dst.stream_position().unwrap(), 0);
            assert_eq!(fs::read(&dst_path).unwrap(), b"reflink-payload-data");

            let ext4_dst = fs::File::create(&non_btrfs_dst).unwrap();
            let err = reflink_file(src.as_fd(), ext4_dst.as_fd()).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(Errno::NOTSUP.raw_os_error()));
        });

        for (code, expected) in [("ENOSPC", Errno::NOSPC), ("EIO", Errno::IO)] {
            fake::mark_reflink_error(&state, &src_path, code);
            fake::with_state(&state, || {
                let src = fs::File::open(&src_path).unwrap();
                let dst = fs::File::create(&dst_path).unwrap();
                let err = reflink_file(src.as_fd(), dst.as_fd()).unwrap_err();
                assert_eq!(err.raw_os_error(), Some(expected.raw_os_error()));
            });
        }
    }

    struct RestoreMode(PathBuf, u32);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_nocow_traversal_rejects_parent_steps_at_any_depth(
            before in proptest::collection::vec("[a-z]{1,12}", 0..8),
            after in proptest::collection::vec("[a-z]{1,12}", 0..8),
        ) {
            let mut relative: PathBuf = before.iter().collect();
            relative.push("..");
            relative.extend(after);
            assert!(relative_components(&relative, &Path::new("/data").join(&relative)).is_err());
        }
    }

    #[test]
    fn subvolume_ino_and_relative_components_enforce_boundaries() {
        assert!(is_subvolume_ino(256));
        assert!(!is_subvolume_ino(257));

        let mnt_bit = StatxFlags::MNT_ID.bits();
        assert_eq!(extract_mount_id(mnt_bit, 42), Some(42));
        assert_eq!(extract_mount_id(0, 42), None);
        assert_eq!(extract_mount_id(StatxFlags::SIZE.bits(), 42), None);
        assert_eq!(
            extract_mount_id(StatxFlags::SIZE.bits() | mnt_bit, 99),
            Some(99)
        );

        assert_eq!(
            relative_components(Path::new("./a/b"), Path::new("./a/b")).unwrap(),
            [OsString::from("a"), OsString::from("b")]
        );
        assert!(relative_components(Path::new("../escape"), Path::new("../escape")).is_err());
    }

    #[test]
    fn mount_scope_distinguishes_devices_and_mount_ids_when_supported() {
        let tmp = TempDir::new().unwrap();
        let a = fs::File::open(tmp.path()).unwrap();
        let b = fs::File::open(tmp.path()).unwrap();
        let proc_dir = fs::File::open("/proc").unwrap();
        assert!(same_mount_fd(a.as_fd(), b.as_fd()).unwrap());
        assert!(!same_mount_fd(a.as_fd(), proc_dir.as_fd()).unwrap());

        let kernel_has_mnt_id = sys::statx(a.as_fd(), "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
            .is_ok_and(|stx| (stx.stx_mask & StatxFlags::MNT_ID.bits()) != 0);
        if kernel_has_mnt_id {
            let id_a = mount_id(a.as_fd()).expect("kernel reported STATX_MNT_ID");
            assert_ne!(Some(id_a), mount_id(proc_dir.as_fd()));

            let scope = MountScope::of(a.as_fd()).unwrap();
            let mismatched = MountScope {
                dev: scope.dev,
                mnt_id: Some(id_a.wrapping_add(1)),
            };
            assert!(!mismatched.contains(b.as_fd()).unwrap());
        }
    }

    #[test]
    fn deepest_ancestor_handles_missing_and_unreadable_base() {
        let tmp = TempDir::new().unwrap();
        let missing = tmp.path().join("does-not-exist");
        assert!(deepest_existing_ancestor(&missing, &missing.join("sub")).is_err());

        let locked = tmp.path().join("locked-base");
        fs::create_dir(&locked).unwrap();
        let _restore = RestoreMode(locked.clone(), 0o755);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&locked).is_ok() {
            return;
        }
        assert!(matches!(
            deepest_existing_ancestor(&locked, &locked.join("sub")).unwrap(),
            Ancestor::Unreadable { path, .. } if path == locked
        ));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn locked_flags_and_path_inheritance_report_each_flag() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let dir = tmp.path().join("dir");
        fs::create_dir(&dir).unwrap();
        let plain = dir.join("plain");
        let immut = dir.join("immut");
        let append = dir.join("append");
        fs::write(&plain, "a").unwrap();
        fs::write(&immut, "b").unwrap();
        fs::write(&append, "c").unwrap();
        fake::mark_test_flag(&state, "nocow", &dir);
        fake::mark_test_flag(&state, "immut", &immut);
        fake::mark_test_flag(&state, "append", &append);

        fake::with_state(&state, || {
            let plain_fd = fs::File::open(&plain).unwrap();
            let immut_fd = fs::File::open(&immut).unwrap();
            let append_fd = fs::File::open(&append).unwrap();
            assert!(!has_immutable_or_append(plain_fd.as_fd()).unwrap());
            assert!(has_immutable_or_append(immut_fd.as_fd()).unwrap());
            assert!(has_immutable_or_append(append_fd.as_fd()).unwrap());

            assert!(!has_nocow(plain_fd.as_fd()).unwrap());
            note_created_at_path(&dir, &plain).unwrap();
            assert!(has_nocow(plain_fd.as_fd()).unwrap());
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn flag_children_counts_already_set_unreadable_and_propagates_io_errors() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let db = tmp.path().join("db");
        let kept = db.join("kept");
        let io_err_dir = db.join("io-err");
        fs::create_dir_all(&kept).unwrap();
        fs::create_dir_all(&io_err_dir).unwrap();
        fake::mark_test_flag(&state, "nocow", &db);
        fake::mark_test_flag(&state, "nocow", &kept);
        fake::mark_test_flag(&state, "fail_eio", &io_err_dir);

        fake::with_state(&state, || {
            let fd = fs::File::open(&db).unwrap();
            let err = set_nocow_tree(fd.as_fd()).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(Errno::IO.raw_os_error()));
        });

        fs::remove_dir(&io_err_dir).unwrap();
        fake::with_state(&state, || {
            let fd = fs::File::open(&db).unwrap();
            let report = set_nocow_tree(fd.as_fd()).unwrap();
            assert_eq!(
                report,
                FlagReport {
                    updated: 0,
                    already_set: 2,
                    unreadable: 0,
                }
            );

            // Non-permission error from `read_dir_names` on a non-directory fd propagates.
            let file_path = tmp.path().join("not-a-dir");
            fs::write(&file_path, "x").unwrap();
            let file_fd = fs::File::open(&file_path).unwrap();
            let scope = MountScope::of(fd.as_fd()).unwrap();
            let mut dummy = FlagReport::default();
            assert!(flag_children(file_fd.as_fd(), scope, &mut dummy, &|| false).is_err());
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn scan_records_dir_and_file_flag_errors_and_skips_non_regular_or_foreign_mounts() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");
        let db = tmp.path().join("db");
        let immut_dir = db.join("immut-dir");
        let eperm_dir = db.join("eperm-dir");
        let eperm_file = db.join("eperm-file");
        fs::create_dir_all(&immut_dir).unwrap();
        fs::create_dir_all(&eperm_dir).unwrap();
        fs::write(&eperm_file, "abc").unwrap();
        fake::mark_test_flag(&state, "nocow", &db);
        fake::mark_test_flag(&state, "nocow", &immut_dir);
        fake::mark_test_flag(&state, "immut", &immut_dir);
        fake::mark_test_flag(&state, "fail_get_eperm", &eperm_dir);
        fake::mark_test_flag(&state, "fail_get_eperm", &eperm_file);

        fake::with_state(&state, || {
            let fd = fs::File::open(&db).unwrap();
            let scan = scan_cow_tree(fd.as_fd(), None).unwrap();
            assert_eq!(scan.immutable_or_append, 1);
            assert_eq!(scan.unreadable, 2);

            // `visit_file` ignores both non-regular entries and entries on another mount.
            let scope = MountScope::of(fd.as_fd()).unwrap();
            let mut same_mount = ScanState {
                scope,
                cap: None,
                cancelled: &|| false,
                seen_inodes: HashSet::new(),
                scan: CowScan::default(),
            };
            same_mount
                .visit_file(fd.as_fd(), OsStr::new("immut-dir"))
                .unwrap();
            assert_eq!(same_mount.scan.total_files, 0);

            let foreign = MountScope {
                dev: scope.dev.wrapping_add(1),
                mnt_id: scope.mnt_id.map(|id| id.wrapping_add(1)),
            };
            let mut foreign_state = ScanState {
                scope: foreign,
                cap: None,
                cancelled: &|| false,
                seen_inodes: HashSet::new(),
                scan: CowScan::default(),
            };
            foreign_state
                .visit_file(fd.as_fd(), OsStr::new("eperm-file"))
                .unwrap();
            assert_eq!(foreign_state.scan.total_files, 0);
        });

        // Non-permission `get_flags` errors on a directory or file propagate instead of counting unreadable.
        let io_dir = tmp.path().join("io-dir");
        fs::create_dir(&io_dir).unwrap();
        fake::mark_test_flag(&state, "fail_get_eio", &io_dir);
        fake::with_state(&state, || {
            let fd = fs::File::open(&io_dir).unwrap();
            let err = scan_cow_tree(fd.as_fd(), None).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(Errno::IO.raw_os_error()));
        });

        let io_parent = tmp.path().join("io-parent");
        fs::create_dir(&io_parent).unwrap();
        let io_file = io_parent.join("bad.db");
        fs::write(&io_file, "x").unwrap();
        fake::mark_test_flag(&state, "fail_get_eio", &io_file);
        fake::with_state(&state, || {
            let fd = fs::File::open(&io_parent).unwrap();
            let err = scan_cow_tree(fd.as_fd(), None).unwrap_err();
            assert_eq!(err.raw_os_error(), Some(Errno::IO.raw_os_error()));
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn tree_walks_count_unreadable_root_and_no_exec_entries() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");

        // 1. Opened root whose permissions are then revoked hits `openat(dir, ".")` EACCES.
        let closed_root = tmp.path().join("closed-root");
        fs::create_dir(&closed_root).unwrap();
        let _restore_closed = RestoreMode(closed_root.clone(), 0o755);
        fake::mark_test_flag(&state, "nocow", &closed_root);
        let root_fd = fs::File::open(&closed_root).unwrap();
        fs::set_permissions(&closed_root, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&closed_root).is_ok() {
            return;
        }

        // 2. Read-only (0444) nested dir can be opened and listed via RawDir,
        //    then fails `statat` with EACCES on its child entry.
        let no_exec_parent = tmp.path().join("no-exec-parent");
        let no_exec = no_exec_parent.join("no-exec");
        fs::create_dir_all(no_exec.join("child")).unwrap();
        let _restore_no_exec = RestoreMode(no_exec.clone(), 0o755);
        fake::mark_test_flag(&state, "nocow", &no_exec_parent);
        fake::mark_test_flag(&state, "nocow", &no_exec);
        fs::set_permissions(&no_exec, fs::Permissions::from_mode(0o444)).unwrap();

        fake::with_state(&state, || {
            assert_eq!(set_nocow_tree(root_fd.as_fd()).unwrap().unreadable, 1);
            assert_eq!(scan_cow_tree(root_fd.as_fd(), None).unwrap().unreadable, 1);

            let no_exec_parent_fd = fs::File::open(&no_exec_parent).unwrap();
            assert_eq!(
                scan_cow_tree(no_exec_parent_fd.as_fd(), None)
                    .unwrap()
                    .unreadable,
                1
            );

            let no_exec_fd = fs::File::open(&no_exec).unwrap();
            let no_exec_scope = MountScope::of(no_exec_fd.as_fd()).unwrap();
            let mut statat_unreadable = 0;
            let res = open_same_mount_subdir(
                no_exec_fd.as_fd(),
                OsStr::new("child"),
                no_exec_scope,
                &mut statat_unreadable,
            )
            .unwrap();
            assert!(res.is_none());
            assert_eq!(statat_unreadable, 1);
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn tree_walks_count_unreadable_children_and_skip_foreign_dev_subdirs() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("state");

        // Readable parent with a 0000 subdir and 0000 file hits `openat` EACCES.
        let parent = tmp.path().join("parent");
        let locked_sub = parent.join("locked-sub");
        let locked_file = parent.join("locked.db");
        fs::create_dir_all(&locked_sub).unwrap();
        fs::write(&locked_file, "x").unwrap();
        let _restore_sub = RestoreMode(locked_sub.clone(), 0o755);
        let _restore_file = RestoreMode(locked_file.clone(), 0o644);
        fake::mark_test_flag(&state, "nocow", &parent);
        fs::set_permissions(&locked_sub, fs::Permissions::from_mode(0o000)).unwrap();
        fs::set_permissions(&locked_file, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&locked_sub).is_ok() {
            return;
        }

        fake::with_state(&state, || {
            let parent_fd = fs::File::open(&parent).unwrap();
            assert_eq!(set_nocow_tree(parent_fd.as_fd()).unwrap().unreadable, 1);
            assert_eq!(
                scan_cow_tree(parent_fd.as_fd(), None).unwrap().unreadable,
                2
            );

            // Foreign `st_dev` skips an unreadable subdir without incrementing `unreadable`.
            let actual = MountScope::of(parent_fd.as_fd()).unwrap();
            let foreign = MountScope {
                dev: actual.dev.wrapping_add(1),
                mnt_id: actual.mnt_id,
            };
            let mut unreadable = 0;
            let skipped = open_same_mount_subdir(
                parent_fd.as_fd(),
                OsStr::new("locked-sub"),
                foreign,
                &mut unreadable,
            )
            .unwrap();
            assert!(skipped.is_none());
            assert_eq!(unreadable, 0);
        });
    }
}

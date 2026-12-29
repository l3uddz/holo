//! Privileged copy/verify and atomic-swap helpers executed inside
//! `holo __helper` (`CHOWN`, `DAC_OVERRIDE`, `FOWNER`, `FSETID`, `SETFCAP`).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use holo_sys::btrfs::{
    Ancestor, deepest_existing_ancestor, is_btrfs_fd, is_subvolume_root, note_created_in_dir,
    same_mount_fd, scan_cow_tree, set_nocow,
};
use holo_sys::fs::{hidden_sibling, parent_dir, sync_dir};
use rustix::fs::{
    self as at, AtFlags, CWD, FileType, Gid, Mode, OFlags, RenameFlags, Stat, Timespec, Timestamps,
    Uid, XattrFlags, fstat,
};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::scan::{detect_nested_boundaries, find_leftover_stages, read_entry_names};
use crate::extract::{clear_inherited_acl, directory, remove};
use crate::helper::{copy_blocks, hex};
use crate::manifest::private_dir;
use crate::xattr::{list_xattr_names, read_xattr_value};

const SUBDIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const SRC_FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const DST_FILE_FLAGS: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const DST_FILE_MODE: Mode = Mode::RUSR.union(Mode::WUSR);

const PROGRESS_STRIDE: u64 = 1024 * 1024;

/// Summary returned by `HelperCommand::NocowCopy`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CopyStats {
    pub files: usize,
    pub unique_bytes: u64,
    pub fingerprint: String,
}

/// Summary returned by `HelperCommand::NocowSwap`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SwapResult {
    pub old_path: PathBuf,
    pub exdev_fallback: bool,
}

/// Distinguishes swap failures confirmed to precede `RENAME_EXCHANGE` (safe to
/// remove the owned staging folder) from post-exchange finalization errors
/// (where new data is already live and staging may hold the original copy).
pub(crate) enum SwapError {
    PreExchange(anyhow::Error),
    PostExchange(anyhow::Error),
}

struct DirMeta {
    dst: PathBuf,
    uid: u32,
    gid: u32,
    mode: Mode,
    atime: Timespec,
    mtime: Timespec,
    xattrs: Vec<(OsString, Vec<u8>)>,
}

struct EntryMeta<'a> {
    is_symlink: bool,
    uid: u32,
    gid: u32,
    mode: Mode,
    atime: Timespec,
    mtime: Timespec,
    xattrs: &'a [(OsString, Vec<u8>)],
}

/// Copies `live` into a new `0o700` `+C` sibling `stage` without reflinks,
/// verifies `+C`, counts, and sizes, and syncs everything. Cleans up `stage`
/// on any error (guaranteed pre-swap).
pub(crate) fn copy_target(
    bind_source: &Path,
    live: &Path,
    stage: &Path,
    progress: &mut impl Write,
) -> Result<CopyStats> {
    let (live_fd, root_dev) = open_validated_live(bind_source, live)?;
    check_pre_copy_invariants(live_fd.as_fd(), parent_dir(live), live, root_dev)?;
    ensure!(
        !stage.try_exists()?,
        "staging folder {} already exists",
        stage.display()
    );
    private_dir(stage)?;
    let outcome = (|| -> Result<CopyStats> {
        let before = source_fingerprint(live_fd.as_fd(), live, root_dev)?;
        let mut stats = copy_and_verify(live, live_fd.as_fd(), root_dev, stage, progress)?;
        let after = source_fingerprint(live_fd.as_fd(), live, root_dev)?;
        ensure!(
            before == after,
            "{} changed while copying; aborting migration",
            live.display()
        );
        stats.fingerprint = before;
        Ok(stats)
    })();
    outcome.map_err(|err| match remove(stage) {
        Ok(()) => err,
        Err(cleanup) => err.context(format!(
            "could not clean up staging folder {}: {cleanup:#}",
            stage.display()
        )),
    })
}

/// Atomically exchanges verified `stage` with `live` via `RENAME_EXCHANGE`,
/// then moves the old directory into `old_slot` (or a `0o700` sibling wrapper
/// on `EXDEV`).
pub(crate) fn swap_target(
    bind_source: &Path,
    live: &Path,
    stage: &Path,
    old_slot: &Path,
    time: &str,
    expected_fingerprint: &str,
) -> std::result::Result<SwapResult, SwapError> {
    let old_root = parent_dir(old_slot);
    prepare_swap(
        bind_source,
        live,
        stage,
        old_slot,
        old_root,
        expected_fingerprint,
    )
    .map_err(SwapError::PreExchange)?;

    if let Err(err) = at::renameat_with(CWD, stage, CWD, live, RenameFlags::EXCHANGE) {
        let _ = fs::remove_dir(old_root);
        return Err(SwapError::PreExchange(anyhow::Error::new(err).context(
            format!("exchange {} with {}", live.display(), stage.display()),
        )));
    }
    sync_dir(parent_dir(live))
        .with_context(|| {
            format!(
                "new nodatacow data is already live at {}, original Copy-on-Write data remains at {}, \
                 but syncing parent directory failed",
                live.display(),
                stage.display()
            )
        })
        .map_err(SwapError::PostExchange)?;

    move_old_copy(live, stage, old_slot, old_root, time).map_err(SwapError::PostExchange)
}

fn prepare_swap(
    bind_source: &Path,
    live: &Path,
    stage: &Path,
    old_slot: &Path,
    old_root: &Path,
    expected_fingerprint: &str,
) -> Result<()> {
    // Reject non-UTF-8 paths before committing `RENAME_EXCHANGE` so JSON
    // serialization of `SwapResult::old_path` (including the EXDEV fallback
    // sibling wrapper) cannot fail post-exchange.
    ensure!(
        live.to_str().is_some() && old_slot.to_str().is_some(),
        "cannot swap non-UTF-8 path {}",
        live.display()
    );
    let (live_fd, root_dev) = open_validated_live(bind_source, live)?;
    ensure!(
        directory(stage)?,
        "staging folder {} is missing",
        stage.display()
    );
    ensure!(
        !old_slot.try_exists()?,
        "old-copy slot {} already exists",
        old_slot.display()
    );
    let current = source_fingerprint(live_fd.as_fd(), live, root_dev)?;
    ensure!(
        current == expected_fingerprint,
        "{} changed after copy; aborting migration before exchange",
        live.display()
    );
    ensure_private_old_root(old_root)
}

/// Computes a deterministic SHA-256 fingerprint of all directory, file, and
/// symlink metadata (including nanosecond `mtime` and `ctime`) under `live_fd`
/// so concurrent modifications during copy or before exchange are caught even
/// if the writer exits without changing file sizes.
fn source_fingerprint(live_fd: BorrowedFd<'_>, live: &Path, root_dev: u64) -> Result<String> {
    let mut hasher = Sha256::new();
    let root_stat = fstat(live_fd).with_context(|| format!("stat {}", live.display()))?;
    hash_entry(&mut hasher, b'R', b"", &root_stat);
    fingerprint_dir(live_fd, live, root_dev, &mut hasher)?;
    Ok(hex(&hasher.finalize()))
}

fn fingerprint_dir(
    dir: BorrowedFd<'_>,
    path: &Path,
    root_dev: u64,
    hasher: &mut Sha256,
) -> Result<()> {
    hasher.update(b"{");
    for name in read_entry_names(dir)? {
        let child_path = path.join(&name);
        let stat = at::statat(dir, &name, AtFlags::SYMLINK_NOFOLLOW)
            .with_context(|| format!("stat {}", child_path.display()))?;
        ensure!(
            stat.st_dev == root_dev,
            "{} crosses a mount point or subvolume boundary",
            child_path.display()
        );
        let tag = match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => b'D',
            FileType::RegularFile => b'F',
            FileType::Symlink => b'L',
            _ => b'?',
        };
        hash_entry(hasher, tag, name.as_os_str().as_bytes(), &stat);
        if tag == b'D' {
            let child_fd = at::openat(dir, &name, SUBDIR_FLAGS, Mode::empty())
                .with_context(|| format!("open {}", child_path.display()))?;
            ensure!(
                same_mount_fd(dir, child_fd.as_fd())?,
                "{} crosses a mount point boundary",
                child_path.display()
            );
            fingerprint_dir(child_fd.as_fd(), &child_path, root_dev, hasher)?;
        }
    }
    hasher.update(b"}");
    Ok(())
}

fn hash_entry(hasher: &mut Sha256, tag: u8, name: &[u8], stat: &Stat) {
    hasher.update([tag]);
    hasher.update((name.len() as u64).to_le_bytes());
    hasher.update(name);
    hasher.update(stat.st_mode.to_le_bytes());
    hasher.update(stat.st_ino.to_le_bytes());
    hasher.update(stat.st_size.to_le_bytes());
    hasher.update(stat.st_nlink.to_le_bytes());
    hasher.update(stat.st_uid.to_le_bytes());
    hasher.update(stat.st_gid.to_le_bytes());
    hasher.update(stat.st_mtime.to_le_bytes());
    hasher.update(stat.st_mtime_nsec.to_le_bytes());
    hasher.update(stat.st_ctime.to_le_bytes());
    hasher.update(stat.st_ctime_nsec.to_le_bytes());
}

fn open_validated_live(bind_source: &Path, live: &Path) -> Result<(OwnedFd, u64)> {
    let live_fd = open_live_dir(bind_source, live)?;
    ensure!(
        is_btrfs_fd(live_fd.as_fd(), live)?,
        "{} is no longer on btrfs",
        live.display()
    );
    let stat = fstat(&live_fd).context("stat live target")?;
    let parent = parent_dir(live);
    let parent_meta = fs::symlink_metadata(parent)?;
    let live_meta = fs::symlink_metadata(live)?;
    let same_mount_as_parent = File::open(parent)
        .and_then(|parent_file| same_mount_fd(parent_file.as_fd(), live_fd.as_fd()))
        .unwrap_or(stat.st_dev == parent_meta.dev());
    ensure!(
        same_mount_as_parent && !is_subvolume_root(&live_meta, live_fd.as_fd(), live)?,
        "{} is a mount point or btrfs subvolume root",
        live.display()
    );
    Ok((live_fd, stat.st_dev))
}

fn open_live_dir(bind_source: &Path, live: &Path) -> Result<OwnedFd> {
    match deepest_existing_ancestor(bind_source, live)? {
        Ancestor::Exists(fd) => Ok(fd),
        Ancestor::Missing { .. } => bail!("{} is missing", live.display()),
        Ancestor::Symlink(path) => bail!("{} is a symbolic link", path.display()),
        Ancestor::NotDir(path) => bail!("{} is not a directory", path.display()),
        Ancestor::Unreadable { path, err } => {
            Err(err).with_context(|| format!("open {}", path.display()))
        }
    }
}

fn check_pre_copy_invariants(
    live_fd: BorrowedFd<'_>,
    parent: &Path,
    live: &Path,
    root_dev: u64,
) -> Result<()> {
    let stages = find_leftover_stages(parent, live)?;
    ensure!(
        stages.is_empty(),
        "leftover staging folder {} exists next to {}",
        stages[0],
        live.display()
    );
    let (nested_mount, nested_subvol) = detect_nested_boundaries(live_fd, live, root_dev)?;
    ensure!(
        !nested_mount && !nested_subvol,
        "{} contains a nested mount point or btrfs subvolume",
        live.display()
    );
    let scan = scan_cow_tree(live_fd, None)?;
    ensure!(
        scan.immutable_or_append == 0,
        "{} contains {} immutable or append-only entries (+i/+a)",
        live.display(),
        scan.immutable_or_append
    );
    ensure!(
        scan.special_files == 0,
        "{} contains {} unsupported special file(s) (socket, FIFO, or device)",
        live.display(),
        scan.special_files
    );
    Ok(())
}

fn copy_and_verify(
    live: &Path,
    live_fd: BorrowedFd<'_>,
    root_dev: u64,
    stage: &Path,
    progress: &mut impl Write,
) -> Result<CopyStats> {
    clear_inherited_acl(stage)?;
    let stage_fd = at::openat(CWD, stage, SUBDIR_FLAGS, Mode::empty())
        .with_context(|| format!("open staging folder {}", stage.display()))?;
    set_nocow(stage_fd.as_fd())
        .with_context(|| format!("set +C on staging folder {}", stage.display()))?;

    let root_meta = capture_dir_meta(live, stage)?;
    let mut copier = Copier {
        root_dev,
        inodes: HashMap::new(),
        dirs: vec![root_meta],
        files: 0,
        unique_bytes: 0,
        copied_bytes: 0,
        reported_bytes: 0,
        progress,
    };
    copier.copy_dir(live_fd, live, stage_fd.as_fd(), stage)?;
    copier.flush_progress();

    let verified = scan_cow_tree(stage_fd.as_fd(), None)
        .with_context(|| format!("verify {}", stage.display()))?;
    ensure!(
        verified.dirs_missing_nocow == 0 && verified.cow_files == 0 && verified.unreadable == 0,
        "verification failed on {}: {} dirs missing +C, {} CoW files, {} unreadable",
        stage.display(),
        verified.dirs_missing_nocow,
        verified.cow_files,
        verified.unreadable
    );
    ensure!(
        verified.total_files == copier.files && verified.total_bytes == copier.unique_bytes,
        "verification mismatch on {}: expected {} files ({} bytes), found {} files ({} bytes)",
        stage.display(),
        copier.files,
        copier.unique_bytes,
        verified.total_files,
        verified.total_bytes
    );
    apply_dirs_bottom_up(copier.dirs)?;
    sync_dir(stage)?;
    sync_dir(parent_dir(stage))?;
    Ok(CopyStats {
        files: copier.files,
        unique_bytes: copier.unique_bytes,
        fingerprint: String::new(),
    })
}

struct Copier<'a, W: Write> {
    root_dev: u64,
    inodes: HashMap<(u64, u64), PathBuf>,
    dirs: Vec<DirMeta>,
    files: usize,
    unique_bytes: u64,
    copied_bytes: u64,
    reported_bytes: u64,
    progress: &'a mut W,
}

impl<W: Write> Copier<'_, W> {
    fn copy_dir(
        &mut self,
        src_fd: BorrowedFd<'_>,
        src_path: &Path,
        dst_fd: BorrowedFd<'_>,
        dst_path: &Path,
    ) -> Result<()> {
        for name in read_entry_names(src_fd)? {
            let child_src = src_path.join(&name);
            let child_dst = dst_path.join(&name);
            let stat = at::statat(src_fd, &name, AtFlags::SYMLINK_NOFOLLOW)
                .with_context(|| format!("stat {}", child_src.display()))?;
            ensure!(
                stat.st_dev == self.root_dev,
                "{} crosses a mount point or subvolume boundary",
                child_src.display()
            );
            match FileType::from_raw_mode(stat.st_mode) {
                FileType::RegularFile => {
                    self.copy_file(src_fd, dst_fd, &name, &child_src, &child_dst, stat)?;
                }
                FileType::Directory => {
                    self.copy_subdir(src_fd, dst_fd, &name, &child_src, &child_dst)?;
                }
                FileType::Symlink => copy_symlink(&child_src, &child_dst)?,
                _ => bail!(
                    "unsupported special file {} cannot be migrated",
                    child_src.display()
                ),
            }
        }
        Ok(())
    }

    fn copy_subdir(
        &mut self,
        src_fd: BorrowedFd<'_>,
        dst_fd: BorrowedFd<'_>,
        name: &Path,
        child_src: &Path,
        child_dst: &Path,
    ) -> Result<()> {
        let child_src_fd = at::openat(src_fd, name, SUBDIR_FLAGS, Mode::empty())
            .with_context(|| format!("open {}", child_src.display()))?;
        let child_stat = fstat(&child_src_fd)?;
        let child_meta = fs::symlink_metadata(child_src)?;
        ensure!(
            child_stat.st_dev == self.root_dev
                && same_mount_fd(src_fd, child_src_fd.as_fd())?
                && !is_subvolume_root(&child_meta, child_src_fd.as_fd(), child_src)?,
            "{} is a nested mount point or btrfs subvolume",
            child_src.display()
        );
        at::mkdirat(dst_fd, name, Mode::RWXU)
            .with_context(|| format!("create {}", child_dst.display()))?;
        let child_dst_fd = at::openat(dst_fd, name, SUBDIR_FLAGS, Mode::empty())
            .with_context(|| format!("open {}", child_dst.display()))?;
        note_created_in_dir(dst_fd, child_dst_fd.as_fd())?;
        set_nocow(child_dst_fd.as_fd())
            .with_context(|| format!("set +C on {}", child_dst.display()))?;
        self.dirs.push(capture_dir_meta(child_src, child_dst)?);
        self.copy_dir(
            child_src_fd.as_fd(),
            child_src,
            child_dst_fd.as_fd(),
            child_dst,
        )
    }

    fn copy_file(
        &mut self,
        src_dir: BorrowedFd<'_>,
        dst_dir: BorrowedFd<'_>,
        name: &Path,
        src_path: &Path,
        dst_path: &Path,
        stat: Stat,
    ) -> Result<()> {
        let key = (stat.st_dev, stat.st_ino);
        if let Some(existing) = self.inodes.get(&key) {
            fs::hard_link(existing, dst_path).with_context(|| {
                format!("link {} -> {}", dst_path.display(), existing.display())
            })?;
            self.files += 1;
            return Ok(());
        }
        let src_fd = at::openat(src_dir, name, SRC_FILE_FLAGS, Mode::empty())
            .with_context(|| format!("open {}", src_path.display()))?;
        let src_stat = fstat(&src_fd)?;
        let expected_len = u64::try_from(src_stat.st_size).unwrap_or(0);
        let dst_fd = at::openat(dst_dir, name, DST_FILE_FLAGS, DST_FILE_MODE)
            .with_context(|| format!("create {}", dst_path.display()))?;
        note_created_in_dir(dst_dir, dst_fd.as_fd())?;

        let src_file = File::from(src_fd);
        let dst_file = File::from(dst_fd);
        let base_bytes = self.copied_bytes;
        let written = copy_blocks(src_file, &dst_file, |_, chunk_total| {
            self.copied_bytes = base_bytes.saturating_add(chunk_total);
            if self.copied_bytes.saturating_sub(self.reported_bytes) >= PROGRESS_STRIDE {
                self.flush_progress();
            }
        })
        .with_context(|| format!("copy {} to {}", src_path.display(), dst_path.display()))?;
        ensure!(
            written == expected_len,
            "file {} changed size while copying ({expected_len} -> {written} bytes)",
            src_path.display()
        );

        let xattrs = read_filtered_xattrs(src_path)?;
        apply_entry_meta(
            dst_path,
            &EntryMeta {
                is_symlink: false,
                uid: src_stat.st_uid,
                gid: src_stat.st_gid,
                mode: Mode::from_raw_mode(src_stat.st_mode),
                atime: timespec_of(
                    src_stat.st_atime,
                    i64::try_from(src_stat.st_atime_nsec).unwrap_or(0),
                ),
                mtime: timespec_of(
                    src_stat.st_mtime,
                    i64::try_from(src_stat.st_mtime_nsec).unwrap_or(0),
                ),
                xattrs: &xattrs,
            },
        )?;
        dst_file
            .sync_all()
            .with_context(|| format!("sync {}", dst_path.display()))?;
        drop(dst_file);
        self.inodes.insert(key, dst_path.to_path_buf());
        self.files += 1;
        self.unique_bytes = self.unique_bytes.saturating_add(written);
        Ok(())
    }

    fn flush_progress(&mut self) {
        self.reported_bytes = self.copied_bytes;
        let _ = writeln!(self.progress, "{}", self.copied_bytes);
        let _ = self.progress.flush();
    }
}

fn copy_symlink(src: &Path, dst: &Path) -> Result<()> {
    let target = fs::read_link(src).with_context(|| format!("read link {}", src.display()))?;
    symlink(&target, dst).with_context(|| format!("create link {}", dst.display()))?;
    let meta = fs::symlink_metadata(src)?;
    let xattrs = read_filtered_xattrs(src)?;
    apply_entry_meta(
        dst,
        &EntryMeta {
            is_symlink: true,
            uid: meta.uid(),
            gid: meta.gid(),
            mode: Mode::from_raw_mode(meta.mode()),
            atime: timespec_of(meta.atime(), meta.atime_nsec()),
            mtime: timespec_of(meta.mtime(), meta.mtime_nsec()),
            xattrs: &xattrs,
        },
    )
}

fn capture_dir_meta(src: &Path, dst: &Path) -> Result<DirMeta> {
    let meta = fs::symlink_metadata(src).with_context(|| format!("inspect {}", src.display()))?;
    let xattrs = read_filtered_xattrs(src)?;
    Ok(DirMeta {
        dst: dst.to_path_buf(),
        uid: meta.uid(),
        gid: meta.gid(),
        mode: Mode::from_raw_mode(meta.mode()),
        atime: timespec_of(meta.atime(), meta.atime_nsec()),
        mtime: timespec_of(meta.mtime(), meta.mtime_nsec()),
        xattrs,
    })
}

fn apply_dirs_bottom_up(mut dirs: Vec<DirMeta>) -> Result<()> {
    dirs.sort_by_key(|dir| std::cmp::Reverse(dir.dst.components().count()));
    for dir in dirs {
        apply_entry_meta(
            &dir.dst,
            &EntryMeta {
                is_symlink: false,
                uid: dir.uid,
                gid: dir.gid,
                mode: dir.mode,
                atime: dir.atime,
                mtime: dir.mtime,
                xattrs: &dir.xattrs,
            },
        )?;
        sync_dir(&dir.dst)?;
    }
    Ok(())
}

/// Reads extended attributes of `path`, preserving raw non-UTF-8 names,
/// POSIX ACLs, and file capabilities while skipping other `security.*`
/// attributes and `btrfs.*` attributes (setting `btrfs.compression` on `+C`
/// inodes fails with `EINVAL`).
fn read_filtered_xattrs(path: &Path) -> Result<Vec<(OsString, Vec<u8>)>> {
    let raw = list_xattr_names(path)?;
    let mut out = Vec::new();
    for name_bytes in raw.split(|&b| b == 0).filter(|n| !n.is_empty()) {
        if !keep_xattr(name_bytes) {
            continue;
        }
        let name = OsStr::from_bytes(name_bytes);
        if let Some(value) = read_xattr_value(path, name)? {
            out.push((name.to_os_string(), value));
        }
    }
    Ok(out)
}

fn keep_xattr(name: &[u8]) -> bool {
    let allowed_security = !name.starts_with(b"security.") || name == b"security.capability";
    allowed_security && !name.starts_with(b"btrfs.")
}

fn apply_entry_meta(path: &Path, meta: &EntryMeta<'_>) -> Result<()> {
    let flags = AtFlags::SYMLINK_NOFOLLOW;
    let cur = fs::symlink_metadata(path)?;
    if (meta.uid, meta.gid) != (cur.uid(), cur.gid()) {
        at::chownat(
            CWD,
            path,
            Some(Uid::from_raw(meta.uid)),
            Some(Gid::from_raw(meta.gid)),
            flags,
        )
        .with_context(|| format!("set owner of {}", path.display()))?;
    }
    if !meta.is_symlink {
        at::chmodat(CWD, path, meta.mode, AtFlags::empty())
            .with_context(|| format!("set mode of {}", path.display()))?;
    }
    for (name, value) in meta.xattrs {
        match at::lsetxattr(path, name, value, XattrFlags::empty()) {
            Ok(()) => {}
            Err(Errno::NOTSUP | Errno::PERM) if meta.is_symlink => {}
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("set xattr {} on {}", name.to_string_lossy(), path.display())
                });
            }
        }
    }
    at::utimensat(
        CWD,
        path,
        &Timestamps {
            last_access: meta.atime,
            last_modification: meta.mtime,
        },
        flags,
    )
    .with_context(|| format!("set timestamps of {}", path.display()))?;
    Ok(())
}

const fn timespec_of(sec: i64, nsec: i64) -> Timespec {
    Timespec {
        tv_sec: sec,
        tv_nsec: nsec,
    }
}

fn ensure_private_old_root(old_root: &Path) -> Result<()> {
    match fs::symlink_metadata(old_root) {
        Ok(meta) => {
            ensure!(
                meta.is_dir(),
                "old-copy folder {} must be a real directory",
                old_root.display()
            );
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            private_dir(old_root)?;
            clear_inherited_acl(old_root)
        }
        Err(err) => Err(err).with_context(|| format!("inspect {}", old_root.display())),
    }
}

fn move_old_copy(
    live: &Path,
    stage: &Path,
    old_slot: &Path,
    old_root: &Path,
    time: &str,
) -> Result<SwapResult> {
    match at::renameat_with(CWD, stage, CWD, old_slot, RenameFlags::NOREPLACE) {
        Ok(()) => {
            sync_dir(parent_dir(live))?;
            sync_dir(old_root)?;
            Ok(SwapResult {
                old_path: old_slot.to_path_buf(),
                exdev_fallback: false,
            })
        }
        Err(Errno::XDEV) => {
            let wrapper = hidden_sibling(live, &format!(".nocow-old-{time}"))?;
            private_dir(&wrapper)?;
            clear_inherited_acl(&wrapper)?;
            let inner = wrapper.join("data");
            at::renameat_with(CWD, stage, CWD, &inner, RenameFlags::NOREPLACE).with_context(
                || {
                    format!(
                        "new nodatacow data is live at {}, but moving old data from {} failed",
                        live.display(),
                        stage.display()
                    )
                },
            )?;
            sync_dir(parent_dir(live))?;
            sync_dir(&wrapper)?;
            // Clean up `old_root` if it is still empty (e.g. when every target
            // hit EXDEV); ignore ENOTEMPTY when an earlier target used it.
            let _ = fs::remove_dir(old_root);
            Ok(SwapResult {
                old_path: wrapper,
                exdev_fallback: true,
            })
        }
        Err(err) => Err(err).with_context(|| {
            format!(
                "new nodatacow data is live at {}, but moving old data from {} to {} failed",
                live.display(),
                stage.display(),
                old_slot.display()
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_xattr_allows_user_acls_and_capabilities_but_drops_btrfs_and_other_security() {
        assert!(keep_xattr(b"user.note"));
        assert!(keep_xattr(b"user.\xff"));
        assert!(keep_xattr(b"system.posix_acl_access"));
        assert!(keep_xattr(b"system.posix_acl_default"));
        assert!(keep_xattr(b"security.capability"));
        assert!(!keep_xattr(b"security.selinux"));
        assert!(!keep_xattr(b"btrfs.compression"));
        assert!(!keep_xattr(b"btrfs.other"));
    }

    #[test]
    fn source_fingerprint_changes_on_same_length_overwrite() {
        let tmp = tempfile::TempDir::new().unwrap();
        let file = tmp.path().join("library.db");
        fs::write(&file, b"sqlite-data").unwrap();
        let dir_fd = File::open(tmp.path()).unwrap();
        let root_dev = fstat(&dir_fd).unwrap().st_dev;

        let before = source_fingerprint(dir_fd.as_fd(), tmp.path(), root_dev).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&file, b"CHANGED-DB!").unwrap();
        let after = source_fingerprint(dir_fd.as_fd(), tmp.path(), root_dev).unwrap();
        assert_ne!(before, after);
    }

    #[test]
    fn swap_target_rejects_non_utf8_path_as_pre_exchange() {
        use std::os::unix::ffi::OsStrExt as _;
        let tmp = tempfile::TempDir::new().unwrap();
        let live = tmp.path().join(OsStr::from_bytes(b"db-\xff"));
        let stage = tmp.path().join("stage");
        fs::create_dir(&live).unwrap();
        fs::create_dir(&stage).unwrap();
        let old_slot = tmp.path().join("old/0-db");
        match swap_target(
            tmp.path(),
            &live,
            &stage,
            &old_slot,
            "20261220T000000Z",
            "fp",
        ) {
            Err(SwapError::PreExchange(err)) => {
                assert!(err.to_string().contains("non-UTF-8"), "{err:#}");
            }
            other => panic!(
                "expected PreExchange non-UTF-8 error, got {}",
                other.is_ok()
            ),
        }
    }

    #[test]
    fn fingerprint_distinguishes_entry_types_and_entry_meta_handles_files_and_symlinks() {
        let tmp = crate::test_support::clean_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let sample_dir = root.join("tree");
        fs::create_dir(&sample_dir).unwrap();
        let dir_fd = File::open(&sample_dir).unwrap();
        let dev = fstat(&dir_fd).unwrap().st_dev;

        let fp_dir = || {
            let mut hasher = Sha256::new();
            fingerprint_dir(dir_fd.as_fd(), &sample_dir, dev, &mut hasher).unwrap();
            hex(&hasher.finalize())
        };
        let empty = fp_dir();
        let expected_tag = |tag: u8, name: &[u8], stat: &Stat| {
            let mut hasher = Sha256::new();
            hasher.update(b"{");
            hash_entry(&mut hasher, tag, name, stat);
            hasher.update(b"}");
            hex(&hasher.finalize())
        };

        // Regular file must be hashed with tag `F`.
        let file = sample_dir.join("item");
        fs::write(&file, b"hi").unwrap();
        let file_stat = at::statat(dir_fd.as_fd(), "item", AtFlags::SYMLINK_NOFOLLOW).unwrap();
        let fp_file = fp_dir();
        assert_ne!(fp_file, empty);
        assert_eq!(fp_file, expected_tag(b'F', b"item", &file_stat));

        // Symlink must be hashed with tag `L`.
        fs::remove_file(&file).unwrap();
        let link = sample_dir.join("item");
        symlink("target", &link).unwrap();
        let link_stat = at::statat(dir_fd.as_fd(), "item", AtFlags::SYMLINK_NOFOLLOW).unwrap();
        assert_eq!(fp_dir(), expected_tag(b'L', b"item", &link_stat));

        // Directory must be hashed with tag `D` and recursively descend into children.
        fs::remove_file(&link).unwrap();
        fs::create_dir(&file).unwrap();
        let leaf = file.join("leaf");
        fs::write(&leaf, b"1").unwrap();
        let dir_stat = at::statat(dir_fd.as_fd(), "item", AtFlags::SYMLINK_NOFOLLOW).unwrap();
        let sub_fd = File::open(&file).unwrap();
        let leaf_stat = at::statat(sub_fd.as_fd(), "leaf", AtFlags::SYMLINK_NOFOLLOW).unwrap();
        let mut expected_nested = Sha256::new();
        expected_nested.update(b"{");
        hash_entry(&mut expected_nested, b'D', b"item", &dir_stat);
        expected_nested.update(b"{");
        hash_entry(&mut expected_nested, b'F', b"leaf", &leaf_stat);
        expected_nested.update(b"}}");
        let fp_nested = fp_dir();
        assert_eq!(fp_nested, hex(&expected_nested.finalize()));
        fs::write(&leaf, b"12345").unwrap();
        assert_ne!(fp_dir(), fp_nested);

        let meta_file = root.join("meta-file");
        let meta_link = root.join("meta-link");
        fs::write(&meta_file, b"").unwrap();
        symlink("target", &meta_link).unwrap();
        verify_entry_meta_on_file_and_symlink(&root, &meta_file, &meta_link);
    }

    fn verify_entry_meta_on_file_and_symlink(root: &Path, file: &Path, link: &Path) {
        use std::os::unix::fs::PermissionsExt as _;

        let has_xattr = at::lsetxattr(file, "user.holo_test", b"ok", XattrFlags::empty()).is_ok();
        let xattrs = read_filtered_xattrs(file).unwrap();
        if has_xattr {
            assert_eq!(xattrs, [(OsString::from("user.holo_test"), b"ok".to_vec())]);
        }

        let dst = root.join("dst");
        fs::write(&dst, b"z").unwrap();
        let meta = EntryMeta {
            is_symlink: false,
            uid: fs::symlink_metadata(&dst).unwrap().uid(),
            gid: fs::symlink_metadata(&dst).unwrap().gid(),
            mode: Mode::from_raw_mode(0o640),
            atime: timespec_of(1_700_000_000, 0),
            mtime: timespec_of(1_700_000_123, 0),
            xattrs: &xattrs,
        };
        apply_entry_meta(&dst, &meta).unwrap();
        let dst_meta = fs::symlink_metadata(&dst).unwrap();
        assert_eq!(dst_meta.permissions().mode() & 0o777, 0o640);
        assert_eq!(dst_meta.mtime(), 1_700_000_123);
        if has_xattr {
            assert_eq!(read_filtered_xattrs(&dst).unwrap(), xattrs);
        }

        let link_xattrs = vec![(OsString::from("user.holo_link"), b"v".to_vec())];
        apply_entry_meta(
            link,
            &EntryMeta {
                is_symlink: true,
                xattrs: &link_xattrs,
                ..meta
            },
        )
        .unwrap();
        assert_eq!(fs::symlink_metadata(link).unwrap().mtime(), 1_700_000_123);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn copy_target_and_swap_target_migrate_tree_and_report_progress() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let live = root.join("db");
        let sub = live.join("nested");
        fs::create_dir_all(&sub).unwrap();
        fs::write(live.join("small.bin"), vec![b's'; 4096]).unwrap();
        fs::hard_link(live.join("small.bin"), live.join("hardlink.bin")).unwrap();
        fs::write(sub.join("big.bin"), vec![b'b'; 1024 * 1024 + 4096]).unwrap();
        symlink("small.bin", live.join("sym")).unwrap();
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o750)).unwrap();

        let btrfs_cfg = root.join("btrfs-state");
        fs::write(&btrfs_cfg, format!("root {}\n", root.display())).unwrap();

        holo_sys::btrfs::with_test_state(&btrfs_cfg, || {
            let stats = assert_copy_tree(&root, &live);
            assert_swap_tree(&root, &live, &stats.fingerprint);
        });
    }

    #[cfg(debug_assertions)]
    fn assert_copy_tree(root: &Path, live: &Path) -> CopyStats {
        use std::os::unix::fs::PermissionsExt as _;

        let stage = root.join(".db.nocow-stage-1");
        let mut progress = Vec::new();
        let stats = copy_target(root, live, &stage, &mut progress).unwrap();
        assert_eq!(stats.files, 3);
        assert_eq!(stats.unique_bytes, 4096 + (1024 * 1024 + 4096));
        let lines: Vec<&str> = std::str::from_utf8(&progress).unwrap().lines().collect();
        assert!(
            lines.len() >= 2,
            "expected stride + final progress: {lines:?}"
        );
        assert_eq!(lines.last(), Some(&stats.unique_bytes.to_string().as_str()));
        assert_eq!(
            fs::read_link(stage.join("sym")).unwrap(),
            Path::new("small.bin")
        );
        assert_eq!(
            fs::symlink_metadata(stage.join("nested"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o750
        );
        stats
    }

    #[cfg(debug_assertions)]
    fn assert_swap_tree(root: &Path, live: &Path, fingerprint: &str) {
        use std::os::unix::fs::PermissionsExt as _;

        let stage = root.join(".db.nocow-stage-1");
        let old_root = root.join(".app.nocow-old-1");
        let old_slot = old_root.join("0-db");
        let swap = swap_target(
            root,
            live,
            &stage,
            &old_slot,
            "20261220T000000Z",
            fingerprint,
        )
        .ok()
        .unwrap();
        assert_eq!(swap.old_path, old_slot);
        assert!(!swap.exdev_fallback);
        assert_eq!(
            fs::symlink_metadata(&old_root)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert!(live.join("hardlink.bin").exists() && old_slot.join("small.bin").exists());
        assert!(!stage.exists());
        ensure_private_old_root(&old_root).unwrap();
        let bad_root = root.join("not-a-dir");
        fs::write(&bad_root, b"x").unwrap();
        assert!(ensure_private_old_root(&bad_root).is_err());
        let enotdir_err = ensure_private_old_root(&bad_root.join("child"))
            .unwrap_err()
            .to_string();
        assert!(
            enotdir_err.contains("inspect") && !enotdir_err.contains("create"),
            "{enotdir_err}"
        );

        assert_apply_entry_meta_and_parent_fallback(root);
    }

    #[cfg(debug_assertions)]
    fn assert_apply_entry_meta_and_parent_fallback(root: &Path) {
        use std::os::unix::fs::PermissionsExt as _;

        // Test open_validated_live fallback when parent dir is execute-only (0o111).
        let exec_parent = root.join("exec-only");
        let exec_live = exec_parent.join("live");
        fs::create_dir_all(&exec_live).unwrap();
        fs::set_permissions(&exec_parent, fs::Permissions::from_mode(0o111)).unwrap();
        let parent_unreadable = File::open(&exec_parent).is_err();
        let validated = open_validated_live(&exec_live, &exec_live);
        fs::set_permissions(&exec_parent, fs::Permissions::from_mode(0o700)).unwrap();
        if parent_unreadable {
            assert!(
                validated.is_ok(),
                "fallback st_dev check should succeed: {validated:?}"
            );
        }

        // Test apply_entry_meta chownat and non-symlink xattr error paths when non-root.
        let file = root.join("meta-file");
        fs::write(&file, b"m").unwrap();
        let cur = fs::symlink_metadata(&file).unwrap();
        let now_ts = timespec_of(cur.mtime(), cur.mtime_nsec());
        if rustix::process::geteuid().as_raw() != 0 {
            let wrong_uid = EntryMeta {
                uid: cur.uid().saturating_add(1),
                gid: cur.gid(),
                mode: Mode::from_raw_mode(0o600),
                is_symlink: false,
                atime: now_ts,
                mtime: now_ts,
                xattrs: &[],
            };
            assert!(apply_entry_meta(&file, &wrong_uid).is_err());

            let priv_xattr = [(OsString::from("trusted.holo_test"), b"v".to_vec())];
            let with_xattr = EntryMeta {
                uid: cur.uid(),
                gid: cur.gid(),
                mode: Mode::from_raw_mode(0o600),
                is_symlink: false,
                atime: now_ts,
                mtime: now_ts,
                xattrs: &priv_xattr,
            };
            assert!(apply_entry_meta(&file, &with_xattr).is_err());
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn copy_target_small_file_flushes_once_and_enforces_pre_copy_invariants() {
        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let live = root.join("tiny");
        let ext4 = root.join("ext4");
        fs::create_dir_all(&live).unwrap();
        fs::create_dir_all(&ext4).unwrap();
        fs::write(live.join("four-k.bin"), vec![b'k'; 4096]).unwrap();

        let btrfs_cfg = root.join("btrfs-state");
        fs::write(
            &btrfs_cfg,
            format!("root {}\nnonbtrfs {}\n", root.display(), ext4.display()),
        )
        .unwrap();

        holo_sys::btrfs::with_test_state(&btrfs_cfg, || {
            assert_small_copy_and_pre_copy_errors(&root, &live, &ext4);
        });
    }

    #[cfg(debug_assertions)]
    fn assert_small_copy_and_pre_copy_errors(root: &Path, live: &Path, ext4: &Path) {
        let stage = root.join(".tiny.nocow-stage-1");
        let mut progress = Vec::new();
        let stats = copy_target(root, live, &stage, &mut progress).unwrap();
        assert_eq!(std::str::from_utf8(&progress).unwrap(), "4096\n");
        assert_eq!(stats.files, 1);

        assert!(copy_target(root, live, &stage, &mut Vec::new()).is_err());
        assert!(matches!(
            swap_target(
                root,
                live,
                &stage,
                &root.join("old/0-tiny"),
                "t",
                "wrong-fp"
            ),
            Err(SwapError::PreExchange(_))
        ));
        fs::remove_dir_all(&stage).unwrap();
        assert_pre_copy_error_paths(root, live, ext4);
    }

    #[cfg(debug_assertions)]
    fn assert_pre_copy_error_paths(root: &Path, live: &Path, ext4: &Path) {
        assert!(open_validated_live(ext4, ext4).is_err());
        assert!(open_live_dir(root, &root.join("missing")).is_err());
        assert!(open_live_dir(root, &live.join("four-k.bin")).is_err());
        fs::create_dir(root.join(".tiny.nocow-stage-leftover")).unwrap();
        assert!(
            copy_target(
                root,
                live,
                &root.join(".tiny.nocow-stage-2"),
                &mut Vec::new()
            )
            .is_err()
        );
    }
}

//! Snapshot-directed, symlink-safe btrfs reflink seeding for app restores.
//!
//! Clones only non-empty regular files that exist in both the snapshot and the
//! live app folder on the same btrfs mount, skipping `holo.btrfs.nocow`
//! directories and any live file carrying `+C`.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, BufWriter, Write as _};
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use rustix::fs::{self as at, AtFlags, CWD, FileType, Mode, OFlags, fstat};
use rustix::io::Errno;

use crate::restic::RawLsNode;

/// Filename inside the mounted seed directory holding NUL-delimited raw paths.
pub(crate) const SEED_LIST_FILE: &str = "files";

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const EUCLEAN_RAW: i32 = 117;

const DIR_OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const LIVE_FILE_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

const STAGE_FILE_FLAGS: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Summary returned by [`seed_from_live`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SeedOutcome {
    pub seeded_files: u64,
    pub seeded_bytes: u64,
    pub skipped_files: u64,
    pub interrupted: bool,
}

/// Whether the lossless snapshot listing contains `/apps/<name>` itself as a
/// directory node (distinguishing an empty app directory from a missing one).
pub(crate) fn has_app_root_dir(nodes: &[RawLsNode]) -> bool {
    nodes
        .iter()
        .any(|node| node.raw_rel.is_empty() && node.kind == "dir")
}

/// Whether `raw_rel` equals or lies inside any verified `holo.btrfs.nocow`
/// relative directory (using component-boundary raw-byte matching).
pub(crate) fn is_under_nocow(raw_rel: &[u8], nocow_dirs: &[PathBuf]) -> bool {
    nocow_dirs
        .iter()
        .any(|dir| matches_nocow_dir(raw_rel, dir.as_os_str().as_bytes()))
}

fn matches_nocow_dir(raw_rel: &[u8], dir_bytes: &[u8]) -> bool {
    if dir_bytes == b"." || dir_bytes.is_empty() {
        return true;
    }
    let trimmed = strip_trailing_slashes(dir_bytes);
    if trimmed.is_empty() {
        return true;
    }
    raw_rel == trimmed
        || (raw_rel.starts_with(trimmed) && raw_rel.get(trimmed.len()) == Some(&b'/'))
}

fn strip_trailing_slashes(mut bytes: &[u8]) -> &[u8] {
    while let Some(rest) = bytes.strip_suffix(b"/") {
        bytes = rest;
    }
    bytes
}

/// Writes NUL-delimited raw relative paths of non-empty regular snapshot files
/// (excluding `nocow_dirs`) to `<dir>/files` with mode `0600`.
pub(crate) fn write_seed_file_list(
    dir: &Path,
    nodes: &[RawLsNode],
    nocow_dirs: &[PathBuf],
) -> Result<usize> {
    let path = dir.join(SEED_LIST_FILE);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("create seed file list {}", path.display()))?;
    let mut writer = BufWriter::new(file);
    let mut count = 0usize;
    for node in nodes {
        if !is_seed_candidate(node, nocow_dirs) {
            continue;
        }
        writer
            .write_all(&node.raw_rel)
            .with_context(|| format!("write seed file list {}", path.display()))?;
        writer
            .write_all(&[0])
            .with_context(|| format!("write seed file list {}", path.display()))?;
        count += 1;
    }
    writer
        .flush()
        .with_context(|| format!("flush seed file list {}", path.display()))?;
    Ok(count)
}

fn is_seed_candidate(node: &RawLsNode, nocow_dirs: &[PathBuf]) -> bool {
    node.kind == "file"
        && node.size > 0
        && !node.raw_rel.is_empty()
        && !node.raw_rel.contains(&0)
        && !is_under_nocow(&node.raw_rel, nocow_dirs)
}

/// Inputs for [`seed_from_live`].
pub(crate) struct SeedRequest<'a> {
    pub live_root: &'a Path,
    pub wrap_dir: &'a Path,
    pub app_name: &'a str,
    pub list_path: &'a Path,
    pub nocow_dirs: &'a [PathBuf],
}

/// Seeds `<wrap_dir>/apps/<app_name>` from `live_root` using btrfs reflinks
/// for snapshot-listed non-empty regular files.
///
/// Creates `<wrap_dir>/apps/<app_name>` and parent directories lazily only
/// when at least one eligible live regular file is ready to clone.
pub(crate) fn seed_from_live(
    req: &SeedRequest<'_>,
    interrupted: &AtomicBool,
    on_progress: impl FnMut(u64, u64),
) -> Result<SeedOutcome> {
    if interrupted.load(Ordering::Acquire) {
        return Ok(SeedOutcome {
            interrupted: true,
            ..SeedOutcome::default()
        });
    }
    let Some((live_fd, wrap_fd)) = open_same_btrfs_roots(req.live_root, req.wrap_dir)? else {
        return Ok(SeedOutcome::default());
    };
    let list = File::open(req.list_path)
        .with_context(|| format!("open seed file list {}", req.list_path.display()))?;
    let mut ctx = SeedCtx {
        live: LiveDirCache::new(live_fd),
        stage: StageDirCache::new(wrap_fd, OsString::from(req.app_name)),
        nocow_dirs: req.nocow_dirs,
        interrupted,
        outcome: SeedOutcome::default(),
        last_progress: Instant::now(),
        last_reported_files: 0,
        on_progress,
    };
    ctx.run(BufReader::new(list))?;
    if ctx.outcome.seeded_files > ctx.last_reported_files {
        (ctx.on_progress)(ctx.outcome.seeded_bytes, ctx.outcome.seeded_files);
    }
    Ok(ctx.outcome)
}

fn open_same_btrfs_roots(live_root: &Path, wrap_dir: &Path) -> Result<Option<(OwnedFd, OwnedFd)>> {
    let wrap_fd = at::openat(CWD, wrap_dir, DIR_OPEN_FLAGS, Mode::empty())
        .with_context(|| format!("open restore wrapper {}", wrap_dir.display()))?;
    if !holo_sys::btrfs::is_btrfs_fd(wrap_fd.as_fd(), wrap_dir)
        .with_context(|| format!("check btrfs on {}", wrap_dir.display()))?
    {
        return Ok(None);
    }
    let Some(live_fd) = skip_unless_resource_errno(
        at::openat(CWD, live_root, DIR_OPEN_FLAGS, Mode::empty()),
        || format!("open live app folder {}", live_root.display()),
    )?
    else {
        return Ok(None);
    };
    if !holo_sys::btrfs::same_mount_fd(live_fd.as_fd(), wrap_fd.as_fd())
        .with_context(|| format!("compare mount of {}", live_root.display()))?
    {
        return Ok(None);
    }
    Ok(Some((live_fd, wrap_fd)))
}

struct SeedCtx<'a, F> {
    live: LiveDirCache,
    stage: StageDirCache,
    nocow_dirs: &'a [PathBuf],
    interrupted: &'a AtomicBool,
    outcome: SeedOutcome,
    last_progress: Instant,
    last_reported_files: u64,
    on_progress: F,
}

impl<F: FnMut(u64, u64)> SeedCtx<'_, F> {
    fn run(&mut self, reader: BufReader<File>) -> Result<()> {
        if self.interrupted.load(Ordering::Acquire) {
            self.outcome.interrupted = true;
            return Ok(());
        }
        for entry in reader.split(0) {
            if self.interrupted.load(Ordering::Acquire) {
                self.outcome.interrupted = true;
                return Ok(());
            }
            let raw = entry.context("read seed file list")?;
            self.seed_one(&raw)?;
        }
        if self.interrupted.load(Ordering::Acquire) {
            self.outcome.interrupted = true;
        }
        Ok(())
    }

    fn seed_one(&mut self, raw_rel: &[u8]) -> Result<()> {
        if is_under_nocow(raw_rel, self.nocow_dirs) {
            self.outcome.skipped_files += 1;
            return Ok(());
        }
        let Some((parents, file_name)) = split_relative_components(raw_rel) else {
            self.outcome.skipped_files += 1;
            return Ok(());
        };
        let Some((src_fd, size)) = self.live.open_eligible_file(&parents, file_name)? else {
            self.outcome.skipped_files += 1;
            return Ok(());
        };
        self.clone_into_stage(&parents, file_name, src_fd.as_fd(), size)
    }

    fn clone_into_stage(
        &mut self,
        parents: &[&[u8]],
        file_name: &[u8],
        src_fd: BorrowedFd<'_>,
        size: u64,
    ) -> Result<()> {
        let stage_parent = self.stage.ensure_parent(parents)?;
        let name = OsStr::from_bytes(file_name);
        let dst_fd = match at::openat(
            stage_parent,
            name,
            STAGE_FILE_FLAGS,
            Mode::from_raw_mode(0o600),
        ) {
            Ok(fd) => fd,
            Err(Errno::EXIST) => {
                self.outcome.skipped_files += 1;
                return Ok(());
            }
            Err(err) => {
                return Err(anyhow::Error::new(io::Error::from(err))
                    .context("create staged file for btrfs reflink"));
            }
        };
        let cloned = holo_sys::btrfs::reflink_file(src_fd, dst_fd.as_fd());
        drop(dst_fd);
        match cloned {
            Ok(()) => {
                self.outcome.seeded_files += 1;
                self.outcome.seeded_bytes = self.outcome.seeded_bytes.saturating_add(size);
                self.maybe_report_progress();
                Ok(())
            }
            Err(err) => {
                handle_clone_error(stage_parent, name, err, &mut self.outcome.skipped_files)
            }
        }
    }

    fn maybe_report_progress(&mut self) {
        if self.last_progress.elapsed() >= PROGRESS_INTERVAL
            && self.outcome.seeded_files > self.last_reported_files
        {
            (self.on_progress)(self.outcome.seeded_bytes, self.outcome.seeded_files);
            self.last_reported_files = self.outcome.seeded_files;
            self.last_progress = Instant::now();
        }
    }
}

fn handle_clone_error(
    stage_parent: BorrowedFd<'_>,
    name: &OsStr,
    err: io::Error,
    skipped_files: &mut u64,
) -> Result<()> {
    match at::unlinkat(stage_parent, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(unlink_err) => {
            return Err(anyhow::Error::new(io::Error::from(unlink_err))
                .context("remove incomplete staged file after reflink error"));
        }
    }
    if is_fatal_clone_error(&err) || !is_miss_clone_error(&err) {
        return Err(anyhow::Error::new(err).context("reflink live file into restore stage"));
    }
    *skipped_files += 1;
    Ok(())
}

fn split_relative_components(raw_rel: &[u8]) -> Option<(Vec<&[u8]>, &[u8])> {
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in raw_rel.split(|&b| b == b'/') {
        if part.is_empty() || part == b"." || part == b".." {
            return None;
        }
        parts.push(part);
    }
    let file_name = parts.pop()?;
    Some((parts, file_name))
}

struct LiveDirCache {
    root: OwnedFd,
    chain: Vec<(Vec<u8>, OwnedFd)>,
}

impl LiveDirCache {
    const fn new(root: OwnedFd) -> Self {
        Self {
            root,
            chain: Vec::new(),
        }
    }

    fn open_eligible_file(
        &mut self,
        parents: &[&[u8]],
        file_name: &[u8],
    ) -> Result<Option<(OwnedFd, u64)>> {
        let Some(parent_fd) = self.open_parent(parents)? else {
            return Ok(None);
        };
        let name = OsStr::from_bytes(file_name);
        if !live_entry_is_nonempty_regular(parent_fd, name)? {
            return Ok(None);
        }
        let Some(src_fd) = skip_unless_resource_errno(
            at::openat(parent_fd, name, LIVE_FILE_FLAGS, Mode::empty()),
            || "open live file for reflink".to_owned(),
        )?
        else {
            return Ok(None);
        };
        verify_open_live_file(self.root.as_fd(), src_fd)
    }

    fn open_parent(&mut self, parents: &[&[u8]]) -> Result<Option<BorrowedFd<'_>>> {
        let keep = common_prefix_len(&self.chain, parents);
        self.chain.truncate(keep);
        for &comp in &parents[keep..] {
            let dir = self.current_fd();
            let Some(next) = skip_unless_resource_errno(
                at::openat(dir, OsStr::from_bytes(comp), DIR_OPEN_FLAGS, Mode::empty()),
                || "open live directory for reflink".to_owned(),
            )?
            else {
                return Ok(None);
            };
            if !same_mount_live(self.root.as_fd(), next.as_fd())? {
                return Ok(None);
            }
            self.chain.push((comp.to_vec(), next));
        }
        Ok(Some(self.current_fd()))
    }

    fn current_fd(&self) -> BorrowedFd<'_> {
        self.chain
            .last()
            .map_or_else(|| self.root.as_fd(), |(_, fd)| fd.as_fd())
    }
}

fn live_entry_is_nonempty_regular(parent: BorrowedFd<'_>, name: &OsStr) -> Result<bool> {
    let Some(stat) =
        skip_unless_resource_errno(at::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW), || {
            "inspect live file for reflink".to_owned()
        })?
    else {
        return Ok(false);
    };
    Ok(FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile && stat.st_size > 0)
}

fn verify_open_live_file(root: BorrowedFd<'_>, src_fd: OwnedFd) -> Result<Option<(OwnedFd, u64)>> {
    let Some(stat) =
        skip_unless_resource_errno(fstat(&src_fd), || "fstat live file for reflink".to_owned())?
    else {
        return Ok(None);
    };
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile || stat.st_size <= 0 {
        return Ok(None);
    }
    if !same_mount_live(root, src_fd.as_fd())? {
        return Ok(None);
    }
    let Some(is_nocow) = skip_unless_resource_io(
        holo_sys::btrfs::has_nocow(src_fd.as_fd()),
        "check nodatacow flag on live file",
    )?
    else {
        return Ok(None);
    };
    if is_nocow {
        return Ok(None);
    }
    Ok(Some((src_fd, u64::try_from(stat.st_size).unwrap_or(0))))
}

fn same_mount_live(root: BorrowedFd<'_>, fd: BorrowedFd<'_>) -> Result<bool> {
    Ok(skip_unless_resource_io(
        holo_sys::btrfs::same_mount_fd(root, fd),
        "check mount boundary for live file",
    )?
    .unwrap_or(false))
}

fn skip_unless_resource_errno<T>(
    res: rustix::io::Result<T>,
    context: impl FnOnce() -> String,
) -> Result<Option<T>> {
    match res {
        Ok(val) => Ok(Some(val)),
        Err(err) if is_resource_exhaustion_errno(err) => {
            Err(anyhow::Error::new(io::Error::from(err)).context(context()))
        }
        Err(_) => Ok(None),
    }
}

fn skip_unless_resource_io<T>(res: io::Result<T>, context: &'static str) -> Result<Option<T>> {
    match res {
        Ok(val) => Ok(Some(val)),
        Err(err) if is_resource_exhaustion_io(&err) => {
            Err(anyhow::Error::new(err).context(context))
        }
        Err(_) => Ok(None),
    }
}

struct StageDirCache {
    wrap_fd: OwnedFd,
    app_name: OsString,
    app_root: Option<OwnedFd>,
    chain: Vec<(Vec<u8>, OwnedFd)>,
}

impl StageDirCache {
    const fn new(wrap_fd: OwnedFd, app_name: OsString) -> Self {
        Self {
            wrap_fd,
            app_name,
            app_root: None,
            chain: Vec::new(),
        }
    }

    fn ensure_app_root(&mut self) -> Result<()> {
        if self.app_root.is_some() {
            return Ok(());
        }
        let apps_dir = ensure_stage_subdir(self.wrap_fd.as_fd(), OsStr::new("apps"))?;
        let target_dir = ensure_stage_subdir(apps_dir.as_fd(), &self.app_name)?;
        self.app_root = Some(target_dir);
        Ok(())
    }

    fn ensure_parent(&mut self, parents: &[&[u8]]) -> Result<BorrowedFd<'_>> {
        self.ensure_app_root()?;
        let keep = common_prefix_len(&self.chain, parents);
        self.chain.truncate(keep);
        for &comp in &parents[keep..] {
            let parent_fd = self.current_fd()?;
            let next = ensure_stage_subdir(parent_fd, OsStr::from_bytes(comp))?;
            self.chain.push((comp.to_vec(), next));
        }
        self.current_fd()
    }

    fn current_fd(&self) -> Result<BorrowedFd<'_>> {
        if let Some((_, fd)) = self.chain.last() {
            return Ok(fd.as_fd());
        }
        self.app_root
            .as_ref()
            .map(OwnedFd::as_fd)
            .context("restore staging app root missing")
    }
}

fn ensure_stage_subdir(parent: BorrowedFd<'_>, name: &OsStr) -> Result<OwnedFd> {
    match at::mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(err) => {
            return Err(
                anyhow::Error::new(io::Error::from(err)).context("create restore staging dir")
            );
        }
    }
    at::openat(parent, name, DIR_OPEN_FLAGS, Mode::empty())
        .map_err(|err| anyhow::Error::new(io::Error::from(err)).context("open restore staging dir"))
}

fn common_prefix_len(chain: &[(Vec<u8>, OwnedFd)], parents: &[&[u8]]) -> usize {
    chain
        .iter()
        .zip(parents.iter())
        .take_while(|((existing, _), expected)| existing.as_slice() == **expected)
        .count()
}

const fn is_resource_exhaustion_errno(err: Errno) -> bool {
    matches!(err, Errno::NOMEM | Errno::MFILE | Errno::NFILE)
}

fn is_resource_exhaustion_io(err: &io::Error) -> bool {
    err.raw_os_error()
        .is_some_and(|code| is_resource_exhaustion_errno(Errno::from_raw_os_error(code)))
}

fn is_fatal_clone_error(err: &io::Error) -> bool {
    let Some(code) = err.raw_os_error() else {
        return false;
    };
    let errno = Errno::from_raw_os_error(code);
    matches!(errno, Errno::NOSPC | Errno::DQUOT | Errno::ROFS)
        || is_resource_exhaustion_errno(errno)
}

fn is_miss_clone_error(err: &io::Error) -> bool {
    let Some(code) = err.raw_os_error() else {
        return false;
    };
    if code == EUCLEAN_RAW {
        return true;
    }
    matches!(
        Errno::from_raw_os_error(code),
        Errno::IO
            | Errno::NXIO
            | Errno::AGAIN
            | Errno::NOENT
            | Errno::INVAL
            | Errno::XDEV
            | Errno::NOTSUP
            | Errno::ISDIR
            | Errno::NOTDIR
            | Errno::LOOP
            | Errno::TXTBSY
            | Errno::BADF
            | Errno::PERM
            | Errno::ACCESS
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(debug_assertions)]
    use std::os::unix::fs::{MetadataExt as _, symlink};
    #[cfg(debug_assertions)]
    use std::os::unix::net::UnixListener;

    use super::*;

    fn file_node(raw_rel: &[u8], size: u64) -> RawLsNode {
        RawLsNode {
            raw_rel: raw_rel.to_vec(),
            kind: "file".to_owned(),
            size,
        }
    }

    fn dir_node(raw_rel: &[u8]) -> RawLsNode {
        RawLsNode {
            raw_rel: raw_rel.to_vec(),
            kind: "dir".to_owned(),
            size: 0,
        }
    }

    proptest::proptest! {
        #[test]
        fn proptest_seed_list_preserves_raw_filenames_outside_the_exact_nocow_tree(
            folder in "data/[a-z]{1,8}",
            bytes in proptest::collection::vec(0x80u8..=255, 1..32),
            size in 1..=u64::MAX,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let skipped = [folder.as_bytes(), b"/sub/", &bytes].concat();
            let kept = [folder.as_bytes(), b"-old/", &bytes].concat();
            let nodes = [file_node(&skipped, size), file_node(&kept, size)];
            let count = write_seed_file_list(dir.path(), &nodes, &[folder.into()]).unwrap();
            assert_eq!(count, 1);
            let raw = fs::read(dir.path().join(SEED_LIST_FILE)).unwrap();
            assert_eq!(raw, [kept.as_slice(), b"\0"].concat());
        }
    }

    #[test]
    fn seed_file_list_filters_zero_size_dirs_nocow_and_preserves_non_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let nodes = vec![
            dir_node(b""),
            file_node(b"keep.bin", 12),
            file_node(b"empty.bin", 0),
            file_node(b"db/app.sqlite", 4096),
            file_node(b"db2/keep.bin", 8),
            file_node(b"bad\xffname.bin", 4),
            dir_node(b"sub"),
        ];
        assert!(has_app_root_dir(&nodes));
        assert!(!has_app_root_dir(&nodes[1..]));

        let nocow = vec![PathBuf::from("db")];
        let count = write_seed_file_list(dir.path(), &nodes, &nocow).unwrap();
        assert_eq!(count, 3);
        let raw = fs::read(dir.path().join(SEED_LIST_FILE)).unwrap();
        assert_eq!(raw, b"keep.bin\0db2/keep.bin\0bad\xffname.bin\0");

        // Whole-app nocow (`.`) filters everything.
        let dir2 = tempfile::tempdir().unwrap();
        assert_eq!(
            write_seed_file_list(dir2.path(), &nodes, &[PathBuf::from(".")]).unwrap(),
            0
        );
    }

    #[cfg(debug_assertions)]
    fn build_seed_fixture(
        root: &Path,
    ) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf, UnixListener) {
        let live = root.join("plex");
        let wrap = root.join(".plex.restore-1");
        let list_dir = root.join("list");
        let non_btrfs = root.join("ext4-wrap");
        for d in [
            live.join("nested"),
            live.join("db"),
            live.join("dir-not-file"),
            wrap.join("apps/plex/db"),
            list_dir.clone(),
            non_btrfs.clone(),
        ] {
            fs::create_dir_all(d).unwrap();
        }
        for (rel, body) in [
            ("nested/a.bin", &b"alpha-bytes"[..]),
            ("nested/b.bin", &b"beta-bytes"[..]),
            ("empty-live.bin", &b""[..]),
            ("db/data.sqlite", &b"db-bytes"[..]),
            ("nocow-file.db", &b"live-nocow"[..]),
            ("eio.bin", &b"damaged-live"[..]),
            ("euclean.bin", &b"corrupt-inode"[..]),
        ] {
            fs::write(live.join(rel), body).unwrap();
        }
        fs::write(live.join(OsStr::from_bytes(b"raw\xff.bin")), b"non-utf8").unwrap();
        symlink(live.join("nested/a.bin"), live.join("sym.bin")).unwrap();
        let sock = UnixListener::bind(live.join("live.sock")).unwrap();

        let nocow_meta = fs::metadata(live.join("nocow-file.db")).unwrap();
        let eio_meta = fs::metadata(live.join("eio.bin")).unwrap();
        let euclean_meta = fs::metadata(live.join("euclean.bin")).unwrap();
        let state = root.join("btrfs-state");
        fs::write(
            &state,
            format!(
                "root {}\nnonbtrfs {}\nnocow {}:{}\nfail_reflink {}:{} EIO\nfail_reflink {}:{} EUCLEAN\n",
                root.display(),
                non_btrfs.display(),
                nocow_meta.dev(),
                nocow_meta.ino(),
                eio_meta.dev(),
                eio_meta.ino(),
                euclean_meta.dev(),
                euclean_meta.ino(),
            ),
        )
        .unwrap();

        let nodes = vec![
            dir_node(b""),
            file_node(b"nested/a.bin", 11),
            file_node(b"nested/b.bin", 10),
            file_node(b"raw\xff.bin", 8),
            file_node(b"empty-live.bin", 5),
            file_node(b"db/data.sqlite", 8),
            file_node(b"nocow-file.db", 10),
            file_node(b"eio.bin", 12),
            file_node(b"euclean.bin", 13),
            file_node(b"sym.bin", 11),
            file_node(b"dir-not-file", 10),
            file_node(b"live.sock", 10),
            file_node(b"missing.bin", 10),
        ];
        write_seed_file_list(&list_dir, &nodes, &[PathBuf::from("db")]).unwrap();
        (
            live,
            wrap,
            non_btrfs,
            list_dir.join(SEED_LIST_FILE),
            state,
            sock,
        )
    }

    #[cfg(debug_assertions)]
    fn assert_seeded_contents(staged_app: &Path) {
        let expected: [(&[u8], &[u8]); 3] = [
            (b"nested/a.bin", b"alpha-bytes"),
            (b"nested/b.bin", b"beta-bytes"),
            (b"raw\xff.bin", b"non-utf8"),
        ];
        for (rel, body) in expected {
            assert_eq!(
                fs::read(staged_app.join(OsStr::from_bytes(rel))).unwrap(),
                body
            );
        }
        for omitted in [
            "empty-live.bin",
            "db/data.sqlite",
            "nocow-file.db",
            "eio.bin",
            "euclean.bin",
            "sym.bin",
            "dir-not-file",
            "live.sock",
            "missing.bin",
        ] {
            assert!(
                fs::symlink_metadata(staged_app.join(omitted)).is_err(),
                "{omitted} must not be seeded into stage"
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn seed_from_live_handles_cloning_skip_rules_sockets_nocow_and_errnos() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (live, wrap, non_btrfs, list_path, state, _sock) = build_seed_fixture(&root);
        let nocow = vec![PathBuf::from("db")];
        let interrupted = AtomicBool::new(false);
        let mut progress_calls = Vec::new();
        let outcome = holo_sys::btrfs::with_test_state(&state, || {
            seed_from_live(
                &SeedRequest {
                    live_root: &live,
                    wrap_dir: &wrap,
                    app_name: "plex",
                    list_path: &list_path,
                    nocow_dirs: &nocow,
                },
                &interrupted,
                |bytes, files| progress_calls.push((bytes, files)),
            )
            .unwrap()
        });
        assert!(!outcome.interrupted);
        assert_eq!((outcome.seeded_files, outcome.seeded_bytes), (3, 29));
        assert_eq!(progress_calls.last().copied(), Some((29, 3)));
        assert_seeded_contents(&wrap.join("apps/plex"));

        // Non-btrfs wrapper skips seeding without creating `<wrap>/apps/plex`.
        let non_btrfs_outcome = holo_sys::btrfs::with_test_state(&state, || {
            seed_from_live(
                &SeedRequest {
                    live_root: &live,
                    wrap_dir: &non_btrfs,
                    app_name: "plex",
                    list_path: &list_path,
                    nocow_dirs: &nocow,
                },
                &interrupted,
                |_, _| {},
            )
            .unwrap()
        });
        assert_eq!(non_btrfs_outcome, SeedOutcome::default());
        assert!(!non_btrfs.join("apps").exists());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn seed_from_live_lazy_root_fatal_enospc_cleanup_and_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let live = root.join("plex");
        let empty_wrap = root.join(".plex.restore-empty");
        let enospc_wrap = root.join(".plex.restore-enospc");
        let cancel_wrap = root.join(".plex.restore-cancel");
        let list_dir = root.join("list");
        for d in [&live, &empty_wrap, &enospc_wrap, &cancel_wrap, &list_dir] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(live.join("boom.bin"), b"payload").unwrap();
        let boom_meta = fs::metadata(live.join("boom.bin")).unwrap();
        let state = root.join("btrfs-state");
        fs::write(
            &state,
            format!(
                "root {}\nfail_reflink {}:{} ENOSPC\n",
                root.display(),
                boom_meta.dev(),
                boom_meta.ino()
            ),
        )
        .unwrap();

        // Empty seed list must never create `<wrap>/apps/plex`.
        let empty_list_dir = root.join("empty-list");
        fs::create_dir(&empty_list_dir).unwrap();
        write_seed_file_list(&empty_list_dir, &[dir_node(b"")], &[]).unwrap();
        let interrupted = AtomicBool::new(false);
        let empty_outcome = holo_sys::btrfs::with_test_state(&state, || {
            seed_from_live(
                &SeedRequest {
                    live_root: &live,
                    wrap_dir: &empty_wrap,
                    app_name: "plex",
                    list_path: &empty_list_dir.join(SEED_LIST_FILE),
                    nocow_dirs: &[],
                },
                &interrupted,
                |_, _| {},
            )
            .unwrap()
        });
        assert_eq!(empty_outcome, SeedOutcome::default());
        assert!(!empty_wrap.join("apps").exists());

        // Fatal ENOSPC removes the empty destination file and returns Err.
        write_seed_file_list(&list_dir, &[dir_node(b""), file_node(b"boom.bin", 7)], &[]).unwrap();
        let list_path = list_dir.join(SEED_LIST_FILE);
        let err = holo_sys::btrfs::with_test_state(&state, || {
            seed_from_live(
                &SeedRequest {
                    live_root: &live,
                    wrap_dir: &enospc_wrap,
                    app_name: "plex",
                    list_path: &list_path,
                    nocow_dirs: &[],
                },
                &interrupted,
                |_, _| {},
            )
        })
        .unwrap_err();
        assert!(
            err.to_string().contains("reflink"),
            "unexpected error: {err:#}"
        );
        assert!(
            fs::symlink_metadata(enospc_wrap.join("apps/plex/boom.bin")).is_err(),
            "incomplete destination file must be removed on clone error"
        );

        // Early cancellation stops immediately without creating stage dirs.
        let cancelled = AtomicBool::new(true);
        let cancel_outcome = holo_sys::btrfs::with_test_state(&state, || {
            seed_from_live(
                &SeedRequest {
                    live_root: &live,
                    wrap_dir: &cancel_wrap,
                    app_name: "plex",
                    list_path: &list_path,
                    nocow_dirs: &[],
                },
                &cancelled,
                |_, _| {},
            )
            .unwrap()
        });
        assert!(cancel_outcome.interrupted);
        assert_eq!(cancel_outcome.seeded_files, 0);
        assert!(!cancel_wrap.join("apps").exists());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn seed_from_live_screens_special_files_with_statat_without_opening_fifo() {
        use rustix::fs::inotify::{self, CreateFlags, WatchFlags};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let live = root.join("plex");
        let wrap = root.join(".plex.restore-fifo");
        let list_dir = root.join("list");
        for d in [&live, &wrap, &list_dir] {
            fs::create_dir_all(d).unwrap();
        }
        let fifo = live.join("live.fifo");
        at::mkfifoat(CWD, &fifo, Mode::RWXU).unwrap();
        let state = root.join("btrfs-state");
        fs::write(&state, format!("root {}\n", root.display())).unwrap();
        write_seed_file_list(
            &list_dir,
            &[dir_node(b""), file_node(b"live.fifo", 128)],
            &[],
        )
        .unwrap();

        let watch_fd = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
        inotify::add_watch(&watch_fd, &fifo, WatchFlags::OPEN).unwrap();
        let interrupted = AtomicBool::new(false);
        let outcome = holo_sys::btrfs::with_test_state(&state, || {
            seed_from_live(
                &SeedRequest {
                    live_root: &live,
                    wrap_dir: &wrap,
                    app_name: "plex",
                    list_path: &list_dir.join(SEED_LIST_FILE),
                    nocow_dirs: &[],
                },
                &interrupted,
                |_, _| {},
            )
            .unwrap()
        });
        assert_eq!(outcome.seeded_files, 0);
        assert_eq!(outcome.skipped_files, 1);

        let mut buf = [0_u8; 256];
        let before = rustix::io::read(&watch_fd, &mut buf);
        assert_eq!(
            before.unwrap_err(),
            Errno::AGAIN,
            "FIFO must be screened by statat without calling openat"
        );

        // Positive control: opening the FIFO directly does trigger IN_OPEN.
        let _opened = at::openat(CWD, &fifo, LIVE_FILE_FLAGS, Mode::empty()).unwrap();
        let after = rustix::io::read(&watch_fd, &mut buf).unwrap();
        assert!(after > 0, "expected IN_OPEN on direct FIFO open");
    }

    #[test]
    fn split_relative_components_rejects_unsafe_paths() {
        for bad in [
            b"".as_slice(),
            b"/abs",
            b"dir/",
            b".",
            b"..",
            b"a/../b",
            b"a/./b",
            b"a//b",
        ] {
            assert_eq!(split_relative_components(bad), None, "{bad:?}");
        }
        assert_eq!(
            split_relative_components(b"a/b/c.bin"),
            Some((vec![b"a".as_slice(), b"b".as_slice()], b"c.bin".as_slice()))
        );
    }

    #[test]
    fn resource_exhaustion_and_fatal_clone_errnos_are_classified() {
        for e in [Errno::NOMEM, Errno::MFILE, Errno::NFILE] {
            let io_err = io::Error::from_raw_os_error(e.raw_os_error());
            assert!(
                is_resource_exhaustion_errno(e)
                    && is_resource_exhaustion_io(&io_err)
                    && is_fatal_clone_error(&io_err)
            );
        }
        assert!(!is_resource_exhaustion_errno(Errno::NOENT));
        assert!(!is_resource_exhaustion_io(&io::Error::from_raw_os_error(
            Errno::NOENT.raw_os_error()
        )));
        assert!(!is_resource_exhaustion_io(&io::Error::other("custom")));
        for fatal in [Errno::NOSPC, Errno::DQUOT, Errno::ROFS] {
            assert!(is_fatal_clone_error(&io::Error::from_raw_os_error(
                fatal.raw_os_error()
            )));
        }
        assert!(!is_fatal_clone_error(&io::Error::from_raw_os_error(
            Errno::IO.raw_os_error()
        )));
        assert_skip_unless_resource_helpers();
    }

    fn assert_skip_unless_resource_helpers() {
        assert_eq!(
            skip_unless_resource_errno(Ok(7_u8), || "unused".to_owned()).unwrap(),
            Some(7)
        );
        assert_eq!(
            skip_unless_resource_errno::<u8>(Err(Errno::NOENT), || "unused".to_owned()).unwrap(),
            None
        );
        assert!(
            skip_unless_resource_errno::<u8>(Err(Errno::NOMEM), || "oom".to_owned())
                .unwrap_err()
                .to_string()
                .contains("oom")
        );
        assert_eq!(
            skip_unless_resource_io(Ok(true), "unused").unwrap(),
            Some(true)
        );
        assert_eq!(
            skip_unless_resource_io::<bool>(
                Err(io::Error::from_raw_os_error(Errno::IO.raw_os_error())),
                "unused"
            )
            .unwrap(),
            None
        );
        assert!(
            skip_unless_resource_io::<bool>(
                Err(io::Error::from_raw_os_error(Errno::MFILE.raw_os_error())),
                "fd-limit"
            )
            .unwrap_err()
            .to_string()
            .contains("fd-limit")
        );
    }

    #[test]
    fn miss_clone_errnos_match_recoverable_errors_only() {
        for raw in [EUCLEAN_RAW, Errno::IO.raw_os_error()] {
            assert!(is_miss_clone_error(&io::Error::from_raw_os_error(raw)));
        }
        assert!(!is_miss_clone_error(&io::Error::from_raw_os_error(
            Errno::PIPE.raw_os_error()
        )));
    }

    #[test]
    fn handle_clone_error_and_common_prefix_len_behave_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let dir_fd = at::openat(CWD, dir.path(), DIR_OPEN_FLAGS, Mode::empty()).unwrap();
        fs::write(dir.path().join("miss"), b"").unwrap();
        let mut skipped = 0u64;
        handle_clone_error(
            dir_fd.as_fd(),
            OsStr::new("miss"),
            io::Error::from_raw_os_error(Errno::IO.raw_os_error()),
            &mut skipped,
        )
        .unwrap();
        assert_eq!(skipped, 1);
        assert!(!dir.path().join("miss").exists());

        fs::write(dir.path().join("pipe"), b"").unwrap();
        assert!(
            handle_clone_error(
                dir_fd.as_fd(),
                OsStr::new("pipe"),
                io::Error::from_raw_os_error(Errno::PIPE.raw_os_error()),
                &mut skipped,
            )
            .is_err()
        );
        assert!(!dir.path().join("pipe").exists());

        let fd_a = at::openat(CWD, dir.path(), DIR_OPEN_FLAGS, Mode::empty()).unwrap();
        let fd_b = at::openat(CWD, dir.path(), DIR_OPEN_FLAGS, Mode::empty()).unwrap();
        let chain = vec![(b"a".to_vec(), fd_a), (b"b".to_vec(), fd_b)];
        assert_eq!(common_prefix_len(&chain, &[b"a", b"b", b"c"]), 2);
        assert_eq!(common_prefix_len(&chain, &[b"a", b"x"]), 1);
        assert_eq!(common_prefix_len(&chain, &[b"z"]), 0);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn seed_ctx_tracks_skips_duplicates_and_throttled_progress() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let live = root.join("plex");
        let wrap = root.join(".plex.restore-prog");
        fs::create_dir_all(live.join("db")).unwrap();
        fs::create_dir_all(&wrap).unwrap();
        fs::write(live.join("one.bin"), b"1111").unwrap();
        fs::write(live.join("zero.bin"), b"").unwrap();
        fs::write(live.join("db/x"), b"nocow-skip").unwrap();

        let state = root.join("btrfs-state");
        fs::write(&state, format!("root {}\n", root.display())).unwrap();

        // Direct checks on `live_entry_is_nonempty_regular`, `verify_open_live_file`,
        // and cross-mount detection in `same_mount_live`.
        let live_fd = at::openat(CWD, &live, DIR_OPEN_FLAGS, Mode::empty()).unwrap();
        let proc_fd = at::openat(CWD, "/proc", DIR_OPEN_FLAGS, Mode::empty()).unwrap();
        assert!(live_entry_is_nonempty_regular(live_fd.as_fd(), OsStr::new("one.bin")).unwrap());
        assert!(!live_entry_is_nonempty_regular(live_fd.as_fd(), OsStr::new("zero.bin")).unwrap());
        let zero_fd =
            at::openat(live_fd.as_fd(), "zero.bin", LIVE_FILE_FLAGS, Mode::empty()).unwrap();
        holo_sys::btrfs::with_test_state(&state, || {
            assert!(
                verify_open_live_file(live_fd.as_fd(), zero_fd)
                    .unwrap()
                    .is_none()
            );
            assert!(same_mount_live(live_fd.as_fd(), live_fd.as_fd()).unwrap());
            assert!(!same_mount_live(live_fd.as_fd(), proc_fd.as_fd()).unwrap());
        });

        // Raw list with empty record, nocow record, bad `..` path, valid file, and duplicate entry.
        let list_path = root.join("raw-list");
        fs::write(&list_path, b"\0db/x\0../esc\0one.bin\0one.bin\0").unwrap();
        let nocow = vec![PathBuf::from("db")];
        let interrupted = AtomicBool::new(false);
        let mut reports = Vec::new();
        let past = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let outcome = holo_sys::btrfs::with_test_state(&state, || {
            let (live_root_fd, wrap_fd) = open_same_btrfs_roots(&live, &wrap).unwrap().unwrap();
            let mut ctx = SeedCtx {
                live: LiveDirCache::new(live_root_fd),
                stage: StageDirCache::new(wrap_fd, OsString::from("plex")),
                nocow_dirs: &nocow,
                interrupted: &interrupted,
                outcome: SeedOutcome::default(),
                last_progress: past,
                last_reported_files: 0,
                on_progress: |bytes, files| reports.push((bytes, files)),
            };
            ctx.run(BufReader::new(File::open(&list_path).unwrap()))
                .unwrap();
            // Calling again with no new seeded files must not emit a duplicate report.
            ctx.last_progress = past;
            ctx.maybe_report_progress();
            ctx.outcome
        });
        assert_eq!(outcome.seeded_files, 1);
        assert_eq!(outcome.seeded_bytes, 4);
        assert_eq!(outcome.skipped_files, 4);
        assert_eq!(reports, [(4, 1)]);
        assert!(!wrap.join("apps/plex/db/x").exists());

        // Empty list with zero seeded files must emit ZERO progress calls.
        let empty_list = root.join("empty-list");
        fs::write(&empty_list, b"").unwrap();
        let mut empty_reports = 0usize;
        holo_sys::btrfs::with_test_state(&state, || {
            seed_from_live(
                &SeedRequest {
                    live_root: &live,
                    wrap_dir: &wrap,
                    app_name: "plex",
                    list_path: &empty_list,
                    nocow_dirs: &[],
                },
                &interrupted,
                |_, _| empty_reports += 1,
            )
            .unwrap();
        });
        assert_eq!(empty_reports, 0);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn seed_ctx_marks_interrupted_when_cancelled_during_final_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let live = root.join("plex");
        let wrap = root.join(".plex.restore-last-cancel");
        fs::create_dir_all(&live).unwrap();
        fs::create_dir_all(&wrap).unwrap();
        fs::write(live.join("only.bin"), b"1234").unwrap();

        let state = root.join("btrfs-state");
        fs::write(&state, format!("root {}\n", root.display())).unwrap();
        let list_path = root.join("single-list");
        fs::write(&list_path, b"only.bin\0").unwrap();

        let interrupted = AtomicBool::new(false);
        let past = Instant::now()
            .checked_sub(Duration::from_secs(1))
            .unwrap_or_else(Instant::now);
        let outcome = holo_sys::btrfs::with_test_state(&state, || {
            let (live_root_fd, wrap_fd) = open_same_btrfs_roots(&live, &wrap).unwrap().unwrap();
            let mut ctx = SeedCtx {
                live: LiveDirCache::new(live_root_fd),
                stage: StageDirCache::new(wrap_fd, OsString::from("plex")),
                nocow_dirs: &[],
                interrupted: &interrupted,
                outcome: SeedOutcome::default(),
                last_progress: past,
                last_reported_files: 0,
                on_progress: |_, _| interrupted.store(true, Ordering::Release),
            };
            ctx.run(BufReader::new(File::open(&list_path).unwrap()))
                .unwrap();
            ctx.outcome
        });
        assert_eq!(outcome.seeded_files, 1);
        assert!(outcome.interrupted);
    }
}

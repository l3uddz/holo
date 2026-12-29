//! Debug-only btrfs `nodatacow` state file seam (`HOLO_TEST_BTRFS_NOCOW`).
//!
//! Allows tests on ext4/tmpfs CI runners to exercise btrfs detection,
//! two-ioctl `COMPR`/`NOCOMP` clearing, `FS_NOCOW_FL` inheritance,
//! immutable/append-only detection, subvolume detection, and injected ioctl
//! errors across parent/helper process boundaries.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd as _, BorrowedFd};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use rustix::fs::{IFlags, fstat, ftruncate};
use rustix::io::{Errno, pread, pwrite};

use crate::btrfs::{FS_NOCOMP_FL, same_mount_fd};
use crate::fs::{AtomicWrite, replace};

/// Environment variable pointing to the debug-only simulated btrfs state file.
pub(super) const ENV: &str = "HOLO_TEST_BTRFS_NOCOW";

#[derive(Default)]
struct State {
    roots: Vec<PathBuf>,
    non_btrfs: Vec<PathBuf>,
    nocow: BTreeSet<(u64, u64)>,
    compr: BTreeSet<(u64, u64)>,
    nocomp: BTreeSet<(u64, u64)>,
    immut: BTreeSet<(u64, u64)>,
    append: BTreeSet<(u64, u64)>,
    subvol: BTreeSet<(u64, u64)>,
    fail_get: BTreeMap<(u64, u64), i32>,
    fail_set: BTreeMap<(u64, u64), i32>,
    fail_nocow: BTreeMap<(u64, u64), i32>,
    fail_reflink: BTreeMap<(u64, u64), i32>,
}

#[cfg(any(test, feature = "test-hooks"))]
std::thread_local! {
    static TEST_STATE: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

fn state_path() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-hooks"))]
    if let Some(path) = TEST_STATE.with(|slot| slot.borrow().clone()) {
        return Some(path);
    }
    std::env::var_os(ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(any(test, feature = "test-hooks"))]
pub(super) fn with_state<T>(path: &Path, f: impl FnOnce() -> T) -> T {
    struct Reset(Option<PathBuf>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_STATE.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let prev = TEST_STATE.with(|slot| slot.borrow_mut().replace(path.to_path_buf()));
    let _reset = Reset(prev);
    f()
}

pub(super) fn active() -> bool {
    state_path().is_some()
}

fn read_state(path: &Path) -> io::Result<State> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(State::default()),
        Err(err) => return Err(err),
    };
    let mut state = State::default();
    for line in text.lines() {
        parse_line(line.trim(), &mut state);
    }
    Ok(state)
}

fn parse_line(line: &str, state: &mut State) {
    let Some((kind, rest)) = line.split_once(' ') else {
        return;
    };
    match kind {
        "root" => state
            .roots
            .push(fs::canonicalize(rest).unwrap_or_else(|_| PathBuf::from(rest))),
        "nonbtrfs" => state
            .non_btrfs
            .push(fs::canonicalize(rest).unwrap_or_else(|_| PathBuf::from(rest))),
        "nocow" => insert_inode(&mut state.nocow, rest),
        "compr" => insert_inode(&mut state.compr, rest),
        "nocomp" => insert_inode(&mut state.nocomp, rest),
        "immut" => insert_inode(&mut state.immut, rest),
        "append" => insert_inode(&mut state.append, rest),
        "subvol" => insert_inode(&mut state.subvol, rest),
        "fail_get" => parse_fail_set(&mut state.fail_get, rest),
        "fail_set" => parse_fail_set(&mut state.fail_set, rest),
        "fail_nocow" => parse_fail_set(&mut state.fail_nocow, rest),
        "fail_reflink" => parse_fail_set(&mut state.fail_reflink, rest),
        _ => {}
    }
}

fn insert_inode(set: &mut BTreeSet<(u64, u64)>, text: &str) {
    if let Some(inode) = parse_inode(text) {
        set.insert(inode);
    }
}

fn parse_fail_set(map: &mut BTreeMap<(u64, u64), i32>, text: &str) {
    let Some((inode, code)) = text.split_once(' ') else {
        return;
    };
    if let (Some(inode), Some(errno)) = (parse_inode(inode), parse_errno(code)) {
        map.insert(inode, errno);
    }
}

fn parse_inode(text: &str) -> Option<(u64, u64)> {
    let (dev, ino) = text.split_once(':')?;
    Some((dev.parse().ok()?, ino.parse().ok()?))
}

fn parse_errno(code: &str) -> Option<i32> {
    match code {
        "EPERM" => Some(Errno::PERM.raw_os_error()),
        "EACCES" => Some(Errno::ACCESS.raw_os_error()),
        "EINVAL" => Some(Errno::INVAL.raw_os_error()),
        "EROFS" => Some(Errno::ROFS.raw_os_error()),
        "ENOSPC" => Some(Errno::NOSPC.raw_os_error()),
        "EDQUOT" => Some(Errno::DQUOT.raw_os_error()),
        "EIO" => Some(Errno::IO.raw_os_error()),
        "EUCLEAN" => Some(117),
        "EXDEV" => Some(Errno::XDEV.raw_os_error()),
        "ENXIO" => Some(Errno::NXIO.raw_os_error()),
        "EWOULDBLOCK" | "EAGAIN" => Some(Errno::AGAIN.raw_os_error()),
        "ENOTSUP" | "EOPNOTSUPP" => Some(Errno::NOTSUP.raw_os_error()),
        other => other.parse().ok(),
    }
}

fn write_state(path: &Path, state: &State) -> io::Result<()> {
    let mut out = String::new();
    for root in &state.roots {
        let _ = writeln!(out, "root {}", root.display());
    }
    for non in &state.non_btrfs {
        let _ = writeln!(out, "nonbtrfs {}", non.display());
    }
    write_inodes(&mut out, "nocow", &state.nocow);
    write_inodes(&mut out, "compr", &state.compr);
    write_inodes(&mut out, "nocomp", &state.nocomp);
    write_inodes(&mut out, "immut", &state.immut);
    write_inodes(&mut out, "append", &state.append);
    write_inodes(&mut out, "subvol", &state.subvol);
    for ((dev, ino), errno) in &state.fail_get {
        let _ = writeln!(out, "fail_get {dev}:{ino} {errno}");
    }
    for ((dev, ino), errno) in &state.fail_set {
        let _ = writeln!(out, "fail_set {dev}:{ino} {errno}");
    }
    for ((dev, ino), errno) in &state.fail_nocow {
        let _ = writeln!(out, "fail_nocow {dev}:{ino} {errno}");
    }
    for ((dev, ino), errno) in &state.fail_reflink {
        let _ = writeln!(out, "fail_reflink {dev}:{ino} {errno}");
    }
    replace(path, out.as_bytes(), AtomicWrite::ephemeral()).map_err(io::Error::other)
}

fn write_inodes(out: &mut String, kind: &str, set: &BTreeSet<(u64, u64)>) {
    for (dev, ino) in set {
        let _ = writeln!(out, "{kind} {dev}:{ino}");
    }
}

fn fd_inode(fd: BorrowedFd<'_>) -> io::Result<(u64, u64)> {
    let stat = fstat(fd).map_err(io::Error::from)?;
    Ok((stat.st_dev, stat.st_ino))
}

fn path_is_btrfs(state: &State, path: &Path) -> bool {
    let check = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let non_depth = deepest_match(&state.non_btrfs, &check);
    let root_depth = if state.roots.is_empty() {
        Some(0)
    } else {
        deepest_match(&state.roots, &check)
    };
    match (root_depth, non_depth) {
        (Some(root), Some(non)) => root > non,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

pub(super) fn is_btrfs(path: &Path) -> Option<io::Result<bool>> {
    let file = state_path()?;
    let state = match read_state(&file) {
        Ok(state) => state,
        Err(err) => return Some(Err(err)),
    };
    Some(Ok(path_is_btrfs(&state, path)))
}

fn fd_is_btrfs(state: &State, fd: BorrowedFd<'_>) -> bool {
    let link = format!("/proc/self/fd/{}", fd.as_raw_fd());
    fs::read_link(link).is_ok_and(|path| path_is_btrfs(state, &path))
}

/// Simulates btrfs `FICLONE` in debug tests on non-btrfs filesystems by
/// verifying simulated btrfs roots and copying bytes via `pread`/`pwrite`
/// without advancing either descriptor's file offset.
pub(super) fn reflink_file(src: BorrowedFd<'_>, dst: BorrowedFd<'_>) -> Option<io::Result<()>> {
    let file = state_path()?;
    Some(reflink_file_inner(&file, src, dst))
}

fn reflink_file_inner(file: &Path, src: BorrowedFd<'_>, dst: BorrowedFd<'_>) -> io::Result<()> {
    let state = read_state(file)?;
    if !fd_is_btrfs(&state, src) || !fd_is_btrfs(&state, dst) {
        return Err(io::Error::from(Errno::NOTSUP));
    }
    if !same_mount_fd(src, dst)? {
        return Err(io::Error::from(Errno::XDEV));
    }
    let src_ino = fd_inode(src)?;
    let dst_ino = fd_inode(dst)?;
    if let Some(&errno) = state
        .fail_reflink
        .get(&src_ino)
        .or_else(|| state.fail_reflink.get(&dst_ino))
    {
        return Err(io::Error::from_raw_os_error(errno));
    }
    copy_fd_contents(src, dst)
}

fn copy_fd_contents(src: BorrowedFd<'_>, dst: BorrowedFd<'_>) -> io::Result<()> {
    let stat = fstat(src).map_err(io::Error::from)?;
    let len = u64::try_from(stat.st_size).unwrap_or(0);
    ftruncate(dst, 0).map_err(io::Error::from)?;
    let mut buf = vec![0_u8; 64 * 1024];
    let mut offset = 0_u64;
    while offset < len {
        let n = pread(src, &mut buf, offset).map_err(io::Error::from)?;
        if n == 0 {
            break;
        }
        write_all_at(dst, &buf[..n], offset)?;
        offset = offset.saturating_add(n as u64);
    }
    ftruncate(dst, offset).map_err(io::Error::from)?;
    Ok(())
}

fn write_all_at(dst: BorrowedFd<'_>, mut data: &[u8], mut offset: u64) -> io::Result<()> {
    while !data.is_empty() {
        let written = pwrite(dst, data, offset).map_err(io::Error::from)?;
        if written == 0 {
            return Err(io::Error::from(io::ErrorKind::WriteZero));
        }
        data = &data[written..];
        offset = offset.saturating_add(written as u64);
    }
    Ok(())
}

fn deepest_match(prefixes: &[PathBuf], path: &Path) -> Option<usize> {
    prefixes
        .iter()
        .filter(|prefix| path.starts_with(prefix))
        .map(|prefix| prefix.components().count())
        .max()
}

pub(super) fn is_subvolume(meta: &fs::Metadata) -> Option<io::Result<bool>> {
    let file = state_path()?;
    let state = match read_state(&file) {
        Ok(state) => state,
        Err(err) => return Some(Err(err)),
    };
    Some(Ok(state.subvol.contains(&(meta.dev(), meta.ino()))))
}

pub(super) fn get_flags(fd: BorrowedFd<'_>) -> Option<io::Result<IFlags>> {
    let file = state_path()?;
    let inode = match fd_inode(fd) {
        Ok(inode) => inode,
        Err(err) => return Some(Err(err)),
    };
    let state = match read_state(&file) {
        Ok(state) => state,
        Err(err) => return Some(Err(err)),
    };
    if let Some(&errno) = state.fail_get.get(&inode) {
        return Some(Err(io::Error::from_raw_os_error(errno)));
    }
    let mut flags = IFlags::empty();
    if state.nocow.contains(&inode) {
        flags |= IFlags::NOCOW;
    }
    if state.compr.contains(&inode) {
        flags |= IFlags::COMPRESSED;
    }
    if state.nocomp.contains(&inode) {
        flags |= IFlags::from_bits_retain(FS_NOCOMP_FL);
    }
    if state.immut.contains(&inode) {
        flags |= IFlags::IMMUTABLE;
    }
    if state.append.contains(&inode) {
        flags |= IFlags::APPEND;
    }
    Some(Ok(flags))
}

/// Mirrors Linux `fs/btrfs/ioctl.c` (`check_fsflags`): setting `FS_NOCOW_FL`
/// while `old_flags` still holds `FS_COMPR_FL` or `FS_NOCOMP_FL` fails with
/// `EINVAL` in a single call.
pub(super) fn set_flags(fd: BorrowedFd<'_>, flags: IFlags) -> Option<io::Result<()>> {
    let file = state_path()?;
    Some(set_flags_inner(&file, fd, flags))
}

fn set_flags_inner(file: &Path, fd: BorrowedFd<'_>, flags: IFlags) -> io::Result<()> {
    let inode = fd_inode(fd)?;
    let mut state = read_state(file)?;
    if let Some(&errno) = state.fail_set.get(&inode) {
        return Err(io::Error::from_raw_os_error(errno));
    }
    if flags.contains(IFlags::NOCOW)
        && let Some(&errno) = state.fail_nocow.get(&inode)
    {
        return Err(io::Error::from_raw_os_error(errno));
    }
    let old_has_compr = state.compr.contains(&inode) || state.nocomp.contains(&inode);
    if flags.contains(IFlags::NOCOW) && old_has_compr {
        return Err(io::Error::from(Errno::INVAL));
    }
    update_flag(&mut state.nocow, inode, flags.contains(IFlags::NOCOW));
    update_flag(&mut state.compr, inode, flags.contains(IFlags::COMPRESSED));
    update_flag(
        &mut state.nocomp,
        inode,
        flags.contains(IFlags::from_bits_retain(FS_NOCOMP_FL)),
    );
    write_state(file, &state)
}

fn update_flag(set: &mut BTreeSet<(u64, u64)>, inode: (u64, u64), present: bool) {
    if present {
        set.insert(inode);
    } else {
        set.remove(&inode);
    }
}

/// Simulates btrfs `+C` inheritance in debug tests when a file or subdirectory
/// is created inside a `+C` directory.
pub(super) fn inherit_nocow(parent: BorrowedFd<'_>, child: BorrowedFd<'_>) -> io::Result<()> {
    let Some(file) = state_path() else {
        return Ok(());
    };
    let parent_ino = fd_inode(parent)?;
    let child_ino = fd_inode(child)?;
    let mut state = read_state(&file)?;
    if state.nocow.contains(&parent_ino) && state.nocow.insert(child_ino) {
        write_state(&file, &state)?;
    }
    Ok(())
}

/// Simulates btrfs `+C` inheritance from a parent path onto a newly created
/// child path in debug tests.
pub(super) fn inherit_nocow_path(parent: &Path, child: &Path) -> io::Result<()> {
    if !active() {
        return Ok(());
    }
    let parent_meta = fs::symlink_metadata(parent)?;
    let child_meta = fs::symlink_metadata(child)?;
    let Some(file) = state_path() else {
        return Ok(());
    };
    let mut state = read_state(&file)?;
    if state
        .nocow
        .contains(&(parent_meta.dev(), parent_meta.ino()))
        && state.nocow.insert((child_meta.dev(), child_meta.ino()))
    {
        write_state(&file, &state)?;
    }
    Ok(())
}

/// Records `path` as having `nocow` in the active debug state file (for unit
/// tests).
#[cfg(test)]
pub(super) fn mark_test_flag(state_file: &Path, kind: &str, path: &Path) {
    let meta = fs::File::open(path).unwrap().metadata().unwrap();
    let mut state = read_state(state_file).unwrap();
    let inode = (meta.dev(), meta.ino());
    match kind {
        "nocow" => {
            state.nocow.insert(inode);
        }
        "compr" => {
            state.compr.insert(inode);
        }
        "nocomp" => {
            state.nocomp.insert(inode);
        }
        "immut" => {
            state.immut.insert(inode);
        }
        "append" => {
            state.append.insert(inode);
        }
        "subvol" => {
            state.subvol.insert(inode);
        }
        "fail_get_eperm" => {
            state.fail_get.insert(inode, Errno::PERM.raw_os_error());
        }
        "fail_get_eio" => {
            state.fail_get.insert(inode, Errno::IO.raw_os_error());
        }
        "fail_eperm" => {
            state.fail_set.insert(inode, Errno::PERM.raw_os_error());
        }
        "fail_eio" => {
            state.fail_set.insert(inode, Errno::IO.raw_os_error());
        }
        "fail_nocow_eperm" => {
            state.fail_nocow.insert(inode, Errno::PERM.raw_os_error());
        }
        other => panic!("unknown flag {other}"),
    }
    write_state(state_file, &state).unwrap();
}

#[cfg(test)]
pub(super) fn mark_reflink_error(state_file: &Path, path: &Path, errno_name: &str) {
    let meta = fs::File::open(path).unwrap().metadata().unwrap();
    let mut state = read_state(state_file).unwrap();
    let errno = parse_errno(errno_name).unwrap();
    state.fail_reflink.insert((meta.dev(), meta.ino()), errno);
    write_state(state_file, &state).unwrap();
}

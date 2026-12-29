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

const WALK_DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

const ENTRY_DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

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
        let child = match at::openat(dir, &name, WALK_DIR_FLAGS, Mode::empty()) {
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
    let stream = at::openat(dir, ".", ENTRY_DIR_FLAGS, Mode::empty()).map_err(io::Error::from)?;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(debug_assertions)]
    use std::os::unix::fs::symlink;

    #[test]
    fn is_already_nocow_enforces_every_condition() {
        let base = ScanReport {
            status: ScanStatus::Ok,
            on_btrfs: true,
            dev: 1,
            boundary: Boundary::None,
            leftover_stages: Vec::new(),
            dirs_missing_nocow: 0,
            cow_files: 0,
            cow_bytes: 0,
            total_files: 1,
            total_bytes: 10,
            immutable_or_append: 0,
            special_files: 0,
            unreadable: 0,
            free_bytes: Some(100),
        };
        assert!(base.is_already_nocow());

        for (on_btrfs, dirs, cow, unread) in [
            (false, 0, 0, 0),
            (true, 1, 0, 0),
            (true, 0, 1, 0),
            (true, 0, 0, 1),
        ] {
            let report = ScanReport {
                on_btrfs,
                dirs_missing_nocow: dirs,
                cow_files: cow,
                unreadable: unread,
                ..base.clone()
            };
            assert!(
                !report.is_already_nocow(),
                "{on_btrfs},{dirs},{cow},{unread}"
            );
        }
    }

    #[test]
    fn find_leftover_stages_matches_exact_prefix_and_sorts() {
        let dir = crate::test_support::clean_tempdir();
        let parent = dir.path();
        let target = parent.join("db");
        fs::create_dir(&target).unwrap();
        for name in [
            ".db.nocow-stage-2",
            ".db.nocow-stage-1",
            ".other.nocow-stage-1",
            "db.nocow-stage-1",
        ] {
            fs::create_dir(parent.join(name)).unwrap();
        }
        assert_eq!(
            find_leftover_stages(parent, &target).unwrap(),
            [".db.nocow-stage-1", ".db.nocow-stage-2"]
        );

        let raw_target = parent.join(OsStr::from_bytes(b"raw-\xff"));
        fs::create_dir(parent.join(OsStr::from_bytes(b".raw-\xff.nocow-stage-x"))).unwrap();
        assert_eq!(find_leftover_stages(parent, &raw_target).unwrap().len(), 1);
        assert_eq!(
            find_leftover_stages(parent, Path::new("/")).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn free_space_fd_reads_real_filesystem_space_and_detects_mismatched_dev() {
        const PROBE_ENV: &str = "HOLO_TEST_SCAN_FREE_SPACE_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let dir = crate::test_support::clean_tempdir();
            let root = dir.path().canonicalize().unwrap();
            fs::create_dir(root.join("sub")).unwrap();
            fs::write(root.join("plain"), b"x").unwrap();
            let fd = at::openat(at::CWD, &root, WALK_DIR_FLAGS, Mode::empty()).unwrap();
            assert!(free_space_fd(fd.as_fd(), &root).unwrap() > 1);
            let st = fstat(&fd).unwrap();
            assert_eq!(
                detect_nested_boundaries(fd.as_fd(), &root, st.st_dev).unwrap(),
                (false, false)
            );
            assert_eq!(
                detect_nested_boundaries(fd.as_fd(), &root, st.st_dev.wrapping_add(1)).unwrap(),
                (true, false)
            );
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "nocow::scan::tests::free_space_fd_reads_real_filesystem_space_and_detects_mismatched_dev",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(debug_assertions)]
    fn run_isolated_scan_probe(test_name: &str, probe_env: &str) {
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(&exe)
            .args(["--exact", test_name, "--nocapture", "--test-threads=1"])
            .env_clear()
            .env(probe_env, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn scan_target_handles_statuses_non_btrfs_and_boundaries() {
        const PROBE_ENV: &str = "HOLO_TEST_SCAN_BOUNDARIES_PROBE";
        if !crate::test_support::is_probe_child(PROBE_ENV) {
            run_isolated_scan_probe(
                "nocow::scan::tests::scan_target_handles_statuses_non_btrfs_and_boundaries",
                PROBE_ENV,
            );
            return;
        }
        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let btrfs_dir = root.join("btrfs");
        let ext4_dir = root.join("ext4");
        let db = btrfs_dir.join("db");
        let nested_subvol = db.join("inner");
        let root_subvol = btrfs_dir.join("subvol-root");
        let file = btrfs_dir.join("regular");
        let link = btrfs_dir.join("link");
        fs::create_dir_all(&nested_subvol).unwrap();
        fs::create_dir_all(&root_subvol).unwrap();
        fs::create_dir_all(&ext4_dir).unwrap();
        fs::create_dir(btrfs_dir.join(".db.nocow-stage-old")).unwrap();
        fs::write(db.join("data.bin"), b"hello").unwrap();
        fs::write(&file, b"f").unwrap();
        symlink(&db, &link).unwrap();

        let state = root.join("btrfs-state");
        let sub_meta = fs::symlink_metadata(&root_subvol).unwrap();
        let nested_meta = fs::symlink_metadata(&nested_subvol).unwrap();
        fs::write(
            &state,
            format!(
                "root {}\nnonbtrfs {}\nsubvol {}:{}\nsubvol {}:{}\n",
                root.display(),
                ext4_dir.display(),
                sub_meta.dev(),
                sub_meta.ino(),
                nested_meta.dev(),
                nested_meta.ino(),
            ),
        )
        .unwrap();

        holo_sys::btrfs::with_test_state(&state, || {
            assert_scan_statuses(&btrfs_dir, &ext4_dir, &link, &file);
            assert_scan_boundaries(&btrfs_dir, &root_subvol, &db);
        });
    }

    #[cfg(debug_assertions)]
    fn assert_scan_statuses(btrfs_dir: &Path, ext4_dir: &Path, link: &Path, file: &Path) {
        let missing_btrfs = scan_target(btrfs_dir, &btrfs_dir.join("absent")).unwrap();
        assert_eq!(missing_btrfs.status, ScanStatus::Missing);
        assert!(missing_btrfs.on_btrfs);

        let missing_ext4 = scan_target(ext4_dir, &ext4_dir.join("absent")).unwrap();
        assert_eq!(missing_ext4.status, ScanStatus::Missing);
        assert!(!missing_ext4.on_btrfs);

        assert_eq!(
            scan_target(btrfs_dir, link).unwrap().status,
            ScanStatus::Symlink
        );
        assert_eq!(
            scan_target(btrfs_dir, file).unwrap().status,
            ScanStatus::NotDir
        );

        let non_btrfs = scan_target(ext4_dir, ext4_dir).unwrap();
        assert_eq!(non_btrfs.status, ScanStatus::Ok);
        assert!(!non_btrfs.on_btrfs && non_btrfs.free_bytes.is_none());
    }

    #[cfg(debug_assertions)]
    fn assert_scan_boundaries(btrfs_dir: &Path, root_subvol: &Path, db: &Path) {
        let target_root = scan_target(btrfs_dir, root_subvol).unwrap();
        assert_eq!(target_root.boundary, Boundary::TargetRoot);

        let nested = scan_target(btrfs_dir, db).unwrap();
        assert_eq!(nested.boundary, Boundary::Nested);
        assert_eq!(nested.leftover_stages, [".db.nocow-stage-old"]);
        assert!(nested.on_btrfs && nested.cow_files == 1 && nested.free_bytes.is_some());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn scan_target_reports_clean_boundary_when_no_subvolumes_exist() {
        const PROBE_ENV: &str = "HOLO_TEST_SCAN_CLEAN_PROBE";
        if !crate::test_support::is_probe_child(PROBE_ENV) {
            run_isolated_scan_probe(
                "nocow::scan::tests::scan_target_reports_clean_boundary_when_no_subvolumes_exist",
                PROBE_ENV,
            );
            return;
        }
        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let db = root.join("db");
        fs::create_dir_all(db.join("sub")).unwrap();
        fs::write(db.join("sub/a.bin"), b"1234").unwrap();
        let state = root.join("btrfs-state");
        fs::write(&state, format!("root {}\n", root.display())).unwrap();

        holo_sys::btrfs::with_test_state(&state, || {
            let report = scan_target(&root, &db).unwrap();
            assert_eq!(report.status, ScanStatus::Ok);
            assert_eq!(report.boundary, Boundary::None);
            assert_eq!(report.leftover_stages, Vec::<String>::new());
            assert_eq!((report.total_files, report.total_bytes), (1, 4));
            assert_exec_parent_fallback_and_walk_short_circuit(&root, &db);
        });
    }

    #[cfg(debug_assertions)]
    fn assert_exec_parent_fallback_and_walk_short_circuit(root: &Path, db: &Path) {
        use std::os::unix::fs::PermissionsExt as _;

        let exec_parent = root.join("exec-only");
        let exec_db = exec_parent.join("db");
        fs::create_dir_all(&exec_db).unwrap();
        let exec_meta = fs::symlink_metadata(&exec_db).unwrap();
        let exec_fd = at::openat(rustix::fs::CWD, &exec_db, WALK_DIR_FLAGS, Mode::empty()).unwrap();
        fs::set_permissions(&exec_parent, fs::Permissions::from_mode(0o111)).unwrap();
        let parent_unreadable = fs::File::open(&exec_parent).is_err();
        let fallback_res =
            classify_boundary(exec_fd.as_fd(), &exec_db, &exec_parent, exec_meta.dev());
        fs::set_permissions(&exec_parent, fs::Permissions::from_mode(0o700)).unwrap();
        if rustix::process::geteuid().as_raw() != 0 {
            assert!(parent_unreadable);
        }
        if parent_unreadable {
            assert_eq!(fallback_res.unwrap(), Boundary::None);
        }

        let db_fd = at::openat(rustix::fs::CWD, db, WALK_DIR_FLAGS, Mode::empty()).unwrap();
        let mut nested_mount = false;
        let mut nested_subvol = true;
        walk_boundaries(
            db_fd.as_fd(),
            db,
            u64::MAX,
            &mut nested_mount,
            &mut nested_subvol,
        )
        .unwrap();
        assert!(nested_mount);
    }
}

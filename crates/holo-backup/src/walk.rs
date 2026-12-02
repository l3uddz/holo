use std::collections::HashSet;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read as _};
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

use anyhow::{Context as _, Result, ensure};
use ignore::gitignore::Gitignore;
use ignore::{DirEntry, WalkBuilder, WalkState};
use tracing::warn;

const READ_AHEAD: u64 = 1024 * 1024;
const SLOTS: usize = 64;

pub(crate) struct Entry {
    pub path: PathBuf,
    pub meta: Metadata,
    pub contents: Option<Vec<u8>>,
    pub mounted: bool,
}

pub(crate) fn read(
    source: &Path,
    workers: usize,
    snapshot: bool,
    exclude: &Gitignore,
    consume: impl FnOnce(Receiver<Result<Entry>>) -> Result<()>,
) -> Result<u64> {
    let mounts = mount_points(&read_mountinfo()?);
    std::thread::scope(|scope| {
        let (send, recv) = sync_channel(SLOTS.saturating_sub(workers));
        let thread = scope.spawn(move || walk(source, workers, snapshot, exclude, &mounts, &send));
        consume(recv)?;
        thread
            .join()
            .map_err(|_| anyhow::anyhow!("archive walker failed"))
    })
}

fn walk(
    source: &Path,
    workers: usize,
    snapshot: bool,
    exclude: &Gitignore,
    mounts: &HashSet<PathBuf>,
    send: &SyncSender<Result<Entry>>,
) -> u64 {
    let vanished = AtomicU64::new(0);
    WalkBuilder::new(source)
        .standard_filters(false)
        .threads(workers)
        .build_parallel()
        .run(|| {
            Box::new(|item| match item {
                Ok(entry) => visit(entry, source, snapshot, exclude, mounts, send, &vanished),
                Err(err) if removed_from_walk(&err) => {
                    warn!("entry removed while read: {err}");
                    vanished.fetch_add(1, Ordering::Relaxed);
                    WalkState::Continue
                }
                Err(err) => {
                    let _ = send.send(Err(err.into()));
                    WalkState::Quit
                }
            })
        });
    vanished.into_inner()
}

fn removed_from_walk(err: &ignore::Error) -> bool {
    match err {
        ignore::Error::WithDepth { depth, .. } => {
            *depth != 0
                && err
                    .io_error()
                    .is_some_and(|err| err.kind() == ErrorKind::NotFound)
        }
        ignore::Error::WithPath { err, .. } => removed_from_walk(err),
        _ => false,
    }
}

pub(crate) fn not_found(err: &anyhow::Error) -> bool {
    err.downcast_ref::<io::Error>()
        .is_some_and(|err| err.kind() == ErrorKind::NotFound)
        || err.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOENT)
}

fn visit(
    entry: DirEntry,
    source: &Path,
    snapshot: bool,
    exclude: &Gitignore,
    mounts: &HashSet<PathBuf>,
    send: &SyncSender<Result<Entry>>,
    vanished: &AtomicU64,
) -> WalkState {
    if entry.depth() == 0 {
        return WalkState::Continue;
    }
    let mounted = mounts.contains(entry.path());
    let relative = entry.path().strip_prefix(source).unwrap_or(entry.path());
    let is_dir = entry.file_type().is_some_and(|ty| ty.is_dir());
    let ignored = exclude.matched(relative, is_dir).is_ignore();
    if ignored && !is_dir && !mounted {
        return WalkState::Skip;
    }
    let path = entry.into_path();
    let result = record(&path, snapshot, mounted, ignored);
    if result.as_ref().is_err_and(not_found) {
        warn!("{} removed while read", path.display());
        vanished.fetch_add(1, Ordering::Relaxed);
        return WalkState::Skip;
    }
    let failed = result.is_err();
    if send.send(result).is_err() || failed {
        WalkState::Quit
    } else if ignored || mounted {
        WalkState::Skip
    } else {
        WalkState::Continue
    }
}

fn record(path: &Path, snapshot: bool, mounted: bool, ignored: bool) -> Result<Entry> {
    let mut meta =
        fs::symlink_metadata(path).with_context(|| format!("inspect {}", path.display()))?;
    // Inode 2 marks a subvolume placeholder only in a btrfs snapshot.
    // Check only folders whose contents we expect to read.
    if snapshot && !mounted && !ignored {
        check_inode(path, meta.is_dir(), entry_inode(path, &meta))?;
    }
    let contents = if !mounted && should_buffer(&meta) {
        let file = open_file(path)?;
        meta = file.metadata()?;
        ensure!(
            meta.is_file(),
            "{} is no longer a regular file",
            path.display()
        );
        let mut bytes = Vec::new();
        file.take(meta.len().min(READ_AHEAD))
            .read_to_end(&mut bytes)?;
        // If it grew past the read-ahead cap, let the writer stream it.
        (meta.len() <= READ_AHEAD).then_some(bytes)
    } else {
        None
    };
    Ok(Entry {
        path: path.to_path_buf(),
        meta,
        contents,
        mounted,
    })
}

fn entry_inode(path: &Path, meta: &Metadata) -> u64 {
    #[cfg(debug_assertions)]
    if std::env::var_os("HOLO_TEST_PLACEHOLDER")
        .is_some_and(|fake_path| Path::new(&fake_path) == path)
    {
        return 2;
    }
    #[cfg(not(debug_assertions))]
    let _ = path;
    meta.ino()
}

fn check_inode(path: &Path, is_dir: bool, inode: u64) -> Result<()> {
    ensure!(
        !is_dir || inode != 2,
        "{} is a nested subvolume, which the snapshot can't read; exclude it with a \
         backup rule or --exclude",
        path.display()
    );
    Ok(())
}

fn should_buffer(meta: &Metadata) -> bool {
    meta.is_file() && meta.len() <= READ_AHEAD && !sparse(meta)
}

pub(crate) fn sparse(meta: &Metadata) -> bool {
    meta.blocks().saturating_mul(512) < meta.len()
}

pub(crate) fn open_file(path: &Path) -> Result<File> {
    open_file_as(path, path)
}

pub(crate) fn open_file_as(path: &Path, label: &Path) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                .bits()
                .cast_signed(),
        )
        .open(path)
        .with_context(|| format!("read {}", label.display()))
}

pub(crate) struct Mount {
    pub path: PathBuf,
    pub user_delete: bool,
}

pub(crate) fn read_mountinfo() -> io::Result<Vec<u8>> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("HOLO_TEST_MOUNTINFO") {
        return fs::read(path);
    }
    fs::read("/proc/self/mountinfo")
}

pub(crate) fn mount_points(input: &[u8]) -> HashSet<PathBuf> {
    mount_info(input)
        .into_iter()
        .map(|mount| mount.path)
        .collect()
}

pub(crate) fn mount_info(input: &[u8]) -> Vec<Mount> {
    input
        .split(|&b| b == b'\n')
        .filter_map(parse_mount)
        .collect()
}

fn parse_mount(line: &[u8]) -> Option<Mount> {
    let fields: Vec<_> = line
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty())
        .collect();
    let mount = fields.get(4)?;
    let opts = fields.get(5)?;
    let end = fields.iter().position(|field| *field == b"-")?;
    let super_opts = fields.get(end + 3)?;
    let allows = |options: &[u8]| {
        options
            .split(|&b| b == b',')
            .any(|option| option == b"user_subvol_rm_allowed")
    };
    Some(Mount {
        path: PathBuf::from(std::ffi::OsString::from_vec(unescape(mount))),
        user_delete: allows(opts) || allows(super_opts),
    })
}

fn unescape(mut input: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    while let Some((&first, rest)) = input.split_first() {
        if let [
            b'\\',
            a @ b'0'..=b'3',
            b @ b'0'..=b'7',
            c @ b'0'..=b'7',
            tail @ ..,
        ] = input
        {
            bytes.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
            input = tail;
        } else {
            bytes.push(first);
            input = rest;
        }
    }
    bytes
}

/// Supplies exactly the advertised number of bytes. A file that shrank
/// contributes zeros for missing bytes, so the next header still lines up.
pub(crate) struct Padded<R> {
    pub reader: R,
    pub left: u64,
    pub read: u64,
}

impl<R: io::Read> io::Read for Padded<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let limit = buffer
            .len()
            .min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let buffer = &mut buffer[..limit];
        let n = self.reader.read(buffer)?;
        self.read += n as u64;
        let n = if n == 0 {
            buffer.fill(0);
            limit
        } else {
            n
        };
        self.left -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_placeholder_fails_the_app_but_a_normal_directory_does_not() {
        let path = Path::new("/app/nested");
        assert_eq!(
            check_inode(path, true, 2).unwrap_err().to_string(),
            "/app/nested is a nested subvolume, which the snapshot can't read; exclude it \
             with a backup rule or --exclude"
        );
        check_inode(path, true, 256).unwrap();
        check_inode(path, false, 2).unwrap();
    }

    #[test]
    fn a_vanished_folder_is_ignorable_only_below_the_app_root() {
        for (depth, expected) in [(0, false), (1, true)] {
            let err = ignore::Error::WithDepth {
                depth,
                err: Box::new(ignore::Error::WithPath {
                    path: PathBuf::from(if depth == 0 { "/app" } else { "/app/vanished" }),
                    err: Box::new(ignore::Error::Io(ErrorKind::NotFound.into())),
                }),
            };
            assert_eq!(removed_from_walk(&err), expected);
        }
    }

    #[test]
    fn mount_paths_keep_escaped_characters() {
        let mounts = mount_points(b"20 10 0:7 / /app/cache\\040files rw - tmpfs tmpfs rw\n");
        assert_eq!(mounts, HashSet::from([PathBuf::from("/app/cache files")]));
    }
}

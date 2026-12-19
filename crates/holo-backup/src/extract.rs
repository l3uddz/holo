use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::fd::AsFd as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use rustix::fs::{
    self as at, AtFlags, CWD, Gid, Mode, OFlags, RenameFlags, Timespec, Timestamps, Uid, XattrFlags,
};
use rustix::io::Errno;
use tar::{Entry, EntryType};

use crate::archive::HEX_XATTR_PREFIX;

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

impl Remap {
    fn owner(self, uid: u64, gid: u64) -> Result<Owner> {
        let uid = u32::try_from(uid)?;
        let gid = u32::try_from(gid)?;
        Ok(Owner {
            uid: if uid != 0 && uid == self.from.uid {
                self.to.uid
            } else {
                uid
            },
            gid: if gid != 0 && gid == self.from.gid {
                self.to.gid
            } else {
                gid
            },
        })
    }
}

struct Metadata {
    path: PathBuf,
    kind: EntryType,
    owner: Owner,
    mode: Mode,
    mtime: Timespec,
    atime: Timespec,
    attrs: Vec<(String, Vec<u8>)>,
    hard_link: Option<PathBuf>,
}

#[cfg(test)]
pub(crate) fn unpack(input: impl io::Read, dest: &Path, remap: Remap) -> Result<()> {
    unpack_with_nocow(input, dest, remap, &[])
}

pub(crate) fn unpack_with_nocow(
    input: impl io::Read,
    dest: &Path,
    remap: Remap,
    nocow_dirs: &[PathBuf],
) -> Result<()> {
    let nocow_dirs: Vec<PathBuf> = nocow_dirs
        .iter()
        .map(|dir| checked_member(dir))
        .collect::<Result<_>>()?;
    crate::manifest::private_dir(dest)?;
    let extraction = clear_inherited_acl(dest).and_then(|()| {
        let on_btrfs =
            !nocow_dirs.is_empty() && holo_sys::btrfs::is_btrfs_path(dest).unwrap_or(false);
        let nocow = NocowPlan {
            dirs: if on_btrfs { nocow_dirs } else { Vec::new() },
        };
        unpack_members(input, dest, remap, &nocow)
    });
    extraction.map_err(|err| match remove(dest) {
        Ok(()) => err,
        Err(cleanup) => err.context(format!(
            "could not clean up the failed extraction: {cleanup:#}"
        )),
    })
}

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
    // A default ACL can mask the owner's mode bits at mkdir. Removing the
    // inherited ACL leaves those bits masked, so set the private mode again.
    at::chmodat(CWD, dest, Mode::RWXU, AtFlags::empty())
        .with_context(|| format!("set private permissions on {}", dest.display()))
}

struct NocowPlan {
    dirs: Vec<PathBuf>,
}

impl NocowPlan {
    fn active(&self) -> bool {
        !self.dirs.is_empty()
    }

    fn covers(&self, rel: &Path) -> bool {
        self.dirs
            .iter()
            .any(|dir| dir == Path::new(".") || rel.starts_with(dir))
    }
}

fn mark_dir_nocow(path: &Path) -> Result<()> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let fd = at::openat(CWD, path, flags, Mode::empty())
        .with_context(|| format!("open {} to set nodatacow", path.display()))?;
    holo_sys::btrfs::set_nocow(fd.as_fd())
        .with_context(|| format!("set nodatacow on {}", path.display()))?;
    Ok(())
}

fn ensure_nocow_parents(dest: &Path, rel: &Path, nocow: &NocowPlan) -> Result<()> {
    let Some(parent) = rel.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() || !nocow.covers(parent) {
        return Ok(());
    }
    let mut cur_rel = PathBuf::new();
    let mut cur_abs = dest.to_path_buf();
    for part in parent.components() {
        let prev = cur_abs.clone();
        cur_rel.push(part.as_os_str());
        cur_abs.push(part.as_os_str());
        if fs::symlink_metadata(&cur_abs).is_err() {
            fs::create_dir(&cur_abs).with_context(|| format!("create {}", cur_abs.display()))?;
            holo_sys::btrfs::note_created_at_path(&prev, &cur_abs)?;
        }
        if nocow.covers(&cur_rel) {
            mark_dir_nocow(&cur_abs)?;
        }
    }
    Ok(())
}

fn note_unpacked_nocow(dest: &Path, meta: &Metadata, nocow: &NocowPlan) -> Result<()> {
    if !nocow.active() {
        return Ok(());
    }
    let path = if meta.path == Path::new(".") {
        dest.to_path_buf()
    } else {
        dest.join(&meta.path)
    };
    if meta.path != Path::new(".")
        && (meta.kind.is_dir() || regular(meta.kind))
        && let Some(parent) = path.parent()
    {
        holo_sys::btrfs::note_created_at_path(parent, &path)?;
    }
    if meta.kind.is_dir() && nocow.covers(&meta.path) {
        mark_dir_nocow(&path)?;
    }
    Ok(())
}

fn unpack_members(
    input: impl io::Read,
    dest: &Path,
    remap: Remap,
    nocow: &NocowPlan,
) -> Result<()> {
    if nocow.covers(Path::new(".")) {
        mark_dir_nocow(dest)?;
    }
    let mut archive = tar::Archive::new(zstd::Decoder::new(input)?);
    archive.set_preserve_permissions(false);
    archive.set_preserve_ownerships(false);
    archive.set_preserve_mtime(false);
    archive.set_unpack_xattrs(false);
    archive.set_overwrite(false);
    // Folder metadata waits until their contents are in place. Each path is
    // kept once; duplicate folders are found when the list is sorted.
    let mut folders = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let meta = read_entry(&mut entry, remap)?;
        if meta.kind.is_dir() {
            unpack_member(&mut entry, dest, &meta, nocow)?;
            folders.push(meta);
        } else {
            unpack_member(&mut entry, dest, &meta, nocow)?;
            if !meta.kind.is_hard_link() {
                meta.apply_at(dest, nocow.covers(&meta.path))?;
            }
        }
    }
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    finish_metadata(dest, folders, nocow)
}

fn unpack_member(
    entry: &mut Entry<'_, impl io::Read>,
    dest: &Path,
    meta: &Metadata,
    nocow: &NocowPlan,
) -> Result<()> {
    if meta.path == Path::new(".") {
        return note_unpacked_nocow(dest, meta, nocow);
    }
    check_parents(dest, &meta.path)?;
    let path = dest.join(&meta.path);
    check_destination(&path, meta.kind)?;
    if let Some(target) = &meta.hard_link {
        check_parents(dest, target)?;
        ensure!(
            fs::symlink_metadata(dest.join(target)).is_ok_and(|info| info.is_file()),
            "invalid hard link target {}",
            target.display()
        );
    }
    if nocow.active() {
        ensure_nocow_parents(dest, &meta.path, nocow)?;
    }
    ensure!(
        entry.unpack_in(dest)?,
        "refused archive member {}",
        meta.path.display()
    );
    note_unpacked_nocow(dest, meta, nocow)
}

fn check_destination(path: &Path, kind: EntryType) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => ensure!(
            kind.is_dir() && meta.is_dir(),
            "duplicate archive member {}",
            path.display()
        ),
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(|| format!("inspect {}", path.display())),
    }
    Ok(())
}

fn read_entry(entry: &mut Entry<'_, impl io::Read>, remap: Remap) -> Result<Metadata> {
    let path = checked_member(&entry.path()?)?;
    let kind = entry.header().entry_type();
    valid_kind(kind, &path)?;
    let hard_link = if kind.is_hard_link() || kind.is_symlink() {
        let target = entry
            .link_name()?
            .filter(|name| !name.as_os_str().is_empty())
            .context("archive link has no target")?;
        kind.is_hard_link()
            .then(|| checked_member(&target))
            .transpose()?
    } else {
        None
    };
    Metadata::read(entry, path, kind, hard_link, remap)
}

pub(crate) fn verify(input: impl io::Read, remap: Remap) -> Result<()> {
    let mut archive = tar::Archive::new(zstd::Decoder::new(input)?);
    let mut seen = HashMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let meta = read_entry(&mut entry, remap)?;
        verify_member(&mut seen, &meta)?;
        io::copy(&mut entry, &mut io::sink())?;
    }
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    Ok(())
}

fn verify_member(seen: &mut HashMap<PathBuf, Option<EntryType>>, meta: &Metadata) -> Result<()> {
    if let Some(target) = &meta.hard_link {
        ensure!(
            seen.get(target)
                .copied()
                .flatten()
                .is_some_and(|kind| regular(kind) || kind.is_hard_link()),
            "invalid hard link target {}",
            target.display()
        );
    }
    record_member(seen, &meta.path, meta.kind)
}

pub(crate) fn record_member(
    seen: &mut HashMap<PathBuf, Option<EntryType>>,
    path: &Path,
    kind: EntryType,
) -> Result<()> {
    for parent in path
        .ancestors()
        .skip(1)
        .filter(|path| !path.as_os_str().is_empty())
    {
        let parent_kind = seen.entry(parent.to_path_buf()).or_insert(None);
        ensure!(
            parent_kind.is_none_or(|kind| kind.is_dir()),
            "archive member has a non-directory parent {}",
            parent.display()
        );
    }
    let old = seen.insert(path.to_path_buf(), Some(kind));
    ensure!(
        old.is_none() || (old == Some(None) && kind.is_dir()),
        "duplicate archive member {}",
        path.display()
    );
    Ok(())
}

fn valid_kind(kind: EntryType, path: &Path) -> Result<()> {
    if path == Path::new(".") {
        ensure!(kind.is_dir(), "the app archive root must be a directory");
    }
    ensure!(
        regular(kind) || kind.is_dir() || kind.is_symlink() || kind.is_hard_link(),
        "unsupported archive member {}",
        path.display()
    );
    Ok(())
}

fn regular(kind: EntryType) -> bool {
    kind.is_file() || kind.is_gnu_sparse()
}

pub(crate) fn checked_member(path: &Path) -> Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            _ => anyhow::bail!("unsafe archive member {}", path.display()),
        }
    }
    if normalized.as_os_str().is_empty() {
        normalized.push(".");
    }
    Ok(normalized)
}

pub(crate) fn check_parents(root: &Path, relative: &Path) -> Result<()> {
    let mut path = root.to_path_buf();
    for part in relative.parent().into_iter().flat_map(Path::components) {
        path.push(part.as_os_str());
        match fs::symlink_metadata(&path) {
            Ok(meta) => ensure!(
                meta.is_dir(),
                "archive member has a non-directory parent {}",
                path.display()
            ),
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err).with_context(|| format!("inspect {}", path.display())),
        }
    }
    Ok(())
}

fn finish_metadata(dest: &Path, mut deferred: Vec<Metadata>, nocow: &NocowPlan) -> Result<()> {
    deferred.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let duplicate = deferred.windows(2).find_map(|pair| match pair {
        [a, b] if a.path == b.path => Some(&a.path),
        _ => None,
    });
    if let Some(path) = duplicate {
        bail!("duplicate archive member {}", path.display());
    }
    deferred.sort_by_key(|meta| {
        std::cmp::Reverse(if meta.path == Path::new(".") {
            0
        } else {
            meta.path.components().count()
        })
    });
    for meta in deferred {
        meta.apply_at(dest, nocow.covers(&meta.path))?;
    }
    Ok(())
}

impl Metadata {
    fn read(
        entry: &mut Entry<'_, impl io::Read>,
        path: PathBuf,
        kind: EntryType,
        hard_link: Option<PathBuf>,
        remap: Remap,
    ) -> Result<Self> {
        let header = entry.header();
        let owner = remap.owner(header.uid()?, header.gid()?)?;
        let mode = Mode::from_raw_mode(header.mode()?);
        let mut times = PaxTimes::default();
        let mut attrs = Vec::new();
        if let Some(records) = entry.pax_extensions()? {
            for record in records {
                let record = record?;
                let value = record.value_bytes();
                match record.key()? {
                    "mtime" => times.mtime = Some(parse_time(std::str::from_utf8(value)?)?),
                    "atime" => times.atime = Some(parse_time(std::str::from_utf8(value)?)?),
                    key => read_attr(key, value, &mut attrs)?,
                }
            }
        }
        let mtime = match times.mtime {
            Some(time) => time,
            None => Timespec {
                tv_sec: i64::try_from(entry.header().mtime()?)?,
                tv_nsec: 0,
            },
        };
        Ok(Self {
            path,
            kind,
            owner,
            mode,
            mtime,
            atime: times.atime.unwrap_or(mtime),
            attrs,
            hard_link,
        })
    }

    fn apply_at(&self, dest: &Path, skip_btrfs_xattrs: bool) -> Result<()> {
        self.apply(&dest.join(&self.path), skip_btrfs_xattrs)
            .with_context(|| format!("restore metadata of {}", self.path.display()))
    }

    fn apply(&self, path: &Path, skip_btrfs_xattrs: bool) -> Result<()> {
        let flags = AtFlags::SYMLINK_NOFOLLOW;
        let old = fs::symlink_metadata(path)?;
        if (self.owner.uid, self.owner.gid) != (old.uid(), old.gid()) {
            at::chownat(
                CWD,
                path,
                Some(Uid::from_raw(self.owner.uid)),
                Some(Gid::from_raw(self.owner.gid)),
                flags,
            )?;
        }
        if !self.kind.is_symlink() {
            at::chmodat(CWD, path, self.mode, AtFlags::empty())?;
        }
        for (name, value) in &self.attrs {
            if skip_btrfs_xattrs && name.starts_with("btrfs.") {
                continue;
            }
            at::lsetxattr(path, name, value, XattrFlags::empty())?;
        }
        at::utimensat(
            CWD,
            path,
            &Timestamps {
                last_access: self.atime,
                last_modification: self.mtime,
            },
            flags,
        )?;
        Ok(())
    }
}

#[derive(Default)]
struct PaxTimes {
    mtime: Option<Timespec>,
    atime: Option<Timespec>,
}

fn read_attr(key: &str, value: &[u8], attrs: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
    let (name, value) = if let Some(name) = key.strip_prefix("SCHILY.xattr.") {
        (name, Cow::Borrowed(value))
    } else if let Some(name) = key.strip_prefix(HEX_XATTR_PREFIX) {
        (name, Cow::Owned(decode_attr_hex(value)?))
    } else {
        return Ok(());
    };
    ensure!(
        !name.is_empty() && !name.contains('\0'),
        "invalid extended attribute name"
    );
    // The extract helper has SETFCAP for file capabilities.
    if !name.starts_with("security.") || name == "security.capability" {
        attrs.push((name.to_owned(), value.into_owned()));
    }
    Ok(())
}

fn decode_attr_hex(value: &[u8]) -> Result<Vec<u8>> {
    let (pairs, trailing) = value.as_chunks::<2>();
    ensure!(
        trailing.is_empty() && value.iter().all(u8::is_ascii_hexdigit),
        "invalid hex extended attribute value"
    );
    pairs
        .iter()
        .map(|pair| Ok(u8::from_str_radix(std::str::from_utf8(pair)?, 16)?))
        .collect()
}

fn parse_time(text: &str) -> Result<Timespec> {
    let (integer, fraction) = text.split_once('.').unwrap_or((text, ""));
    let mut seconds = integer.parse::<i64>()?;
    ensure!(
        fraction.len() <= 9 && fraction.bytes().all(|b| b.is_ascii_digit()),
        "invalid PAX time precision"
    );
    let mut nanos = if fraction.is_empty() {
        0
    } else {
        fraction.parse::<i64>()? * 10_i64.pow(u32::try_from(9 - fraction.len())?)
    };
    if nanos != 0 && integer.starts_with('-') {
        seconds = seconds.checked_sub(1).context("PAX time too small")?;
        nanos = 1_000_000_000 - nanos;
    }
    Ok(Timespec {
        tv_sec: seconds,
        tv_nsec: nanos,
    })
}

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

pub(crate) fn remove(path: &Path) -> Result<()> {
    if directory(path)? {
        let mounts = crate::walk::mount_points(&crate::walk::read_mountinfo()?);
        ensure!(
            !mounts.iter().any(|mount| mount.starts_with(path)),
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
    use std::io::{Seek as _, Write as _};
    use std::os::unix::fs::PermissionsExt as _;

    fn identity() -> Remap {
        let owner = Owner {
            uid: rustix::process::geteuid().as_raw(),
            gid: rustix::process::getegid().as_raw(),
        };
        Remap {
            from: owner,
            to: owner,
        }
    }

    #[test]
    fn round_trip_keeps_files_links_and_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("file"), "sample data").unwrap();
        fs::hard_link(src.join("file"), src.join("hard")).unwrap();
        std::os::unix::fs::symlink("file", src.join("link")).unwrap();
        prepare_sparse(&src.join("sparse"));
        let time = Timespec {
            tv_sec: 1_700_000_000,
            tv_nsec: 1234,
        };
        let times = Timestamps {
            last_access: time,
            last_modification: time,
        };
        for path in [src.clone(), src.join("file")] {
            at::utimensat(CWD, path, &times, AtFlags::empty()).unwrap();
        }
        fs::set_permissions(&src, fs::Permissions::from_mode(0o750)).unwrap();
        at::lsetxattr(&src, "user.test", b"folder attribute", XattrFlags::empty()).unwrap();

        let mut stream = Vec::new();
        let rules = ignore::gitignore::Gitignore::empty();
        crate::archive::write(&src, 1, false, &rules, &mut stream).unwrap();
        let dest = dir.path().join("dest");
        unpack(stream.as_slice(), &dest, identity()).unwrap();
        check_round_trip(&dest, time);
    }

    #[test]
    fn round_trip_preserves_attribute_values_with_line_feeds() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir(&src).unwrap();
        let cases = [
            (
                "user.note",
                b"a\nb".as_slice(),
                "HOLO.xattr.hex.user.note",
                b"610a62".as_slice(),
            ),
            (
                "user.binary",
                b"\0\n\xff",
                "HOLO.xattr.hex.user.binary",
                b"000aff",
            ),
            (
                "user.plain",
                b"\0=\xff",
                "SCHILY.xattr.user.plain",
                b"\0=\xff",
            ),
        ];
        for (name, value, _, _) in cases {
            at::lsetxattr(&src, name, value, XattrFlags::empty()).unwrap();
        }

        let mut bytes = Vec::new();
        crate::archive::write(
            &src,
            1,
            false,
            &ignore::gitignore::Gitignore::empty(),
            &mut bytes,
        )
        .unwrap();
        verify(bytes.as_slice(), identity()).unwrap();
        let dest = dir.path().join("dest");
        unpack(bytes.as_slice(), &dest, identity()).unwrap();

        let mut tar = tar::Archive::new(zstd::Decoder::new(bytes.as_slice()).unwrap());
        let mut root = tar.entries().unwrap().next().unwrap().unwrap();
        let records: HashMap<_, _> = root
            .pax_extensions()
            .unwrap()
            .unwrap()
            .map(|record| {
                let record = record.unwrap();
                (record.key().unwrap(), record.value_bytes())
            })
            .collect();
        for (name, value, key, stored) in cases {
            assert_eq!(records[key], stored, "{name}");
            let mut restored = [0; 3];
            let len = at::lgetxattr(&dest, name, &mut restored[..]).unwrap();
            assert_eq!(&restored[..len], value, "{name}");
        }
    }

    fn prepare_sparse(path: &Path) {
        let mut file = fs::File::create(path).unwrap();
        file.seek(io::SeekFrom::Start(2 * 1024 * 1024)).unwrap();
        file.write_all(b"last").unwrap();
    }

    fn check_round_trip(dest: &Path, time: Timespec) {
        assert_times(&fs::metadata(dest).unwrap(), time);
        assert_times(&fs::metadata(dest.join("file")).unwrap(), time);
        assert_eq!(
            fs::metadata(dest).unwrap().permissions().mode() & 0o777,
            0o750
        );
        assert_eq!(fs::read(dest.join("file")).unwrap(), b"sample data");
        assert_eq!(fs::read_link(dest.join("link")).unwrap(), Path::new("file"));
        assert_eq!(
            fs::metadata(dest.join("hard")).unwrap().ino(),
            fs::metadata(dest.join("file")).unwrap().ino()
        );
        let mut value = [0; 16];
        let count = at::lgetxattr(dest, "user.test", &mut value[..]).unwrap();
        assert_eq!(&value[..count], b"folder attribute");
        let sparse = fs::metadata(dest.join("sparse")).unwrap();
        assert_eq!(sparse.len(), 2 * 1024 * 1024 + 4);
        assert!(sparse.blocks() * 512 < sparse.len());
        assert!(fs::read(dest.join("sparse")).unwrap().ends_with(b"last"));
    }

    fn assert_times(meta: &fs::Metadata, time: Timespec) {
        assert_eq!(
            (meta.mtime(), meta.mtime_nsec()),
            (time.tv_sec, time.tv_nsec)
        );
        assert_eq!(
            (meta.atime(), meta.atime_nsec()),
            (time.tv_sec, time.tv_nsec)
        );
    }

    #[test]
    fn a_pre_epoch_time_is_preserved_and_its_header_is_readable() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir(&src).unwrap();
        let path = src.join("file");
        fs::write(&path, "sample").unwrap();
        // 1960-01-01 00:00:00.5 UTC.
        let time = Timespec {
            tv_sec: -315_619_200,
            tv_nsec: 500_000_000,
        };
        at::utimensat(
            CWD,
            &path,
            &Timestamps {
                last_access: time,
                last_modification: time,
            },
            AtFlags::empty(),
        )
        .unwrap();
        let mut bytes = Vec::new();
        crate::archive::write(
            &src,
            1,
            false,
            &ignore::gitignore::Gitignore::empty(),
            &mut bytes,
        )
        .unwrap();
        let mut tar = tar::Archive::new(zstd::Decoder::new(bytes.as_slice()).unwrap());
        let file = tar.entries().unwrap().nth(1).unwrap().unwrap();
        assert_eq!(file.header().mtime().unwrap(), 0);
        verify(bytes.as_slice(), identity()).unwrap();
        let dest = dir.path().join("dest");
        unpack(bytes.as_slice(), &dest, identity()).unwrap();
        let restored = fs::metadata(dest.join("file")).unwrap();
        assert_eq!(
            (restored.mtime(), restored.mtime_nsec()),
            (time.tv_sec, time.tv_nsec)
        );
    }

    #[test]
    fn restore_keeps_file_capabilities_and_skips_other_security_attributes() {
        for (prefix, stored, decoded) in [
            ("SCHILY.xattr.", b"\0\x01".as_slice(), [0, 1]),
            ("HOLO.xattr.hex.", b"000a", [0, 10]),
        ] {
            let mut attrs = Vec::new();
            for name in [
                "security.selinux",
                "security.ima",
                "security.evm",
                "security.SMACK64",
                "security.capability.extra",
                "security.capability",
                "user.security.ima",
                "system.posix_acl_access",
            ] {
                read_attr(&format!("{prefix}{name}"), stored, &mut attrs).unwrap();
            }
            assert_eq!(
                attrs,
                [
                    "security.capability",
                    "user.security.ima",
                    "system.posix_acl_access"
                ]
                .map(|name| (name.to_owned(), decoded.to_vec()))
            );
        }
    }

    #[test]
    fn invalid_hex_attribute_values_are_rejected() {
        let mut attrs = Vec::new();
        for value in [b"0".as_slice(), b"0g", b"+a", b"\xff0"] {
            let error = read_attr("HOLO.xattr.hex.user.note", value, &mut attrs).unwrap_err();
            assert_eq!(error.to_string(), "invalid hex extended attribute value");
        }
    }

    #[test]
    fn pax_time_overrides_a_wrapped_old_header_and_selinux_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let mut tar = tar::Builder::new(Vec::new());
        tar.append_pax_extensions([
            ("mtime", b"-315619199.500000000".as_slice()),
            ("security.selinux", b"unused".as_slice()),
            ("SCHILY.xattr.security.selinux", b"example".as_slice()),
        ])
        .unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_metadata(&fs::metadata(dir.path()).unwrap());
        header.set_entry_type(EntryType::Regular);
        header.set_size(0);
        header.set_mtime(u64::MAX);
        tar.append_data(&mut header, "file", io::empty()).unwrap();
        let bytes = zstd::encode_all(tar.into_inner().unwrap().as_slice(), 1).unwrap();
        verify(bytes.as_slice(), identity()).unwrap();
        let dest = dir.path().join("dest");
        unpack(bytes.as_slice(), &dest, identity()).unwrap();
        let meta = fs::metadata(dest.join("file")).unwrap();
        assert_eq!(
            (meta.mtime(), meta.mtime_nsec()),
            (-315_619_200, 500_000_000)
        );
    }

    #[test]
    fn file_metadata_is_applied_before_a_later_member_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_metadata(&fs::metadata(dir.path()).unwrap());
        header.set_entry_type(EntryType::Regular);
        header.set_size(0);
        tar.append_pax_extensions([("mtime", b"123.000000456".as_slice())])
            .unwrap();
        tar.append_data(&mut header, "first", io::empty()).unwrap();
        header.set_entry_type(EntryType::Fifo);
        tar.append_data(&mut header, "unsupported", io::empty())
            .unwrap();
        let bytes = zstd::encode_all(tar.into_inner().unwrap().as_slice(), 1).unwrap();
        let err = unpack_members(
            bytes.as_slice(),
            dir.path(),
            identity(),
            &NocowPlan { dirs: Vec::new() },
        )
        .unwrap_err();
        assert!(err.to_string().contains("unsupported archive member"));
        let meta = fs::metadata(dir.path().join("first")).unwrap();
        assert_eq!((meta.mtime(), meta.mtime_nsec()), (123, 456));
    }

    #[test]
    fn duplicate_app_members_are_refused_and_the_stage_is_removed() {
        for (kind, path) in [
            (EntryType::Directory, "."),
            (EntryType::Directory, "folder"),
            (EntryType::Regular, "file"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut tar = tar::Builder::new(Vec::new());
            let mut header = tar::Header::new_gnu();
            header.set_metadata(&fs::metadata(dir.path()).unwrap());
            header.set_entry_type(kind);
            header.set_size(0);
            for _ in 0..2 {
                tar.append_data(&mut header, path, io::empty()).unwrap();
            }
            let bytes = zstd::encode_all(tar.into_inner().unwrap().as_slice(), 1).unwrap();
            let dest = dir.path().join("dest");
            let err = unpack(bytes.as_slice(), &dest, identity()).unwrap_err();
            assert!(
                err.to_string().contains("duplicate archive member"),
                "{err:#}"
            );
            assert!(!dest.exists());
        }
    }

    #[test]
    fn a_root_owned_file_and_a_posix_acl_survive_extraction() {
        if rustix::process::geteuid().as_raw() != 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir(&src).unwrap();
        let private = src.join("private");
        fs::write(&private, "root data").unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o600)).unwrap();
        fs::write(src.join("acl"), "shared data").unwrap();
        let acl = sample_acl();
        at::lsetxattr(
            src.join("acl"),
            "system.posix_acl_access",
            &acl,
            XattrFlags::empty(),
        )
        .unwrap();

        let mut stream = Vec::new();
        crate::archive::write(
            &src,
            1,
            false,
            &ignore::gitignore::Gitignore::empty(),
            &mut stream,
        )
        .unwrap();
        let dest = dir.path().join("dest");
        unpack(stream.as_slice(), &dest, identity()).unwrap();
        let meta = fs::metadata(dest.join("private")).unwrap();
        assert_eq!(meta.uid(), 0);
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let mut restored_acl = vec![0; acl.len()];
        let len = at::lgetxattr(
            dest.join("acl"),
            "system.posix_acl_access",
            restored_acl.as_mut_slice(),
        )
        .unwrap();
        assert_eq!(&restored_acl[..len], acl);
    }

    #[test]
    fn restore_keeps_recorded_acls_and_drops_inherited_acls() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("parent");
        fs::create_dir(&parent).unwrap();
        let acl = sample_acl();
        match at::lsetxattr(
            &parent,
            "system.posix_acl_default",
            &acl,
            XattrFlags::empty(),
        ) {
            Err(Errno::NOTSUP) => return,
            result => result.unwrap(),
        }

        let src = dir.path().join("src");
        fs::create_dir_all(src.join("folder")).unwrap();
        let file = src.join("folder/file");
        fs::write(&file, "sample data").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
        let rules = ignore::gitignore::Gitignore::empty();
        let mut stream = Vec::new();
        crate::archive::write(&src, 1, false, &rules, &mut stream).unwrap();
        let stage = parent.join("stage");
        unpack(stream.as_slice(), &stage, identity()).unwrap();

        for path in ["", "folder", "folder/file"] {
            assert_eq!(
                at::lgetxattr_query(stage.join(path), "system.posix_acl_access"),
                Err(Errno::NODATA),
                "access ACL on {path:?}"
            );
            assert_eq!(
                fs::metadata(stage.join(path)).unwrap().permissions().mode(),
                fs::metadata(src.join(path)).unwrap().permissions().mode(),
                "mode on {path:?}"
            );
        }
        for path in ["", "folder"] {
            assert_eq!(
                at::lgetxattr_query(stage.join(path), "system.posix_acl_default"),
                Err(Errno::NODATA),
                "default ACL on {path:?}"
            );
        }

        at::lsetxattr(&src, "system.posix_acl_access", &acl, XattrFlags::empty()).unwrap();
        // Give the owner permission to traverse the source directory.
        fs::set_permissions(&src, fs::Permissions::from_mode(0o750)).unwrap();
        let mut recorded_acl = vec![0; acl.len()];
        let len = at::lgetxattr(&src, "system.posix_acl_access", &mut recorded_acl[..]).unwrap();
        stream.clear();
        crate::archive::write(&src, 1, false, &rules, &mut stream).unwrap();
        let stage = parent.join("stage-with-acl");
        unpack(stream.as_slice(), &stage, identity()).unwrap();
        let mut restored_acl = vec![0; acl.len()];
        let restored_len =
            at::lgetxattr(&stage, "system.posix_acl_access", &mut restored_acl[..]).unwrap();
        assert_eq!(&restored_acl[..restored_len], &recorded_acl[..len]);
    }

    fn sample_acl() -> Vec<u8> {
        // Linux's POSIX ACL xattr format starts with version 2. Each entry
        // then holds a tag, permissions, and a UID or GID when applicable.
        let mut bytes = 2_u32.to_le_bytes().to_vec();
        let unset = u32::MAX;
        for (tag, permissions, id) in [
            (1_u16, 6_u16, unset),
            (2, 4, 4242),
            (4, 0, unset),
            (16, 4, unset),
            (32, 0, unset),
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(permissions.to_le_bytes());
            bytes.extend(id.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn a_symlink_cannot_be_used_as_an_unpack_parent() {
        let dir = tempfile::tempdir().unwrap();
        let mut tar = tar::Builder::new(Vec::new());
        let meta = fs::metadata(dir.path()).unwrap();
        let mut symlink = tar::Header::new_gnu();
        symlink.set_metadata(&meta);
        symlink.set_entry_type(EntryType::Symlink);
        symlink.set_size(0);
        tar.append_link(&mut symlink, "link", dir.path()).unwrap();
        let mut file = tar::Header::new_gnu();
        file.set_metadata(&meta);
        file.set_entry_type(EntryType::Regular);
        file.set_size(1);
        tar.append_data(&mut file, "link/outside", b"x".as_slice())
            .unwrap();
        let data = zstd::encode_all(tar.into_inner().unwrap().as_slice(), 1).unwrap();
        let dest = dir.path().join("dest");
        let err = unpack(data.as_slice(), &dest, identity()).unwrap_err();
        assert!(err.to_string().contains("non-directory parent"), "{err:#}");
        assert!(!dir.path().join("outside").exists());
    }

    #[test]
    fn refuses_absolute_and_parent_members_before_unpacking() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        for member in [outside.to_str().unwrap(), "../outside"] {
            let mut tar = tar::Builder::new(Vec::new());
            let mut header = tar::Header::new_gnu();
            header.set_mode(0o600);
            header.set_size(1);
            header.as_gnu_mut().unwrap().name[..member.len()].copy_from_slice(member.as_bytes());
            header.set_cksum();
            tar.append(&header, b"x".as_slice()).unwrap();
            let data = zstd::encode_all(tar.into_inner().unwrap().as_slice(), 1).unwrap();
            let dest = dir.path().join("dest");
            let err = unpack(data.as_slice(), &dest, identity()).unwrap_err();
            assert!(err.to_string().contains("unsafe archive member"));
            assert!(!outside.exists());
            assert!(!dest.exists());
        }
    }

    #[test]
    fn owner_mapping_changes_the_recorded_owner_but_preserves_root() {
        let remap = Remap {
            from: Owner {
                uid: 1000,
                gid: 1001,
            },
            to: Owner {
                uid: 2000,
                gid: 2001,
            },
        };
        assert_eq!(
            remap.owner(1000, 3000).unwrap(),
            Owner {
                uid: 2000,
                gid: 3000
            }
        );
        assert_eq!(
            remap.owner(3000, 1001).unwrap(),
            Owner {
                uid: 3000,
                gid: 2001
            }
        );
        assert_eq!(remap.owner(0, 0).unwrap(), Owner { uid: 0, gid: 0 });
        let root = Remap {
            from: Owner { uid: 0, gid: 0 },
            to: remap.to,
        };
        assert_eq!(root.owner(0, 0).unwrap(), Owner { uid: 0, gid: 0 });
    }

    #[test]
    fn exchange_keeps_the_old_data_and_uses_rename_when_the_app_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        for existing in [false, true] {
            let stage = dir.path().join("stage");
            let live = dir.path().join("live");
            let old = dir.path().join("old");
            fs::create_dir(&stage).unwrap();
            fs::write(stage.join("app"), "new").unwrap();
            if existing {
                fs::create_dir(&live).unwrap();
                fs::write(live.join("app"), "old").unwrap();
            }
            exchange(&stage, &live, &old).unwrap();
            assert_eq!(fs::read_to_string(live.join("app")).unwrap(), "new");
            assert_eq!(old.exists(), existing);
            if existing {
                assert_eq!(fs::read_to_string(old.join("app")).unwrap(), "old");
            }
            assert!(!stage.exists());
            remove(&live).unwrap();
        }
    }

    #[test]
    fn nocow_plan_covers_exact_descendants_and_root_dot() {
        let nested = NocowPlan {
            dirs: vec![PathBuf::from("config/db")],
        };
        assert!(!nested.covers(Path::new("config")));
        assert!(nested.covers(Path::new("config/db")));
        assert!(nested.covers(Path::new("config/db/library.db")));
        assert!(!nested.covers(Path::new("config/db2/file")));

        let root = NocowPlan {
            dirs: vec![PathBuf::from(".")],
        };
        assert!(root.covers(Path::new(".")));
        assert!(root.covers(Path::new("anything/file")));
    }

    #[test]
    fn unpack_with_nocow_does_not_create_absent_dir_or_break_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        fs::create_dir_all(src.join("config")).unwrap();
        std::os::unix::fs::symlink("/elsewhere", src.join("config/db")).unwrap();

        let mut stream = Vec::new();
        let rules = ignore::gitignore::Gitignore::empty();
        crate::archive::write(&src, 1, false, &rules, &mut stream).unwrap();

        let dest = dir.path().join("dest");
        unpack_with_nocow(
            stream.as_slice(),
            &dest,
            identity(),
            &[PathBuf::from("config/db"), PathBuf::from("config/missing")],
        )
        .unwrap();
        assert!(
            fs::symlink_metadata(dest.join("config/db"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(!dest.join("config/missing").exists());
    }
}

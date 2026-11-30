use std::collections::HashMap;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use rustix::fs::{
    self as at, AtFlags, CWD, Gid, Mode, RenameFlags, Timespec, Timestamps, Uid, XattrFlags,
};
use tar::{Entry, EntryType};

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
}

pub(crate) fn unpack(input: impl io::Read, dest: &Path, remap: Remap) -> Result<()> {
    crate::manifest::private_dir(dest)?;
    let result = unpack_members(input, dest, remap);
    if result.is_err() {
        remove(dest).context("could not clean up the failed extraction")?;
    }
    result
}

fn unpack_members(input: impl io::Read, dest: &Path, remap: Remap) -> Result<()> {
    let mut archive = tar::Archive::new(zstd::Decoder::new(input)?);
    archive.set_preserve_permissions(false);
    archive.set_preserve_ownerships(false);
    archive.set_preserve_mtime(false);
    archive.set_unpack_xattrs(false);
    let mut seen = HashMap::new();
    let mut deferred = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let meta = read_entry(&mut entry, &mut seen, remap)?;
        if meta.path != Path::new(".") {
            check_parents(dest, &meta.path)?;
            ensure!(
                entry.unpack_in(dest)?,
                "refused archive member {}",
                meta.path.display()
            );
        }
        if !meta.kind.is_hard_link() {
            deferred.push(meta);
        }
    }
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    finish_metadata(dest, deferred)
}

fn read_entry(
    entry: &mut Entry<'_, impl io::Read>,
    seen: &mut HashMap<PathBuf, EntryType>,
    remap: Remap,
) -> Result<Metadata> {
    let path = checked_member(&entry.path()?)?;
    let kind = entry.header().entry_type();
    valid_kind(kind, &path)?;
    if kind.is_hard_link() {
        let target = checked_member(&entry.link_name()?.context("hard link has no target")?)?;
        ensure!(
            seen.get(&target)
                .is_some_and(|ty| regular(*ty) || ty.is_hard_link()),
            "invalid hard link target {}",
            target.display()
        );
    }
    ensure!(
        seen.insert(path.clone(), kind).is_none(),
        "duplicate archive member {}",
        path.display()
    );
    Metadata::read(entry, path, kind, remap)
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

fn finish_metadata(dest: &Path, mut deferred: Vec<Metadata>) -> Result<()> {
    deferred.sort_by_key(|meta| {
        std::cmp::Reverse(if meta.path == Path::new(".") {
            0
        } else {
            meta.path.components().count()
        })
    });
    for meta in deferred {
        meta.apply(&dest.join(&meta.path))
            .with_context(|| format!("restore metadata of {}", meta.path.display()))?;
    }
    Ok(())
}

impl Metadata {
    fn read(
        entry: &mut Entry<'_, impl io::Read>,
        path: PathBuf,
        kind: EntryType,
        remap: Remap,
    ) -> Result<Self> {
        let header = entry.header();
        let owner = remap.owner(header.uid()?, header.gid()?)?;
        let mode = Mode::from_raw_mode(header.mode()?);
        let mtime = Timespec {
            tv_sec: i64::try_from(header.mtime()?)?,
            tv_nsec: 0,
        };
        let mut meta = Self {
            path,
            kind,
            owner,
            mode,
            mtime,
            atime: mtime,
            attrs: Vec::new(),
        };
        if let Some(records) = entry.pax_extensions()? {
            for record in records {
                let record = record?;
                meta.pax(record.key()?, record.value_bytes())?;
            }
        }
        Ok(meta)
    }

    fn pax(&mut self, key: &str, value: &[u8]) -> Result<()> {
        match key {
            "mtime" => self.mtime = parse_time(std::str::from_utf8(value)?)?,
            "atime" => self.atime = parse_time(std::str::from_utf8(value)?)?,
            _ => {
                if let Some(name) = key.strip_prefix("SCHILY.xattr.") {
                    self.attrs.push((name.to_owned(), value.to_vec()));
                }
            }
        }
        Ok(())
    }

    fn apply(&self, path: &Path) -> Result<()> {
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
        let mounts = crate::walk::mount_points(&fs::read("/proc/self/mountinfo")?);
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
        crate::archive::write(&src, 1, &rules, &mut stream).unwrap();
        let dest = dir.path().join("dest");
        unpack(stream.as_slice(), &dest, identity()).unwrap();
        check_round_trip(&dest, time);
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
        crate::archive::write(&src, 1, &ignore::gitignore::Gitignore::empty(), &mut stream)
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
}

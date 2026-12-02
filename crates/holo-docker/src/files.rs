//! Writing files: generated files, written atomically, and the user's files
//! in a service directory, which holo reads and replaces without following a
//! link and without changing who may read them.

use std::ffi::OsString;
use std::fs::{self, File, Permissions};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, fchown};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, bail, ensure};
use rustix::fs::{self as sys, AtFlags, CWD, Mode, OFlags, RenameFlags, XattrFlags};
use rustix::io::Errno;
use tracing::debug;

/// Writes `contents` to a temporary file beside `path` and renames it into
/// place, so readers never see a partly written file.
pub(crate) fn write_atomic(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    let tmp = temp_path(path);
    fs::write(&tmp, contents).with_context(|| format!("failed to write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("failed to replace {}", path.display()))
}

/// The contents of some generated files, to put back after a refusal.
pub(crate) struct Snapshot(Vec<(PathBuf, Option<Vec<u8>>)>);

impl Snapshot {
    /// Reads each of `paths`. A missing file is recorded as missing.
    pub(crate) fn take(paths: impl IntoIterator<Item = PathBuf>) -> Result<Self> {
        paths
            .into_iter()
            .map(|path| match fs::read(&path) {
                Ok(contents) => Ok((path, Some(contents))),
                Err(err) if err.kind() == io::ErrorKind::NotFound => Ok((path, None)),
                Err(err) => Err(err).with_context(|| format!("failed to read {}", path.display())),
            })
            .collect::<Result<_>>()
            .map(Self)
    }

    /// Records `path` as missing whatever it holds now, so [`Self::restore`]
    /// removes it. Restoring stops at the first error, so add it last.
    pub(crate) fn and_missing(mut self, path: PathBuf) -> Self {
        self.0.push((path, None));
        self
    }

    /// Puts each file back as it was, and removes one that was missing.
    pub(crate) fn restore(&self) -> Result<()> {
        for (path, contents) in &self.0 {
            match contents {
                Some(contents) if fs::read(path).as_ref().is_ok_and(|bytes| bytes == contents) => {}
                Some(contents) => write_atomic(path, contents)?,
                None => remove_if_present(path)?,
            }
        }
        Ok(())
    }
}

pub(crate) fn is_regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_file()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

pub(crate) fn remove_if_present(path: &Path) -> Result<()> {
    remove_existing(path).map(drop)
}

/// Removes the file at `path`. Returns whether there was one.
pub(crate) fn remove_existing(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to remove {}", path.display())),
    }
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(".");
    name.push(path.file_name().unwrap_or_default());
    name.push(".tmp");
    path.with_file_name(name)
}

/// The largest file holo reads in a service directory.
pub(crate) const FILE_LIMIT: u64 = 1024 * 1024;

/// Flags to open a directory that must not be a link.
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Flags to open a stack root, which may be a registered link to the
/// stack's directory.
const ROOT_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// Flags to read a file that must not be a link. Opening a FIFO with them
/// never blocks; its type is checked on the descriptor.
const READ_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// The extended attribute that holds a file's access ACL.
pub(crate) const ACL: &str = "system.posix_acl_access";

/// A service directory, opened through its stack root without following a
/// link, so every later call works on the directory checked. The root
/// itself may be a link, as a registered stack may be.
#[derive(Debug)]
pub(crate) struct Dir {
    fd: OwnedFd,
    path: PathBuf,
}

/// What a name in a [`Dir`] is.
#[derive(Debug)]
pub(crate) enum Entry {
    /// Nothing has the name.
    Missing,
    /// A link, which holo never follows.
    Link,
    /// An open file, not yet known to be regular.
    File(File),
}

/// One version of a regular file: what holo read or wrote, so a later
/// write can tell whether the file changed meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Version {
    /// The file's contents.
    pub(crate) bytes: Vec<u8>,
    id: (u64, u64),
    owner: (u32, u32),
    mode: u32,
    /// The access ACL, if the file has one.
    acl: Option<Vec<u8>>,
}

/// A file that holo put in place. `unsynced` holds the error when its
/// directory could not be synced afterwards, so the new name may not
/// survive a crash.
#[derive(Debug)]
pub(crate) struct Published {
    pub(crate) version: Version,
    pub(crate) unsynced: Option<anyhow::Error>,
}

impl Dir {
    /// Opens the service directory `dir`. Gives `None` when the service
    /// directory is a link. Its stack root may be one.
    pub(crate) fn open(dir: &Path) -> Result<Option<Self>> {
        let (Some(root), Some(name)) = (dir.parent(), dir.file_name()) else {
            bail!("{} is not a service directory", dir.display());
        };
        let Some(root) = open(CWD, root, ROOT_FLAGS)? else {
            return Ok(None);
        };
        let Some(fd) = open(&root, Path::new(name), DIR_FLAGS)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            fd,
            path: dir.to_owned(),
        }))
    }

    /// Opens the directory `dir`, following links, for a file that the user
    /// edits through its path.
    pub(crate) fn open_following(dir: &Path) -> Result<Self> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let fd = sys::openat(CWD, dir, flags, Mode::empty())
            .map_err(io::Error::from)
            .with_context(|| cannot_read(dir))?;
        Ok(Self {
            fd,
            path: dir.to_owned(),
        })
    }

    /// The path of `name` in this directory, for messages.
    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Opens `name` for reading without following a link.
    pub(crate) fn entry(&self, name: &str) -> Result<Entry> {
        match sys::openat(&self.fd, name, READ_FLAGS, Mode::empty()) {
            Ok(fd) => Ok(Entry::File(File::from(fd))),
            Err(Errno::NOENT) => Ok(Entry::Missing),
            Err(Errno::LOOP) => Ok(Entry::Link),
            Err(err) => Err(io::Error::from(err)).with_context(|| cannot_read(&self.path(name))),
        }
    }

    /// Reads the regular file `name` in full. Gives `None` when it is
    /// missing, and an error for a link, another file type, or a file larger
    /// than [`FILE_LIMIT`].
    pub(crate) fn read(&self, name: &str) -> Result<Option<Version>> {
        let path = self.path(name);
        match self.entry(name)? {
            Entry::Missing => Ok(None),
            Entry::Link => bail!(
                "{} is a link, which holo never writes through",
                path.display()
            ),
            Entry::File(file) => version(&file, read_all(&file, &path)?, &path).map(Some),
        }
    }

    /// The version of an open regular `file` whose contents are `bytes`.
    pub(crate) fn version(&self, name: &str, file: &File, bytes: Vec<u8>) -> Result<Version> {
        version(file, bytes, &self.path(name))
    }

    /// Whether `name` is still `version`: the same regular file, with the
    /// same contents, owner, group, mode and ACL.
    pub(crate) fn is_current(&self, name: &str, version: &Version) -> bool {
        let Ok(Entry::File(file)) = self.entry(name) else {
            return false;
        };
        read_all(&file, Path::new(name))
            .and_then(|bytes| self.version(name, &file, bytes))
            .is_ok_and(|current| current == *version)
    }

    /// Replaces `name`, which must still be `old`, with `contents`. The new
    /// file gets the owner, group, mode and ACL of `old`.
    ///
    /// The new file is swapped in with one atomic exchange, so a save that
    /// replaced the file just before is found and put back. Where the
    /// filesystem can't exchange, a plain rename follows the last check. A
    /// program that writes into the same file at that moment isn't detected.
    pub(crate) fn replace(&self, name: &str, old: &Version, contents: &[u8]) -> Result<Published> {
        self.check_size(name, contents)?;
        let mut staged = Staged::create(self, name, 0o600)?;
        staged.write(contents)?;
        keep_attributes(&staged.file, old, &self.path(name))?;
        staged.file.sync_all().with_context(|| staged.failed())?;
        let version = self.version(name, &staged.file, contents.to_vec())?;
        ensure!(self.is_current(name, old), self.changed(name));
        #[cfg(test)]
        tests::before_commit();
        self.exchange(name, (old, &version), &mut staged)?;
        Ok(self.published(version))
    }

    /// Creates `name` with `contents`, with the mode `0666` minus the umask.
    /// Fails, and changes nothing, when `name` exists by then.
    pub(crate) fn create(&self, name: &str, contents: &[u8]) -> Result<Published> {
        self.check_size(name, contents)?;
        let mut staged = Staged::create(self, name, 0o666)?;
        staged.write(contents)?;
        self.publish_new(name, contents, staged)
    }

    /// Puts back a deleted file with the contents, owner, group, mode and ACL
    /// of `old`. Fails, and changes nothing, when `name` exists by then.
    pub(crate) fn recreate(&self, name: &str, old: &Version) -> Result<Published> {
        self.check_size(name, &old.bytes)?;
        let mut staged = Staged::create(self, name, 0o600)?;
        staged.write(&old.bytes)?;
        keep_attributes(&staged.file, old, &self.path(name))?;
        self.publish_new(name, &old.bytes, staged)
    }

    fn publish_new(
        &self,
        name: &str,
        contents: &[u8],
        mut staged: Staged<'_>,
    ) -> Result<Published> {
        staged.file.sync_all().with_context(|| staged.failed())?;
        let version = self.version(name, &staged.file, contents.to_vec())?;
        self.publish(name, &mut staged)?;
        Ok(self.published(version))
    }

    /// Removes `name` when it is still `version`. A file that changed is put
    /// back, and is an error.
    pub(crate) fn remove(&self, name: &str, version: &Version) -> Result<()> {
        let path = self.path(name);
        let aside = Staged::name(name, "removed", 0);
        sys::renameat(&self.fd, name, &self.fd, aside.as_str())
            .map_err(io::Error::from)
            .with_context(|| format!("failed to remove {}", path.display()))?;
        if self.is_current(&aside, version) {
            return sys::unlinkat(&self.fd, aside.as_str(), AtFlags::empty())
                .map_err(io::Error::from)
                .with_context(|| format!("failed to remove {}", path.display()));
        }
        if sys::renameat_with(
            &self.fd,
            aside.as_str(),
            &self.fd,
            name,
            RenameFlags::NOREPLACE,
        )
        .is_err()
        {
            bail!(
                "{} changed while this command ran; the changed version is {aside} next to it",
                path.display()
            );
        }
        bail!(self.changed(name))
    }

    /// Refuses contents that a later read of the file would refuse.
    fn check_size(&self, name: &str, contents: &[u8]) -> Result<()> {
        ensure!(
            u64::try_from(contents.len()).is_ok_and(|len| len <= FILE_LIMIT),
            "{} would be larger than {FILE_LIMIT} bytes",
            self.path(name).display()
        );
        Ok(())
    }

    fn changed(&self, name: &str) -> String {
        format!(
            "{} changed while this command ran; run the command again",
            self.path(name).display()
        )
    }

    /// Syncs the directory after a file was put in place.
    fn published(&self, version: Version) -> Published {
        let unsynced = self
            .fd
            .try_clone()
            .map(File::from)
            .and_then(|dir| dir.sync_all())
            .with_context(|| format!("failed to sync the directory {}", self.path.display()))
            .err();
        Published { version, unsynced }
    }

    /// Swaps the staged file in for `name`. When the file it displaced is not
    /// `old`, it swaps that file back and fails.
    fn exchange(
        &self,
        name: &str,
        (old, new): (&Version, &Version),
        staged: &mut Staged<'_>,
    ) -> Result<()> {
        let (dir, tmp) = (&self.fd, staged.name.as_str());
        match sys::renameat_with(dir, tmp, dir, name, RenameFlags::EXCHANGE) {
            // The staged name now holds the displaced file.
            Ok(()) if self.is_current(tmp, old) => Ok(()),
            Ok(()) => {
                // Swapping back must bring back the new file; a save that
                // came in between is kept under the staged name instead.
                #[cfg(test)]
                tests::between_swaps();
                let back = sys::renameat_with(dir, tmp, dir, name, RenameFlags::EXCHANGE);
                if back.is_err() || !self.is_current(tmp, new) {
                    staged.keep = true;
                    bail!(
                        "{} changed while this command ran, and holo replaced it; the changed \
                         version is {tmp} next to it",
                        self.path(name).display()
                    );
                }
                bail!(self.changed(name))
            }
            Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
                debug!(
                    "the filesystem can't exchange files; renaming over {}",
                    self.path(name).display()
                );
                sys::renameat(dir, tmp, dir, name)
                    .map_err(io::Error::from)
                    .with_context(|| format!("failed to replace {}", self.path(name).display()))?;
                staged.keep = true;
                Ok(())
            }
            Err(err) => Err(io::Error::from(err))
                .with_context(|| format!("failed to replace {}", self.path(name).display())),
        }
    }

    /// Gives the staged file the name `name`, unless `name` exists.
    fn publish(&self, name: &str, staged: &mut Staged<'_>) -> Result<()> {
        let (dir, tmp) = (&self.fd, staged.name.as_str());
        let linked = match rename_noreplace(dir, tmp, name) {
            Ok(()) => {
                staged.keep = true;
                Ok(())
            }
            // The staged name is removed when `staged` drops.
            Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
                debug!("the filesystem can't rename without replacing; linking {name}");
                sys::linkat(dir, tmp, dir, name, AtFlags::empty())
            }
            Err(err) => Err(err),
        };
        match linked {
            Ok(()) => Ok(()),
            Err(Errno::EXIST) => bail!(
                "{} appeared while this command ran; run the command again",
                self.path(name).display()
            ),
            Err(err) => Err(io::Error::from(err))
                .with_context(|| format!("failed to create {}", self.path(name).display())),
        }
    }
}

/// Renames `from` to `to` in `dir`, unless `to` exists.
fn rename_noreplace(dir: &OwnedFd, from: &str, to: &str) -> rustix::io::Result<()> {
    #[cfg(test)]
    if tests::link_only() {
        return Err(Errno::INVAL);
    }
    sys::renameat_with(dir, from, dir, to, RenameFlags::NOREPLACE)
}

/// Opens `name` relative to `parent` with `flags`. Gives `None` when it is a
/// link, which `flags` refuse to follow: Linux reports a link as `ELOOP`, and
/// as `ENOTDIR` when `flags` ask for a directory.
fn open(parent: impl AsFd, name: &Path, flags: OFlags) -> Result<Option<OwnedFd>> {
    match sys::openat(parent, name, flags, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::LOOP) => Ok(None),
        Err(Errno::NOTDIR) if flags.contains(OFlags::DIRECTORY) => Ok(None),
        Err(err) => Err(io::Error::from(err)).with_context(|| cannot_read(name)),
    }
}

/// The rest of the open `file`, at most [`FILE_LIMIT`] bytes.
pub(crate) fn read_rest(file: &File, path: &Path, bytes: &mut Vec<u8>) -> Result<()> {
    file.take(FILE_LIMIT + 1)
        .read_to_end(bytes)
        .with_context(|| cannot_read(path))?;
    ensure!(
        u64::try_from(bytes.len()).is_ok_and(|len| len <= FILE_LIMIT),
        "{} is larger than {FILE_LIMIT} bytes",
        path.display()
    );
    Ok(())
}

/// All of a regular `file`.
fn read_all(file: &File, path: &Path) -> Result<Vec<u8>> {
    let meta = file.metadata().with_context(|| cannot_read(path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let mut bytes = Vec::new();
    read_rest(file, path, &mut bytes)?;
    Ok(bytes)
}

fn version(file: &File, bytes: Vec<u8>, path: &Path) -> Result<Version> {
    let meta = file.metadata().with_context(|| cannot_read(path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    Ok(Version {
        bytes,
        id: (meta.dev(), meta.ino()),
        owner: (meta.uid(), meta.gid()),
        mode: meta.mode() & 0o7777,
        acl: read_acl(file).with_context(|| cannot_read(path))?,
    })
}

pub(crate) fn read_acl(file: &File) -> io::Result<Option<Vec<u8>>> {
    let len = match sys::fgetxattr_query(file, ACL) {
        Ok(len) => len,
        Err(Errno::NODATA | Errno::NOTSUP) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let mut acl = vec![0; len];
    let len = sys::fgetxattr(file, ACL, &mut acl[..])?;
    acl.truncate(len);
    Ok(Some(acl))
}

pub(crate) fn cannot_read(path: &Path) -> String {
    format!("cannot read {}", path.display())
}

/// A new file in a [`Dir`], removed again unless kept.
struct Staged<'a> {
    dir: &'a Dir,
    name: String,
    target: PathBuf,
    file: File,
    keep: bool,
}

impl<'a> Staged<'a> {
    /// A hidden name next to `name`.
    fn name(name: &str, nanos: impl std::fmt::Display, attempt: u32) -> String {
        format!(".{name}.holo-{}-{nanos}-{attempt}", std::process::id())
    }

    fn create(dir: &'a Dir, name: &str, mode: u32) -> Result<Self> {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.subsec_nanos());
        let target = dir.path(name);
        let mut last = Errno::EXIST;
        for attempt in 0..8_u32 {
            let staged = Self::name(name, nanos, attempt);
            match sys::openat(&dir.fd, staged.as_str(), flags, Mode::from_raw_mode(mode)) {
                Ok(fd) => {
                    return Ok(Self {
                        dir,
                        name: staged,
                        target,
                        file: File::from(fd),
                        keep: false,
                    });
                }
                Err(Errno::EXIST) => last = Errno::EXIST,
                Err(err) => {
                    last = err;
                    break;
                }
            }
        }
        Err(io::Error::from(last)).with_context(|| {
            format!(
                "cannot write next to {}; run holo as a user who can write to it",
                target.display()
            )
        })
    }

    fn write(&mut self, contents: &[u8]) -> Result<()> {
        self.file.write_all(contents).with_context(|| self.failed())
    }

    fn failed(&self) -> String {
        format!(
            "failed to write the new version of {}",
            self.target.display()
        )
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = sys::unlinkat(&self.dir.fd, self.name.as_str(), AtFlags::empty());
        }
    }
}

/// Gives the new file the owner, group, ACL and mode of the old one, in that
/// order, so the staged file is never more open than the old one. Fails when
/// it can't.
fn keep_attributes(new: &File, old: &Version, path: &Path) -> Result<()> {
    let keep = || {
        format!(
            "cannot keep the owner, group and mode of {}",
            path.display()
        )
    };
    let meta = new.metadata().with_context(keep)?;
    let (uid, gid) = old.owner;
    if (meta.uid(), meta.gid()) != old.owner {
        fchown(new, Some(uid), Some(gid)).with_context(keep)?;
    }
    let acl = match &old.acl {
        Some(acl) => sys::fsetxattr(new, ACL, acl, XattrFlags::empty()),
        None => match sys::fremovexattr(new, ACL) {
            Err(Errno::NODATA | Errno::NOTSUP) => Ok(()),
            other => other,
        },
    };
    acl.map_err(io::Error::from)
        .with_context(|| format!("cannot keep the access ACL of {}", path.display()))?;
    new.set_permissions(Permissions::from_mode(old.mode))
        .with_context(keep)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::RefCell;
    use std::os::unix::fs::symlink;

    use super::*;
    use tempfile::TempDir;

    #[test]
    fn a_snapshot_puts_files_back_and_removes_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        let (kept, new) = (dir.path().join("kept.yml"), dir.path().join("new.yml"));
        fs::write(&kept, "old\n").unwrap();
        let snapshot = Snapshot::take([kept.clone(), new.clone()]).unwrap();
        fs::write(&kept, "changed\n").unwrap();
        fs::write(&new, "made\n").unwrap();
        snapshot.restore().unwrap();
        assert_eq!(fs::read_to_string(&kept).unwrap(), "old\n");
        assert!(!new.exists());
        // Restoring again changes nothing.
        snapshot.restore().unwrap();
        assert!(!new.exists());
    }

    type Hook = Box<dyn Fn()>;

    thread_local! {
        /// Runs in [`Dir::replace`] between its last check and the commit,
        /// to change the file at that moment. Each test has its own thread.
        static BEFORE_COMMIT: RefCell<Option<Hook>> = RefCell::new(None);
    }

    thread_local! {
        /// Runs in [`Dir::replace`] between a commit that displaced another
        /// file and the swap back.
        static BETWEEN_SWAPS: RefCell<Option<Hook>> = RefCell::new(None);
    }

    pub(super) fn before_commit() {
        BEFORE_COMMIT.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
    }

    pub(super) fn between_swaps() {
        BETWEEN_SWAPS.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
    }

    thread_local! {
        /// Makes creates publish with `linkat`, as on a filesystem that can't
        /// rename without replacing.
        static LINK_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(super) fn link_only() -> bool {
        LINK_ONLY.with(std::cell::Cell::get)
    }

    /// Runs `hook` in the next [`Dir::replace`] of this thread, just before
    /// the commit.
    pub(crate) fn on_commit(hook: impl Fn() + 'static) {
        BEFORE_COMMIT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    pub(crate) fn entries(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    /// A service directory `stack/web` in a new temporary directory.
    fn service() -> (TempDir, PathBuf, Dir) {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("stack/web");
        fs::create_dir_all(&path).unwrap();
        let dir = Dir::open(&path).unwrap().unwrap();
        (tmp, path, dir)
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn replaces_the_file_and_leaves_no_temporary_file() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("out.yml");
        fs::write(&path, "old").unwrap();

        write_atomic(&path, "new").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(entries(tmp.path()), 1);
    }

    #[test]
    fn creates_a_file_only_when_the_name_is_free() {
        let (_tmp, path, dir) = service();
        let published = dir.create("a.yml", b"one\n").unwrap();
        assert!(published.unsynced.is_none());
        assert_eq!(fs::read_to_string(path.join("a.yml")).unwrap(), "one\n");
        assert!(dir.is_current("a.yml", &published.version));

        let err = dir.create("a.yml", b"two\n").unwrap_err();
        assert!(err.to_string().contains("appeared while"), "{err}");
        assert_eq!(fs::read_to_string(path.join("a.yml")).unwrap(), "one\n");
        assert_eq!(entries(&path), 1);
    }

    #[test]
    fn creates_through_a_link_where_rename_cannot_refuse() {
        LINK_ONLY.with(|only| only.set(true));
        let (_tmp, path, dir) = service();
        let published = dir.create("a.yml", b"one\n").unwrap();
        assert!(dir.is_current("a.yml", &published.version));
        assert!(dir.create("a.yml", b"two\n").is_err());
        assert_eq!(fs::read_to_string(path.join("a.yml")).unwrap(), "one\n");
        assert_eq!(entries(&path), 1);
    }

    #[test]
    fn a_link_in_the_way_is_not_replaced_by_a_create() {
        let (tmp, path, dir) = service();
        symlink(tmp.path().join("elsewhere"), path.join("a.yml")).unwrap();
        assert!(dir.create("a.yml", b"x").is_err());
        assert!(!tmp.path().join("elsewhere").exists());
        assert_eq!(entries(&path), 1);
    }

    #[test]
    fn replace_keeps_a_private_mode() {
        let (_tmp, path, dir) = service();
        let file = path.join("a.yml");
        fs::write(&file, "old\n").unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
        let old = dir.read("a.yml").unwrap().unwrap();
        let new = dir.replace("a.yml", &old, b"new\n").unwrap().version;
        assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");
        assert_eq!(mode(&file), 0o600);
        assert!(dir.is_current("a.yml", &new));
        assert_eq!(entries(&path), 1);
    }

    #[test]
    fn recreates_a_private_file_only_when_the_name_is_free() {
        let (_tmp, path, dir) = service();
        let file = path.join("a.yml");
        fs::write(&file, "old\n").unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
        let old = dir.read("a.yml").unwrap().unwrap();
        fs::remove_file(&file).unwrap();

        dir.recreate("a.yml", &old).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "old\n");
        assert_eq!(mode(&file), 0o600);

        fs::write(&file, "another save\n").unwrap();
        let err = dir.recreate("a.yml", &old).unwrap_err();
        assert!(err.to_string().contains("appeared while"), "{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "another save\n");
        assert_eq!(entries(&path), 1);
    }

    #[test]
    fn replace_refuses_a_file_whose_mode_changed() {
        let (_tmp, path, dir) = service();
        let file = path.join("a.yml");
        fs::write(&file, "old\n").unwrap();
        let old = dir.read("a.yml").unwrap().unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
        let err = dir.replace("a.yml", &old, b"new\n").unwrap_err();
        assert!(err.to_string().contains("changed while"), "{err}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "old\n");
        assert_eq!(entries(&path), 1);
    }

    #[test]
    fn keeps_a_save_that_comes_in_while_it_swaps_back() {
        let (_tmp, path, dir) = service();
        let file = path.join("a.yml");
        fs::write(&file, "old\n").unwrap();
        let old = dir.read("a.yml").unwrap().unwrap();
        // A save that replaces the file just before the commit makes holo
        // swap back, and a second one just before that swap is kept.
        let target = file.clone();
        on_commit(move || {
            fs::write(target.with_extension("one"), "first save\n").unwrap();
            fs::rename(target.with_extension("one"), &target).unwrap();
        });
        let second = file.clone();
        BETWEEN_SWAPS.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                fs::write(second.with_extension("two"), "second save\n").unwrap();
                fs::rename(second.with_extension("two"), &second).unwrap();
            }));
        });
        let err = dir.replace("a.yml", &old, b"new\n").unwrap_err();
        assert!(err.to_string().contains("the changed version is"), "{err}");
        // The first save is back in place, and the second is kept beside it.
        assert_eq!(fs::read_to_string(&file).unwrap(), "first save\n");
        let kept: Vec<String> = fs::read_dir(&path)
            .unwrap()
            .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect();
        assert!(kept.contains(&"second save\n".to_owned()), "{kept:?}");
        assert_eq!(entries(&path), 2);
    }

    #[test]
    fn refuses_contents_larger_than_it_reads() {
        let (_tmp, path, dir) = service();
        let big = vec![b'x'; usize::try_from(FILE_LIMIT).unwrap() + 1];
        let err = dir.create("a.yml", &big).unwrap_err();
        assert!(err.to_string().contains("would be larger"), "{err}");
        assert_eq!(entries(&path), 0);
    }

    #[test]
    fn removes_only_the_version_it_wrote() {
        let (_tmp, path, dir) = service();
        let written = dir.create("a.yml", b"mine\n").unwrap().version;
        fs::write(path.join("a.yml"), "theirs\n").unwrap();
        let err = dir.remove("a.yml", &written).unwrap_err();
        assert!(err.to_string().contains("changed while"), "{err}");
        assert_eq!(fs::read_to_string(path.join("a.yml")).unwrap(), "theirs\n");
        assert_eq!(entries(&path), 1);

        let current = dir.read("a.yml").unwrap().unwrap();
        dir.remove("a.yml", &current).unwrap();
        assert_eq!(entries(&path), 0);
    }

    #[test]
    fn reads_refuse_links_and_other_file_types() {
        let (tmp, path, dir) = service();
        assert!(dir.read("a.yml").unwrap().is_none());
        symlink(tmp.path().join("x"), path.join("a.yml")).unwrap();
        assert!(dir.read("a.yml").unwrap_err().to_string().contains("link"));
        fs::create_dir(path.join("b.yml")).unwrap();
        assert!(
            dir.read("b.yml")
                .unwrap_err()
                .to_string()
                .contains("not a regular file")
        );
    }

    #[test]
    fn a_linked_service_directory_is_not_opened_but_a_linked_root_is() {
        let (tmp, path, _dir) = service();
        let linked = tmp.path().join("stack/linked");
        symlink(&path, &linked).unwrap();
        assert!(Dir::open(&linked).unwrap().is_none());
        // A stack registered through a link.
        let root = tmp.path().join("registered");
        symlink(tmp.path().join("stack"), &root).unwrap();
        assert!(Dir::open(&root.join("web")).unwrap().is_some());
    }
}

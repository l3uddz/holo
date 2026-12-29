//! Directory-relative file operations that never follow symbolic links and
//! preserve owner, mode, and POSIX access ACLs on replacement.

use std::fmt;
use std::fs::{File, Permissions};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, fchown};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context as _, Result, bail, ensure};
use rustix::fs::{self as sys, AtFlags, CWD, FileType, Mode, OFlags, RenameFlags, XattrFlags};
use rustix::io::Errno;
use tracing::debug;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The largest file holo reads in a managed directory.
pub const FILE_LIMIT: u64 = 1024 * 1024;

/// Flags to open a directory that must not be a link.
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Flags to open a parent root, which may be a registered link to the
/// directory.
const ROOT_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// Flags to read a file that must not be a link. Opening a FIFO with them
/// never blocks; its type is checked on the descriptor.
const READ_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// Flags to stage a new temporary file without following symlinks or clobbering
/// an existing entry.
const STAGE_FLAGS: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::EXCL)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// The extended attribute that holds a file's access ACL.
pub const ACL: &str = "system.posix_acl_access";

/// A directory opened as a file descriptor so every later operation acts on
/// the exact directory that was checked.
#[derive(Debug)]
pub struct Dir {
    fd: OwnedFd,
    path: PathBuf,
}

/// What a name in a [`Dir`] is.
#[derive(Debug)]
pub enum Entry {
    /// Nothing has the name.
    Missing,
    /// A link, which holo never follows.
    Link,
    /// An open file, not yet known to be regular.
    File(File),
}

/// One version of a regular file: what holo read or wrote, so a later
/// write can tell whether the file changed meanwhile.
#[derive(Clone, PartialEq, Eq)]
pub struct Version {
    /// The file's contents.
    pub bytes: Vec<u8>,
    id: (u64, u64),
    owner: (u32, u32),
    mode: u32,
    /// The access ACL, if the file has one.
    acl: Option<Vec<u8>>,
}

impl fmt::Debug for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Version")
            .field("bytes_len", &self.bytes.len())
            .field("id", &self.id)
            .field("owner", &self.owner)
            .field("mode", &self.mode)
            .field("has_acl", &self.acl.is_some())
            .finish()
    }
}

/// A file that holo put in place. `unsynced` holds the error when its
/// directory could not be synced afterwards, so the new name may not
/// survive a crash.
#[derive(Debug)]
pub struct Published {
    /// The version of the file that was written.
    pub version: Version,
    /// Error from syncing the directory, if any.
    pub unsynced: Option<anyhow::Error>,
}

impl Dir {
    /// Opens the service directory `dir`. Gives `None` when `dir` itself is a
    /// symbolic link. Its parent root may be one.
    ///
    /// # Errors
    ///
    /// Fails when `dir` has no parent or name, or when opening either
    /// directory fails for a reason other than a symbolic link.
    pub fn open(dir: &Path) -> Result<Option<Self>> {
        let Some(name) = dir.file_name() else {
            bail!("{} is not a service directory", dir.display());
        };
        let root_path = crate::fs::parent_dir(dir);
        let root = sys::openat(CWD, root_path, ROOT_FLAGS, Mode::empty())
            .map_err(io::Error::from)
            .with_context(|| cannot_read(root_path))?;
        let Some(fd) = open_dir_nofollow(&root, Path::new(name), dir)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            fd,
            path: dir.to_owned(),
        }))
    }

    /// Opens the directory `dir`, following links, for a file that the user
    /// edits through its path.
    ///
    /// # Errors
    ///
    /// Fails when `dir` cannot be opened as a directory.
    pub fn open_following(dir: &Path) -> Result<Self> {
        let fd = sys::openat(CWD, dir, ROOT_FLAGS, Mode::empty())
            .map_err(io::Error::from)
            .with_context(|| cannot_read(dir))?;
        Ok(Self {
            fd,
            path: dir.to_owned(),
        })
    }

    /// The path of `name` in this directory, for messages.
    #[must_use]
    pub fn path(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// Opens `name` for reading without following a link.
    ///
    /// # Errors
    ///
    /// Fails when `name` is not a single file name or when opening `name` fails
    /// for a reason other than `ENOENT` or `ELOOP`.
    pub fn entry(&self, name: &str) -> Result<Entry> {
        check_entry_name(name)?;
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
    ///
    /// # Errors
    ///
    /// Fails when `name` is a link, is not a regular file, exceeds
    /// [`FILE_LIMIT`], or cannot be read.
    pub fn read(&self, name: &str) -> Result<Option<Version>> {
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
    ///
    /// # Errors
    ///
    /// Fails when `file` is not a regular file or its metadata or ACL cannot
    /// be read.
    pub fn version(&self, name: &str, file: &File, bytes: Vec<u8>) -> Result<Version> {
        version(file, bytes, &self.path(name))
    }

    /// Whether `name` is still `version`: the same regular file, with the
    /// same contents, owner, group, mode and ACL.
    #[must_use]
    pub fn is_current(&self, name: &str, version: &Version) -> bool {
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
    /// filesystem can't exchange, a plain rename follows the last check.
    ///
    /// # Errors
    ///
    /// Fails when `contents` exceeds [`FILE_LIMIT`], the staged write or
    /// attribute copy fails, or `name` changed while this command ran.
    pub fn replace(&self, name: &str, old: &Version, contents: &[u8]) -> Result<Published> {
        check_entry_name(name)?;
        self.check_size(name, contents)?;
        let mut staged = Staged::create(self, name, 0o600)?;
        staged.write(contents)?;
        keep_attributes(&staged.file, old, &self.path(name))?;
        staged.file.sync_all().with_context(|| staged.failed())?;
        let version = self.version(name, &staged.file, contents.to_vec())?;
        ensure!(self.is_current(name, old), self.changed(name));
        #[cfg(any(test, feature = "test-hooks"))]
        hooks::before_commit();
        self.exchange(name, (old, &version), &mut staged)?;
        Ok(self.published(version))
    }

    /// Creates `name` with `contents`, with the mode `0666` minus the umask.
    /// Fails, and changes nothing, when `name` exists by then.
    ///
    /// # Errors
    ///
    /// Fails when `contents` exceeds [`FILE_LIMIT`], the file already exists,
    /// or the write fails.
    pub fn create(&self, name: &str, contents: &[u8]) -> Result<Published> {
        check_entry_name(name)?;
        self.check_size(name, contents)?;
        let mut staged = Staged::create(self, name, 0o666)?;
        staged.write(contents)?;
        self.publish_new(name, contents, staged)
    }

    /// Puts back a deleted file with the contents, owner, group, mode and ACL
    /// of `old`. Fails, and changes nothing, when `name` exists by then.
    ///
    /// # Errors
    ///
    /// Fails when `old.bytes` exceeds [`FILE_LIMIT`], `name` already exists,
    /// or attribute restoration or writing fails.
    pub fn recreate(&self, name: &str, old: &Version) -> Result<Published> {
        check_entry_name(name)?;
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
    ///
    /// # Errors
    ///
    /// Fails when `name` cannot be removed or changed before removal.
    pub fn remove(&self, name: &str, version: &Version) -> Result<()> {
        check_entry_name(name)?;
        let path = self.path(name);
        let aside = Staged::aside_name(name);
        sys::renameat(&self.fd, name, &self.fd, aside.as_str())
            .map_err(io::Error::from)
            .with_context(|| format!("failed to remove {}", path.display()))?;
        if self.is_current(&aside, version) {
            return sys::unlinkat(&self.fd, aside.as_str(), AtFlags::empty())
                .map_err(io::Error::from)
                .with_context(|| format!("failed to remove {}", path.display()));
        }
        if restore_noreplace(&self.fd, aside.as_str(), name).is_err() {
            bail!(
                "{} changed while this command ran; the changed version is {aside} next to it",
                path.display()
            );
        }
        bail!(self.changed(name))
    }

    fn check_size(&self, name: &str, contents: &[u8]) -> Result<()> {
        ensure!(
            u64::try_from(contents.len()).is_ok_and(|len| len <= FILE_LIMIT),
            "{} would be larger than {FILE_LIMIT} bytes",
            self.path(name).display()
        );
        Ok(())
    }
}

fn check_entry_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name != "."
            && name != ".."
            && !name.contains('/')
            && !name.contains('\0'),
        "directory entry name `{name}` must be a single file name"
    );
    Ok(())
}

impl Dir {
    fn changed(&self, name: &str) -> String {
        format!(
            "{} changed while this command ran; run the command again",
            self.path(name).display()
        )
    }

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

    fn exchange(
        &self,
        name: &str,
        (old, new): (&Version, &Version),
        staged: &mut Staged<'_>,
    ) -> Result<()> {
        let (dir, tmp) = (&self.fd, staged.name.as_str());
        match sys::renameat_with(dir, tmp, dir, name, RenameFlags::EXCHANGE) {
            Ok(()) if self.is_current(tmp, old) => Ok(()),
            Ok(()) => {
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

    fn publish(&self, name: &str, staged: &mut Staged<'_>) -> Result<()> {
        let (dir, tmp) = (&self.fd, staged.name.as_str());
        let linked = match rename_noreplace(dir, tmp, name) {
            Ok(()) => {
                staged.keep = true;
                Ok(())
            }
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

fn rename_noreplace(dir: &OwnedFd, from: &str, to: &str) -> rustix::io::Result<()> {
    #[cfg(test)]
    if tests::link_only() {
        return Err(Errno::INVAL);
    }
    sys::renameat_with(dir, from, dir, to, RenameFlags::NOREPLACE)
}

fn restore_noreplace(dir: &OwnedFd, from: &str, to: &str) -> rustix::io::Result<()> {
    match rename_noreplace(dir, from, to) {
        Ok(()) => Ok(()),
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
            sys::linkat(dir, from, dir, to, AtFlags::empty())?;
            let _ = sys::unlinkat(dir, from, AtFlags::empty());
            Ok(())
        }
        Err(err) => Err(err),
    }
}

fn open_dir_nofollow(parent: impl AsFd, name: &Path, full: &Path) -> Result<Option<OwnedFd>> {
    match sys::openat(&parent, name, DIR_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::LOOP) => Ok(None),
        Err(Errno::NOTDIR) => {
            // Distinguish a non-directory entry (error) from a symbolic link
            // where a kernel reports ENOTDIR for O_DIRECTORY | O_NOFOLLOW.
            let is_link = sys::statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)
                .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink);
            if is_link {
                Ok(None)
            } else {
                Err(io::Error::from(Errno::NOTDIR)).with_context(|| cannot_read(full))
            }
        }
        Err(err) => Err(io::Error::from(err)).with_context(|| cannot_read(full)),
    }
}

/// Reads the rest of an open `file` into `bytes`, up to [`FILE_LIMIT`] bytes.
///
/// # Errors
///
/// Fails when reading fails or the file is larger than [`FILE_LIMIT`].
pub fn read_rest(file: &File, path: &Path, bytes: &mut Vec<u8>) -> Result<()> {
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

/// Reads the POSIX access ACL extended attribute from `file`, if present.
///
/// # Errors
///
/// Fails when querying or reading the extended attribute fails for a reason
/// other than `ENODATA` or `EOPNOTSUPP`.
pub fn read_acl(file: &File) -> io::Result<Option<Vec<u8>>> {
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

/// Standard error context for unreadable paths.
#[must_use]
pub fn cannot_read(path: &Path) -> String {
    format!("cannot read {}", path.display())
}

struct Staged<'a> {
    dir: &'a Dir,
    name: String,
    target: PathBuf,
    file: File,
    keep: bool,
}

impl<'a> Staged<'a> {
    fn name(name: &str, seq: u64, attempt: u32) -> String {
        format!(".{name}.holo-{}-{seq}-{attempt}", std::process::id())
    }

    fn aside_name(name: &str) -> String {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        format!(".{name}.holo-{}-removed-{seq}", std::process::id())
    }

    fn create(dir: &'a Dir, name: &str, mode: u32) -> Result<Self> {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let target = dir.path(name);
        let mut last = Errno::EXIST;
        for attempt in 0..8_u32 {
            let staged = Self::name(name, seq, attempt);
            match sys::openat(
                &dir.fd,
                staged.as_str(),
                STAGE_FLAGS,
                Mode::from_raw_mode(mode),
            ) {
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

#[cfg(any(test, feature = "test-hooks"))]
mod hooks {
    use std::cell::RefCell;

    type Hook = Box<dyn Fn()>;

    thread_local! {
        static BEFORE_COMMIT: RefCell<Option<Hook>> = RefCell::new(None);
    }

    pub(super) fn before_commit() {
        BEFORE_COMMIT.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
    }

    pub(super) fn set_on_commit(hook: impl Fn() + 'static) {
        BEFORE_COMMIT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }
}

/// Runs `hook` in the next [`Dir::replace`] on this thread, right before
/// committing the exchange. Available only under `test-hooks`.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
pub fn on_commit(hook: impl Fn() + 'static) {
    hooks::set_on_commit(hook);
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::fs;
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    type Hook = Box<dyn Fn()>;

    thread_local! {
        static BETWEEN_SWAPS: RefCell<Option<Hook>> = RefCell::new(None);
        static LINK_ONLY: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn between_swaps() {
        BETWEEN_SWAPS.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
    }

    pub(super) fn link_only() -> bool {
        LINK_ONLY.with(Cell::get)
    }

    fn entries(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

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
        let root = tmp.path().join("registered");
        symlink(tmp.path().join("stack"), &root).unwrap();
        assert!(Dir::open(&root.join("web")).unwrap().is_some());
    }

    #[test]
    fn version_debug_omits_contents() {
        let (_tmp, _path, dir) = service();
        let secret = b"TOKEN=super-secret-value\n";
        let published = dir.create("secret.yml", secret).unwrap();
        let debug_out = format!("{published:?}");
        assert!(debug_out.contains("bytes_len: 25"), "{debug_out}");
        assert!(!debug_out.contains("super-secret-value"), "{debug_out}");
        assert!(!debug_out.contains("TOKEN"), "{debug_out}");
        assert!(
            !debug_out.contains(&format!("{:?}", secret.as_slice())),
            "{debug_out}"
        );
    }

    #[test]
    fn dir_rejects_nested_and_invalid_names() {
        let (_tmp, _path, dir) = service();
        let version = dir.create("ok.yml", b"ok\n").unwrap().version;
        for bad in ["", ".", "..", "sub/file", "../escape", "a\0b"] {
            assert!(dir.entry(bad).is_err(), "entry accepted {bad:?}");
            assert!(dir.read(bad).is_err(), "read accepted {bad:?}");
            assert!(dir.create(bad, b"x").is_err(), "create accepted {bad:?}");
            assert!(
                dir.replace(bad, &version, b"x").is_err(),
                "replace accepted {bad:?}"
            );
            assert!(
                dir.recreate(bad, &version).is_err(),
                "recreate accepted {bad:?}"
            );
            assert!(
                dir.remove(bad, &version).is_err(),
                "remove accepted {bad:?}"
            );
        }
    }

    #[test]
    fn remove_restores_changed_file_through_link_fallback_and_uses_unique_aside_names() {
        LINK_ONLY.with(|only| only.set(true));
        let (_tmp, path, dir) = service();
        let written = dir.create("a.yml", b"mine\n").unwrap().version;
        fs::write(path.join("a.yml"), "theirs\n").unwrap();

        let err = dir.remove("a.yml", &written).unwrap_err();
        assert!(err.to_string().contains("changed while"), "{err}");
        assert!(!err.to_string().contains("next to it"), "{err}");
        assert_eq!(fs::read_to_string(path.join("a.yml")).unwrap(), "theirs\n");
        assert_eq!(entries(&path), 1);

        let first = Staged::aside_name("a.yml");
        let second = Staged::aside_name("a.yml");
        assert_ne!(first, second);
        LINK_ONLY.with(|only| only.set(false));
    }

    #[test]
    fn open_distinguishes_regular_file_notdir_from_symlink_and_handles_bare_relative() {
        let (tmp, path, _dir) = service();
        let regular = tmp.path().join("stack/not-a-dir");
        fs::write(&regular, "file").unwrap();
        let err = Dir::open(&regular).unwrap_err();
        assert!(
            err.to_string().contains("cannot read"),
            "regular file should error, not return None: {err:#}"
        );

        let dangling = tmp.path().join("stack/dangling-link");
        symlink(tmp.path().join("missing"), &dangling).unwrap();
        assert!(Dir::open(&dangling).unwrap().is_none());

        let file_link = tmp.path().join("stack/file-link");
        symlink(&regular, &file_link).unwrap();
        assert!(Dir::open(&file_link).unwrap().is_none());

        // Bare relative path (`parent()` is `""`, `parent_dir()` is `"."`).
        assert_eq!(crate::fs::parent_dir(Path::new("web")), Path::new("."));
        let root_fd = sys::openat(CWD, Path::new("."), ROOT_FLAGS, Mode::empty()).unwrap();
        assert!(
            open_dir_nofollow(&root_fd, Path::new("src"), Path::new("src"),)
                .unwrap()
                .is_some()
        );
        // `Dir::open("src")` works directly from the crate root without changing cwd.
        assert!(Dir::open(Path::new("src")).unwrap().is_some());
        let _ = path;
    }

    #[test]
    fn read_accepts_exact_file_limit_and_rejects_one_byte_over() {
        let (_tmp, path, dir) = service();
        let limit = usize::try_from(FILE_LIMIT).unwrap();
        fs::write(path.join("exact.yml"), vec![b'a'; limit]).unwrap();
        let exact = dir.read("exact.yml").unwrap().unwrap();
        assert_eq!(exact.bytes.len(), limit);

        fs::write(path.join("over.yml"), vec![b'a'; limit + 1]).unwrap();
        let err = dir.read("over.yml").unwrap_err();
        assert!(err.to_string().contains("is larger than"), "{err:#}");
    }

    /// Builds a minimal valid POSIX v2 extended access ACL (`u::rw-`, `u:<uid>:r--`, `g::r--`, `m::r--`, `o::---`).
    fn extended_access_acl(uid: u32) -> Vec<u8> {
        let mut raw_acl = Vec::with_capacity(44);
        raw_acl.extend_from_slice(&2_u32.to_le_bytes());
        for (tag, perm, id) in [
            (0x01_u16, 6_u16, u32::MAX),
            (0x02_u16, 4_u16, uid),
            (0x04_u16, 4_u16, u32::MAX),
            (0x10_u16, 4_u16, u32::MAX),
            (0x20_u16, 0_u16, u32::MAX),
        ] {
            raw_acl.extend_from_slice(&tag.to_le_bytes());
            raw_acl.extend_from_slice(&perm.to_le_bytes());
            raw_acl.extend_from_slice(&id.to_le_bytes());
        }
        raw_acl
    }

    #[test]
    fn replace_preserves_non_private_mode_and_access_acl() {
        let (_tmp, path, dir) = service();
        let file = path.join("a.yml");
        fs::write(&file, "old\n").unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();

        let plain = File::open(&file).unwrap();
        // Clear any access ACL inherited from a TMPDIR default ACL before verifying None.
        match sys::fremovexattr(&plain, ACL) {
            Ok(()) | Err(Errno::NODATA | Errno::NOTSUP) => {}
            Err(err) => panic!("unexpected fremovexattr error: {err}"),
        }
        assert_eq!(read_acl(&plain).unwrap(), None);

        let raw_acl = extended_access_acl(rustix::process::geteuid().as_raw());
        let acl_supported = match sys::fsetxattr(&plain, ACL, &raw_acl, XattrFlags::empty()) {
            Ok(()) => true,
            Err(Errno::NOTSUP) => false,
            Err(err) => panic!("unexpected fsetxattr error: {err}"),
        };
        if acl_supported {
            assert_eq!(
                read_acl(&plain).unwrap().as_deref(),
                Some(raw_acl.as_slice())
            );
        }

        let old = dir.read("a.yml").unwrap().unwrap();
        dir.replace("a.yml", &old, b"new\n").unwrap();
        assert_eq!(mode(&file), 0o640);
        if acl_supported {
            let replaced = File::open(&file).unwrap();
            assert_eq!(
                read_acl(&replaced).unwrap().as_deref(),
                Some(raw_acl.as_slice())
            );
        }
    }

    #[test]
    fn keep_attributes_updates_or_rejects_mismatched_owner() {
        let (_tmp, path, dir) = service();
        let file = path.join("a.yml");
        fs::write(&file, "old\n").unwrap();
        let mut mismatched = dir.read("a.yml").unwrap().unwrap();
        let staged = Staged::create(&dir, "owner.yml", 0o600).unwrap();

        if rustix::process::geteuid().is_root() {
            mismatched.owner = (65_534, 65_534);
            match keep_attributes(&staged.file, &mismatched, &path.join("owner.yml")) {
                Ok(()) => assert_eq!(staged.file.metadata().unwrap().uid(), 65_534),
                Err(err) => assert!(err.to_string().contains("cannot keep the owner"), "{err:#}"),
            }
        } else {
            mismatched.owner = (0, 0);
            let err =
                keep_attributes(&staged.file, &mismatched, &path.join("owner.yml")).unwrap_err();
            assert!(err.to_string().contains("cannot keep the owner"), "{err:#}");
        }
    }

    #[test]
    fn staged_creates_distinct_hidden_files_with_expected_error_message() {
        let (_tmp, path, dir) = service();
        assert_eq!(
            Staged::name("a.yml", 7, 2),
            format!(".a.yml.holo-{}-7-2", std::process::id())
        );
        let first = Staged::create(&dir, "a.yml", 0o600).unwrap();
        let second = Staged::create(&dir, "a.yml", 0o600).unwrap();
        assert_ne!(first.name, second.name);
        assert!(first.name.starts_with(".a.yml.holo-"), "{}", first.name);
        assert!(
            rustix::io::fcntl_getfd(&first.file)
                .unwrap()
                .contains(rustix::io::FdFlags::CLOEXEC)
        );
        assert_eq!(
            first.failed(),
            format!(
                "failed to write the new version of {}",
                path.join("a.yml").display()
            )
        );
    }
}

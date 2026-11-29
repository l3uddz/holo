//! Managed template files: a `compose.yml` made from a built-in template,
//! whose first line records the template, its version, the service name, and
//! the SHA-256 of the rest of the file:
//!
//! ```text
//! # holo-template: template=dockflare version=1 service=dockflare sha256=<hex>
//! ```
//!
//! `holo update` rewrites such a file when this holo has a newer version of
//! its template, unless the checksum shows a hand edit. Header values are
//! checked before use, and never appear in an error unless they passed.

use std::fs::{File, Permissions};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, fchown};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use rustix::fs::{self as sys, AtFlags, CWD, Mode, OFlags, RenameFlags, XattrFlags};
use rustix::io::Errno;
use sha2::{Digest as _, Sha256};
use tracing::debug;

use crate::scaffold::Template;
use crate::stack::{SERVICE_FILE, is_dns_label};

/// What a managed file's first line starts with.
const MARKER: &[u8] = b"# holo-template:";

/// The most holo reads of a first line.
const FIRST_LINE_LIMIT: u64 = 512;

/// The largest managed file holo reads.
const FILE_LIMIT: u64 = 1024 * 1024;

/// The longest template name.
const TEMPLATE_NAME_LIMIT: usize = 32;

/// The parsed first line of a managed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) template: String,
    pub(crate) version: u32,
    pub(crate) service: String,
    pub(crate) sha256: String,
}

impl Header {
    /// Parses a first line, without its line end. Any deviation from the
    /// exact format gives `None`.
    pub(crate) fn parse(line: &str) -> Option<Self> {
        let mut fields = line.strip_prefix("# holo-template: ")?.split(' ');
        let mut field = |key: &str| fields.next()?.strip_prefix(key);
        let header = Self {
            template: field("template=")
                .filter(|name| is_template_name(name))?
                .to_owned(),
            version: field("version=").and_then(decimal)?,
            service: field("service=")
                .filter(|name| is_dns_label(name))?
                .to_owned(),
            sha256: field("sha256=").filter(|hex| is_sha256(hex))?.to_owned(),
        };
        fields.next().is_none().then_some(header)
    }

    pub(crate) fn render(&self) -> String {
        format!(
            "# holo-template: template={} version={} service={} sha256={}",
            self.template, self.version, self.service, self.sha256
        )
    }
}

fn is_template_name(name: &str) -> bool {
    (1..=TEMPLATE_NAME_LIMIT).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn decimal(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn is_sha256(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The managed file for `template` and the service `name`: its header line,
/// then the rendered template.
pub(crate) fn managed(template: Template, name: &str) -> String {
    let body = template.render(name);
    let header = Header {
        template: template.name().to_owned(),
        version: template.version(),
        service: name.to_owned(),
        sha256: sha256(body.as_bytes()),
    };
    format!("{}\n{body}", header.render())
}

/// A managed file as read, with the service directory it was found in, so a
/// later write goes to that directory and can tell whether the file changed.
#[derive(Debug)]
pub(crate) struct Inspected {
    pub(crate) header: Header,
    /// Whether the body no longer matches the header's checksum.
    pub(crate) edited: bool,
    /// The file's path, for messages.
    path: PathBuf,
    bytes: Vec<u8>,
    id: (u64, u64),
    /// The service directory, opened without following a link.
    dir: OwnedFd,
    owner: (u32, u32),
    mode: u32,
    /// The file's access ACL, if it has one.
    acl: Option<Vec<u8>>,
}

/// Flags to open a directory that must not be a link.
const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// Flags to read a file that must not be a link. Opening a FIFO with them
/// never blocks; its type is checked on the descriptor.
const READ_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// The extended attribute that holds a file's access ACL.
const ACL: &str = "system.posix_acl_access";

/// Reads the `compose.yml` in `dir`, a service directory. Gives `None` for a
/// file that isn't managed, and an error for a managed file behind a link,
/// another file type, a malformed header, or a read error.
pub(crate) fn inspect(dir: &Path) -> Result<Option<Inspected>> {
    let path = dir.join(SERVICE_FILE);
    let (Some(group), Some(name)) = (dir.parent(), dir.file_name()) else {
        bail!("{} is not a service directory", dir.display());
    };
    // The group directory, the service directory and the file are each
    // opened without following a link, relative to the one before.
    let Some(group) = open(CWD, group, DIR_FLAGS)? else {
        return refuse_if_managed(&path);
    };
    let Some(dir) = open(&group, Path::new(name), DIR_FLAGS)? else {
        return refuse_if_managed(&path);
    };
    let Some(file) = open(&dir, Path::new(SERVICE_FILE), READ_FLAGS)? else {
        return refuse_if_managed(&path);
    };
    let file = File::from(file);
    let meta = file.metadata().with_context(|| cannot_read(&path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let Some(bytes) = read_managed(&file, &path)? else {
        return Ok(None);
    };
    let (header, edited) = parse(&bytes, FIRST_LINE_LIMIT)
        .ok_or_else(|| anyhow!("{} has a malformed holo-template header", path.display()))?;
    let acl = read_acl(&file).with_context(|| cannot_read(&path))?;
    Ok(Some(Inspected {
        header,
        edited,
        bytes,
        id: (meta.dev(), meta.ino()),
        dir,
        owner: (meta.uid(), meta.gid()),
        mode: meta.mode() & 0o7777,
        acl,
        path,
    }))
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

/// The whole of a managed `file`, or `None` when its first line has no
/// marker. Only the first line of an unmanaged file is read.
fn read_managed(file: &File, path: &Path) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    file.take(FIRST_LINE_LIMIT)
        .read_to_end(&mut bytes)
        .with_context(|| cannot_read(path))?;
    if !bytes.starts_with(MARKER) {
        return Ok(None);
    }
    file.take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .with_context(|| cannot_read(path))?;
    ensure!(
        u64::try_from(bytes.len()).is_ok_and(|len| len <= FILE_LIMIT),
        "{} is larger than {FILE_LIMIT} bytes",
        path.display()
    );
    Ok(Some(bytes))
}

fn read_acl(file: &File) -> io::Result<Option<Vec<u8>>> {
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

/// A `compose.yml` that is a link, or lies behind one. holo never writes
/// through a link, so a managed one is an error. Only the first line of a
/// regular file is read, to tell.
fn refuse_if_managed(path: &Path) -> Result<Option<Inspected>> {
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = sys::openat(CWD, path, flags, Mode::empty())
        .map(File::from)
        .map_err(io::Error::from)
        .with_context(|| cannot_read(path))?;
    let meta = file.metadata().with_context(|| cannot_read(path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    if read_managed(&file, path)?.is_some() {
        bail!(
            "{} is a managed file behind a link, which holo never writes through",
            path.display()
        );
    }
    Ok(None)
}

/// The header of a managed file's `bytes`, and whether its body was edited.
/// The first line must end with an LF within `limit` bytes.
fn parse(bytes: &[u8], limit: u64) -> Option<(Header, bool)> {
    let end = bytes.iter().position(|&b| b == b'\n')?;
    if u64::try_from(end).ok()? >= limit {
        return None;
    }
    let line = bytes[..end].strip_suffix(b"\r").unwrap_or(&bytes[..end]);
    let header = Header::parse(std::str::from_utf8(line).ok()?)?;
    let edited = sha256(&bytes[end + 1..]) != header.sha256;
    Some((header, edited))
}

fn cannot_read(path: &Path) -> String {
    format!("cannot read {}", path.display())
}

/// What `holo update` does with a managed file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Its version is this holo's or newer.
    Current,
    /// An older version, unchanged since holo wrote it.
    Update { template: Template, to: u32 },
    /// An older version with hand edits.
    Edited { template: Template, to: u32 },
    /// A template this holo doesn't have.
    Unknown,
}

/// What to do with a managed file with `header`, `edited` or not.
pub(crate) fn plan(header: &Header, edited: bool) -> Action {
    let Some(template) = Template::from_name(&header.template) else {
        return Action::Unknown;
    };
    let to = template.version();
    if header.version >= to {
        Action::Current
    } else if edited {
        Action::Edited { template, to }
    } else {
        Action::Update { template, to }
    }
}

/// Replaces the managed file with `contents`, in the service directory that
/// [`inspect`] opened. Fails, and leaves the file as it is, when it is no
/// longer the one that `inspect` read.
///
/// The new file is swapped in with one atomic exchange, so a save that
/// replaced the file just before is found and put back. Where the
/// filesystem can't exchange, a plain rename follows the last check. A
/// program that writes into the same file at that moment isn't detected.
pub(crate) fn replace(file: &Inspected, contents: &str) -> Result<()> {
    let mut staged = Staged::create(file)?;
    staged
        .file
        .write_all(contents.as_bytes())
        .with_context(|| staged.failed())?;
    keep_attributes(&staged.file, file)?;
    staged.file.sync_all().with_context(|| staged.failed())?;
    ensure!(is_unchanged(file, Path::new(SERVICE_FILE)), changed(file));
    #[cfg(test)]
    tests::before_commit();
    commit(file, &mut staged)?;
    File::from(
        file.dir
            .try_clone()
            .with_context(|| cannot_read(&file.path))?,
    )
    .sync_all()
    .with_context(|| format!("failed to sync the directory of {}", file.path.display()))
}

/// A new file next to the managed one, removed again unless kept.
struct Staged<'a> {
    dir: BorrowedFd<'a>,
    name: String,
    file: File,
    path: &'a Path,
    keep: bool,
}

impl<'a> Staged<'a> {
    fn create(inspected: &'a Inspected) -> Result<Self> {
        let dir = inspected.dir.as_fd();
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.subsec_nanos());
        let mut last = Errno::EXIST;
        for attempt in 0..8_u32 {
            let name = format!(".compose.yml.holo-{}-{nanos}-{attempt}", std::process::id());
            match sys::openat(dir, name.as_str(), flags, Mode::from_raw_mode(0o600)) {
                Ok(fd) => {
                    return Ok(Self {
                        dir,
                        name,
                        file: File::from(fd),
                        path: &inspected.path,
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
                inspected.path.display()
            )
        })
    }

    fn failed(&self) -> String {
        format!("failed to write the new version of {}", self.path.display())
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = sys::unlinkat(self.dir, self.name.as_str(), AtFlags::empty());
        }
    }
}

/// Gives the new file the owner, group, mode and access ACL of the old one,
/// so the rewrite changes nobody's access. Fails when it can't.
fn keep_attributes(new: &File, old: &Inspected) -> Result<()> {
    let keep = || {
        format!(
            "cannot keep the owner, group and mode of {}",
            old.path.display()
        )
    };
    let meta = new.metadata().with_context(keep)?;
    let (uid, gid) = old.owner;
    if (meta.uid(), meta.gid()) != old.owner {
        fchown(new, Some(uid), Some(gid)).with_context(keep)?;
    }
    new.set_permissions(Permissions::from_mode(old.mode))
        .with_context(keep)?;
    let acl = match &old.acl {
        Some(acl) => sys::fsetxattr(new, ACL, acl, XattrFlags::empty()),
        None => match sys::fremovexattr(new, ACL) {
            Err(Errno::NODATA | Errno::NOTSUP) => Ok(()),
            other => other,
        },
    };
    acl.map_err(io::Error::from)
        .with_context(|| format!("cannot keep the access ACL of {}", old.path.display()))
}

/// Whether `name` in the service directory is still the file `inspect`
/// read: the same regular file, with the same bytes.
fn is_unchanged(file: &Inspected, name: &Path) -> bool {
    let Ok(Some(fd)) = open(&file.dir, name, READ_FLAGS) else {
        return false;
    };
    let current = File::from(fd);
    let same = current
        .metadata()
        .is_ok_and(|meta| meta.is_file() && (meta.dev(), meta.ino()) == file.id);
    let mut bytes = Vec::new();
    same && current.take(FILE_LIMIT + 1).read_to_end(&mut bytes).is_ok() && bytes == file.bytes
}

fn changed(file: &Inspected) -> String {
    format!(
        "{} changed while this command ran; run `holo update` again",
        file.path.display()
    )
}

/// Swaps the staged file in. When the file it displaced is not the one
/// `inspect` read, it swaps that file back and fails.
fn commit(file: &Inspected, staged: &mut Staged<'_>) -> Result<()> {
    let dir = staged.dir;
    let name = staged.name.as_str();
    match sys::renameat_with(dir, name, dir, SERVICE_FILE, RenameFlags::EXCHANGE) {
        // The staged name now holds the displaced file.
        Ok(()) if is_unchanged(file, Path::new(name)) => Ok(()),
        Ok(()) => {
            if sys::renameat_with(dir, name, dir, SERVICE_FILE, RenameFlags::EXCHANGE).is_err() {
                staged.keep = true;
                bail!(
                    "{} changed while this command ran, and holo replaced it; the changed \
                     version is {name} next to it",
                    file.path.display()
                );
            }
            bail!(changed(file))
        }
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
            debug!(
                "the filesystem can't exchange files; renaming over {}",
                file.path.display()
            );
            sys::renameat(dir, name, dir, SERVICE_FILE)
                .map_err(io::Error::from)
                .with_context(|| format!("failed to replace {}", file.path.display()))?;
            staged.keep = true;
            Ok(())
        }
        Err(err) => Err(io::Error::from(err))
            .with_context(|| format!("failed to replace {}", file.path.display())),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    type Hook = Box<dyn Fn()>;

    thread_local! {
        /// Runs in [`replace`] between its last check and the commit, to
        /// change the file at that moment. Each test has its own thread.
        static BEFORE_COMMIT: RefCell<Option<Hook>> = RefCell::new(None);
    }

    pub(super) fn before_commit() {
        BEFORE_COMMIT.with(|hook| {
            if let Some(hook) = hook.borrow().as_ref() {
                hook();
            }
        });
    }

    fn on_commit(hook: impl Fn() + 'static) {
        BEFORE_COMMIT.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    fn entries(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn header(version: u32, sha256: &str) -> String {
        format!(
            "# holo-template: template=dockflare version={version} service=dockflare sha256={sha256}"
        )
    }

    /// A service directory `core/dockflare` holding `contents` as its
    /// `compose.yml`.
    fn service(contents: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("core/dockflare");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(SERVICE_FILE), contents).unwrap();
        (tmp, dir)
    }

    /// A managed file at `version` with `body`.
    fn file_at(version: u32, body: &str) -> String {
        format!("{}\n{body}", header(version, &sha256(body.as_bytes())))
    }

    #[test]
    fn round_trips_the_header() {
        let line = header(7, HEX);
        let parsed = Header::parse(&line).unwrap();
        assert_eq!(parsed.render(), line);
        assert_eq!((parsed.version, parsed.service.as_str()), (7, "dockflare"));
        assert_eq!(Header::parse(&header(0, HEX)).unwrap().version, 0);
    }

    #[test]
    fn refuses_malformed_headers() {
        let good = header(1, HEX);
        let cases = [
            good.replace(" service=dockflare", ""),
            format!("{good} extra=1"),
            good.replace(
                "template=dockflare version=1",
                "version=1 template=dockflare",
            ),
            good.replace("version=1", "version=one"),
            good.replace("version=1", "version=99999999999"),
            good.replace("version=1", "version=+1"),
            good.replace("service=dockflare", "service=a$b"),
            good.replace("service=dockflare", "service=Dockflare"),
            good.replace("template=dockflare", "template=Dock_flare"),
            good.replace(
                "template=dockflare",
                &format!("template={}", "a".repeat(33)),
            ),
            good.replace(HEX, &HEX.to_uppercase()),
            good.replace(HEX, &HEX[..63]),
            good.replace("# holo-template: ", "# holo-template:  "),
        ];
        for line in cases {
            assert_eq!(Header::parse(&line), None, "{line}");
        }
    }

    #[test]
    fn hashes_the_body_only() {
        let body = "services: {}\n";
        let (header_line, edited) = parse(file_at(0, body).as_bytes(), FIRST_LINE_LIMIT).unwrap();
        assert!(!edited);
        assert_eq!(header_line.sha256, sha256(body.as_bytes()));
        // A CRLF header line is fine; the body is hashed as it is.
        let crlf = file_at(0, body).replacen('\n', "\r\n", 1);
        assert!(!parse(crlf.as_bytes(), FIRST_LINE_LIMIT).unwrap().1);
        let crlf_body = file_at(0, body).replace("{}\n", "{}\r\n");
        assert!(parse(crlf_body.as_bytes(), FIRST_LINE_LIMIT).unwrap().1);
        let no_newline = file_at(0, body).trim_end().to_owned();
        assert!(parse(no_newline.as_bytes(), FIRST_LINE_LIMIT).unwrap().1);
        // No line end at all is malformed.
        assert!(parse(header(0, HEX).as_bytes(), FIRST_LINE_LIMIT).is_none());
        // Nor is a first line whose LF comes after the first 512 bytes.
        let long = format!("{}{}\n{body}", header(0, HEX), " ".repeat(512));
        assert!(parse(long.as_bytes(), FIRST_LINE_LIMIT).is_none());
    }

    #[test]
    fn plans_each_state() {
        let current = Template::Dockflare.version();
        let body = Template::Dockflare.render("dockflare");
        let at = |version: u32| Header {
            template: "dockflare".to_owned(),
            version,
            service: "dockflare".to_owned(),
            sha256: sha256(body.as_bytes()),
        };
        let template = Template::Dockflare;
        assert_eq!(plan(&at(current), false), Action::Current);
        assert_eq!(plan(&at(current), true), Action::Current);
        assert_eq!(plan(&at(current + 1), true), Action::Current);
        assert_eq!(
            plan(&at(0), false),
            Action::Update {
                template,
                to: current
            }
        );
        assert_eq!(
            plan(&at(0), true),
            Action::Edited {
                template,
                to: current
            }
        );
        let mut unknown = at(0);
        unknown.template = "caddy".to_owned();
        assert_eq!(plan(&unknown, false), Action::Unknown);
    }

    #[test]
    fn inspects_only_managed_regular_files() {
        let (_tmp, dir) = service(file_at(0, "services: {}\n").as_bytes());
        let file = inspect(&dir).unwrap().unwrap();
        assert!(!file.edited);

        // Unmanaged files are never read in full, whatever they hold.
        let mut big = b"services:\n".to_vec();
        big.resize(2 * 1024 * 1024, 0xff);
        let (_tmp, dir) = service(&big);
        assert!(inspect(&dir).unwrap().is_none());
        let (_tmp, dir) = service(format!("services: {{}}\n{}\n", header(0, HEX)).as_bytes());
        assert!(inspect(&dir).unwrap().is_none());

        let (_tmp, dir) = service(header(0, HEX).as_bytes());
        let err = inspect(&dir).unwrap_err();
        assert!(
            err.to_string().contains("malformed holo-template header"),
            "{err}"
        );
        let (_tmp, dir) = service(
            header(0, HEX)
                .replace("dockflare sha", "a$b sha")
                .as_bytes(),
        );
        let err = inspect(&dir).unwrap_err();
        assert!(!err.to_string().contains("a$b"), "{err}");
    }

    #[test]
    fn refuses_managed_files_behind_links() {
        let (tmp, dir) = service(file_at(0, "x\n").as_bytes());
        let real = tmp.path().join("real.yml");
        fs::rename(dir.join(SERVICE_FILE), &real).unwrap();
        symlink(&real, dir.join(SERVICE_FILE)).unwrap();
        let behind_link = |dir: &Path| inspect(dir).unwrap_err().to_string();
        assert!(behind_link(&dir).contains("behind a link"));
        // An unmanaged file behind a link is no concern of holo's.
        fs::write(&real, "services: {}\n").unwrap();
        assert!(inspect(&dir).unwrap().is_none());

        let (tmp, dir) = service(file_at(0, "x\n").as_bytes());
        let linked = tmp.path().join("core/linked");
        symlink(&dir, &linked).unwrap();
        assert!(behind_link(&linked).contains("behind a link"));
        let group = tmp.path().join("app");
        symlink(tmp.path().join("core"), &group).unwrap();
        assert!(behind_link(&group.join("dockflare")).contains("behind a link"));
    }

    #[test]
    fn refuses_other_file_types() {
        let (_tmp, dir) = service(b"");
        fs::remove_file(dir.join(SERVICE_FILE)).unwrap();
        mkfifo(&dir.join(SERVICE_FILE));
        assert!(
            inspect(&dir)
                .unwrap_err()
                .to_string()
                .contains("not a regular file")
        );
    }

    #[test]
    fn replaces_only_the_file_it_read() {
        let (_tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let path = dir.join(SERVICE_FILE);
        fs::set_permissions(&path, Permissions::from_mode(0o640)).unwrap();
        let file = inspect(&dir).unwrap().unwrap();
        replace(&file, "new\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(entries(&dir), 1);
        assert!(inspect(&dir).unwrap().is_none());
    }

    fn assert_refused(dir: &Path, err: &anyhow::Error, kept: &str) {
        assert!(
            err.to_string().contains("changed while this command ran"),
            "{err}"
        );
        assert_eq!(fs::read_to_string(dir.join(SERVICE_FILE)).unwrap(), kept);
        assert_eq!(entries(dir), 1);
    }

    #[test]
    fn refuses_a_file_changed_before_the_last_check() {
        let (_tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let file = inspect(&dir).unwrap().unwrap();
        let edit = file_at(0, "edited meanwhile\n");
        fs::write(dir.join(SERVICE_FILE), &edit).unwrap();
        let err = replace(&file, "new\n").unwrap_err();
        assert_refused(&dir, &err, &edit);
    }

    #[test]
    fn puts_back_a_file_saved_during_the_commit() {
        // An editor that saves through a new file and a rename.
        let (_tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let file = inspect(&dir).unwrap().unwrap();
        let saved = dir.join("saved.tmp");
        let target = dir.join(SERVICE_FILE);
        on_commit(move || {
            fs::write(&saved, "saved meanwhile\n").unwrap();
            fs::rename(&saved, &target).unwrap();
        });
        let err = replace(&file, "new\n").unwrap_err();
        assert_refused(&dir, &err, "saved meanwhile\n");

        // An editor that writes into the same file.
        let (_tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let file = inspect(&dir).unwrap().unwrap();
        let target = dir.join(SERVICE_FILE);
        on_commit(move || fs::write(&target, "written meanwhile\n").unwrap());
        let err = replace(&file, "new\n").unwrap_err();
        assert_refused(&dir, &err, "written meanwhile\n");
    }

    #[test]
    fn writes_only_in_the_directory_it_checked() {
        // After the check, the service directory moves, and a link to
        // another directory takes its place.
        let (tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let file = inspect(&dir).unwrap().unwrap();
        let moved = tmp.path().join("moved");
        let other = tmp.path().join("other");
        fs::create_dir(&other).unwrap();
        fs::write(other.join(SERVICE_FILE), "other\n").unwrap();
        fs::rename(&dir, &moved).unwrap();
        symlink(&other, &dir).unwrap();
        replace(&file, "new\n").unwrap();
        assert_eq!(
            fs::read_to_string(other.join(SERVICE_FILE)).unwrap(),
            "other\n"
        );
        assert_eq!(entries(&other), 1);
        assert_eq!(
            fs::read_to_string(moved.join(SERVICE_FILE)).unwrap(),
            "new\n"
        );
    }

    #[test]
    fn a_fifo_swapped_in_never_blocks() {
        let (_tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let file = inspect(&dir).unwrap().unwrap();
        fs::remove_file(dir.join(SERVICE_FILE)).unwrap();
        mkfifo(&dir.join(SERVICE_FILE));
        let err = replace(&file, "new\n").unwrap_err();
        assert!(err.to_string().contains("changed while"), "{err}");
        assert_eq!(entries(&dir), 1);
    }

    fn mkfifo(path: &Path) {
        let status = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// A group of this user's other than the one new files get.
    fn other_group(file: &Path) -> Option<u32> {
        let out = std::process::Command::new("id").arg("-G").output().ok()?;
        let current = fs::metadata(file).ok()?.gid();
        String::from_utf8(out.stdout)
            .ok()?
            .split_whitespace()
            .filter_map(|gid| gid.parse().ok())
            .find(|gid| *gid != current)
    }

    #[test]
    fn keeps_the_group_of_the_file() {
        let (_tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let path = dir.join(SERVICE_FILE);
        let Some(gid) = other_group(&path) else {
            eprintln!("skipped: this user is in only one group");
            return;
        };
        std::os::unix::fs::chown(&path, None, Some(gid)).unwrap();
        let file = inspect(&dir).unwrap().unwrap();
        replace(&file, "new\n").unwrap();
        assert_eq!(fs::metadata(&path).unwrap().gid(), gid);
    }

    #[test]
    fn keeps_the_access_acl_of_the_file() {
        let (_tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let path = dir.join(SERVICE_FILE);
        let uid = fs::metadata(&path).unwrap().uid();
        // The kernel's ACL format: a version, then (tag, permissions, id)
        // entries for the owner, one named user, the group, the mask and
        // others.
        let mut acl = 2_u32.to_le_bytes().to_vec();
        for (tag, perm, id) in [
            (0x01_u16, 6_u16, u32::MAX),
            (0x02, 6, uid),
            (0x04, 4, u32::MAX),
            (0x10, 6, u32::MAX),
            (0x20, 4, u32::MAX),
        ] {
            acl.extend(tag.to_le_bytes());
            acl.extend(perm.to_le_bytes());
            acl.extend(id.to_le_bytes());
        }
        let opened = File::open(&path).unwrap();
        match sys::fsetxattr(&opened, ACL, &acl, XattrFlags::empty()) {
            Err(Errno::NOTSUP) => {
                eprintln!("skipped: this filesystem has no ACLs");
                return;
            }
            other => other.unwrap(),
        }
        let acl = |path: &Path| read_acl(&File::open(path).unwrap()).unwrap();
        let before = acl(&path);
        assert!(before.is_some());
        let file = inspect(&dir).unwrap().unwrap();
        replace(&file, "new\n").unwrap();
        assert_eq!(acl(&path), before);
    }
}

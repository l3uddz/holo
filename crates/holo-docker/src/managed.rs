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

use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use sha2::{Digest as _, Sha256};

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

/// A managed file as read, so a later write can tell whether it changed.
#[derive(Debug)]
pub(crate) struct Inspected {
    pub(crate) header: Header,
    /// Whether the body no longer matches the header's checksum.
    pub(crate) edited: bool,
    bytes: Vec<u8>,
    id: (u64, u64),
}

/// Reads the `compose.yml` in `dir`, a service directory. Gives `None` for a
/// file that isn't managed, and an error for a managed file behind a link,
/// another file type, a malformed header, or a read error.
pub(crate) fn inspect(dir: &Path) -> Result<Option<Inspected>> {
    let path = dir.join(SERVICE_FILE);
    let group = dir.parent().context("a service directory has a group")?;
    let meta = fs::symlink_metadata(&path).with_context(|| cannot_read(&path))?;
    if is_link(group)? || is_link(dir)? || !meta.is_file() {
        return refuse_if_managed(&path);
    }
    let mut file = File::open(&path).with_context(|| cannot_read(&path))?;
    let opened = file.metadata().with_context(|| cannot_read(&path))?;
    let id = (opened.dev(), opened.ino());
    ensure!(
        id == (meta.dev(), meta.ino()),
        "{} changed while holo read it",
        path.display()
    );

    let mut bytes = Vec::new();
    (&mut file)
        .take(FIRST_LINE_LIMIT)
        .read_to_end(&mut bytes)
        .with_context(|| cannot_read(&path))?;
    if !bytes.starts_with(MARKER) {
        return Ok(None);
    }
    file.take(FILE_LIMIT + 1 - FIRST_LINE_LIMIT)
        .read_to_end(&mut bytes)
        .with_context(|| cannot_read(&path))?;
    ensure!(
        u64::try_from(bytes.len()).is_ok_and(|len| len <= FILE_LIMIT),
        "{} is larger than {FILE_LIMIT} bytes",
        path.display()
    );
    let (header, edited) = parse(&bytes, FIRST_LINE_LIMIT)
        .ok_or_else(|| anyhow!("{} has a malformed holo-template header", path.display()))?;
    Ok(Some(Inspected {
        header,
        edited,
        bytes,
        id,
    }))
}

fn is_link(path: &Path) -> Result<bool> {
    let meta = fs::symlink_metadata(path).with_context(|| cannot_read(path))?;
    Ok(meta.file_type().is_symlink())
}

/// A `compose.yml` that is a link, lies behind one, or isn't a regular file.
/// holo never writes through a link, so a managed one is an error. Only the
/// first line of a regular file is read, to tell; nothing else is opened.
fn refuse_if_managed(path: &Path) -> Result<Option<Inspected>> {
    let meta = fs::metadata(path).with_context(|| cannot_read(path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let mut first = Vec::new();
    File::open(path)
        .and_then(|file| file.take(FIRST_LINE_LIMIT).read_to_end(&mut first))
        .with_context(|| cannot_read(path))?;
    if first.starts_with(MARKER) {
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

pub(crate) fn plan(file: &Inspected) -> Action {
    let Some(template) = Template::from_name(&file.header.template) else {
        return Action::Unknown;
    };
    let to = template.version();
    if file.header.version >= to {
        Action::Current
    } else if file.edited {
        Action::Edited { template, to }
    } else {
        Action::Update { template, to }
    }
}

/// Replaces the `compose.yml` in `dir` with `contents`, through a new
/// temporary file in `dir`. Fails, and writes nothing, when the file is no
/// longer the one that [`inspect`] read.
pub(crate) fn replace(dir: &Path, file: &Inspected, contents: &str) -> Result<()> {
    let path = dir.join(SERVICE_FILE);
    let mut tmp = tempfile::Builder::new()
        .prefix(".compose.yml.")
        .tempfile_in(dir)
        .with_context(|| format!("cannot write to {}", dir.display()))?;
    tmp.write_all(contents.as_bytes())
        .and_then(|()| tmp.as_file().sync_all())
        .with_context(|| format!("failed to write a new file in {}", dir.display()))?;
    let meta = fs::symlink_metadata(&path).with_context(|| cannot_read(&path))?;
    let unchanged = meta.is_file()
        && (meta.dev(), meta.ino()) == file.id
        && fs::read(&path).is_ok_and(|bytes| bytes == file.bytes);
    if !unchanged {
        bail!(
            "{} changed while this command ran; run `holo update` again",
            path.display()
        );
    }
    tmp.as_file()
        .set_permissions(meta.permissions())
        .with_context(|| format!("failed to write a new file in {}", dir.display()))?;
    tmp.persist(&path)
        .map_err(|err| err.error)
        .with_context(|| format!("failed to replace {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::Permissions;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    use super::*;

    const HEX: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn header(version: u32, sha256: &str) -> String {
        format!(
            "# holo-template: template=dockflare version={version} service=dockflare sha256={sha256}"
        )
    }

    /// A service directory `core/dockflare` holding `contents` as its
    /// `compose.yml`.
    fn service(contents: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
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
        let at = |version: u32, edited: bool| Inspected {
            header: Header {
                template: "dockflare".to_owned(),
                version,
                service: "dockflare".to_owned(),
                sha256: sha256(body.as_bytes()),
            },
            edited,
            bytes: Vec::new(),
            id: (0, 0),
        };
        let template = Template::Dockflare;
        assert_eq!(plan(&at(current, false)), Action::Current);
        assert_eq!(plan(&at(current, true)), Action::Current);
        assert_eq!(plan(&at(current + 1, true)), Action::Current);
        assert_eq!(
            plan(&at(0, false)),
            Action::Update {
                template,
                to: current
            }
        );
        assert_eq!(
            plan(&at(0, true)),
            Action::Edited {
                template,
                to: current
            }
        );
        let mut unknown = at(0, false);
        unknown.header.template = "caddy".to_owned();
        assert_eq!(plan(&unknown), Action::Unknown);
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
        let status = std::process::Command::new("mkfifo")
            .arg(dir.join(SERVICE_FILE))
            .status()
            .unwrap();
        assert!(status.success());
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
        replace(&dir, &file, "new\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);

        let file = inspect(&dir).unwrap();
        assert!(file.is_none());
        let (_tmp, dir) = service(file_at(0, "old\n").as_bytes());
        let file = inspect(&dir).unwrap().unwrap();
        fs::write(dir.join(SERVICE_FILE), file_at(0, "edited meanwhile\n")).unwrap();
        let err = replace(&dir, &file, "new\n").unwrap_err();
        assert!(
            err.to_string().contains("changed while this command ran"),
            "{err}"
        );
        assert!(
            fs::read_to_string(dir.join(SERVICE_FILE))
                .unwrap()
                .contains("edited meanwhile")
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }
}

//! Managed template files: a `compose.yml` made from a template,
//! whose first line records the template, its version, the service name, and
//! the SHA-256 of the rest of the file:
//!
//! ```text
//! # holo-template: template=dockflare version=1 service=dockflare sha256=<hex>
//! ```
//!
//! A file from a repository template also records the repository and its
//! release, and the answers to the template's questions:
//!
//! ```text
//! # holo-template: repo=example/templates template=plex version=1.4.0 service=plex sha256=<hex>
//! # Managed by holo: …
//! # holo-answers: {"expose":"lan"}
//! ```
//!
//! `holo update` rewrites such a file when this holo has a newer version of
//! its template, unless the checksum shows a hand edit. Header values are
//! checked before use, and never appear in an error unless they passed.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::Path;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_docker_core::files::{self, Dir, Entry, Version, cannot_read};
use holo_docker_core::stack::{SERVICE_FILE, is_dns_label};
use holo_release::Version as ReleaseVersion;
use rustix::fs::{self as sys, CWD, Mode, OFlags};
use sha2::{Digest as _, Sha256};

use crate::questions::{Answer, Answers};
use crate::render;
use crate::repos::RepoTemplate;
use crate::scaffold::Template;

/// What a managed file's first line starts with.
const MARKER: &[u8] = b"# holo-template:";

/// The most holo reads of a first line.
pub(crate) const FIRST_LINE_LIMIT: u64 = 512;

/// The longest template name.
const TEMPLATE_NAME_LIMIT: usize = 32;

/// The parsed first line of a managed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// Template name recorded in the header.
    pub template: String,
    /// Built-in or repository origin and version.
    pub origin: Origin,
    /// Service name recorded in the header.
    pub service: String,
    /// SHA-256 hex digest of the file body.
    pub sha256: String,
}

/// The source of a managed template and its version there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// A built-in holo template with its integer version.
    BuiltIn(u32),
    /// A community repository template with its release version.
    Repository {
        /// Repository slug (`owner/repo`).
        repo: String,
        /// Release version.
        version: ReleaseVersion,
    },
}

impl Header {
    /// Parses a first line, without its line end. Any deviation from the
    /// exact format gives `None`.
    pub(crate) fn parse(line: &str) -> Option<Self> {
        let mut fields = line
            .strip_prefix("# holo-template: ")?
            .split(' ')
            .peekable();
        let repo = fields
            .next_if(|field| field.starts_with("repo="))
            .and_then(|field| field.strip_prefix("repo="));
        let mut field = |key: &str| fields.next()?.strip_prefix(key);
        let template = field("template=")
            .filter(|name| is_template_name(name))?
            .to_owned();
        let version = field("version=")?;
        let origin = match repo {
            Some(repo) => {
                holo_config::check_repository(repo).ok()?;
                Origin::Repository {
                    repo: repo.to_owned(),
                    version: ReleaseVersion::parse(version)?,
                }
            }
            None => Origin::BuiltIn(decimal(version)?),
        };
        let header = Self {
            template,
            origin,
            service: field("service=")
                .filter(|name| is_dns_label(name))?
                .to_owned(),
            sha256: field("sha256=").filter(|hex| is_sha256(hex))?.to_owned(),
        };
        fields.next().is_none().then_some(header)
    }

    /// The built-in template and integer version, if this file uses one.
    #[must_use]
    pub fn built_in(&self) -> Option<(Template, u32)> {
        let Origin::BuiltIn(version) = self.origin else {
            return None;
        };
        Template::from_name(&self.template).map(|template| (template, version))
    }

    /// Formats the recorded version string.
    #[must_use]
    pub fn version(&self) -> String {
        match &self.origin {
            Origin::BuiltIn(version) => version.to_string(),
            Origin::Repository { version, .. } => version.to_string(),
        }
    }

    pub(crate) fn render(&self) -> String {
        let repo = match &self.origin {
            Origin::BuiltIn(_) => String::new(),
            Origin::Repository { repo, .. } => format!("repo={repo} "),
        };
        format!(
            "# holo-template: {repo}template={} version={} service={} sha256={}",
            self.template,
            self.version(),
            self.service,
            self.sha256
        )
    }
}

pub(crate) fn is_template_name(name: &str) -> bool {
    let start = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = name.as_bytes();
    (1..=TEMPLATE_NAME_LIMIT).contains(&bytes.len())
        && bytes.first().copied().is_some_and(start)
        && bytes.iter().all(|&b| start(b) || b == b'-')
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

/// The managed file for `template` and the service `name` using the template's
/// default answers: its header line, then the rendered template (with line 2
/// managed notice and line 3 `# holo-answers:` when the built-in template has
/// questions).
///
/// # Errors
///
/// Returns an error if rendering the built-in template or serializing its
/// answers fails.
pub fn managed(template: Template, name: &str) -> Result<String> {
    let answers = template.default_answers(name)?;
    managed_with_answers(template, name, &answers)
}

/// The managed file for `template`, `name`, and explicit `answers` at
/// `template.version()`.
pub(crate) fn managed_with_answers(
    template: Template,
    name: &str,
    answers: &Answers,
) -> Result<String> {
    managed_with_version(template, template.version(), name, answers)
}

/// The managed file for `template`, `name`, and `answers` stamped with an
/// explicit `version`.
pub(crate) fn managed_with_version(
    template: Template,
    version: u32,
    name: &str,
    answers: &Answers,
) -> Result<String> {
    let rendered = template.render_with_answers(name, answers)?;
    let body = if template.first_answers_version().is_some() {
        let stored = serde_json::to_string(answers).context("failed to write the answers")?;
        format!(
            "# {name}: managed by holo from the {} template. Its header decides how holo renders \
             it, and `holo update` rewrites it; put changes in compose.local.yml.\n\
             {ANSWERS}{stored}\n\
             {rendered}",
            template.name()
        )
    } else {
        rendered
    };
    let header = Header {
        template: template.name().to_owned(),
        origin: Origin::BuiltIn(version),
        service: name.to_owned(),
        sha256: sha256(body.as_bytes()),
    };
    Ok(format!("{}\n{body}", header.render()))
}

/// The second line of a file from a repository template.
const MANAGED_COMMENT: &str = "# Managed by holo: `holo update` rewrites this file. Put your own \
                               changes in compose.local.yml next to it.";

/// How the third line of a file from a repository template starts. The
/// answers follow as one JSON object.
const ANSWERS: &str = "# holo-answers: ";

/// The lines between the header and the rendered template.
pub(crate) fn repository_comments(answers: &Answers) -> Result<String> {
    let stored = serde_json::to_string(answers).context("failed to write the answers")?;
    Ok(format!("{MANAGED_COMMENT}\n{ANSWERS}{stored}\n"))
}

/// The managed file for the service `name` from a repository template: its
/// header, the comment, the answers, then the rendered template.
pub(crate) fn from_repository(
    template: &RepoTemplate,
    name: &str,
    answers: &Answers,
) -> Result<String> {
    let body = [
        repository_comments(answers)?,
        render::render(&template.compose, name, answers)?,
    ]
    .concat();
    let header = Header {
        template: template.name.clone(),
        origin: Origin::Repository {
            repo: template.repo.clone(),
            version: template.version,
        },
        service: name.to_owned(),
        sha256: sha256(body.as_bytes()),
    };
    let contents = format!("{}\n{body}", header.render());
    ensure!(
        u64::try_from(contents.len()).is_ok_and(|len| len <= holo_sys::dir::FILE_LIMIT),
        "the file would be larger than 1 MiB"
    );
    Ok(contents)
}

/// A managed file as read, with the service directory it was found in, so a
/// later write goes to that directory and can tell whether the file changed.
#[derive(Debug)]
pub struct Inspected {
    /// Parsed header from the first line of the file.
    pub header: Header,
    /// Whether the body no longer matches the header's checksum.
    pub edited: bool,
    /// The service directory, opened without following a link.
    dir: Dir,
    version: Version,
}

impl Inspected {
    /// The whole file as text.
    pub(crate) fn text(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.version.bytes)
    }

    /// The answers that the file records, or `None` when its third line is
    /// not a valid answers line.
    pub(crate) fn answers(&self) -> Option<BTreeMap<String, Answer>> {
        let line = self.version.bytes.split(|&byte| byte == b'\n').nth(2)?;
        serde_json::from_slice(line.strip_prefix(ANSWERS.as_bytes())?).ok()
    }

    /// Whether `contents` has the text that holo wrote to this file, also
    /// when the file was edited since.
    pub(crate) fn was_written_as(&self, contents: &str) -> bool {
        contents
            .split_once('\n')
            .is_some_and(|(_, body)| sha256(body.as_bytes()) == self.header.sha256)
    }

    /// Whether the file is `contents` apart from the header, which can name
    /// an older release.
    pub(crate) fn has_body_of(&self, contents: &str) -> bool {
        fn body(text: &str) -> Option<&str> {
            text.split_once('\n').map(|(_, body)| body)
        }
        let text = self.text();
        body(&text) == body(contents)
    }
}

/// Reads the `compose.yml` in `dir`, a service directory. Gives `None` for a
/// file that isn't managed, and an error for a managed file behind a link,
/// another file type, a malformed header, or a read error.
///
/// # Errors
///
/// Fails when the directory or file cannot be inspected, is not a regular
/// file, is a managed file behind a link, or has a malformed header.
pub fn inspect(dir: &Path) -> Result<Option<Inspected>> {
    let path = dir.join(SERVICE_FILE);
    // The service directory and the file are each
    // opened without following a link, relative to the one before.
    let Some(dir) = Dir::open(dir)? else {
        return refuse_if_managed(&path);
    };
    let file = match dir.entry(SERVICE_FILE)? {
        Entry::File(file) => file,
        Entry::Link => return refuse_if_managed(&path),
        Entry::Missing => bail!("{} does not exist", path.display()),
    };
    let meta = file.metadata().with_context(|| cannot_read(&path))?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let Some(bytes) = read_managed(&file, &path)? else {
        return Ok(None);
    };
    let (header, edited) = parse(&bytes, FIRST_LINE_LIMIT)
        .ok_or_else(|| anyhow!("{} has a malformed holo-template header", path.display()))?;
    let version = dir.version(SERVICE_FILE, &file, bytes)?;
    Ok(Some(Inspected {
        header,
        edited,
        dir,
        version,
    }))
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
    files::read_rest(file, path, &mut bytes)?;
    Ok(Some(bytes))
}

const REFUSE_OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

/// A `compose.yml` that is a link, or lies behind one. holo never writes
/// through a link, so a managed one is an error. Only the first line of a
/// regular file is read, to tell.
fn refuse_if_managed(path: &Path) -> Result<Option<Inspected>> {
    let file = sys::openat(CWD, path, REFUSE_OPEN_FLAGS, Mode::empty())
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

/// What `holo update` does with a managed file.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Its version is this holo's or newer.
    Current,
    /// An older version, unchanged since holo wrote it.
    Update {
        /// Built-in template to update.
        template: Template,
        /// Target template version.
        to: u32,
    },
    /// An older version with hand edits.
    Edited {
        /// Built-in template that has a newer version.
        template: Template,
        /// Target template version.
        to: u32,
    },
    /// A template this holo doesn't have.
    Unknown,
}

/// What to do with a managed file with `header`, `edited` or not.
#[must_use]
pub fn plan(header: &Header, edited: bool) -> Action {
    let Some((template, version)) = header.built_in() else {
        return Action::Unknown;
    };
    let to = template.version();
    if version >= to {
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
pub(crate) fn replace(file: &Inspected, contents: &str) -> Result<()> {
    let published = file
        .dir
        .replace(SERVICE_FILE, &file.version, contents.as_bytes())?;
    published.unsynced.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
    use std::path::PathBuf;

    use rustix::fs::XattrFlags;
    use rustix::io::Errno;

    use super::*;
    use holo_sys::dir::{ACL, on_commit, read_acl};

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
        assert_eq!(parsed.built_in(), Some((Template::Dockflare, 7)));
        assert_eq!(parsed.service, "dockflare");
        assert_eq!(
            Header::parse(&header(0, HEX)).unwrap().origin,
            Origin::BuiltIn(0)
        );
    }

    fn repository_header() -> String {
        format!(
            "# holo-template: repo=Example/templates template=caddy version=1.4.0 service=proxy sha256={HEX}"
        )
    }

    #[test]
    fn round_trips_a_repository_header_with_a_built_in_name() {
        let header = Header::parse(&repository_header()).unwrap();
        assert_eq!(header.render(), repository_header());
        assert_eq!(header.version(), "1.4.0");
        assert_eq!(header.built_in(), None);
        assert_eq!(plan(&header, false), Action::Unknown);
    }

    #[test]
    fn refuses_malformed_repository_headers() {
        let good = repository_header();
        for bad in [
            good.replace("1.4.0", "7"),
            good.replace("1.4.0", "v1.4.0"),
            good.replace("1.4.0", "1.4.0-rc.1"),
            good.replace("Example/templates", ""),
            good.replace("Example/templates", "../templates"),
            good.replace("Example/templates", "https://example.com/repo"),
            good.replace(
                "repo=Example/templates template=caddy",
                "template=caddy repo=Example/templates",
            ),
            good.replace(
                "repo=Example/templates",
                "repo=Example/templates repo=example/other",
            ),
            good.replace("template=caddy", "template=Caddy"),
            good.replace("service=proxy", "service=a$b"),
            good.replace(HEX, &HEX.to_ascii_uppercase()),
            format!("{good} extra=1"),
        ] {
            assert_eq!(Header::parse(&bad), None, "{bad}");
        }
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
            good.replace("template=dockflare", "template=-dockflare"),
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
        // Trailing '-' remains valid for published template compatibility.
        assert!(Header::parse(&good.replace("template=dockflare", "template=app-")).is_some());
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

    proptest::proptest! {
        #[test]
        fn proptest_body_edits_protect_managed_services_from_automatic_upgrades(
            name in "app-[a-z0-9]{1,16}", comment in "[a-zA-Z0-9 é界]{0,32}",
            template in proptest::sample::select(&[Template::Dockflare, Template::Autoheal]),
        ) {
            let text = managed_with_version(template, 0, &name, &Answers::default()).unwrap();
            let to = template.version();
            let (header, edited) = parse(text.as_bytes(), FIRST_LINE_LIMIT).unwrap();
            assert_eq!(header.service, name);
            assert_eq!(plan(&header, edited), Action::Update { template, to });

            let text = format!("{text}# {comment}\n");
            let (header, edited) = parse(text.as_bytes(), FIRST_LINE_LIMIT).unwrap();
            assert_eq!(plan(&header, edited), Action::Edited { template, to });
        }
    }

    #[test]
    fn plans_each_state() {
        let current = Template::Dockflare.version();
        let body = Template::Dockflare.render("dockflare").unwrap();
        let at = |version: u32| Header {
            template: "dockflare".to_owned(),
            origin: Origin::BuiltIn(version),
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
        unknown.template = "traefik".to_owned();
        assert_eq!(plan(&unknown, false), Action::Unknown);
    }

    #[test]
    fn round_trips_built_in_caddy_header_and_answers() {
        for flag in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let answers = Template::Caddy
                .questions()
                .unwrap()
                .resolve_answers("caddy", None, &[format!("http3={flag}")])
                .unwrap();
            let contents = managed_with_answers(Template::Caddy, "caddy", &answers).unwrap();
            fs::write(tmp.path().join(SERVICE_FILE), &contents).unwrap();
            let inspected = inspect(tmp.path()).unwrap().unwrap();
            assert!(!inspected.edited);
            assert_eq!(
                inspected.header.origin,
                Origin::BuiltIn(Template::Caddy.version())
            );
            assert_eq!(inspected.header.template, "caddy");
            assert_eq!(inspected.header.service, "caddy");
            let stored = inspected.answers().unwrap();
            assert_eq!(stored.get("http3"), Some(&Answer::Bool(flag)));
        }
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
        // A stack root registered through a link is followed.
        let root = tmp.path().join("registered");
        symlink(tmp.path().join("core"), &root).unwrap();
        assert!(inspect(&root.join("dockflare")).unwrap().is_some());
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

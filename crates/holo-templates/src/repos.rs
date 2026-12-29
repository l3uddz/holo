//! Read and list templates from the GitHub repositories in `template_repos`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read as _, Write as _};
use std::process::ExitCode;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use flate2::read::MultiGzDecoder;
use holo_config::Config;
use holo_release::{Client, Limited, RateLimited, Release, Version};
use serde::Serialize;
use tracing::{error, warn};

use crate::managed::is_template_name;
use crate::questions::{Metadata, Questions};
use crate::render;
use crate::scaffold::Template;

const ARCHIVE: &str = "holo-templates.tar.gz";
const ARCHIVE_LIMIT: u64 = 5 * 1024 * 1024;
const INFLATED_LIMIT: u64 = 32 * 1024 * 1024;
pub(crate) const TEMPLATE_FILE_LIMIT: u64 = 256 * 1024;
pub(crate) const COMPOSE: &str = "compose.yml";
pub(crate) const MANIFEST: &str = "template.toml";
/// Sentinel repository recorded in files written by `holo docker templates render`.
/// GitHub forbids `.` in owner names, so no GitHub repository can share this name.
pub(crate) const LOCAL_REPO: &str = "holo.local/templates";

fn reject_local_repo(repo: &str) -> Result<()> {
    ensure!(
        !repo.eq_ignore_ascii_case(LOCAL_REPO),
        "repository {LOCAL_REPO} is a local template render, not a GitHub repository"
    );
    Ok(())
}

/// What `--template` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selector<'a> {
    /// A built-in holo template.
    BuiltIn(Template),
    /// A template of one repository, or of the first one that has it.
    Repository {
        /// Optional repository slug (`owner/repo`).
        repo: Option<&'a str>,
        /// Template folder name.
        name: &'a str,
    },
}

impl<'a> Selector<'a> {
    /// Parses a `--template` selector as either a built-in template or a
    /// repository template reference.
    ///
    /// # Errors
    ///
    /// Returns an error if the template name or repository slug is invalid.
    pub fn parse(text: &'a str) -> Result<Self> {
        if let Some(template) = Template::from_name(text) {
            return Ok(Self::BuiltIn(template));
        }
        let (repo, name) = text
            .rsplit_once('/')
            .map_or((None, text), |(repo, name)| (Some(repo), name));
        ensure!(
            is_template_name(name)
                && repo.is_none_or(|repo| holo_config::check_repository(repo).is_ok()),
            "--template takes <template> or <owner>/<repo>/<template>"
        );
        Ok(Self::Repository { repo, name })
    }
}

/// A valid template of a repository's latest release.
#[derive(Clone, Debug)]
pub(crate) struct RepoTemplate {
    pub(crate) repo: String,
    pub(crate) name: String,
    pub(crate) version: Version,
    pub(crate) metadata: Metadata,
    pub(crate) compose: String,
}

impl fmt::Display for RepoTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "template `{}` from {}", self.name, self.repo)
    }
}

/// The files of a template, after their checks.
#[derive(Clone, Debug)]
pub(crate) struct Contents {
    pub(crate) metadata: Metadata,
    pub(crate) compose: String,
}

type Templates = BTreeMap<String, Result<Contents>>;
type Cache<'a, T> = BTreeMap<&'a str, Result<T, String>>;

/// The releases and archives read for this command. A failed request is cached
/// too, and a rate limit stops new requests.
pub(crate) struct Repos<'a> {
    list: Vec<&'a str>,
    client: &'a Client,
    releases: Cache<'a, Release>,
    archives: Cache<'a, Templates>,
    rate_limited: bool,
}

impl<'a> Repos<'a> {
    pub(crate) fn new(config: &'a Config, client: &'a Client) -> Self {
        Self {
            list: config.template_repos().collect(),
            client,
            releases: BTreeMap::new(),
            archives: BTreeMap::new(),
            rate_limited: false,
        }
    }

    /// Whether GitHub's rate limit stops new requests.
    pub(crate) fn rate_limited(&self) -> bool {
        self.rate_limited
    }

    /// The tag of the latest release, without its archive.
    pub(crate) fn tag(&mut self, repo: &'a str) -> Result<&str> {
        let release = cached(&mut self.releases, &mut self.rate_limited, repo, || {
            self.client.latest(repo)
        })?;
        Ok(&release.tag)
    }

    fn read(&mut self, repo: &'a str) -> Result<(Version, &Templates)> {
        reject_local_repo(repo)?;
        let release = cached(&mut self.releases, &mut self.rate_limited, repo, || {
            self.client.latest(repo)
        })?;
        let version = Version::from_tag(&release.tag).with_context(|| {
            format!(
                "the latest release of {repo} has the tag `{}`, which is not vMAJOR.MINOR.PATCH",
                release.tag
            )
        })?;
        let templates = cached(&mut self.archives, &mut self.rate_limited, repo, || {
            download(self.client, repo, release)
        })?;
        Ok((version, templates))
    }

    /// Finds the template `name` of `repo`, or of the first repository that
    /// has it.
    pub(crate) fn find(&mut self, repo: Option<&str>, name: &str) -> Result<RepoTemplate> {
        if let Some(repo) = repo {
            let repo = self.listed(repo)?;
            return self
                .find_in(repo, name)?
                .with_context(|| format!("{repo} has no template `{name}`"));
        }
        for index in 0..self.list.len() {
            if let Some(template) = self.find_in(self.list[index], name)? {
                return Ok(template);
            }
        }
        bail!("no template is called `{name}`; run `holo docker templates` to list templates")
    }

    /// The name of `repo` as `template_repos` spells it. Sends no request.
    pub(crate) fn listed(&self, repo: &str) -> Result<&'a str> {
        reject_local_repo(repo)?;
        self.list
            .iter()
            .copied()
            .find(|listed| listed.eq_ignore_ascii_case(repo))
            .with_context(|| {
                format!(
                    "repository {repo} is not in template_repos; if you trust it, run \
                     `holo config set template_repos {},{repo}`",
                    self.list.join(",")
                )
            })
    }

    fn find_in(&mut self, repo: &'a str, name: &str) -> Result<Option<RepoTemplate>> {
        self.template(repo, name)
            .with_context(|| format!("cannot read templates from {repo}"))?
            .transpose()
            .map_err(|err| anyhow!("template `{name}` from {repo} is invalid: {err:#}"))
    }

    /// The template `name` of `repo`, or the rule that it breaks. The outer
    /// error is a failure to read the repository.
    pub(crate) fn template(
        &mut self,
        repo: &'a str,
        name: &str,
    ) -> Result<Option<Result<RepoTemplate>>> {
        let (version, templates) = self.read(repo)?;
        Ok(templates.get(name).map(|template| match template {
            Ok(contents) => Ok(RepoTemplate {
                repo: repo.to_owned(),
                name: name.to_owned(),
                version,
                metadata: contents.metadata.clone(),
                compose: contents.compose.clone(),
            }),
            Err(err) => Err(anyhow!("{err:#}")),
        }))
    }
}

fn cached<'a, 'cache, T>(
    cache: &'cache mut Cache<'a, T>,
    rate_limited: &mut bool,
    repo: &'a str,
    load: impl FnOnce() -> Result<T>,
) -> Result<&'cache T> {
    cache
        .entry(repo)
        .or_insert_with(|| {
            if *rate_limited {
                return Err(format!(
                    "cannot read {repo} after reaching GitHub's rate limit"
                ));
            }
            load().map_err(|err| {
                *rate_limited = err.is::<RateLimited>();
                format!("{err:#}")
            })
        })
        .as_ref()
        .map_err(|err| anyhow!("{err}"))
}

fn download(client: &Client, repo: &str, release: &Release) -> Result<Templates> {
    let archive = client.download_verified(repo, release, ARCHIVE, ARCHIVE_LIMIT)?;
    read_archive(&archive)
}

#[derive(Default)]
pub(crate) struct Files {
    pub(crate) compose: Option<Result<String>>,
    pub(crate) manifest: Option<Result<String>>,
}

fn read_archive(bytes: &[u8]) -> Result<Templates> {
    let archive = Limited::new(MultiGzDecoder::new(bytes), INFLATED_LIMIT);
    let mut tar = tar::Archive::new(archive);
    let mut folders = BTreeMap::<String, Files>::new();
    for entry in tar
        .entries()
        .context("failed to read the template archive")?
    {
        let mut entry = entry.context("failed to read the template archive")?;
        let path = entry.path_bytes();
        let Some((name, file)) = template_path(&path) else {
            continue;
        };
        let files = folders.entry(name.to_owned()).or_default();
        let slot = if file == COMPOSE {
            &mut files.compose
        } else {
            &mut files.manifest
        };
        if slot.is_some() {
            *slot = Some(Err(anyhow!("the archive has more than one `{file}`")));
        } else {
            *slot = Some(read_entry(&mut entry, file)?);
        }
    }
    // tar stops at its end marker. Read through the gzip trailer and count
    // bytes after that marker towards the inflated limit too.
    io::copy(&mut tar.into_inner(), &mut io::sink())
        .context("failed to read the template archive")?;
    Ok(folders
        .into_iter()
        .map(|(name, files)| {
            let template = read_template(&name, files);
            (name, template)
        })
        .collect())
}

fn template_path(path: &[u8]) -> Option<(&str, &'static str)> {
    let path = std::str::from_utf8(path).ok()?;
    let path = path.strip_prefix("./").unwrap_or(path);
    let (name, file) = path.split_once('/')?;
    if matches!(name, "" | "." | "..") {
        return None;
    }
    match file {
        COMPOSE => Some((name, COMPOSE)),
        MANIFEST => Some((name, MANIFEST)),
        _ => None,
    }
}

/// An archive read error affects the repository. A bad file affects only its
/// template.
fn read_entry(entry: &mut tar::Entry<'_, impl io::Read>, file: &str) -> Result<Result<String>> {
    if !entry.header().entry_type().is_file() {
        return Ok(Err(anyhow!("`{file}` must be a regular file")));
    }
    if entry.size() > TEMPLATE_FILE_LIMIT {
        return Ok(Err(anyhow!("`{file}` is larger than 256 KiB")));
    }
    let mut bytes = Vec::new();
    entry
        .read_to_end(&mut bytes)
        .context("failed to read the template archive")?;
    Ok(String::from_utf8(bytes).map_err(|_| anyhow!("`{file}` is not UTF-8 text")))
}

/// Checks the files of the template `name` by every rule that needs no
/// answers.
pub(crate) fn read_template(name: &str, files: Files) -> Result<Contents> {
    ensure!(
        is_template_name(name) && !name.starts_with('-'),
        "a template name needs 1 to 32 lowercase letters, digits or '-', and no '-' at the start"
    );
    ensure!(
        Template::from_name(name).is_none(),
        "built-in template names are reserved"
    );
    let compose = files.compose.context("missing compose.yml")??;
    let manifest = files.manifest.context("missing template.toml")??;
    ensure!(!compose.trim().is_empty(), "compose.yml is empty");
    check_no_include_raw(&compose)?;
    check_no_extends_raw(&compose)?;
    ensure!(
        !compose.starts_with("# holo-template:"),
        "compose.yml already has a managed template header"
    );
    check_controller(&compose)?;
    let metadata = Metadata::parse(&manifest)?;
    render::validate(&compose)?;
    Ok(Contents { metadata, compose })
}

/// Rejects a UTF-8 BOM and any line break other than LF or CRLF.
fn check_bom_and_breaks(text: &str) -> Result<()> {
    ensure!(
        !text.starts_with('\u{FEFF}'),
        "compose.yml must not start with a UTF-8 BOM"
    );
    let bytes = text.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if byte == b'\r' && bytes.get(index + 1) != Some(&b'\n') {
            bail!("compose.yml uses a bare CR line break; use LF or CRLF");
        }
    }
    ensure!(
        !text.contains(['\u{0085}', '\u{2028}', '\u{2029}']),
        "compose.yml uses a Unicode line break (NEL, LS, or PS); use LF or CRLF"
    );
    Ok(())
}

/// Checks raw template text before answers are substituted: forbids BOMs,
/// non-LF/CRLF line breaks, and obvious top-level `include:` lines while
/// still allowing `[% ... %]` template control lines at column 0.
pub(crate) fn check_no_include_raw(text: &str) -> Result<()> {
    check_bom_and_breaks(text)?;
    for line in text.lines() {
        let banned = line.starts_with("include:") || parse_allowed_top_key(line) == Some("include");
        ensure!(
            !banned,
            "compose.yml uses `include`, but a template is one file"
        );
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DocState {
    BeforeDoc,
    AfterStartMarker,
    InContent,
    AfterEndMarker,
}

/// Enforces the single-document top-level YAML allow-list on rendered
/// `compose.yml` so no YAML spelling can smuggle a top-level `include`.
pub(crate) fn check_no_include_rendered(text: &str) -> Result<()> {
    check_bom_and_breaks(text)?;
    let mut state = DocState::BeforeDoc;
    for line in text.lines() {
        check_top_level_line(line, &mut state)?;
    }
    Ok(())
}

fn check_top_level_line(line: &str, state: &mut DocState) -> Result<()> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return Ok(());
    }
    ensure!(
        *state != DocState::AfterEndMarker,
        "compose.yml must be a single YAML document without content after `...`"
    );
    if is_standalone_marker(line, "---") {
        ensure!(
            *state == DocState::BeforeDoc,
            "compose.yml must be a single YAML document; `---` is allowed only before content"
        );
        *state = DocState::AfterStartMarker;
        return Ok(());
    }
    if is_standalone_marker(line, "...") {
        *state = DocState::AfterEndMarker;
        return Ok(());
    }
    if line.starts_with([' ', '\t']) {
        ensure!(
            *state == DocState::InContent,
            "compose.yml must start its top-level mapping at column 0"
        );
        return Ok(());
    }
    let Some(key) = parse_allowed_top_key(line) else {
        bail!("compose.yml uses disallowed top-level YAML syntax; a template is one file");
    };
    ensure!(
        key != "include",
        "compose.yml uses `include`, but a template is one file"
    );
    ensure!(
        key != "<<",
        "compose.yml uses top-level merge key `<<`; a template is one file"
    );
    *state = DocState::InContent;
    Ok(())
}

/// A standalone `---` or `...` marker line: only spaces/tabs and an optional
/// `#` comment may follow the marker.
fn is_standalone_marker(line: &str, marker: &str) -> bool {
    let Some(rest) = line.strip_prefix(marker) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    if !rest.starts_with([' ', '\t']) {
        return false;
    }
    let trimmed = rest.trim_start_matches([' ', '\t']);
    trimmed.is_empty() || trimmed.starts_with('#')
}

/// Parses an allowed column-0 top-level mapping key: plain (`[A-Za-z0-9_.-]+`,
/// not starting with `-` or `.`) or simply quoted (`'[^']*'` or `"..."` with
/// no `\`), followed by optional spaces and `:` (followed by space, `#`, or
/// EOL).
fn parse_allowed_top_key(line: &str) -> Option<&str> {
    let (key, rest) = split_top_key(line)?;
    let after_colon = rest.trim_start_matches(' ').strip_prefix(':')?;
    let valid_after = after_colon.is_empty() || after_colon.starts_with([' ', '#']);
    valid_after.then_some(key)
}

fn split_top_key(line: &str) -> Option<(&str, &str)> {
    if let Some(rest) = line.strip_prefix('\'') {
        let (key, tail) = rest.split_once('\'')?;
        return (!key.is_empty()).then_some((key, tail));
    }
    if let Some(rest) = line.strip_prefix('"') {
        let (key, tail) = rest.split_once('"')?;
        return (!key.is_empty() && !key.contains('\\')).then_some((key, tail));
    }
    let first = line.as_bytes().first().copied()?;
    if !(first.is_ascii_alphanumeric() || first == b'_') {
        return None;
    }
    let end = line
        .bytes()
        .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')))
        .unwrap_or(line.len());
    Some(line.split_at(end))
}

const CONTROLLER_LABEL: &str = "holo.ingress.controller";
const EXTENDS_ERROR: &str = "compose.yml uses `extends`, but a template is one file";

/// Checks raw template text before answers are substituted: omits standalone
/// `[% ... %]` template control lines and rejects `extends` in any mapping-key
/// or standalone-scalar spelling.
pub(crate) fn check_no_extends_raw(text: &str) -> Result<()> {
    let stripped: String = text
        .split_inclusive('\n')
        .filter(|line| {
            let trimmed = line.trim();
            !(trimmed.starts_with("[%") && trimmed.ends_with("%]"))
        })
        .collect();
    check_no_extends(&stripped)
}

/// Checks rendered template text (with no `[% ... %]` exemption) for any
/// mapping-key or standalone-scalar spelling of `extends`, both literally and
/// after YAML 1.2 escape decoding.
pub(crate) fn check_no_extends(text: &str) -> Result<()> {
    ensure!(
        !has_extends_scalar(text) && !has_extends_scalar(&decode_yaml_escapes(text)),
        "{EXTENDS_ERROR}"
    );
    Ok(())
}

fn has_extends_scalar(text: &str) -> bool {
    const NEEDLE: &str = "extends";
    let bytes = text.as_bytes();
    for (pos, _) in text.match_indices(NEEDLE) {
        let end = pos + NEEDLE.len();
        if is_quoted_extends(bytes, pos, end) {
            return true;
        }
        let before = &text[..pos];
        let line_before = before.rsplit_once('\n').map_or(before, |(_, tail)| tail);
        if !in_unquoted_comment(line_before)
            && valid_extends_before(before)
            && valid_extends_after(&text[end..])
        {
            return true;
        }
    }
    false
}

fn is_quoted_extends(bytes: &[u8], pos: usize, end: usize) -> bool {
    matches!(
        (
            pos.checked_sub(1).and_then(|index| bytes.get(index)),
            bytes.get(end),
        ),
        (Some(b'"'), Some(b'"')) | (Some(b'\''), Some(b'\''))
    )
}

fn in_unquoted_comment(line_before: &str) -> bool {
    !line_before.contains(['"', '\''])
        && (line_before.starts_with('#')
            || line_before.contains(" #")
            || line_before.contains("\t#"))
}

fn valid_extends_before(before: &str) -> bool {
    let Some(&last) = before.as_bytes().last() else {
        return true;
    };
    if matches!(last, b'\n' | b'[' | b'{' | b',' | b':') {
        return true;
    }
    if !matches!(last, b' ' | b'\t') {
        return false;
    }
    let trimmed = before.trim_end_matches([' ', '\t']);
    let Some(&prev) = trimmed.as_bytes().last() else {
        return true;
    };
    matches!(prev, b'\n' | b'-' | b'?' | b':' | b'[' | b'{' | b',')
        || ends_with_anchor_or_tag(trimmed)
}

fn ends_with_anchor_or_tag(trimmed: &str) -> bool {
    let start = trimmed
        .rfind([' ', '\t', '\r', '\n', ',', '[', ']', '{', '}'])
        .map_or(0, |index| index + 1);
    let word = &trimmed[start..];
    is_anchor_or_tag(word)
        || word
            .match_indices(':')
            .any(|(index, _)| is_anchor_or_tag(&word[index + 1..]))
}

fn is_anchor_or_tag(token: &str) -> bool {
    token.starts_with('!') || (token.len() > 1 && token.starts_with('&'))
}

fn valid_extends_after(after: &str) -> bool {
    let Some(&first) = after.as_bytes().first() else {
        return true;
    };
    if matches!(first, b'\r' | b'\n' | b':' | b',' | b']' | b'}') {
        return true;
    }
    if !matches!(first, b' ' | b'\t') {
        return false;
    }
    let trimmed = after.trim_start_matches([' ', '\t']);
    trimmed.is_empty()
        || trimmed
            .as_bytes()
            .first()
            .is_some_and(|&byte| matches!(byte, b'\r' | b'\n' | b':' | b',' | b']' | b'}' | b'#'))
}

pub(crate) fn check_controller(text: &str) -> Result<()> {
    ensure!(
        !text.contains(CONTROLLER_LABEL) && !decode_yaml_escapes(text).contains(CONTROLLER_LABEL),
        "only built-in templates can be ingress controllers ({CONTROLLER_LABEL})"
    );
    check_forbidden_tags(text)
}

/// Stateless single-pass YAML 1.2 escape decoder across full text.
/// Only complete, valid escapes are decoded; any malformed escape leaves `\`
/// literal and resumes at the immediately following character.
fn decode_yaml_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        if let Some(after_slash) = rest.strip_prefix('\\')
            && let Some((decoded, consumed)) = decode_escape(after_slash)
        {
            if let Some(ch) = decoded {
                out.push(ch);
            }
            rest = &after_slash[consumed..];
            continue;
        }
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn decode_escape(rest: &str) -> Option<(Option<char>, usize)> {
    if let Some(after) = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
    {
        let br_len = rest.len() - after.len();
        let ws_len = after
            .bytes()
            .take_while(|&byte| matches!(byte, b' ' | b'\t'))
            .count();
        return Some((None, br_len + ws_len));
    }
    let first = *rest.as_bytes().first()?;
    if let Some((ch, digits)) = decode_hex_escape(first, &rest[1..]) {
        return Some((Some(ch), 1 + digits));
    }
    decode_simple_escape(first).map(|ch| (Some(ch), 1))
}

fn decode_hex_escape(kind: u8, after: &str) -> Option<(char, usize)> {
    let digits = match kind {
        b'x' => 2,
        b'u' => 4,
        b'U' => 8,
        _ => return None,
    };
    let hex = after.get(..digits)?;
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let code = u32::from_str_radix(hex, 16).ok()?;
    char::from_u32(code).map(|ch| (ch, digits))
}

const fn decode_simple_escape(byte: u8) -> Option<char> {
    match byte {
        b'\\' => Some('\\'),
        b'"' => Some('"'),
        b'/' => Some('/'),
        b'0' => Some('\0'),
        b'a' => Some('\u{0007}'),
        b'b' => Some('\u{0008}'),
        b't' | b'\t' => Some('\t'),
        b'n' => Some('\n'),
        b'v' => Some('\u{000B}'),
        b'f' => Some('\u{000C}'),
        b'r' => Some('\r'),
        b'e' => Some('\u{001B}'),
        b' ' => Some(' '),
        b'N' => Some('\u{0085}'),
        b'_' => Some('\u{00A0}'),
        b'L' => Some('\u{2028}'),
        b'P' => Some('\u{2029}'),
        _ => None,
    }
}

/// Stateless scan over every `!`: refuses YAML verbatim tags (`!<...>`) and
/// any `!`-token whose single-pass URI percent-decoded form equals `!!binary`.
fn check_forbidden_tags(text: &str) -> Result<()> {
    for (index, _) in text.match_indices('!') {
        let tail = &text[index..];
        ensure!(
            !is_verbatim_tag(tail),
            "YAML verbatim tags are not allowed in templates (only built-in templates can be \
             ingress controllers)"
        );
        let end = tail
            .find([' ', '\t', '\r', '\n', ',', '[', ']', '{', '}'])
            .unwrap_or(tail.len());
        ensure!(
            percent_decode(&tail[..end]) != b"!!binary",
            "YAML `!!binary` tags are not allowed in templates (only built-in templates can be \
             ingress controllers)"
        );
    }
    Ok(())
}

fn is_verbatim_tag(tail: &str) -> bool {
    let Some(body) = tail.strip_prefix("!<") else {
        return false;
    };
    let Some(end) = body.find(['>', ' ', '\t', '\r', '\n']) else {
        return false;
    };
    end > 0 && body.as_bytes()[end] == b'>'
}

fn percent_decode(token: &str) -> Vec<u8> {
    let mut rest = token.as_bytes();
    let mut out = Vec::with_capacity(rest.len());
    while let Some((&first, tail)) = rest.split_first() {
        if first == b'%'
            && let Some((decoded, after)) = decode_percent_byte(tail)
        {
            out.push(decoded);
            rest = after;
            continue;
        }
        out.push(first);
        rest = tail;
    }
    out
}

fn decode_percent_byte(bytes: &[u8]) -> Option<(u8, &[u8])> {
    let (pair, after) = bytes.split_at_checked(2)?;
    let hex = std::str::from_utf8(pair).ok()?;
    if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u8::from_str_radix(hex, 16).ok().map(|byte| (byte, after))
}

#[derive(Serialize)]
struct Row {
    template: String,
    source: String,
    version: String,
    description: String,
    questions: Questions,
}

/// List usable names even if a repository fails. An earlier failure blocks
/// all short names underneath it, just as it blocks lookup.
///
/// # Errors
///
/// Fails if creating the GitHub client or writing to stdout fails.
pub fn list(config: &Config, json: bool) -> Result<ExitCode> {
    let client = Client::new(config, env!("CARGO_PKG_VERSION"))?;
    let mut repos = Repos::new(config, &client);
    let mut rows: Vec<_> = Template::ALL
        .into_iter()
        .map(|template| {
            Ok(Row {
                template: template.name().to_owned(),
                source: "built-in".to_owned(),
                version: template.version().to_string(),
                description: template.description().to_owned(),
                questions: template.questions()?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut seen: BTreeSet<_> = Template::ALL
        .into_iter()
        .map(|template| template.name().to_owned())
        .collect();
    let mut failed = false;
    for index in 0..repos.list.len() {
        let repo = repos.list[index];
        match repos.read(repo) {
            Ok((version, templates)) => {
                add_rows(&mut rows, &mut seen, failed, repo, version, templates);
            }
            Err(err) => {
                error!("cannot list templates from {repo}: {err:#}");
                failed = true;
            }
        }
    }
    write_rows(rows, json)?;
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

fn add_rows(
    rows: &mut Vec<Row>,
    seen: &mut BTreeSet<String>,
    failed: bool,
    repo: &str,
    version: Version,
    templates: &Templates,
) {
    for (name, template) in templates {
        let first = seen.insert(name.clone());
        match template {
            Ok(template) => rows.push(Row {
                template: if first && !failed {
                    name.clone()
                } else {
                    format!("{repo}/{name}")
                },
                source: repo.to_owned(),
                version: version.to_string(),
                description: template.metadata.description.clone(),
                questions: template.metadata.questions.clone(),
            }),
            Err(err) => warn!("template {name:?} from {repo} is invalid: {err:#}"),
        }
    }
}

fn write_rows(rows: Vec<Row>, json: bool) -> Result<()> {
    let mut out = holo_log::stdout();
    if json {
        serde_json::to_writer_pretty(&mut out, &rows).context("failed to write JSON to stdout")?;
        writeln!(out).context("failed to write to stdout")
    } else {
        let cells: Vec<_> = rows
            .into_iter()
            .map(|row| vec![row.template, row.source, row.description])
            .collect();
        holo_log::write_rows(&mut out, &cells).context("failed to write to stdout")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &[u8] = b"description = 'Example app'\n";
    const BODY: &[u8] = b"services: {}\n";

    fn archive(files: &[(&str, &[u8])], links: &[&str]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        for (path, body) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            // Include paths that append_data would reject or normalize.
            header.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
            header.set_cksum();
            builder.append(&header, *body).unwrap();
        }
        for path in links {
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            builder.append_link(&mut header, path, "extra").unwrap();
        }
        gzip(&builder.into_inner().unwrap())
    }

    fn gzip(tar: &[u8]) -> Vec<u8> {
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(tar).unwrap();
        gzip.finish().unwrap()
    }

    #[test]
    fn reads_only_the_two_regular_files_under_each_template() {
        let archive = archive(
            &[
                ("./notes/compose.yml", BODY),
                ("notes/template.toml", VALID),
                ("README.md", b"foo"),
                ("notes/README.md", b"foo"),
                ("../notes/compose.yml", b"foo"),
                ("notes//compose.yml", b"foo"),
                ("notes/./compose.yml", b"foo"),
                ("/notes/template.toml", b"foo"),
                ("other/nested/template.toml", b"foo"),
            ],
            &["notes/extra"],
        );
        let templates = read_archive(&archive).unwrap();
        assert_eq!(templates.keys().collect::<Vec<_>>(), ["notes"]);
        let notes = templates["notes"].as_ref().unwrap();
        assert_eq!(notes.metadata.description, "Example app");
        assert_eq!(notes.compose.as_bytes(), BODY);
    }

    #[test]
    fn rejects_duplicate_and_non_regular_template_files() {
        let archive = archive(
            &[
                ("notes/compose.yml", BODY),
                ("./notes/compose.yml", BODY),
                ("notes/template.toml", VALID),
                ("linked/template.toml", VALID),
            ],
            &["linked/compose.yml"],
        );
        let templates = read_archive(&archive).unwrap();
        assert_eq!(templates.keys().collect::<Vec<_>>(), ["linked", "notes"]);
        assert!(
            templates["notes"]
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("more than one `compose.yml`")
        );
        assert!(
            templates["linked"]
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("`compose.yml` must be a regular file")
        );
    }

    #[test]
    fn bad_templates_do_not_hide_a_valid_one() {
        let large = vec![b'x'; usize::try_from(TEMPLATE_FILE_LIMIT).unwrap() + 1];
        let cases: [(&str, &[u8], &[u8], &str); 12] = [
            ("large", &large, VALID, "larger than 256 KiB"),
            ("bad-text", b"\xff", VALID, "compose.yml` is not UTF-8"),
            (
                "bad-toml",
                BODY,
                b"description = {",
                "invalid template.toml",
            ),
            (
                "unknown",
                BODY,
                b"description = 'Example'\nplatforms = []",
                "platforms",
            ),
            ("caddy", BODY, VALID, "built-in template names are reserved"),
            (
                "controller",
                b"# holo.ingress.controller\nservices: {}\n",
                VALID,
                "only built-in templates can be ingress controllers",
            ),
            ("Notes", BODY, VALID, "lowercase letters"),
            ("-notes", BODY, VALID, "no '-' at the start"),
            (
                "include",
                b"include:\n  - other.yml\nservices: {}\n",
                VALID,
                "a template is one file",
            ),
            ("empty", b"  \n", VALID, "compose.yml is empty"),
            (
                "managed",
                b"# holo-template:\n",
                VALID,
                "already has a managed template header",
            ),
            (
                "description",
                BODY,
                b"description = \"line\\nline\"",
                "description must be one line",
            ),
        ];
        let mut files = vec![
            ("valid/compose.yml".to_owned(), BODY),
            ("valid/template.toml".to_owned(), VALID),
            ("missing/compose.yml".to_owned(), BODY),
        ];
        for (name, body, metadata, _) in cases {
            files.push((format!("{name}/compose.yml"), body));
            files.push((format!("{name}/template.toml"), metadata));
        }
        let files: Vec<_> = files
            .iter()
            .map(|(path, body)| (path.as_str(), *body))
            .collect();
        let templates = read_archive(&archive(&files, &[])).unwrap();
        assert_eq!(templates.len(), cases.len() + 2);
        assert_eq!(
            templates["valid"].as_ref().unwrap().compose.as_bytes(),
            BODY
        );
        assert_eq!(
            templates["missing"].as_ref().unwrap_err().to_string(),
            "missing template.toml"
        );
        for (name, _, _, reason) in cases {
            let error = templates[name].as_ref().unwrap_err().to_string();
            assert!(error.contains(reason), "{name}: {error}");
        }
        let unknown = templates["unknown"].as_ref().unwrap_err().to_string();
        assert!(
            unknown.contains("a newer holo may know more keys"),
            "{unknown}"
        );
    }

    #[test]
    fn reads_through_the_gzip_trailer_and_counts_bytes_after_tar() {
        let mut valid = archive(
            &[("notes/compose.yml", BODY), ("notes/template.toml", VALID)],
            &[],
        );
        let mut truncated = valid.clone();
        truncated.truncate(truncated.len() - 8);
        assert!(read_archive(&truncated).is_err());
        valid.extend(gzip(&vec![0; usize::try_from(INFLATED_LIMIT).unwrap()]));
        let error = read_archive(&valid).unwrap_err();
        assert!(
            format!("{error:#}").contains("inflates to more than"),
            "{error:#}"
        );
    }

    fn config(tmp: &tempfile::TempDir) -> Config {
        Config::load_from(tmp.path().join("config.toml"), |key| {
            (key == "HOLO_TEMPLATE_REPOS").then(|| "Example/First,example/second".to_owned())
        })
        .unwrap()
    }

    fn find(repos: &mut Repos<'_>, selector: &str) -> Result<RepoTemplate> {
        match Selector::parse(selector)? {
            Selector::Repository { repo, name } => repos.find(repo, name),
            Selector::BuiltIn(template) => panic!("{selector} is the built-in {template:?}"),
        }
    }

    fn release() -> Release {
        Release {
            tag: "v1.4.0".to_owned(),
            assets: Vec::new(),
        }
    }

    #[test]
    fn rejects_an_unlisted_or_malformed_selector_before_loading_a_release() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(&tmp);
        let client = Client::new(&config, "test").unwrap();
        let mut repos = Repos::new(&config, &client);
        assert_eq!(
            Selector::parse("caddy").unwrap(),
            Selector::BuiltIn(Template::Caddy)
        );
        let error = find(&mut repos, "example/other/notes")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(
                "run `holo config set template_repos Example/First,example/second,example/other`"
            ),
            "{error}"
        );
        let error = find(&mut repos, "../notes").unwrap_err().to_string();
        assert!(
            error.contains("<template> or <owner>/<repo>/<template>"),
            "{error}"
        );
        assert!(repos.releases.is_empty());
        assert!(repos.archives.is_empty());
    }

    fn test_repos<'a>(config: &'a Config, client: &'a Client) -> Repos<'a> {
        let mut repos = Repos::new(config, client);
        for repo in ["Example/First", "example/second"] {
            repos.releases.insert(repo, Ok(release()));
            repos.archives.insert(
                repo,
                Ok(read_archive(&archive(
                    &[("notes/compose.yml", BODY), ("notes/template.toml", VALID)],
                    &[],
                ))
                .unwrap()),
            );
        }
        repos
    }

    #[test]
    fn finds_a_template_in_order_or_in_the_named_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(&tmp);
        let client = Client::new(&config, "test").unwrap();
        let mut repos = test_repos(&config, &client);
        for (selector, expected) in [
            ("notes", "Example/First"),
            ("EXAMPLE/SECOND/notes", "example/second"),
        ] {
            let template = find(&mut repos, selector).unwrap();
            assert_eq!(template.repo, expected);
            assert_eq!(template.name, "notes");
            assert_eq!(template.version.to_string(), "1.4.0");
            assert_eq!(template.compose.as_bytes(), BODY);
        }
    }

    #[test]
    fn lookup_stops_at_an_invalid_template_or_failed_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let config = config(&tmp);
        let client = Client::new(&config, "test").unwrap();
        let mut repos = test_repos(&config, &client);
        repos
            .archives
            .get_mut("Example/First")
            .unwrap()
            .as_mut()
            .unwrap()
            .insert("notes".to_owned(), Err(anyhow!("missing template.toml")));
        let error = find(&mut repos, "notes").unwrap_err().to_string();
        assert!(
            error.contains("Example/First") && error.contains("missing template.toml"),
            "{error}"
        );
        repos.releases.insert(
            "Example/First",
            Err("GitHub answered 404 for Example/First".to_owned()),
        );
        let error = format!("{:#}", find(&mut repos, "notes").unwrap_err());
        assert!(error.contains("404 for Example/First"), "{error}");
    }

    #[test]
    fn local_sentinel_is_rejected_by_listed_read_and_bare_lookup_even_when_configured() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |key| {
            (key == "HOLO_TEMPLATE_REPOS").then(|| "Holo.Local/Templates,example/second".to_owned())
        })
        .unwrap();
        let client = Client::new(&config, "test").unwrap();
        let mut repos = Repos::new(&config, &client);
        let assert_local = |err: anyhow::Error| {
            let text = format!("{err:#}");
            assert!(
                text.contains("local template render") && !text.contains("template_repos"),
                "{text}"
            );
        };

        assert_local(repos.listed(LOCAL_REPO).unwrap_err());
        assert_local(repos.listed("HOLO.LOCAL/TEMPLATES").unwrap_err());
        assert_local(repos.read("Holo.Local/Templates").unwrap_err());
        assert_local(repos.find(None, "notes").unwrap_err());
        assert!(repos.releases.is_empty() && repos.archives.is_empty());
    }

    #[test]
    fn rendered_include_guard_rejects_every_top_level_bypass_spelling() {
        let cases = [
            "include:\n  - other.yml\n",
            "\"include\":\n  - other.yml\n",
            "'include':\n  - other.yml\n",
            "\"incl\\x75de\":\n  - other.yml\n",
            "'inc''lude':\n  - other.yml\n",
            "&a include:\n  - other.yml\n",
            "!!str include:\n  - other.yml\n",
            "x-a: &a\n  include: [other.yml]\n<<: *a\n",
            "\"<<\": *a\n",
            "*alias: 1\n",
            "%YAML 1.2\n---\nservices: {}\n",
            "{include: [other.yml]}\n",
            "[services]\n",
            "? include\n: [other.yml]\n",
            "- item\n",
            "--- {include: [other.yml]}\n",
            "--- !!map {include: [other.yml]}\n",
            "---\t{include: [other.yml]}\n",
            "--- {include: [other.yml],\nx-a: 1}\n",
            "services:\n  app:\n    image: example/app:1\n---\n  include:\n    - other.yml\n",
            "services:\n  app:\n    image: example/app:1\n...\n  include:\n    - other.yml\n",
            "---\n  include:\n    - other.yml\n",
            "  include:\n    - other.yml\n",
            "\u{FEFF}services: {}\n",
            "\u{FEFF}include:\n  - other.yml\n",
            "# comment\rinclude:\n  - other.yml\n",
            "# comment\u{0085}include:\n  - other.yml\n",
            "# comment\u{2028}include:\n  - other.yml\n",
            "# comment\u{2029}include:\n  - other.yml\n",
            "include\t: [other.yml]\n",
            "include:\t[other.yml]\n",
            ": bare\n",
            "services:\n  app:\n    command: |\n      echo hi\ninclude:\n  - other.yml\n",
        ];
        for text in cases {
            assert!(
                check_no_include_rendered(text).is_err(),
                "expected rejection for:\n{text:?}"
            );
        }
    }

    #[test]
    fn rendered_include_guard_accepts_valid_single_document_and_nested_include() {
        let cases = [
            "services:\n  app:\n    image: example/app:1\n    develop:\n      watch:\n        - include:\n            - src\n",
            "---\n# header comment\nservices:\n  app:\n    image: example/app:1\n...\n# trailing comment\n",
            "--- # doc start\r\nservices:\r\n  app:\r\n    image: example/app:1\r\n... # doc end\r\n",
            "\"services\":\n  app:\n    image: example/app:1\n'x-meta':\n  include: true\n",
            "x-nested:\n  - item\nservices:\n  app:\n    environment:\n      include: yes\n",
            "_custom:\n  enabled: true\nservices:\n  app:\n    image: example/app:1\n",
        ];
        for text in cases {
            check_no_include_rendered(text)
                .unwrap_or_else(|err| panic!("unexpected error for {text:?}: {err:#}"));
        }
    }

    #[test]
    fn raw_include_guard_rejects_bom_breaks_and_include_but_allows_template_tags() {
        for bad in [
            "\u{FEFF}services: {}\n",
            "# a\rservices: {}\n",
            "# a\u{0085}services: {}\n",
            "# a\u{2028}services: {}\n",
            "# a\u{2029}services: {}\n",
            "include:\n  - other.yml\n",
            "\"include\": [other.yml]\n",
            "'include': [other.yml]\n",
        ] {
            assert!(check_no_include_raw(bad).is_err(), "{bad:?}");
        }
        check_no_include_raw(
            "[% if true %]\nservices:\n  app:\n    image: example/app:1\n[% endif %]\n",
        )
        .unwrap();
    }

    proptest::proptest! {
        #[test]
        fn proptest_controller_keys_stay_reserved_with_mixed_yaml_escapes(
            escapes in proptest::collection::vec(0..4u8, "holo.ingress.controller".len()),
        ) {
            use std::fmt::Write as _;

            let mut key = String::new();
            for (byte, escape) in "holo.ingress.controller".bytes().zip(escapes) {
                match escape {
                    0 => key.push(char::from(byte)),
                    1 => write!(key, "\\x{byte:02x}").unwrap(),
                    2 => write!(key, "\\u{byte:04X}").unwrap(),
                    _ => write!(key, "\\U{byte:08x}").unwrap(),
                }
            }
            let text = format!("services:\n  app:\n    labels:\n      \"{key}\": direct\n");
            assert!(check_controller(&text).is_err());
        }
    }

    #[test]
    fn check_controller_refuses_escaped_labels_and_binary_or_verbatim_tags() {
        let b64_key = "aG9sby5pbmdyZXNzLmNvbnRyb2xsZXI=";
        let b64_item = "aG9sby5pbmdyZXNzLmNvbnRyb2xsZXI9ZGlyZWN0";
        let cases = [
            "labels:\n  \"holo.ingress.\\x63ontroller\": direct\n".to_owned(),
            "labels:\n  \"\\u0068olo.ingress.controller\": direct\n".to_owned(),
            "labels:\n  \"\\U00000068olo.ingress.controller\": direct\n".to_owned(),
            "environment: {\"K\":&c \"holo.ingress.\\x63ontroller\"}\n".to_owned(),
            "labels:\n  - \"holo.ingress.\\\n    controller=direct\"\n".to_owned(),
            "labels:\n  - \"holo.ingress.\\\r\n\t  controller=direct\"\n".to_owned(),
            "labels: {'\\U': 1,\"\\x68olo.ingress.controller\": direct}\n".to_owned(),
            "labels: ['\\u',\"\\x68olo.ingress.controller=direct\"]\n".to_owned(),
            "labels: {'\\x6': a, \"\\x68olo.ingress.controller\": direct}\n".to_owned(),
            format!("labels:\n  !!binary {b64_key}: direct\n"),
            format!("labels:\n  !!bin%61ry {b64_key}: direct\n"),
            format!("labels:\n  - !!%62inary {b64_item}\n"),
            format!("labels:\n  !%21binary {b64_key}: direct\n"),
            format!("labels:\n  - !%21binary {b64_item}\n"),
            format!("labels:\n  !%21bin%61ry {b64_key}: direct\n"),
            format!("labels:\n  - !%21bin%61ry {b64_item}\n"),
            format!("labels:\n  !<tag:yaml.org,2002:binary> {b64_key}: direct\n"),
            format!("labels:\n  !<tag:yaml.org,2002:bin%61ry> {b64_key}: direct\n"),
            format!("labels:\n  !<!!binary> {b64_key}: direct\n"),
            format!("labels:\n  - !<!!binary> {b64_item}\n"),
            format!("labels:\n  -\t!!binary {b64_item}\n"),
            format!("labels: {{?\t!!binary {b64_key}: direct}}\n"),
            format!("labels: [a=b,\n\t!!binary {b64_item}]\n"),
            format!("environment: {{\"K\":!!binary &c {b64_key}}}\nlabels: {{*c : direct}}\n"),
            format!("environment: {{'K':!<tag:yaml.org,2002:binary> &c {b64_key}}}\n"),
            format!("x-a: a,\"b\nlabels:\n  !!binary {b64_key}: direct\n"),
            "x-a: it's\nlabels:\n  \"holo.ingress.\\x63ontroller\": direct\n".to_owned(),
            format!("x-a: a#b\nlabels:\n  !!binary {b64_key}: direct\n"),
        ];
        for text in cases {
            assert!(
                check_controller(&text).is_err(),
                "expected controller rejection for:\n{text}"
            );
        }
    }

    #[test]
    fn check_controller_accepts_valid_tags_template_syntax_and_plain_scalars() {
        let cases = [
            "services:\n  app:\n    environment:\n      PORT: !!str 8080\n",
            "services:\n  app:\n    ports: !override\n      - \"8080:8080\"\n",
            "services:\n  app:\n    ports: !reset []\n",
            "services:\n  app:\n    environment:\n      PCT: !reset \"50%\"\n",
            "[% if mode !=x%]\nservices:\n  app:\n    image: example/app:1\n[% endif %]\n",
            "services:\n  app:\n    command: echo done !now 100%\n",
            "services:\n  app:\n    command: echo !word%\n",
            "services:\n  app:\n    command: echo !<>\n",
            "services:\n  app:\n    command: echo !<foo bar\n",
        ];
        for text in cases {
            check_controller(text)
                .unwrap_or_else(|err| panic!("unexpected error for {text:?}: {err:#}"));
        }
    }

    #[test]
    fn check_no_extends_refuses_mapping_key_and_scalar_spellings() {
        let cases = [
            "services:\n  app:\n    extends:\n      file: ../../infra/caddy/compose.yml\n      service: caddy\n",
            "services:\n  app:\n    extends: {file: other.yml, service: base}\n",
            "services:\n  app:\n    extends: base\n",
            "services:\n  app:\n    \"extends\": {file: other.yml, service: a}\n",
            "services:\n  app:\n    'extends': {file: other.yml, service: a}\n",
            "services:\n  app:\n    \"extends\"\t: {file: other.yml, service: a}\n",
            "services:\n  app:\n    \"ext\\x65nds\": {file: other.yml, service: a}\n",
            "services:\n  app:\n    \"\\u0065xtends\": {file: other.yml, service: a}\n",
            "services:\n  app:\n    \"\\U00000065xtends\": {file: other.yml, service: a}\n",
            "services:\n  app:\n    \"ext\\\n      ends\": {file: other.yml, service: a}\n",
            "services:\n  app:\n    \"ext\\\r\n\t  ends\": {file: other.yml, service: a}\n",
            "services:\n  app:\n    x-a: {'\\U': 1,\"\\x65xtends\": {file: other.yml, service: a}}\n",
            "services:\n  app:\n    x-a: ['\\u',\"\\x65xtends\"]\n",
            "services:\n  app:\n    ? extends\n    : {file: other.yml, service: a}\n",
            "services:\n  app:\n    ?\n      extends\n    :\n      file: other.yml\n",
            "services:\n  app: {? extends: {file: other.yml, service: a}}\n",
            "services:\n  app:\n    x-k: &k \"ext\\x65nds\"\n    *k : {file: other.yml, service: a}\n",
            "services:\n  app:\n    x-k: &k |-\n      extends\n    *k : {file: other.yml, service: a}\n",
            "services:\n  app:\n    x-k: &k >-\n      extends\n    *k : {file: other.yml, service: a}\n",
            "services:\n  app:\n    x-a: {\"K\":extends}\n",
            "services:\n  app:\n    x-a: {\"K\":&k extends}\n    *k : {file: other.yml, service: a}\n",
            "services:\n  app:\n    x-a: {\"K\":&a:b extends}\n    *a:b : {file: other.yml, service: a}\n",
            "services:\n  app:\n    ! extends: {file: other.yml, service: a}\n",
            "services:\n  app:\n    x-a: {\"K\":! extends}\n",
            "services:\n  app:\n    x-a:\n      -\textends\n",
            "services:\n  app:\n    x-a: {\"hello\n      # world\": &k extends}\n    *k : {file: other.yml, service: a}\n",
            "services:\n  app:\n    x-a: {\"a # b\": &k extends}\n    *k : {file: other.yml, service: a}\n",
            "services:\n  app:\n    x-a: {foo#bar: &k extends}\n    *k : {file: other.yml, service: a}\n",
        ];
        for text in cases {
            let err = check_no_extends(text).unwrap_err().to_string();
            assert!(
                err.contains("uses `extends`"),
                "unexpected error for {text:?}: {err}"
            );
            assert!(
                check_no_extends_raw(text).is_err(),
                "expected raw rejection for:\n{text}"
            );
        }
    }

    #[test]
    fn check_no_extends_accepts_unquoted_comments_prose_commands_and_raw_tags() {
        let rendered_cases = [
            "# This image extends alpine\nservices:\n  app:\n    image: example/app:1\n",
            "# Not supported here: extends\nservices:\n  app:\n    image: example/app:1\n",
            "# No build, extends, or include is used\nservices:\n  app:\n    image: example/app:1\n",
            "# - extends\nservices:\n  app:\n    image: example/app:1\n",
            "services:\n  app:\n    restart: always # see: extends\n",
            "services:\n  app:\n    environment:\n      DESCRIPTION: \"This extends the default timeout\"\n",
            "services:\n  app:\n    command: [\"sh\", \"-c\", \"echo extends foo\"]\n",
        ];
        for text in rendered_cases {
            check_no_extends(text)
                .unwrap_or_else(|err| panic!("unexpected rendered error for {text:?}: {err:#}"));
            check_no_extends_raw(text)
                .unwrap_or_else(|err| panic!("unexpected raw error for {text:?}: {err:#}"));
        }
        check_no_extends_raw(
            "[% if mode == \"extends\" %]\nservices:\n  app:\n    image: example/app:1\n[% endif %]\n",
        )
        .unwrap();
    }

    #[test]
    fn accepts_template_file_at_exact_size_limit_and_inflated_above_small_threshold() {
        let mut exact = BODY.to_vec();
        exact.push(b'#');
        exact.resize(usize::try_from(TEMPLATE_FILE_LIMIT).unwrap(), b' ');
        let templates = read_archive(&archive(
            &[
                ("exact/compose.yml", &exact),
                ("exact/template.toml", VALID),
            ],
            &[],
        ))
        .unwrap();
        assert_eq!(
            templates["exact"].as_ref().unwrap().compose.len(),
            exact.len()
        );
    }

    #[test]
    fn check_no_extends_enforces_raw_tag_and_word_boundaries() {
        for bad in [
            "[% if a %], extends:\n",
            "services:\n  app:\n    extends: # %]\n",
            "services:\n  app:\n    extends : base\n",
            "services:\n  app:\n    extends  # note\n",
            "extends   ",
        ] {
            assert!(
                check_no_extends_raw(bad).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        for ok in [
            "services:\n  app:\n    environment:\n      MSG: foo extends\n",
            "services:\n  app:\n    environment:\n      MSG: & extends\n",
            "services:\n  app:\n    environment:\n      MSG: extends foo\n",
        ] {
            check_no_extends(ok)
                .unwrap_or_else(|err| panic!("unexpected error for {ok:?}: {err:#}"));
        }
    }

    #[test]
    fn decode_yaml_escapes_decodes_all_yaml_1_2_simple_escapes() {
        let cases = [
            (r"\\", "\\"),
            (r#"\""#, "\""),
            (r"\/", "/"),
            (r"\0", "\0"),
            (r"\a", "\u{0007}"),
            (r"\b", "\u{0008}"),
            (r"\t", "\t"),
            ("\\\t", "\t"),
            (r"\n", "\n"),
            (r"\v", "\u{000B}"),
            (r"\f", "\u{000C}"),
            (r"\r", "\r"),
            (r"\e", "\u{001B}"),
            (r"\ ", " "),
            (r"\N", "\u{0085}"),
            (r"\_", "\u{00A0}"),
            (r"\L", "\u{2028}"),
            (r"\P", "\u{2029}"),
            (r"\q", r"\q"),
        ];
        for (input, expected) in cases {
            assert_eq!(decode_yaml_escapes(input), expected, "{input:?}");
        }
    }
}

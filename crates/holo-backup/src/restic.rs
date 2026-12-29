//! Restic subprocess runner, binary validation, secret transport, and JSON models.

use std::env;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt,
};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::Config;
use holo_log::{Progress, Total, detail};
use holo_sys::lock::FileLock;
use holo_sys::process::CancelHandle;
use serde::Deserialize;
use tempfile::TempDir;
use tracing::{debug, warn};

use crate::rclone;
use crate::signals::{Cancelled, Interrupt, Ticket};

/// Minimum supported `restic` release (`--exclude-xattr`, exit codes 10/11/12,
/// and `RESTIC_FEATURES=device-id-for-hardlinks=true`).
pub const MIN_VERSION: (u32, u32, u32) = (0, 18, 0);

pub(crate) const EXIT_INCOMPLETE_BACKUP: i32 = 3;
pub(crate) const EXIT_REPO_MISSING: i32 = 10;
pub(crate) const EXIT_LOCKED: i32 = 11;
pub(crate) const EXIT_WRONG_PASSWORD: i32 = 12;

pub(crate) const PACK_SIZE_MIB: &str = "64";
pub(crate) const COMPRESSION: &str = "auto";
pub(crate) const RETRY_LOCK: &str = "30s";
pub(crate) const HARDLINK_FEATURE: &str = "device-id-for-hardlinks=true";
const CACHE_LOCK_FILE: &str = ".holo-cache.lock";
const MAX_PARALLEL_ROOT_CHECKS: usize = 4;

/// Inherited `RESTIC_*` variables stripped from every child `restic` command
/// so user shell settings cannot conflict with holo's repository or password.
pub const CONFLICTING_VARS: &[&str] = &[
    "RESTIC_PASSWORD",
    "RESTIC_PASSWORD_FILE",
    "RESTIC_PASSWORD_COMMAND",
    "RESTIC_FROM_PASSWORD",
    "RESTIC_FROM_PASSWORD_FILE",
    "RESTIC_FROM_PASSWORD_COMMAND",
    "RESTIC_REPOSITORY",
    "RESTIC_REPOSITORY_FILE",
    "RESTIC_FROM_REPOSITORY",
    "RESTIC_FROM_REPOSITORY_FILE",
    "RESTIC_KEY_HINT",
    "RESTIC_HOST",
    "RESTIC_COMPRESSION",
    "RESTIC_PACK_SIZE",
    "RESTIC_IGNORE_CACHES",
    "RESTIC_IGNORE_INODE",
    "RESTIC_FEATURES",
    "RESTIC_PROGRESS_FPS",
    "RESTIC_READ_CONCURRENCY",
];

/// Validated `restic` runner ready for host-side repository operations.
#[derive(Clone)]
pub(crate) struct Restic {
    bin: PathBuf,
    password: String,
    cache_dir: PathBuf,
    drive_chunk_size: Option<&'static str>,
    temp_dir: Option<PathBuf>,
    no_cache: bool,
}

/// Advisory lock guard coordinating persistent Restic cache usage against
/// best-effort stale cache cleanup.
pub(crate) enum CacheGuard {
    Locked { _lock: FileLock },
    Uncreated,
    NoCache,
}

impl CacheGuard {
    pub(crate) const fn uses_no_cache(&self) -> bool {
        matches!(self, Self::NoCache)
    }
}

struct PreparedCommand {
    cmd: Command,
    _temp_dir: Option<TempDir>,
    _cache_guard: Option<CacheGuard>,
}

/// Snapshot metadata returned by `restic snapshots --json`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Snapshot {
    pub id: String,
    #[serde(default)]
    pub original: Option<String>,
    pub hostname: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub summary: Option<SnapshotSummary>,
}

impl Snapshot {
    /// Persistent snapshot identity preserved across `restic tag`, `rewrite`,
    /// and `copy`.
    pub(crate) fn canonical_id(&self) -> &str {
        self.original.as_deref().unwrap_or(&self.id)
    }

    pub(crate) fn has_tag(&self, tag: &str) -> bool {
        self.tags.iter().any(|candidate| candidate == tag)
    }

    pub(crate) fn tag_value(&self, prefix: &str) -> Option<&str> {
        self.tags.iter().find_map(|tag| tag.strip_prefix(prefix))
    }
}

/// Summary block embedded in `restic snapshots --json` and `restic backup --json`.
#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct SnapshotSummary {
    #[serde(default)]
    pub data_added_packed: u64,
    #[serde(default)]
    pub total_files_processed: u64,
    #[serde(default)]
    pub total_bytes_processed: u64,
}

/// Result of a `restic backup --json` invocation (exit code 0 or 3).
#[derive(Debug, Clone)]
pub(crate) struct BackupResult {
    pub exit_code: i32,
    pub snapshot_id: Option<String>,
    pub summary: SnapshotSummary,
    pub errors: Vec<BackupErrorRecord>,
}

/// One `message_type: "error"` record emitted by `restic backup --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BackupErrorRecord {
    pub item: String,
    pub message: String,
}

/// Classification of one JSON line emitted on stderr by `restic --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JsonStderrLine {
    Error(BackupErrorRecord),
    ExitError { message: String },
    Other,
}

/// One node entry from `restic ls --json`.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct LsNode {
    pub path: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub size: u64,
}

/// One lossless node entry under an app root with exact raw OS bytes for its
/// relative path (distinguishing valid UTF-8 U+FFFD from invalid UTF-8 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawLsNode {
    pub raw_rel: Vec<u8>,
    pub kind: String,
    pub size: u64,
}

#[derive(Deserialize)]
struct RawTreeBlob {
    #[serde(default)]
    nodes: Option<Vec<RawTreeEntry>>,
}

#[derive(Deserialize)]
struct RawTreeEntry {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    subtree: Option<String>,
}

#[derive(Deserialize)]
struct RawStats {
    total_size: u64,
}

/// Repository configuration returned by `restic --quiet cat config --no-lock`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct RepoConfig {
    pub version: u32,
    #[serde(default)]
    pub id: String,
}

/// RAII private directory (`0700`) holding ephemeral `0600` password files.
pub(crate) struct PasswordDir {
    dir: TempDir,
}

impl PasswordDir {
    pub(crate) fn create() -> Result<Self> {
        let dir = runtime_temp_dir("holo-restic-pass-")?;
        Ok(Self { dir })
    }

    pub(crate) fn write_file(&self, name: &str, password: &str) -> Result<PathBuf> {
        let path = self.dir.path().join(name);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .with_context(|| format!("create password file {}", path.display()))?;
        file.write_all(password.as_bytes())
            .context("write restic password file")?;
        file.write_all(b"\n")
            .context("write restic password file")?;
        Ok(path)
    }
}

/// Creates a mode-`0700` temporary directory under `$XDG_RUNTIME_DIR` when it
/// exists and is owned by the current user, falling back to the system temp dir.
pub(crate) fn runtime_temp_dir(prefix: &str) -> Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder
        .prefix(prefix)
        .permissions(fs::Permissions::from_mode(0o700));
    if let Some(runtime) = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
        && is_owned_dir(&runtime)
        && let Ok(dir) = builder.tempdir_in(&runtime)
    {
        return Ok(dir);
    }
    builder.tempdir().context("create private temporary folder")
}

/// Normalizes trailing separators and `.` components so `symlink_metadata`
/// inspects the directory entry itself rather than resolving a symlinked leaf.
pub(crate) fn normalize_dir_path(path: &Path) -> PathBuf {
    path.components().collect()
}

fn is_owned_dir(path: &Path) -> bool {
    path.is_absolute() && is_owned_real_dir(path)
}

fn is_owned_real_dir(path: &Path) -> bool {
    let normalized = normalize_dir_path(path);
    fs::symlink_metadata(&normalized).is_ok_and(|meta| {
        meta.file_type().is_dir() && meta.uid() == rustix::process::geteuid().as_raw()
    })
}

fn try_shared_cache_lock(cache_dir: &Path) -> CacheGuard {
    match FileLock::try_shared(&cache_dir.join(CACHE_LOCK_FILE)) {
        Ok(Some(lock)) => CacheGuard::Locked { _lock: lock },
        Ok(None) => CacheGuard::NoCache,
        Err(err) => {
            debug!("falling back to --no-cache (cannot lock cache dir): {err:#}");
            CacheGuard::NoCache
        }
    }
}

/// Finds `restic` on `PATH`, resolving `mise` shims to the real executable.
pub(crate) fn find_binary(cancel: Option<&CancelHandle>) -> Result<PathBuf> {
    let path_var = env::var_os("PATH").unwrap_or_default();
    let candidate = env::split_paths(&path_var)
        .map(|dir| dir.join("restic"))
        .find(|path| {
            fs::metadata(path)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .context("restic is missing from PATH; install static restic 0.18.0 or newer")?;
    let resolved = unwrap_mise_shim(&candidate, cancel)?;
    resolved
        .canonicalize()
        .with_context(|| format!("resolve restic binary {}", resolved.display()))
}

fn unwrap_mise_shim(candidate: &Path, cancel: Option<&CancelHandle>) -> Result<PathBuf> {
    let canonical = candidate
        .canonicalize()
        .unwrap_or_else(|_| candidate.to_path_buf());
    let looks_like_shim = candidate.to_string_lossy().contains("/mise/shims/")
        || canonical
            .file_name()
            .is_some_and(|name| name == OsStr::new("mise"));
    if !looks_like_shim {
        return Ok(canonical);
    }
    let mut cmd = Command::new("mise");
    cmd.args(["which", "restic"])
        .env_remove(crate::repo::EXPECTED_TARGET_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if env::var_os("MISE_DATA_DIR").is_none()
        && let Some(shims_dir) = candidate.parent()
        && shims_dir.file_name() == Some(OsStr::new("shims"))
        && let Some(mise_data) = shims_dir.parent()
    {
        cmd.env("MISE_DATA_DIR", mise_data);
    }
    let output = match cancel {
        Some(handle) => handle.output(&mut cmd),
        None => cmd.output(),
    }
    .context("resolve restic through `mise which restic`")?;
    ensure!(
        output.status.success(),
        "`mise which restic` failed; install restic 0.18.0 or newer"
    );
    let resolved = String::from_utf8(output.stdout)
        .context("invalid UTF-8 from `mise which restic`")?
        .trim()
        .to_owned();
    ensure!(
        !resolved.is_empty(),
        "`mise which restic` returned an empty path"
    );
    Ok(PathBuf::from(resolved))
}

/// Parses `restic X.Y.Z ...` version output into `(major, minor, patch)`.
#[must_use]
pub fn parse_version(output: &str) -> Option<(u32, u32, u32)> {
    let token = output.split_whitespace().nth(1)?;
    let core = token.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// Runs `<bin> version` and checks that it meets [`MIN_VERSION`].
pub(crate) fn check_version(bin: &Path, cancel: Option<&CancelHandle>) -> Result<(u32, u32, u32)> {
    let mut cmd = Command::new(bin);
    cmd.arg("version")
        .env_remove(crate::repo::EXPECTED_TARGET_ENV)
        .stdin(Stdio::null());
    for var in CONFLICTING_VARS {
        cmd.env_remove(var);
    }
    let output = match cancel {
        Some(handle) => handle.output(&mut cmd).context("run `restic version`")?,
        None => cmd.output().context("run `restic version`")?,
    };
    ensure!(
        output.status.success(),
        "`restic version` failed ({})",
        output.status
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = parse_version(&stdout)
        .with_context(|| format!("could not parse restic version from `{}`", stdout.trim()))?;
    ensure!(
        version >= MIN_VERSION,
        "holo requires restic {}.{}.{} or newer (found {}.{}.{})",
        MIN_VERSION.0,
        MIN_VERSION.1,
        MIN_VERSION.2,
        version.0,
        version.1,
        version.2
    );
    Ok(version)
}

/// Verifies that `path` is a statically linked Linux ELF binary (no `PT_INTERP`
/// program header) using pure zero-unsafe Rust.
pub(crate) fn ensure_static_elf(path: &Path, label: &str) -> Result<()> {
    #[cfg(debug_assertions)]
    if env::var_os("HOLO_TEST_ALLOW_DYNAMIC_HELPER").is_some_and(|v| v == "1") {
        return Ok(());
    }
    let mut file = File::open(path).with_context(|| format!("open {label} {}", path.display()))?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header)
        .with_context(|| format!("read ELF header of {label} {}", path.display()))?;
    ensure!(
        &header[0..4] == b"\x7fELF",
        "{label} ({}) is not a Linux ELF binary; install the static release binary",
        path.display()
    );
    let is_64 = match header[4] {
        1 => false,
        2 => true,
        _ => bail!("{label} ({}) has an unsupported ELF class", path.display()),
    };
    let little = match header[5] {
        1 => true,
        2 => false,
        _ => bail!(
            "{label} ({}) has an unsupported ELF endianness",
            path.display()
        ),
    };
    let has_interp = elf_has_interp(&mut file, &header, is_64, little)
        .with_context(|| format!("inspect ELF headers of {label} {}", path.display()))?;
    ensure!(
        !has_interp,
        "{label} ({}) is dynamically linked; holo requires the static release binary",
        path.display()
    );
    Ok(())
}

fn elf_has_interp(file: &mut File, header: &[u8; 64], is_64: bool, little: bool) -> Result<bool> {
    use std::io::Seek as _;
    let (phoff, phentsize, phnum) = if is_64 {
        (
            read_u64(&header[32..40], little),
            usize::from(read_u16(&header[54..56], little)),
            usize::from(read_u16(&header[56..58], little)),
        )
    } else {
        (
            u64::from(read_u32(&header[28..32], little)),
            usize::from(read_u16(&header[42..44], little)),
            usize::from(read_u16(&header[44..46], little)),
        )
    };
    if phnum == 0 || phentsize < 4 {
        return Ok(false);
    }
    file.seek(std::io::SeekFrom::Start(phoff))?;
    let mut entry = vec![0u8; phentsize];
    for _ in 0..phnum {
        file.read_exact(&mut entry)?;
        if read_u32(&entry[0..4], little) == 3 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_u16(bytes: &[u8], little: bool) -> u16 {
    let arr = [bytes[0], bytes[1]];
    if little {
        u16::from_le_bytes(arr)
    } else {
        u16::from_be_bytes(arr)
    }
}

fn read_u32(bytes: &[u8], little: bool) -> u32 {
    let arr = [bytes[0], bytes[1], bytes[2], bytes[3]];
    if little {
        u32::from_le_bytes(arr)
    } else {
        u32::from_be_bytes(arr)
    }
}

fn read_u64(bytes: &[u8], little: bool) -> u64 {
    let arr = [
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ];
    if little {
        u64::from_le_bytes(arr)
    } else {
        u64::from_be_bytes(arr)
    }
}

/// Resolves `RESTIC_PASSWORD` from `holo env` first, then the process environment.
pub(crate) fn resolve_password(config: &Config) -> Result<String> {
    if let Some((value, _)) = config.variable("RESTIC_PASSWORD")
        && !value.is_empty()
    {
        return Ok(value.to_owned());
    }
    if let Ok(value) = env::var("RESTIC_PASSWORD")
        && !value.is_empty()
    {
        return Ok(value);
    }
    bail!(
        "RESTIC_PASSWORD is not set. Run `holo env set RESTIC_PASSWORD` and save an offline copy \
         for disaster recovery"
    )
}

/// Masks all active `holo_log` secret scopes (such as archived `env.toml`
/// values), stored/overridden `holo env` secrets, `password`,
/// `RESTIC_PASSWORD`, raw `rclone.conf` parse lines, Go `url.Parse` / SAS URL /
/// multiline `bearer_token_command` diagnostics, and credential-bearing URLs
/// (userinfo, path, query, fragment) in ONE union-interval pass computed over
/// the original raw text.
pub(crate) fn sanitize(
    config: &Config,
    extra_mask: Option<&Config>,
    password: &str,
    text: &str,
) -> String {
    let env_pass = env::var("RESTIC_PASSWORD").unwrap_or_default();
    holo_log::with_registered_secrets(|registered| {
        let mut secrets: Vec<&str> = registered.to_vec();
        secrets.extend(config.secret_values());
        if let Some(extra) = extra_mask {
            secrets.extend(extra.secret_values());
        }
        if !password.is_empty() {
            secrets.push(password);
        }
        if !env_pass.is_empty() {
            secrets.push(&env_pass);
        }
        let mut spans = Vec::new();
        collect_secret_spans(text, &secrets, &mut spans);
        collect_diagnostic_spans(text, &mut spans);
        collect_url_spans(text, &mut spans);
        apply_redaction_spans(text, spans)
    })
}

struct RedactionSpan {
    start: usize,
    end: usize,
    replacement: &'static str,
}

fn collect_secret_spans(text: &str, secrets: &[&str], spans: &mut Vec<RedactionSpan>) {
    for &secret in secrets {
        push_literal_spans(text, secret, spans);
        for variant in derived_url_secret_variants(secret) {
            push_literal_spans(text, &variant, spans);
        }
    }
}

fn push_literal_spans(text: &str, needle: &str, spans: &mut Vec<RedactionSpan>) {
    if needle.is_empty() {
        return;
    }
    let mut rest = text;
    while let Some(rel) = rest.find(needle) {
        let tail = &rest[rel..];
        let start = text.len() - tail.len();
        spans.push(RedactionSpan {
            start,
            end: start + needle.len(),
            replacement: "********",
        });
        let mut chars = tail.chars();
        let _ = chars.next();
        rest = chars.as_str();
    }
}

/// Derives lowercased scheme/host URL variants when a stored URL secret uses
/// uppercase characters (since Go/rclone normalize scheme and host casing),
/// while [`push_url_body_spans`] conservatively redacts all URL userinfo,
/// paths, queries, and fragments regardless of encoding.
fn derived_url_secret_variants(secret: &str) -> Vec<String> {
    let Some(sep) = secret.find("://") else {
        return Vec::new();
    };
    let lower_scheme = secret[..sep + 3].to_ascii_lowercase();
    let body = &secret[sep + 3..];
    let tail_pos = body.find(['/', '?', '#']).unwrap_or(body.len());
    let authority = &body[..tail_pos];
    let host = authority
        .rfind('@')
        .map_or(authority, |at_pos| &authority[at_pos + 1..]);
    let lower_host = host.to_ascii_lowercase();
    let mut out = Vec::new();
    if lower_scheme != secret[..sep + 3] || lower_host != host {
        out.push(format!("{lower_scheme}{lower_host}{}", &body[tail_pos..]));
        if tail_pos == body.len() {
            out.push(format!("{lower_scheme}{lower_host}"));
        }
    }
    out
}

fn collect_diagnostic_spans(text: &str, spans: &mut Vec<RedactionSpan>) {
    let lower_all = text.to_ascii_lowercase();
    if !lower_all.contains("could not parse line:")
        && !lower_all.contains("couldn't parse config item")
        && !lower_all.contains("failed to load config file")
        && !lower_all.contains("failed to create file system")
        && !lower_all.contains("failed to parse sas url:")
        && !lower_all.contains("failed to get bearer token using")
        && !lower_all.contains("authorization:")
        && !lower_all.contains("parse \"")
        && !lower_all.contains("parse \\\"")
    {
        return;
    }
    let chunks: Vec<&str> = text.split_inclusive('\n').collect();
    let mut line_starts = Vec::with_capacity(chunks.len());
    let mut offset = 0usize;
    for chunk in &chunks {
        line_starts.push(offset);
        offset += chunk.len();
    }
    let mut skip_until = 0usize;
    for (i, chunk) in chunks.iter().enumerate() {
        if i < skip_until {
            continue;
        }
        let line = chunk.strip_suffix('\n').unwrap_or(chunk);
        let (span, next_i) = earliest_diagnostic_span(text, &chunks, &line_starts, i, line);
        if let Some(span) = span {
            spans.push(span);
        }
        if let Some(next_i) = next_i {
            skip_until = next_i;
        }
    }
}

fn earliest_diagnostic_span(
    full_text: &str,
    chunks: &[&str],
    line_starts: &[usize],
    index: usize,
    line: &str,
) -> (Option<RedactionSpan>, Option<usize>) {
    let lower = line.to_ascii_lowercase();
    let candidates = [
        rclone_init_diagnostic_span(full_text, chunks, line_starts, index, line, &lower)
            .map(|(pos, span, next_i)| (pos, span, Some(next_i))),
        rclone_multiline_item_span(full_text, chunks, line_starts, index, line, &lower)
            .map(|(pos, span, next_i)| (pos, span, Some(next_i))),
        inline_diagnostic_span(full_text, line_starts[index], line, &lower)
            .map(|(pos, span)| (pos, span, None)),
    ];
    match candidates
        .into_iter()
        .flatten()
        .min_by_key(|(trigger_pos, _, _)| *trigger_pos)
    {
        Some((_, span, next_i)) => (Some(span), next_i),
        None => (None, None),
    }
}

fn rclone_multiline_item_span(
    full_text: &str,
    chunks: &[&str],
    line_starts: &[usize],
    index: usize,
    line: &str,
    lower: &str,
) -> Option<(usize, RedactionSpan, usize)> {
    const ITEMS: &[(&str, &str)] = &[
        (
            "failed to get bearer token using",
            "failed to get bearer token using configured command (output redacted)",
        ),
        (
            "couldn't parse config item",
            "couldn't parse config item (redacted)",
        ),
    ];
    let line_start = line_starts[index];
    ITEMS
        .iter()
        .filter_map(|&(needle, replacement)| {
            let idx = lower.find(needle)?;
            let (raw_end, next_i) = rclone_continuation_end(chunks, line_starts, index, line);
            let end = trim_trailing_hint_and_wrapper(full_text, line_start + idx, raw_end);
            (full_text[line_start + idx..end].trim() != replacement).then_some((
                idx,
                RedactionSpan {
                    start: line_start + idx,
                    end,
                    replacement,
                },
                next_i,
            ))
        })
        .min_by_key(|(pos, _, _)| *pos)
}

fn inline_diagnostic_span(
    full_text: &str,
    line_start: usize,
    line: &str,
    lower: &str,
) -> Option<(usize, RedactionSpan)> {
    let line_end = line_start + line.len();
    let colon_match = [
        "could not parse line:",
        "failed to parse sas url:",
        "authorization:",
    ]
    .iter()
    .filter_map(|&needle| {
        let idx = lower.find(needle)?;
        let start = line_start + idx + needle.len();
        let end = trim_trailing_hint_and_wrapper(full_text, start, line_end);
        (full_text[start..end].trim() != "<redacted>").then_some((
            idx,
            RedactionSpan {
                start,
                end,
                replacement: " <redacted>",
            },
        ))
    })
    .min_by_key(|(pos, _)| *pos);
    let parse_match = ["parse \"", "parse \\\""]
        .iter()
        .filter_map(|&needle| {
            let idx = lower.find(needle)?;
            Some((
                idx,
                RedactionSpan {
                    start: line_start + idx,
                    end: trim_trailing_hint_and_wrapper(full_text, line_start + idx, line_end),
                    replacement: "parse <url redacted>",
                },
            ))
        })
        .min_by_key(|(pos, _)| *pos);
    [colon_match, parse_match]
        .into_iter()
        .flatten()
        .min_by_key(|(pos, _)| *pos)
}

const VERBOSE_HINT_SUFFIX: &str = "; run with -v to see every restic message";

const RCLONE_FS_CANONICAL: &[&str] = &[
    "failed to get bearer token using configured command (output redacted)",
    "remote section not found in rclone.conf",
    "invalid remote configuration (details redacted; run `rclone config` to check)",
    "connection refused",
    "connection reset by peer",
    "host lookup failed",
    "connection timed out",
    "TLS certificate or handshake error",
    "authentication or permission denied",
    "remote initialization failed (details redacted; run `rclone lsd` to diagnose)",
];

const RCLONE_LOAD_CANONICAL: &[&str] = &[
    "could not parse line: <redacted>",
    "invalid configuration (content redacted)",
];

fn rclone_init_diagnostic_span(
    full_text: &str,
    chunks: &[&str],
    line_starts: &[usize],
    index: usize,
    line: &str,
    lower: &str,
) -> Option<(usize, RedactionSpan, usize)> {
    let line_start = line_starts[index];
    let fs_needle = "failed to create file system";
    if let Some(start) = lower.find(fs_needle)
        && let Some(rel_colon) = lower[start + fs_needle.len()..].find(": ")
    {
        let prefix_end = start + fs_needle.len() + rel_colon + 2;
        let (raw_end, next_i) = rclone_continuation_end(chunks, line_starts, index, line);
        let end = trim_trailing_hint_and_wrapper(full_text, line_start + prefix_end, raw_end);
        let raw_detail = &full_text[line_start + prefix_end..end];
        if is_already_canonical(raw_detail, RCLONE_FS_CANONICAL) {
            return None;
        }
        let replacement = classify_rclone_fs_error(raw_detail);
        return Some((
            start,
            RedactionSpan {
                start: line_start + prefix_end,
                end,
                replacement,
            },
            next_i,
        ));
    }
    let load_needle = "failed to load config file";
    if let Some(start) = lower.find(load_needle)
        && let Some(rel_colon) = lower[start + load_needle.len()..].find(": ")
    {
        let prefix_end = start + load_needle.len() + rel_colon + 2;
        let (raw_end, next_i) = rclone_continuation_end(chunks, line_starts, index, line);
        let end = trim_trailing_hint_and_wrapper(full_text, line_start + prefix_end, raw_end);
        let raw_reason = &full_text[line_start + prefix_end..end];
        if is_already_canonical(raw_reason, RCLONE_LOAD_CANONICAL) {
            return None;
        }
        let reason = raw_reason.trim().to_ascii_lowercase();
        if !is_safe_rclone_config_reason(&reason) {
            let replacement = if reason.starts_with("could not parse line:") {
                "could not parse line: <redacted>"
            } else {
                "invalid configuration (content redacted)"
            };
            return Some((
                start,
                RedactionSpan {
                    start: line_start + prefix_end,
                    end,
                    replacement,
                },
                next_i,
            ));
        }
    }
    None
}

fn trim_trailing_hint_and_wrapper(full_text: &str, start: usize, mut end: usize) -> usize {
    if let Some(slice) = full_text.get(start..end) {
        if let Some(stripped) = slice.strip_suffix(VERBOSE_HINT_SUFFIX) {
            end = start + stripped.len();
        } else if let Some(inner) = slice.strip_suffix(')')
            && (is_already_canonical(inner, RCLONE_FS_CANONICAL)
                || is_already_canonical(inner, RCLONE_LOAD_CANONICAL))
        {
            end = start + inner.len();
        }
    }
    end
}

fn is_already_canonical(detail: &str, allowed: &[&str]) -> bool {
    let trimmed = detail.trim();
    allowed.contains(&trimmed)
}

fn strip_quoted_for_classification(lower: &str) -> String {
    let mut out = String::with_capacity(lower.len());
    let mut chars = lower.chars();
    let mut in_quotes = false;
    while let Some(ch) = chars.next() {
        if ch == '\\' && in_quotes {
            let _ = chars.next();
        } else if ch == '"' {
            in_quotes = !in_quotes;
        } else if !in_quotes {
            out.push(ch);
        }
    }
    out
}

fn classify_rclone_fs_error(raw_detail: &str) -> &'static str {
    const RULES: &[(&[&str], &str)] = &[
        (
            &["failed to get bearer token using"],
            "failed to get bearer token using configured command (output redacted)",
        ),
        (
            &["didn't find section in config file"],
            "remote section not found in rclone.conf",
        ),
        (
            &[
                "couldn't parse config item",
                "could not parse line:",
                "failed to parse",
                "unsupported protocol scheme",
            ],
            "invalid remote configuration (details redacted; run `rclone config` to check)",
        ),
        (&["connection refused"], "connection refused"),
        (&["connection reset"], "connection reset by peer"),
        (&["no such host"], "host lookup failed"),
        (
            &["i/o timeout", "deadline exceeded"],
            "connection timed out",
        ),
        (
            &[
                "x509:",
                "tls:",
                "certificate signed by",
                "certificate has expired",
                "certificate is ",
            ],
            "TLS certificate or handshake error",
        ),
        (
            &[
                "401 unauthorized",
                "status 401",
                "403 forbidden",
                "status 403",
                "unauthorized",
                "forbidden",
                "access denied",
                "invalidaccesskeyid",
                "signaturedoesnotmatch",
            ],
            "authentication or permission denied",
        ),
    ];
    let lower_raw = raw_detail.to_ascii_lowercase();
    if lower_raw.contains("parse \"") || lower_raw.contains("parse \\\"") {
        return "invalid remote configuration (details redacted; run `rclone config` to check)";
    }
    let stripped = strip_quoted_for_classification(&lower_raw);
    for (needles, canonical) in RULES {
        if needles.iter().any(|needle| stripped.contains(needle)) {
            return canonical;
        }
    }
    "remote initialization failed (details redacted; run `rclone lsd` to diagnose)"
}

fn rclone_continuation_end(
    chunks: &[&str],
    line_starts: &[usize],
    index: usize,
    line: &str,
) -> (usize, usize) {
    let rclone_prefixed = line.trim_start().starts_with("rclone:");
    let mut end = line_starts[index] + line.len();
    let mut next_i = index + 1;
    for (line_idx, chunk) in chunks.iter().enumerate().skip(index + 1) {
        let next_line = chunk.strip_suffix('\n').unwrap_or(chunk);
        let trimmed = next_line.trim_start();
        let is_continuation = if rclone_prefixed {
            trimmed.starts_with("rclone:")
        } else {
            !trimmed.starts_with("Fatal:")
                && !trimmed.starts_with("Warning:")
                && !trimmed.starts_with('{')
        };
        if !is_continuation {
            break;
        }
        end = line_starts[line_idx] + next_line.len();
        next_i = line_idx + 1;
    }
    (end, next_i)
}

fn collect_url_spans(text: &str, spans: &mut Vec<RedactionSpan>) {
    collect_http_target_spans(text, spans);
    if !text.contains("://") {
        return;
    }
    let mut rest = text;
    while let Some(rel_sep) = rest.find("://") {
        let sep_tail = &rest[rel_sep..];
        let sep = text.len() - sep_tail.len();
        let after_str = sep_tail.strip_prefix("://").unwrap_or("");
        let after_scheme = text.len() - after_str.len();
        let scheme_start = find_scheme_start(text, sep);
        let body_len = find_url_body_len(text, scheme_start, after_str);
        push_url_body_spans(after_scheme, &after_str[..body_len], spans);
        // Advance past `://` (not `body_len`) so nested URLs inside a quoted
        // string are also redacted.
        rest = after_str;
    }
}

/// Redacts malformed or scheme-relative quoted HTTP request targets (such as
/// `Propfind "https:/user:pass@host/tok"` or `Propfind "//host/tok"`) that lack
/// `://` and therefore would not be visited by the scheme scanner.
fn collect_http_target_spans(text: &str, spans: &mut Vec<RedactionSpan>) {
    const VERBS: &[&str] = &[
        "get \"",
        "put \"",
        "post \"",
        "head \"",
        "delete \"",
        "propfind \"",
        "mkcol \"",
        "options \"",
        "patch \"",
    ];
    let lower = text.to_ascii_lowercase();
    for &verb in VERBS {
        let mut rest = lower.as_str();
        while let Some(rel) = rest.find(verb) {
            let verb_tail = &rest[rel..];
            let start = lower.len() - verb_tail.len();
            let after_str = verb_tail.strip_prefix(verb).unwrap_or("");
            let target_start = lower.len() - after_str.len();
            let at_boundary = start == 0
                || !lower.as_bytes()[start - 1].is_ascii_alphanumeric()
                    && lower.as_bytes()[start - 1] != b'_';
            if at_boundary {
                let target_len = find_double_quoted_end(&text.as_bytes()[target_start..]);
                let target = &text[target_start..target_start + target_len];
                if !target.contains("://") && !target.is_empty() {
                    spans.push(RedactionSpan {
                        start: target_start,
                        end: target_start + target_len,
                        replacement: "<url redacted>",
                    });
                }
            }
            rest = after_str;
        }
    }
}

fn push_url_body_spans(body_start: usize, body: &str, spans: &mut Vec<RedactionSpan>) {
    let tail_pos = body.find(['/', '?', '#']).unwrap_or(body.len());
    let authority = &body[..tail_pos];
    if let Some(at_pos) = authority.rfind('@')
        && at_pos > 0
    {
        spans.push(RedactionSpan {
            start: body_start,
            end: body_start + at_pos,
            replacement: "***",
        });
    }
    if let Some(rest) = body.get(tail_pos..) {
        let replacement = if rest.starts_with('/') {
            "/<redacted>"
        } else if rest.starts_with('?') {
            "?<redacted>"
        } else if rest.starts_with('#') {
            "#<redacted>"
        } else {
            return;
        };
        spans.push(RedactionSpan {
            start: body_start + tail_pos,
            end: body_start + body.len(),
            replacement,
        });
    }
}

fn apply_redaction_spans(text: &str, mut spans: Vec<RedactionSpan>) -> String {
    spans.retain(|s| s.start < s.end);
    if spans.is_empty() {
        return text.to_owned();
    }
    spans.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));
    let mut merged: Vec<RedactionSpan> = Vec::with_capacity(spans.len());
    for span in spans {
        if let Some(last) = merged.last_mut()
            && span.start < last.end
        {
            let extends = span.end > last.end;
            if extends {
                last.end = span.end;
            }
            if extends || last.replacement == "********" || span.replacement == "********" {
                last.replacement = "********";
            }
        } else {
            merged.push(span);
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for span in merged {
        out.push_str(&text[cursor..span.start]);
        out.push_str(span.replacement);
        cursor = span.end;
    }
    out.push_str(&text[cursor..]);
    out
}

fn find_scheme_start(text: &str, sep: usize) -> usize {
    let valid_tail = text.as_bytes()[..sep]
        .iter()
        .rev()
        .take_while(|&&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
        .count();
    sep - valid_tail
}

fn find_url_body_len(text: &str, scheme_start: usize, rest: &str) -> usize {
    let bytes = text.as_bytes();
    let rest_bytes = rest.as_bytes();
    if scheme_start >= 2 && &bytes[scheme_start - 2..scheme_start] == b"\\\"" {
        return find_escaped_quoted_end(rest_bytes);
    }
    if scheme_start >= 1 && bytes[scheme_start - 1] == b'"' {
        return find_double_quoted_end(rest_bytes);
    }
    if scheme_start >= 1 && bytes[scheme_start - 1] == b'\'' {
        return rest_bytes
            .iter()
            .position(|&b| matches!(b, b'\'' | b'\n' | b'\r'))
            .unwrap_or(rest_bytes.len());
    }
    rest_bytes
        .iter()
        .position(|&b| b.is_ascii_whitespace() || matches!(b, b'"' | b'<' | b'>'))
        .unwrap_or(rest_bytes.len())
}

fn find_escaped_quoted_end(bytes: &[u8]) -> usize {
    let mut iter = bytes.iter().enumerate().peekable();
    while let Some((i, &b)) = iter.next() {
        if matches!(b, b'"' | b'\n' | b'\r')
            || (b == b'\\' && iter.peek().is_some_and(|&(_, &next)| next == b'"'))
        {
            return i;
        }
    }
    bytes.len()
}

fn find_double_quoted_end(bytes: &[u8]) -> usize {
    let mut iter = bytes.iter().enumerate();
    while let Some((i, &b)) = iter.next() {
        if b == b'\\' {
            let _ = iter.next();
            continue;
        }
        if matches!(b, b'"' | b'\n' | b'\r') {
            return i;
        }
    }
    bytes.len()
}

fn is_safe_rclone_config_reason(lower_reason: &str) -> bool {
    matches!(
        lower_reason,
        "empty section name not allowed"
            | "config file is encrypted"
            | "permission denied"
            | "no such file or directory"
            | "is a directory"
    ) || lower_reason.ends_with(": permission denied")
        || lower_reason.ends_with(": no such file or directory")
        || lower_reason.ends_with(": is a directory")
}

/// Removes conflicting `RESTIC_*` variables and applies sanitized `rclone`
/// environment defaults to `cmd`.
pub(crate) fn isolate_env(cmd: &mut Command, cache_dir: &Path, drive_chunk_size: Option<&str>) {
    for var in CONFLICTING_VARS {
        cmd.env_remove(var);
    }
    rclone::apply_env(cmd, drive_chunk_size);
    cmd.env("RESTIC_CACHE_DIR", cache_dir);
    cmd.env("RESTIC_FEATURES", HARDLINK_FEATURE);
}

impl Restic {
    /// Prepares a validated `restic` runner (binary, `>= 0.18.0`, password,
    /// and cache directory). Does not require static linking unless helper
    /// containers will be used (call [`Self::ensure_static`] before helper runs).
    pub(crate) fn prepare(
        config: &Config,
        cache_dir: impl AsRef<Path>,
        drive_chunk_size: Option<&'static str>,
        cancel: Option<&CancelHandle>,
    ) -> Result<Self> {
        let bin = find_binary(cancel)?;
        check_version(&bin, cancel)?;
        let password = resolve_password(config)?;
        Ok(Self {
            bin,
            password,
            cache_dir: normalize_dir_path(cache_dir.as_ref()),
            drive_chunk_size,
            temp_dir: None,
            no_cache: false,
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(bin: PathBuf, password: &str, cache_dir: PathBuf) -> Self {
        Self {
            bin,
            password: password.to_owned(),
            cache_dir,
            drive_chunk_size: None,
            temp_dir: None,
            no_cache: true,
        }
    }

    /// Routes per-invocation child `restic` `TMPDIR` subdirectories into
    /// `temp_dir` (which must already exist as a user-owned `0700` folder).
    pub(crate) fn with_temp_dir(mut self, temp_dir: PathBuf) -> Self {
        self.temp_dir = Some(temp_dir);
        self
    }

    /// Ensures `repo::temp_dir()` exists (`0700`) and routes per-invocation
    /// child `restic` `TMPDIR` subdirectories into it.
    pub(crate) fn with_prepared_temp_dir(self) -> Result<Self> {
        let dir = crate::repo::temp_dir();
        ensure_private_dir(&dir)?;
        Ok(self.with_temp_dir(dir))
    }

    /// Disables persistent Restic caching on every invocation without opening
    /// `.holo-cache.lock` or touching `RESTIC_CACHE_DIR` (used for dry runs).
    pub(crate) const fn with_no_cache(mut self) -> Self {
        self.no_cache = true;
        self
    }

    /// Acquires a non-blocking shared cache guard when `cache_dir` exists as a
    /// user-owned real directory, falling back to `--no-cache` on contention or
    /// unsafe/unopenable lock files.
    pub(crate) fn acquire_cache_guard(&self) -> CacheGuard {
        if self.no_cache {
            return CacheGuard::NoCache;
        }
        let cache_dir = normalize_dir_path(&self.cache_dir);
        match fs::symlink_metadata(&cache_dir) {
            Ok(meta)
                if meta.file_type().is_dir()
                    && meta.uid() == rustix::process::geteuid().as_raw() =>
            {
                try_shared_cache_lock(&cache_dir)
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => CacheGuard::Uncreated,
            Ok(_) | Err(_) => CacheGuard::NoCache,
        }
    }

    /// Best-effort cleanup of stale (`> 30` day) Restic cache directories via
    /// `restic cache --cleanup --no-size` under a non-blocking exclusive lock.
    /// Never fails the caller; logs a sanitized warning on non-zero exit or
    /// non-empty stderr (even on exit `0`).
    pub(crate) fn cleanup_cache(&self, config: &Config, interrupt: &Interrupt) {
        if self.no_cache || interrupt.cancelled() || !is_owned_real_dir(&self.cache_dir) {
            return;
        }
        let Some(_lock) = self.try_exclusive_cache_lock(config) else {
            return;
        };
        let child_tmp = match self.create_host_temp_dir() {
            Ok(dir) => dir,
            Err(err) => {
                warn!(
                    "restic cache cleanup skipped: {}",
                    sanitize(config, None, &self.password, &format!("{err:#}"))
                );
                return;
            }
        };
        let mut cmd = Command::new(&self.bin);
        cmd.args(["cache", "--cleanup", "--no-size"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        isolate_env(&mut cmd, &self.cache_dir, None);
        if let Some(dir) = &child_tmp {
            cmd.env("TMPDIR", dir.path());
        }
        match Self::run_captured(&mut cmd, Some(interrupt), None) {
            Ok(output) => self.report_cleanup_cache_output(config, &output),
            Err(_) if interrupt.cancelled() => {
                debug!("restic cache cleanup cancelled by signal");
            }
            Err(err) => warn!(
                "restic cache cleanup failed: {}",
                sanitize(config, None, &self.password, &format!("{err:#}"))
            ),
        }
        drop(child_tmp);
    }

    fn try_exclusive_cache_lock(&self, config: &Config) -> Option<FileLock> {
        match FileLock::try_exclusive(&self.cache_dir.join(CACHE_LOCK_FILE)) {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => {
                debug!("skipping restic cache cleanup: cache lock is busy");
                None
            }
            Err(err) => {
                warn!(
                    "could not lock restic cache for cleanup: {}",
                    sanitize(config, None, &self.password, &format!("{err:#}"))
                );
                None
            }
        }
    }

    fn report_cleanup_cache_output(&self, config: &Config, output: &Output) {
        if !output.status.success() {
            let detail = primary_error(config, &self.password, &output.stderr, &output.stdout);
            warn!("restic cache cleanup failed ({}): {detail}", output.status);
            return;
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        let trimmed = stderr.trim();
        if !trimmed.is_empty() {
            warn!(
                "restic cache cleanup warning: {}",
                sanitize(config, None, &self.password, trimmed)
            );
        }
    }

    pub(crate) fn bin(&self) -> &Path {
        &self.bin
    }

    pub(crate) fn password(&self) -> &str {
        &self.password
    }

    pub(crate) fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    pub(crate) fn drive_chunk_size(&self) -> Option<&'static str> {
        self.drive_chunk_size
    }

    pub(crate) fn ensure_static(&self) -> Result<()> {
        ensure_static_elf(&self.bin, "restic")
    }

    fn prepare_command(
        &self,
        repo: &str,
        pass_file: &Path,
        use_cache: bool,
    ) -> Result<PreparedCommand> {
        let mut cmd = Command::new(&self.bin);
        cmd.args(["-r", repo, "--password-file"])
            .arg(pass_file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        isolate_env(&mut cmd, &self.cache_dir, self.drive_chunk_size);
        let temp_dir = self.create_host_temp_dir()?;
        if let Some(dir) = &temp_dir {
            cmd.env("TMPDIR", dir.path());
        }
        let cache_guard = self.apply_cache_mode(&mut cmd, use_cache);
        Ok(PreparedCommand {
            cmd,
            _temp_dir: temp_dir,
            _cache_guard: cache_guard,
        })
    }

    fn create_host_temp_dir(&self) -> Result<Option<TempDir>> {
        let Some(root) = &self.temp_dir else {
            return Ok(None);
        };
        let dir = tempfile::Builder::new()
            .prefix("host-")
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(root)
            .with_context(|| format!("create temporary directory inside {}", root.display()))?;
        Ok(Some(dir))
    }

    fn apply_cache_mode(&self, cmd: &mut Command, use_cache: bool) -> Option<CacheGuard> {
        if !use_cache || self.no_cache {
            cmd.arg("--no-cache");
            return None;
        }
        let guard = self.acquire_cache_guard();
        if guard.uses_no_cache() {
            cmd.arg("--no-cache");
        }
        Some(guard)
    }

    fn run_captured(
        cmd: &mut Command,
        interrupt: Option<&Interrupt>,
        cancel: Option<&CancelHandle>,
    ) -> Result<Output> {
        if let Some(interrupt) = interrupt {
            let (child, ticket) = interrupt.spawn_restic(cmd)?;
            let output = collect_child(child, ticket)?;
            interrupt.check()?;
            return Ok(output);
        }
        if let Some(cancel) = cancel {
            return cancel.output(cmd).context("run restic");
        }
        cmd.output().context("run restic")
    }

    fn run_captured_cleanup(cmd: &mut Command, interrupt: &Interrupt) -> Result<Output> {
        let (child, ticket) = interrupt.spawn_restic_cleanup(cmd)?;
        let output = collect_child(child, ticket)?;
        interrupt.check_forced()?;
        Ok(output)
    }

    fn check_status(&self, config: &Config, operation: &str, output: &Output) -> Result<()> {
        self.check_status_with_stdout(config, operation, output, &output.stdout)
    }

    fn check_status_stderr_only(
        &self,
        config: &Config,
        operation: &str,
        output: &Output,
    ) -> Result<()> {
        self.check_status_with_stdout(config, operation, output, &[])
    }

    fn check_status_with_stdout(
        &self,
        config: &Config,
        operation: &str,
        output: &Output,
        stdout: &[u8],
    ) -> Result<()> {
        if output.status.success() {
            return Ok(());
        }
        let code = output.status.code();
        let detail_text = primary_error(config, &self.password, &output.stderr, stdout);
        match code {
            Some(EXIT_WRONG_PASSWORD) => {
                bail!("RESTIC_PASSWORD does not unlock the repository ({operation})")
            }
            Some(EXIT_LOCKED) => bail!(
                "the repository is locked ({operation}); wait for another command to finish, \
                 or retry after a stale lock expires (30 minutes): {detail_text}"
            ),
            _ => bail!(
                "restic {operation} failed ({}): {detail_text}",
                output.status
            ),
        }
    }

    /// Reads the repository configuration (`version` and `id`) via
    /// `restic --quiet cat config --no-lock`. Returns `Ok(None)` when the
    /// repository does not exist yet (exit code `10`).
    pub(crate) fn repo_config(
        &self,
        config: &Config,
        repo: &str,
        interrupt: Option<&Interrupt>,
    ) -> Result<Option<RepoConfig>> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args(["--quiet", "cat", "config", "--no-lock"]);
        let output = Self::run_captured(&mut prep.cmd, interrupt, None)?;
        if output.status.code() == Some(EXIT_REPO_MISSING) {
            return Ok(None);
        }
        self.check_status(config, "cat config", &output)?;
        let json_slice = output
            .stdout
            .iter()
            .position(|&b| b == b'{')
            .map_or(&output.stdout[..], |idx| &output.stdout[idx..]);
        let parsed: RepoConfig =
            serde_json::from_slice(json_slice).context("parse restic repository config JSON")?;
        Ok(Some(parsed))
    }

    /// Reads the repository format version (`1` or `2`) via
    /// `restic --quiet cat config --no-lock`. Returns `Ok(None)` when the
    /// repository does not exist yet (exit code `10`).
    pub(crate) fn repo_version(
        &self,
        config: &Config,
        repo: &str,
        interrupt: Option<&Interrupt>,
    ) -> Result<Option<u32>> {
        Ok(self
            .repo_config(config, repo, interrupt)?
            .map(|c| c.version))
    }

    /// Initializes a Restic v2 repository, optionally copying chunker
    /// parameters from `from_repo` using an independent `--from-password-file`.
    pub(crate) fn init(
        &self,
        config: &Config,
        repo: &str,
        from_repo: Option<&str>,
        interrupt: &Interrupt,
    ) -> Result<()> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("dst", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.arg("init");
        if let Some(source) = from_repo {
            let from_pass = pass_dir.write_file("src", &self.password)?;
            prep.cmd
                .args([
                    "--from-repo",
                    source,
                    "--copy-chunker-params",
                    "--from-password-file",
                ])
                .arg(&from_pass);
        } else {
            prep.cmd.args(["--repository-version", "2"]);
        }
        debug!("run restic init for {repo}");
        let output = Self::run_captured(&mut prep.cmd, Some(interrupt), None)?;
        self.check_status(config, "init", &output)
    }

    /// Lists all snapshots in `repo` with `--no-lock --json`. Returns
    /// `Ok(None)` when the repository does not exist yet (exit code `10`).
    pub(crate) fn snapshots(
        &self,
        config: &Config,
        repo: &str,
        interrupt: Option<&Interrupt>,
        cancel: Option<&CancelHandle>,
    ) -> Result<Option<Vec<Snapshot>>> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args(["snapshots", "--no-lock", "--json"]);
        let output = Self::run_captured(&mut prep.cmd, interrupt, cancel)?;
        self.parse_snapshots_output(config, &output)
    }

    /// Like [`Self::snapshots`], but permitted during post-signal cleanup
    /// after a first caught signal (aborted on a second signal).
    pub(crate) fn snapshots_cleanup(
        &self,
        config: &Config,
        repo: &str,
        interrupt: &Interrupt,
    ) -> Result<Option<Vec<Snapshot>>> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args(["snapshots", "--no-lock", "--json"]);
        let output = Self::run_captured_cleanup(&mut prep.cmd, interrupt)?;
        self.parse_snapshots_output(config, &output)
    }

    fn parse_snapshots_output(
        &self,
        config: &Config,
        output: &Output,
    ) -> Result<Option<Vec<Snapshot>>> {
        if output.status.code() == Some(EXIT_REPO_MISSING) {
            return Ok(None);
        }
        self.check_status(config, "snapshots", output)?;
        let snaps: Option<Vec<Snapshot>> =
            serde_json::from_slice(&output.stdout).context("parse restic snapshots JSON")?;
        Ok(Some(snaps.unwrap_or_default()))
    }

    /// Reads the raw stored size of `repo` with `--no-lock --mode raw-data --json`.
    pub(crate) fn raw_size(
        &self,
        config: &Config,
        repo: &str,
        interrupt: Option<&Interrupt>,
        cancel: Option<&CancelHandle>,
    ) -> Result<Option<u64>> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd
            .args(["stats", "--no-lock", "--mode", "raw-data", "--json"]);
        let output = Self::run_captured(&mut prep.cmd, interrupt, cancel)?;
        if output.status.code() == Some(EXIT_REPO_MISSING) {
            return Ok(None);
        }
        self.check_status(config, "stats", &output)?;
        let stats: RawStats =
            serde_json::from_slice(&output.stdout).context("parse restic stats JSON")?;
        Ok(Some(stats.total_size))
    }

    /// Dumps a single file from a snapshot using `--no-lock`.
    pub(crate) fn dump(
        &self,
        config: &Config,
        repo: &str,
        snap_id: &str,
        file_path: &str,
        interrupt: Option<&Interrupt>,
    ) -> Result<Vec<u8>> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args(["dump", "--no-lock", snap_id, file_path]);
        let output = Self::run_captured(&mut prep.cmd, interrupt, None)?;
        self.check_status_stderr_only(config, "dump", &output)?;
        Ok(output.stdout)
    }

    /// Lists every node in a snapshot via `restic ls --no-lock --json`.
    pub(crate) fn ls(
        &self,
        config: &Config,
        repo: &str,
        snap_id: &str,
        interrupt: Option<&Interrupt>,
    ) -> Result<Vec<LsNode>> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args(["ls", "--no-lock", "--json", snap_id]);
        let output = Self::run_captured(&mut prep.cmd, interrupt, None)?;
        self.check_status_stderr_only(config, "ls", &output)?;
        parse_ls_json(&output.stdout)
    }

    /// Verifies that `/apps/<app_name>` exists as a directory in every
    /// `(snap_id, app_name)` entry using shallow `cat tree <snap_id>:/apps`
    /// reads (never loading `/apps/<app_name>`'s subtree). Runs up to
    /// [`MAX_PARALLEL_ROOT_CHECKS`] concurrent `restic` calls for multi-app
    /// plans while returning the earliest failing entry deterministically.
    pub(crate) fn verify_app_root_dirs(
        &self,
        config: &Config,
        repo: &str,
        checks: &[(&str, &str)],
        interrupt: Option<&Interrupt>,
    ) -> Result<()> {
        if checks.is_empty() {
            return Ok(());
        }
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let ctx = RootCheckCtx {
            restic: self,
            config,
            repo,
            pass: &pass,
            interrupt,
        };
        run_bounded_parallel(
            checks,
            MAX_PARALLEL_ROOT_CHECKS,
            || interrupt.is_some_and(Interrupt::cancelled),
            |&(snap_id, app_name)| ctx.verify_one(snap_id, app_name),
        )?;
        if let Some(interrupt) = interrupt {
            interrupt.check()?;
        }
        Ok(())
    }

    /// Lists every node under `app_root` with exact lossless raw path bytes.
    ///
    /// Uses `restic ls --no-lock --json` directly when no path contains U+FFFD.
    /// Whenever any node under `app_root` contains U+FFFD (which can represent
    /// either a literal UTF-8 replacement character or a lossy invalid byte),
    /// reads the lossless Go-quoted tree blobs via `restic cat tree` /
    /// `restic cat blob` for the affected subtrees.
    pub(crate) fn ls_exact_app_nodes(
        &self,
        config: &Config,
        repo: &str,
        snap_id: &str,
        app_root: &str,
        interrupt: Option<&Interrupt>,
    ) -> Result<Vec<RawLsNode>> {
        let nodes = self.ls(config, repo, snap_id, interrupt)?;
        let root = app_root.trim_end_matches('/');
        let prefix = format!("{root}/");
        let root_is_dir = nodes
            .iter()
            .any(|node| node.path == root && node.kind == "dir");
        let has_fffd = nodes
            .iter()
            .any(|node| node.path.starts_with(&prefix) && node.path.contains('\u{FFFD}'));
        let mut out = if has_fffd {
            self.ls_exact_app_nodes_via_cat(config, repo, snap_id, root, &nodes, interrupt)?
        } else {
            nodes
                .into_iter()
                .filter_map(|node| {
                    let rel = node.path.strip_prefix(&prefix)?;
                    (!rel.is_empty()).then(|| RawLsNode {
                        raw_rel: rel.as_bytes().to_vec(),
                        kind: node.kind,
                        size: node.size,
                    })
                })
                .collect()
        };
        if root_is_dir {
            out.push(RawLsNode {
                raw_rel: Vec::new(),
                kind: "dir".to_owned(),
                size: 0,
            });
        }
        Ok(out)
    }

    fn ls_exact_app_nodes_via_cat(
        &self,
        config: &Config,
        repo: &str,
        snap_id: &str,
        root: &str,
        lossy_nodes: &[LsNode],
        interrupt: Option<&Interrupt>,
    ) -> Result<Vec<RawLsNode>> {
        let prefix = format!("{root}/");
        let fffd_dirs = collect_fffd_ancestor_dirs(root, &prefix, lossy_nodes);
        let children_by_parent = index_lossy_children(&prefix, lossy_nodes);
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let root_blob = self.cat_json(
            config,
            repo,
            &pass,
            "tree",
            &format!("{snap_id}:{root}"),
            interrupt,
        )?;
        let mut out = Vec::new();
        let mut ctx = CatTreeCtx {
            restic: self,
            config,
            repo,
            pass: &pass,
            fffd_dirs: &fffd_dirs,
            children_by_parent: &children_by_parent,
            prefix: &prefix,
            interrupt,
        };
        walk_raw_tree(&mut ctx, root_blob, &[], root, &mut out)?;
        Ok(out)
    }

    fn cat_json(
        &self,
        config: &Config,
        repo: &str,
        pass: &Path,
        kind: &str,
        object: &str,
        interrupt: Option<&Interrupt>,
    ) -> Result<RawTreeBlob> {
        let mut prep = self.prepare_command(repo, pass, true)?;
        prep.cmd.args(["--quiet", "cat", kind, "--no-lock", object]);
        let output = Self::run_captured(&mut prep.cmd, interrupt, None)?;
        self.check_status_stderr_only(config, "cat tree", &output)?;
        let json_slice = output
            .stdout
            .iter()
            .position(|&b| b == b'{')
            .map_or(&output.stdout[..], |idx| &output.stdout[idx..]);
        serde_json::from_slice(json_slice).context("parse restic tree JSON")
    }

    /// Runs `restic backup .` from `staging_dir` for the `kind:config` snapshot.
    pub(crate) fn backup_staging_dir(
        &self,
        config: &Config,
        repo: &str,
        staging_dir: &Path,
        host: &str,
        tags: &[String],
        interrupt: &Interrupt,
    ) -> Result<BackupResult> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.current_dir(staging_dir).args([
            "backup",
            ".",
            "--host",
            host,
            "--with-atime",
            "--compression",
            COMPRESSION,
            "--pack-size",
            PACK_SIZE_MIB,
            "--json",
        ]);
        for tag in tags {
            prep.cmd.args(["--tag", tag]);
        }
        let output = Self::run_captured(&mut prep.cmd, Some(interrupt), None)?;
        let code = output.status.code().unwrap_or(1);
        if code != 0 && code != EXIT_INCOMPLETE_BACKUP {
            self.check_status(config, "backup", &output)?;
        }
        let mut parsed = parse_backup_json(&output.stdout, &output.stderr);
        parsed.exit_code = code;
        Ok(parsed)
    }

    /// Atomically promotes a `state:pending` config snapshot via `restic tag`
    /// and verifies `changed_snapshots == 1`.
    pub(crate) fn promote_config_tag(
        &self,
        config: &Config,
        repo: &str,
        pending_id: &str,
        final_state_tag: &str,
        interrupt: &Interrupt,
    ) -> Result<String> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args([
            "tag",
            pending_id,
            "--remove",
            "state:pending",
            "--add",
            final_state_tag,
            "--retry-lock",
            RETRY_LOCK,
            "--json",
        ]);
        let output = Self::run_captured(&mut prep.cmd, Some(interrupt), None)?;
        self.check_status(config, "tag", &output)?;
        parse_tag_promotion(&output.stdout, pending_id)
    }

    /// Strips raced excluded entries from a mutable-source snapshot using
    /// `restic rewrite --forget --exclude-file`.
    pub(crate) fn rewrite_exclude(
        &self,
        config: &Config,
        repo: &str,
        snap_id: &str,
        exclude_file: &Path,
        interrupt: &Interrupt,
    ) -> Result<()> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd
            .args(["rewrite", "--forget", snap_id, "--exclude-file"])
            .arg(exclude_file)
            .args(["--retry-lock", RETRY_LOCK]);
        let output = Self::run_captured(&mut prep.cmd, Some(interrupt), None)?;
        self.check_status(config, "rewrite", &output)
    }

    /// Copies explicit `snap_ids` from `src_repo` into `dst_repo` using
    /// independent password files. Refuses an empty `snap_ids` slice.
    pub(crate) fn copy(
        &self,
        config: &Config,
        dst_repo: &str,
        src_repo: &str,
        snap_ids: &[String],
        interrupt: &Interrupt,
    ) -> Result<()> {
        ensure!(
            !snap_ids.is_empty(),
            "refuse to run restic copy with no snapshot IDs"
        );
        let pass_dir = PasswordDir::create()?;
        let dst_pass = pass_dir.write_file("dst", &self.password)?;
        let src_pass = pass_dir.write_file("src", &self.password)?;
        let mut prep = self.prepare_command(dst_repo, &dst_pass, true)?;
        prep.cmd
            .args(["copy", "--from-repo", src_repo, "--from-password-file"])
            .arg(&src_pass)
            .args(["--compression", COMPRESSION, "--pack-size", PACK_SIZE_MIB])
            .args(snap_ids);
        let output = Self::run_captured(&mut prep.cmd, Some(interrupt), None)?;
        log_verbose_lines(config, &self.password, &output.stdout);
        self.check_status(config, "copy", &output)
    }

    /// Forgets explicit `snap_ids`, optionally pruning in the same command.
    pub(crate) fn forget(
        &self,
        config: &Config,
        repo: &str,
        snap_ids: &[String],
        prune_max_unused: Option<&str>,
        interrupt: &Interrupt,
    ) -> Result<String> {
        let (pass_dir, mut prep) = self.build_forget_cmd(repo, snap_ids, prune_max_unused)?;
        let output = Self::run_captured(&mut prep.cmd, Some(interrupt), None)?;
        drop(prep);
        drop(pass_dir);
        log_verbose_lines(config, &self.password, &output.stdout);
        self.check_status(config, "forget", &output)?;
        Ok(sanitize(
            config,
            None,
            &self.password,
            &String::from_utf8_lossy(&output.stdout),
        ))
    }

    /// Like [`Self::forget`], but permitted during post-signal cleanup after
    /// a first caught signal (aborted on a second signal). Never prunes.
    pub(crate) fn forget_cleanup(
        &self,
        config: &Config,
        repo: &str,
        snap_ids: &[String],
        interrupt: &Interrupt,
    ) -> Result<()> {
        let (pass_dir, mut prep) = self.build_forget_cmd(repo, snap_ids, None)?;
        let output = Self::run_captured_cleanup(&mut prep.cmd, interrupt)?;
        drop(prep);
        drop(pass_dir);
        log_verbose_lines(config, &self.password, &output.stdout);
        self.check_status(config, "forget", &output)
    }

    fn build_forget_cmd(
        &self,
        repo: &str,
        snap_ids: &[String],
        prune_max_unused: Option<&str>,
    ) -> Result<(PasswordDir, PreparedCommand)> {
        ensure!(
            !snap_ids.is_empty(),
            "refuse to run restic forget with no snapshot IDs"
        );
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args(["forget", "--retry-lock", RETRY_LOCK]);
        if let Some(max_unused) = prune_max_unused {
            prep.cmd.args([
                "--prune",
                "--max-unused",
                max_unused,
                "--compression",
                COMPRESSION,
                "--pack-size",
                PACK_SIZE_MIB,
            ]);
        }
        prep.cmd.args(snap_ids);
        Ok((pass_dir, prep))
    }

    /// Runs `restic prune` against `repo`.
    pub(crate) fn prune(
        &self,
        config: &Config,
        repo: &str,
        max_unused: &str,
        dry_run: bool,
        interrupt: &Interrupt,
    ) -> Result<String> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args([
            "prune",
            "--max-unused",
            max_unused,
            "--compression",
            COMPRESSION,
            "--pack-size",
            PACK_SIZE_MIB,
            "--retry-lock",
            RETRY_LOCK,
        ]);
        if dry_run {
            prep.cmd.arg("--dry-run");
        }
        let output = Self::run_captured(&mut prep.cmd, Some(interrupt), None)?;
        log_verbose_lines(config, &self.password, &output.stdout);
        self.check_status(config, "prune", &output)?;
        Ok(sanitize(
            config,
            None,
            &self.password,
            &String::from_utf8_lossy(&output.stdout),
        ))
    }

    /// Runs `restic check --retry-lock 30s` against `repo`.
    pub(crate) fn check(
        &self,
        config: &Config,
        repo: &str,
        read_data: bool,
        read_data_subset: Option<&str>,
        interrupt: &Interrupt,
    ) -> Result<()> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, true)?;
        prep.cmd.args(["check", "--retry-lock", RETRY_LOCK]);
        if read_data {
            prep.cmd.arg("--read-data");
        } else if let Some(subset) = read_data_subset {
            prep.cmd.args(["--read-data-subset", subset]);
        }
        let output = Self::run_captured(&mut prep.cmd, Some(interrupt), None)?;
        log_verbose_lines(config, &self.password, &output.stdout);
        self.check_status(config, "check", &output)
    }

    /// Removes stale locks (without `--remove-all`), then checks remaining
    /// locks via `list locks --no-lock` so an active lock fails early before
    /// stopping containers or writing snapshots.
    pub(crate) fn preflight_locks(
        &self,
        config: &Config,
        repo: &str,
        interrupt: &Interrupt,
    ) -> Result<()> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut unlock = self.prepare_command(repo, &pass, true)?;
        unlock.cmd.arg("unlock");
        let out = Self::run_captured(&mut unlock.cmd, Some(interrupt), None)?;
        drop(unlock);
        if out.status.code() == Some(EXIT_REPO_MISSING) {
            return Ok(());
        }
        self.check_status(config, "unlock", &out)?;

        let mut list = self.prepare_command(repo, &pass, true)?;
        list.cmd.args(["list", "locks", "--no-lock"]);
        let locks_out = Self::run_captured(&mut list.cmd, Some(interrupt), None)?;
        self.check_status(config, "list locks", &locks_out)?;
        let remaining: Vec<&str> = std::str::from_utf8(&locks_out.stdout)
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        ensure!(
            remaining.is_empty(),
            "the repository still holds {} active lock(s); wait for the other operation to \
             finish or retry after a stale container lock expires (30 minutes)",
            remaining.len()
        );
        Ok(())
    }

    /// Restores a snapshot directly on the host (used for `kind:config`).
    pub(crate) fn restore_host(
        &self,
        config: &Config,
        repo: &str,
        snap_id: &str,
        target: &Path,
        no_lock: bool,
        interrupt: Option<&Interrupt>,
    ) -> Result<()> {
        let pass_dir = PasswordDir::create()?;
        let pass = pass_dir.write_file("pass", &self.password)?;
        let mut prep = self.prepare_command(repo, &pass, false)?;
        prep.cmd.args(["restore", snap_id, "--target"]).arg(target);
        if no_lock {
            prep.cmd.arg("--no-lock");
        }
        let output = Self::run_captured(&mut prep.cmd, interrupt, None)?;
        self.check_status(config, "restore", &output)
    }
}

/// Streams Restic `--json` stdout lines into `progress` while collecting the
/// final backup summary and any error records.
pub(crate) fn stream_backup_json(
    reader: impl std::io::Read,
    progress: Option<&Progress>,
) -> BackupResult {
    stream_backup_json_with(reader, |total, done| {
        if let Some(progress) = progress {
            progress.set_total(total);
            if let Some(done) = done {
                progress.set(done);
            }
        }
    })
}

fn stream_backup_json_with(
    reader: impl std::io::Read,
    mut on_progress: impl FnMut(Total, Option<u64>),
) -> BackupResult {
    let mut state = BackupResult {
        exit_code: 0,
        snapshot_id: None,
        summary: SnapshotSummary::default(),
        errors: Vec::new(),
    };
    let mut scan_finished = false;
    for line in BufReader::new(reader)
        .lines()
        .map_while(std::result::Result::ok)
    {
        consume_backup_line(&line, &mut scan_finished, &mut on_progress, &mut state);
    }
    state
}

/// Summary metrics reported by `restic restore --json`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RestoreSummary {
    pub total_bytes: u64,
    pub bytes_restored: u64,
    pub bytes_skipped: u64,
    pub files_restored: u64,
    pub files_skipped: u64,
}

/// Space figures (in bytes) emitted by the restore helper after running a
/// deferred low-space dry run on a seeded btrfs staging folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RestoreSpaceCheck {
    pub estimated: u64,
    pub reserve: u64,
    pub free: u64,
}

/// Result collected while streaming `__helper restic-restore` stdout.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RestoreStreamResult {
    pub summary: Option<RestoreSummary>,
    pub space_shortfall: Option<RestoreSpaceCheck>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RestoreMeterPhase {
    Seed,
    Check,
    Verify,
    Restore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreStreamEvent {
    StartPhase(RestoreMeterPhase),
    Update {
        phase: RestoreMeterPhase,
        total: Total,
        done: u64,
    },
    SpaceOk(RestoreSpaceCheck),
}

/// Parses one `restic restore --json` `"message_type": "summary"` line,
/// treating omitted numeric fields (such as `total_bytes` on an all-unchanged
/// restore) as `0`.
pub(crate) fn parse_restore_summary(line: &str) -> Option<RestoreSummary> {
    let val: serde_json::Value = serde_json::from_str(line).ok()?;
    if val["message_type"].as_str() != Some("summary") {
        return None;
    }
    Some(RestoreSummary {
        total_bytes: val["total_bytes"].as_u64().unwrap_or(0),
        bytes_restored: val["bytes_restored"].as_u64().unwrap_or(0),
        bytes_skipped: val["bytes_skipped"].as_u64().unwrap_or(0),
        files_restored: val["files_restored"].as_u64().unwrap_or(0),
        files_skipped: val["files_skipped"].as_u64().unwrap_or(0),
    })
}

/// Streams `__helper restic-restore` stdout (both `holo_event` control
/// records and `restic restore --json` lines), managing independent
/// [`Progress`] meters per phase and returning the final restore summary or
/// deferred space shortfall.
pub(crate) fn stream_restore_json(
    reader: impl std::io::Read,
    label: &str,
    seeded: bool,
) -> RestoreStreamResult {
    let mut progress: Option<Progress> = if seeded {
        None
    } else {
        Some(Progress::start(label, Total::Unknown))
    };
    let result = stream_restore_json_with(reader, seeded, |event| match event {
        RestoreStreamEvent::StartPhase(phase) => {
            progress = None;
            announce_restore_phase(phase);
            progress = Some(Progress::start(label, Total::Unknown));
        }
        RestoreStreamEvent::Update { total, done, .. } => {
            let meter = progress.get_or_insert_with(|| Progress::start(label, Total::Unknown));
            meter.set_total(total);
            meter.set(done);
        }
        RestoreStreamEvent::SpaceOk(check) => {
            progress = None;
            detail!(
                "space check passed: {} to restore ({} reserve), {} free",
                holo_log::size(check.estimated),
                holo_log::size(check.reserve),
                holo_log::size(check.free),
            );
        }
    });
    drop(progress);
    result
}

fn announce_restore_phase(phase: RestoreMeterPhase) {
    match phase {
        RestoreMeterPhase::Seed => detail!("seeding unchanged files from live folder…"),
        RestoreMeterPhase::Check => detail!("checking space needed after reusing live files…"),
        RestoreMeterPhase::Verify => detail!("verifying seeded files…"),
        RestoreMeterPhase::Restore => detail!("restoring changed files…"),
    }
}

fn stream_restore_json_with(
    reader: impl std::io::Read,
    seeded: bool,
    mut on_event: impl FnMut(RestoreStreamEvent),
) -> RestoreStreamResult {
    let mut state = RestoreStreamState {
        seeded,
        phase: if seeded {
            RestoreMeterPhase::Verify
        } else {
            RestoreMeterPhase::Restore
        },
        result: RestoreStreamResult::default(),
    };
    for line in BufReader::new(reader)
        .lines()
        .map_while(std::result::Result::ok)
    {
        state.consume_line(&line, &mut on_event);
    }
    state.result
}

struct RestoreStreamState {
    seeded: bool,
    phase: RestoreMeterPhase,
    result: RestoreStreamResult,
}

impl RestoreStreamState {
    fn consume_line(&mut self, line: &str, on_event: &mut impl FnMut(RestoreStreamEvent)) {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        if let Some(kind) = val["holo_event"].as_str() {
            self.consume_holo_event(kind, &val, on_event);
            return;
        }
        match val["message_type"].as_str() {
            Some("status") => self.consume_status(&val, on_event),
            Some("summary") if self.phase != RestoreMeterPhase::Check => {
                if let Some(summary) = parse_restore_summary(line) {
                    if self.phase == RestoreMeterPhase::Verify && summary.bytes_restored > 0 {
                        self.phase = RestoreMeterPhase::Restore;
                        on_event(RestoreStreamEvent::StartPhase(RestoreMeterPhase::Restore));
                    }
                    self.result.summary = Some(summary);
                }
            }
            _ => {}
        }
    }

    fn consume_holo_event(
        &mut self,
        kind: &str,
        val: &serde_json::Value,
        on_event: &mut impl FnMut(RestoreStreamEvent),
    ) {
        match kind {
            "phase" => self.enter_phase(val["phase"].as_str(), on_event),
            "seed_progress" if self.phase == RestoreMeterPhase::Seed => {
                let done = val["seeded_bytes"].as_u64().unwrap_or(0);
                on_event(RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Seed,
                    total: Total::Unknown,
                    done,
                });
            }
            "space_ok" => {
                if let Some(check) = parse_space_check(val) {
                    on_event(RestoreStreamEvent::SpaceOk(check));
                }
            }
            "space_shortfall" => {
                self.result.space_shortfall = parse_space_check(val);
            }
            _ => {}
        }
    }

    fn enter_phase(&mut self, phase: Option<&str>, on_event: &mut impl FnMut(RestoreStreamEvent)) {
        let next = match phase {
            Some("seed") => RestoreMeterPhase::Seed,
            Some("check") => RestoreMeterPhase::Check,
            Some("restore") if self.seeded => RestoreMeterPhase::Verify,
            Some("restore") => RestoreMeterPhase::Restore,
            _ => return,
        };
        self.phase = next;
        on_event(RestoreStreamEvent::StartPhase(next));
    }

    fn consume_status(
        &mut self,
        val: &serde_json::Value,
        on_event: &mut impl FnMut(RestoreStreamEvent),
    ) {
        let restored = val["bytes_restored"].as_u64().unwrap_or(0);
        let skipped = val["bytes_skipped"].as_u64().unwrap_or(0);
        let total = val["total_bytes"]
            .as_u64()
            .filter(|&bytes| bytes > 0)
            .map_or(Total::Unknown, Total::Exact);
        match self.phase {
            RestoreMeterPhase::Check => on_event(RestoreStreamEvent::Update {
                phase: RestoreMeterPhase::Check,
                total: Total::Unknown,
                done: skipped.saturating_add(restored),
            }),
            RestoreMeterPhase::Verify if restored > 0 => {
                self.phase = RestoreMeterPhase::Restore;
                on_event(RestoreStreamEvent::StartPhase(RestoreMeterPhase::Restore));
                on_event(RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Restore,
                    total,
                    done: restored,
                });
            }
            RestoreMeterPhase::Verify => on_event(RestoreStreamEvent::Update {
                phase: RestoreMeterPhase::Verify,
                total: Total::Unknown,
                done: skipped,
            }),
            RestoreMeterPhase::Restore => on_event(RestoreStreamEvent::Update {
                phase: RestoreMeterPhase::Restore,
                total,
                done: restored,
            }),
            RestoreMeterPhase::Seed => {}
        }
    }
}

fn parse_space_check(val: &serde_json::Value) -> Option<RestoreSpaceCheck> {
    Some(RestoreSpaceCheck {
        estimated: val["estimated_bytes"].as_u64()?,
        reserve: val["reserve_bytes"].as_u64()?,
        free: val["free_bytes"].as_u64()?,
    })
}

pub(crate) fn parse_backup_json(stdout: &[u8], stderr: &[u8]) -> BackupResult {
    let mut state = stream_backup_json(stdout, None);
    for line in String::from_utf8_lossy(stderr).lines() {
        if let Some(JsonStderrLine::Error(rec)) = parse_json_stderr_line(line) {
            state.errors.push(rec);
        }
    }
    state
}

/// Parses one JSON line from Restic's `--json` stderr (`error` or `exit_error`),
/// returning `None` for plain text lines.
pub(crate) fn parse_json_stderr_line(line: &str) -> Option<JsonStderrLine> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let kind = val["message_type"].as_str()?;
    match kind {
        "error" => Some(JsonStderrLine::Error(extract_error_record(&val))),
        "exit_error" => Some(JsonStderrLine::ExitError {
            message: val["message"].as_str().unwrap_or_default().to_owned(),
        }),
        _ => Some(JsonStderrLine::Other),
    }
}

fn extract_error_record(val: &serde_json::Value) -> BackupErrorRecord {
    let item = val["item"].as_str().unwrap_or_default().to_owned();
    let message = val["error"]["message"]
        .as_str()
        .or_else(|| val["error"].as_str())
        .unwrap_or("read error")
        .to_owned();
    BackupErrorRecord { item, message }
}

fn consume_backup_line(
    line: &str,
    scan_finished: &mut bool,
    on_progress: &mut impl FnMut(Total, Option<u64>),
    state: &mut BackupResult,
) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(line) else {
        return;
    };
    match val["message_type"].as_str() {
        Some("status") => {
            on_progress(
                backup_progress_total(&val, scan_finished),
                val["bytes_done"].as_u64(),
            );
        }
        Some("error") => {
            state.errors.push(extract_error_record(&val));
        }
        Some("summary") => {
            state.snapshot_id = val["snapshot_id"].as_str().map(str::to_owned);
            state.summary = SnapshotSummary {
                data_added_packed: val["data_added_packed"].as_u64().unwrap_or(0),
                total_files_processed: val["total_files_processed"].as_u64().unwrap_or(0),
                total_bytes_processed: val["total_bytes_processed"].as_u64().unwrap_or(0),
            };
        }
        _ => {}
    }
}

fn backup_progress_total(val: &serde_json::Value, scan_finished: &mut bool) -> Total {
    if val["seconds_remaining"].as_u64().is_some_and(|s| s > 0) {
        *scan_finished = true;
    }
    if !*scan_finished {
        return Total::Unknown;
    }
    val["total_bytes"]
        .as_u64()
        .filter(|&bytes| bytes > 0)
        .map_or(Total::Unknown, Total::Exact)
}

fn parse_ls_json(stdout: &[u8]) -> Result<Vec<LsNode>> {
    let mut nodes = Vec::new();
    for line in BufReader::new(stdout).lines() {
        let line = line.context("read restic ls JSON")?;
        if line.trim().is_empty() {
            continue;
        }
        let val: serde_json::Value = serde_json::from_str(&line).context("parse restic ls JSON")?;
        if val["message_type"].as_str() == Some("node")
            && let (Some(path), Some(kind)) = (val["path"].as_str(), val["type"].as_str())
        {
            nodes.push(LsNode {
                path: path.to_owned(),
                kind: kind.to_owned(),
                size: val["size"].as_u64().unwrap_or(0),
            });
        }
    }
    Ok(nodes)
}

fn parse_tag_promotion(stdout: &[u8], pending_id: &str) -> Result<String> {
    let mut new_id = None;
    let mut changed = 0u64;
    for line in BufReader::new(stdout)
        .lines()
        .map_while(std::result::Result::ok)
    {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match val["message_type"].as_str() {
            Some("changed") => {
                if let Some(id) = val["new_snapshot_id"].as_str() {
                    new_id = Some(id.to_owned());
                }
            }
            Some("summary") => {
                changed = val["changed_snapshots"].as_u64().unwrap_or(0);
            }
            _ => {}
        }
    }
    ensure!(
        changed == 1,
        "restic tag did not promote pending snapshot {pending_id} (changed_snapshots = {changed})"
    );
    new_id.context("restic tag reported changed_snapshots = 1 without a new snapshot ID")
}

/// Checks whether a single exit-3 error record is a vanished file/dir strictly
/// beneath `root`, matching the trailing OS error cause independently of the
/// filename so a file literally named "no such file or directory" with EACCES
/// never counts as vanished.
pub(crate) fn is_vanished_below_root(rec: &BackupErrorRecord, root: &str) -> bool {
    let norm_root = root.trim_matches('/');
    let prefix = format!("{norm_root}/");
    let norm_item = rec.item.trim_start_matches('/');
    if !norm_item.starts_with(&prefix) {
        return false;
    }
    let lower = rec.message.trim().to_ascii_lowercase();
    lower
        .rsplit_once(": ")
        .map_or(lower.as_str(), |(_, cause)| cause)
        == "no such file or directory"
}

/// Checks whether every error from exit code 3 is a vanished file/dir strictly
/// beneath `root` (matching holo's live-read tolerance).
pub(crate) fn only_vanished_below_root(errors: &[BackupErrorRecord], root: &str) -> bool {
    !errors.is_empty() && errors.iter().all(|rec| is_vanished_below_root(rec, root))
}

fn collect_child(mut child: Child, ticket: Ticket<'_>) -> Result<Output> {
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let (stdout, stderr) = std::thread::scope(|scope| {
        let out_handle = scope.spawn(move || read_all_pipe(stdout_pipe));
        let err_res = read_all_pipe(stderr_pipe);
        let out_res = out_handle
            .join()
            .map_err(|_| anyhow::anyhow!("restic stdout reader failed"))?;
        Ok::<_, anyhow::Error>((out_res?, err_res?))
    })?;
    let status: ExitStatus = ticket.wait(child)?;
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn read_all_pipe(pipe: Option<impl std::io::Read>) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    if let Some(mut pipe) = pipe {
        pipe.read_to_end(&mut buf)?;
    }
    Ok(buf)
}

fn log_verbose_lines(config: &Config, password: &str, bytes: &[u8]) {
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    let sanitized = sanitize(config, None, password, &String::from_utf8_lossy(bytes));
    for line in sanitized.lines().map(str::trim).filter(|l| !l.is_empty()) {
        detail!("{line}");
    }
}

fn primary_error(config: &Config, password: &str, stderr: &[u8], stdout: &[u8]) -> String {
    format_primary_error(
        config,
        password,
        stderr,
        stdout,
        tracing::enabled!(tracing::Level::DEBUG),
    )
}

fn format_primary_error(
    config: &Config,
    password: &str,
    stderr: &[u8],
    stdout: &[u8],
    verbose: bool,
) -> String {
    let raw = String::from_utf8_lossy(stderr);
    let mut lines: Vec<String> = Vec::new();
    let mut plain_block = String::new();
    for line in raw.lines().map(str::trim).filter(|line| !line.is_empty()) {
        match parse_json_stderr_line(line) {
            Some(JsonStderrLine::ExitError { message }) => {
                flush_plain_block(config, password, &mut plain_block, &mut lines);
                let scrubbed = sanitize(config, None, password, &message);
                for part in scrubbed.lines().map(str::trim).filter(|p| !p.is_empty()) {
                    lines.push(part.to_owned());
                }
            }
            Some(JsonStderrLine::Error(rec)) => {
                flush_plain_block(config, password, &mut plain_block, &mut lines);
                lines.push(sanitize(config, None, password, &rec.message));
            }
            Some(JsonStderrLine::Other) => {
                flush_plain_block(config, password, &mut plain_block, &mut lines);
            }
            None => {
                if !plain_block.is_empty() {
                    plain_block.push('\n');
                }
                plain_block.push_str(line);
            }
        }
    }
    flush_plain_block(config, password, &mut plain_block, &mut lines);
    if !lines.is_empty() {
        if lines.len() > 1 {
            if verbose {
                return lines.join("\n");
            }
            let primary = select_primary_line(&lines);
            return format!("{primary}{VERBOSE_HINT_SUFFIX}");
        }
        return lines.swap_remove(0);
    }
    let out = String::from_utf8_lossy(stdout);
    out.lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map_or_else(
            || "no diagnostic output".to_owned(),
            |line| sanitize(config, None, password, line),
        )
}

fn flush_plain_block(
    config: &Config,
    password: &str,
    plain_block: &mut String,
    lines: &mut Vec<String>,
) {
    if plain_block.is_empty() {
        return;
    }
    let scrubbed = sanitize(config, None, password, plain_block);
    plain_block.clear();
    for line in scrubbed.lines().map(str::trim).filter(|l| !l.is_empty()) {
        lines.push(line.to_owned());
    }
}

fn select_primary_line(lines: &[String]) -> &str {
    let is_error = |line: &str| {
        let lower = line.to_ascii_lowercase();
        lower.contains("error")
            || lower.contains("critical")
            || lower.contains("failed")
            || lower.contains("fatal")
    };
    let is_benign = |line: &str| {
        let lower = line.to_ascii_lowercase();
        lower.contains(" notice:")
            || lower.contains(" notice ")
            || lower.contains(" info:")
            || lower.contains(" info ")
            || lower.contains(" debug:")
            || lower.contains(" debug ")
    };
    lines
        .iter()
        .find(|line| !is_benign(line) && is_error(line))
        .or_else(|| lines.iter().find(|line| !is_benign(line)))
        .map_or(lines[0].as_str(), String::as_str)
}

/// Ensures `dir` exists as a user-owned real directory with mode `0700`
/// (creating parent directories if needed and tightening loose permissions on
/// existing user-owned directories).
pub(crate) fn ensure_private_dir(dir: &Path) -> Result<()> {
    let dir = normalize_dir_path(dir);
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create parent of {}", dir.display()))?;
    }
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let meta =
                fs::symlink_metadata(&dir).with_context(|| format!("inspect {}", dir.display()))?;
            ensure!(
                meta.file_type().is_dir(),
                "{} must be a real directory",
                dir.display()
            );
            let euid = rustix::process::geteuid().as_raw();
            ensure!(
                meta.uid() == euid,
                "{} is owned by UID {}, expected current user UID {euid}",
                dir.display(),
                meta.uid()
            );
            let mode = meta.permissions().mode() & 0o7777;
            if mode & 0o077 != 0 || mode & 0o700 != 0o700 {
                fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("set mode 0700 on {}", dir.display()))?;
            }
            Ok(())
        }
        Err(err) => Err(err).with_context(|| format!("create {}", dir.display())),
    }
}

struct CatTreeCtx<'a> {
    restic: &'a Restic,
    config: &'a Config,
    repo: &'a str,
    pass: &'a Path,
    fffd_dirs: &'a std::collections::BTreeSet<String>,
    children_by_parent: &'a std::collections::BTreeMap<&'a str, Vec<&'a LsNode>>,
    prefix: &'a str,
    interrupt: Option<&'a Interrupt>,
}

fn index_lossy_children<'a>(
    prefix: &str,
    nodes: &'a [LsNode],
) -> std::collections::BTreeMap<&'a str, Vec<&'a LsNode>> {
    let mut map: std::collections::BTreeMap<&'a str, Vec<&'a LsNode>> =
        std::collections::BTreeMap::new();
    for node in nodes {
        if !node.path.starts_with(prefix) {
            continue;
        }
        if let Some((parent, _)) = node.path.rsplit_once('/') {
            map.entry(parent).or_default().push(node);
        }
    }
    map
}

fn append_clean_subtree(ctx: &CatTreeCtx<'_>, dir_lossy: &str, out: &mut Vec<RawLsNode>) {
    let mut stack = vec![dir_lossy];
    while let Some(dir) = stack.pop() {
        let Some(children) = ctx.children_by_parent.get(dir) else {
            continue;
        };
        for node in children {
            if let Some(rel) = node.path.strip_prefix(ctx.prefix) {
                out.push(RawLsNode {
                    raw_rel: rel.as_bytes().to_vec(),
                    kind: node.kind.clone(),
                    size: node.size,
                });
                if node.kind == "dir" {
                    stack.push(&node.path);
                }
            }
        }
    }
}

fn collect_fffd_ancestor_dirs(
    root: &str,
    prefix: &str,
    nodes: &[LsNode],
) -> std::collections::BTreeSet<String> {
    let mut dirs = std::collections::BTreeSet::new();
    dirs.insert(root.to_owned());
    for node in nodes {
        if !node.path.starts_with(prefix) || !node.path.contains('\u{FFFD}') {
            continue;
        }
        if node.kind == "dir" {
            dirs.insert(node.path.clone());
        }
        let mut cur = node.path.as_str();
        while let Some((parent, _)) = cur.rsplit_once('/') {
            if !parent.starts_with(prefix) {
                break;
            }
            dirs.insert(parent.to_owned());
            cur = parent;
        }
    }
    dirs
}

fn walk_raw_tree(
    ctx: &mut CatTreeCtx<'_>,
    tree: RawTreeBlob,
    parent_raw: &[u8],
    parent_lossy: &str,
    out: &mut Vec<RawLsNode>,
) -> Result<()> {
    for entry in tree.nodes.unwrap_or_default() {
        let raw_name = unquote_restic_name(&entry.name)?;
        let raw_rel = if parent_raw.is_empty() {
            raw_name.clone()
        } else {
            let mut joined = Vec::with_capacity(parent_raw.len() + 1 + raw_name.len());
            joined.extend_from_slice(parent_raw);
            joined.push(b'/');
            joined.extend_from_slice(&raw_name);
            joined
        };
        out.push(RawLsNode {
            raw_rel: raw_rel.clone(),
            kind: entry.kind.clone(),
            size: entry.size,
        });
        if entry.kind != "dir" {
            continue;
        }
        let child_lossy = format!(
            "{parent_lossy}/{}",
            crate::exclude_walk::go_runes_string(&raw_name)
        );
        if ctx.fffd_dirs.contains(&child_lossy) {
            let subtree = entry
                .subtree
                .as_deref()
                .context("restic tree directory is missing a subtree ID")?;
            let child_blob = ctx.restic.cat_json(
                ctx.config,
                ctx.repo,
                ctx.pass,
                "blob",
                subtree,
                ctx.interrupt,
            )?;
            walk_raw_tree(ctx, child_blob, &raw_rel, &child_lossy, out)?;
        } else {
            // Subtree has zero U+FFFD anywhere underneath, so `restic ls --json`
            // already holds exact lossless UTF-8 paths for all descendants.
            append_clean_subtree(ctx, &child_lossy, out);
        }
    }
    Ok(())
}

struct RootCheckCtx<'a> {
    restic: &'a Restic,
    config: &'a Config,
    repo: &'a str,
    pass: &'a Path,
    interrupt: Option<&'a Interrupt>,
}

impl RootCheckCtx<'_> {
    fn verify_one(&self, snap_id: &str, app_name: &str) -> Result<()> {
        let found = match self.has_app_root_dir(snap_id, app_name) {
            Ok(found) => found,
            Err(err) if err.is::<Cancelled>() => return Err(err),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("check snapshot {snap_id} for app `{app_name}`"));
            }
        };
        ensure!(
            found,
            "snapshot {snap_id} for app `{app_name}` does not contain /apps/{app_name}"
        );
        Ok(())
    }

    /// Checks whether `/apps/<app_name>` exists as a directory in `snap_id`
    /// by reading only the `/apps` tree blob (never `/apps/<app_name>`'s
    /// subtree). Falls back to `/` only when reading `/apps` fails so a
    /// missing `/apps` directory returns `Ok(false)` without masking corrupt
    /// repositories or unreadable `/apps` blobs.
    fn has_app_root_dir(&self, snap_id: &str, app_name: &str) -> Result<bool> {
        match self.restic.cat_json(
            self.config,
            self.repo,
            self.pass,
            "tree",
            &format!("{snap_id}:/apps"),
            self.interrupt,
        ) {
            Ok(apps_tree) => Ok(tree_contains_dir(&apps_tree, app_name.as_bytes())),
            Err(apps_err) => {
                if let Some(interrupt) = self.interrupt {
                    interrupt.check()?;
                }
                let root_tree = self.restic.cat_json(
                    self.config,
                    self.repo,
                    self.pass,
                    "tree",
                    &format!("{snap_id}:/"),
                    self.interrupt,
                )?;
                if !tree_contains_dir(&root_tree, b"apps") {
                    return Ok(false);
                }
                Err(apps_err)
            }
        }
    }
}

struct ParallelState {
    next: AtomicUsize,
    earliest_err: AtomicUsize,
    outcomes: Mutex<Vec<Option<Result<()>>>>,
}

fn run_bounded_parallel<T: Sync>(
    items: &[T],
    max_workers: usize,
    cancelled: impl Fn() -> bool + Sync,
    work: impl Fn(&T) -> Result<()> + Sync,
) -> Result<()> {
    if items.is_empty() {
        return Ok(());
    }
    if items.len() == 1 || max_workers <= 1 {
        for item in items {
            if cancelled() {
                return Err(Cancelled.into());
            }
            work(item)?;
        }
        return Ok(());
    }
    let state = ParallelState {
        next: AtomicUsize::new(0),
        earliest_err: AtomicUsize::new(usize::MAX),
        outcomes: Mutex::new((0..items.len()).map(|_| None).collect()),
    };
    let workers = items.len().min(max_workers);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| run_parallel_worker(items, &state, &cancelled, &work));
        }
    });
    if cancelled() {
        return Err(Cancelled.into());
    }
    collect_parallel_outcomes(state.outcomes)
}

fn run_parallel_worker<T>(
    items: &[T],
    state: &ParallelState,
    cancelled: &(impl Fn() -> bool + Sync),
    work: &(impl Fn(&T) -> Result<()> + Sync),
) {
    loop {
        if cancelled() {
            break;
        }
        let idx = state.next.fetch_add(1, Ordering::Relaxed);
        if idx >= items.len() || idx >= state.earliest_err.load(Ordering::Acquire) {
            break;
        }
        let res = work(&items[idx]);
        if res.is_err() {
            state.earliest_err.fetch_min(idx, Ordering::AcqRel);
        }
        if let Ok(mut guard) = state.outcomes.lock() {
            guard[idx] = Some(res);
        }
    }
}

fn collect_parallel_outcomes(outcomes: Mutex<Vec<Option<Result<()>>>>) -> Result<()> {
    let slots = outcomes
        .into_inner()
        .map_err(|_| anyhow::anyhow!("parallel worker tracker failed"))?;
    for slot in slots {
        match slot {
            Some(Ok(())) => {}
            Some(Err(err)) => return Err(err),
            None => bail!("parallel check did not complete"),
        }
    }
    Ok(())
}

fn tree_contains_dir(blob: &RawTreeBlob, target: &[u8]) -> bool {
    blob.nodes.as_deref().unwrap_or(&[]).iter().any(|entry| {
        entry.kind == "dir"
            && unquote_restic_name(&entry.name).is_ok_and(|raw| raw.as_slice() == target)
    })
}

/// Decodes a Restic tree node name encoded with Go's `strconv.Quote` (without
/// outer quotes) back into exact raw OS filename bytes.
pub(crate) fn unquote_restic_name(quoted: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(quoted.len());
    let mut rest = quoted.as_bytes();
    while let Some((&byte, after)) = rest.split_first() {
        if byte != b'\\' {
            out.push(byte);
            rest = after;
            continue;
        }
        let (&esc, after_esc) = after
            .split_first()
            .context("truncated escape in restic tree node name")?;
        rest = after_esc;
        match esc {
            b'a' => out.push(0x07),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0C),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0B),
            b'\\' => out.push(b'\\'),
            b'"' => out.push(b'"'),
            b'\'' => out.push(b'\''),
            b'x' => {
                let hex = take_hex(&mut rest, 2)?;
                out.push(u8::from_str_radix(hex, 16)?);
            }
            b'u' => push_unicode_escape(&mut rest, 4, &mut out)?,
            b'U' => push_unicode_escape(&mut rest, 8, &mut out)?,
            other => bail!(
                "unsupported escape `\\{}` in restic tree node name",
                char::from(other)
            ),
        }
    }
    Ok(out)
}

fn take_hex<'a>(rest: &mut &'a [u8], len: usize) -> Result<&'a str> {
    let (prefix, tail) = rest
        .split_at_checked(len)
        .context("truncated hex escape in restic tree node name")?;
    let slice = std::str::from_utf8(prefix)
        .map_err(|_| anyhow::anyhow!("invalid UTF-8 boundary in restic hex escape"))?;
    *rest = tail;
    Ok(slice)
}

fn push_unicode_escape(rest: &mut &[u8], digits: usize, out: &mut Vec<u8>) -> Result<()> {
    let hex = take_hex(rest, digits)?;
    let code = u32::from_str_radix(hex, 16)?;
    let ch = char::from_u32(code).context("invalid Unicode scalar in restic tree node name")?;
    let mut buf = [0u8; 4];
    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_restic_version_strings() {
        assert_eq!(
            parse_version("restic 0.18.0 compiled with go1.24.0 on linux/amd64"),
            Some((0, 18, 0))
        );
        assert_eq!(
            parse_version("restic 0.20.0-dev compiled with go1.25"),
            Some((0, 20, 0))
        );
        assert_eq!(parse_version("not-restic"), None);
    }

    #[test]
    fn elf_checker_rejects_dynamic_elf_and_accepts_static_elf() {
        let dir = tempfile::tempdir().unwrap();
        // Minimal 64-bit little-endian ELF with one PT_LOAD (static) vs PT_INTERP (dynamic).
        let make_elf = |p_type: u32| {
            let mut buf = vec![0u8; 64 + 56];
            buf[0..4].copy_from_slice(b"\x7fELF");
            buf[4] = 2; // ELF64
            buf[5] = 1; // little-endian
            buf[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
            buf[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
            buf[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
            buf[64..68].copy_from_slice(&p_type.to_le_bytes());
            buf
        };
        let static_path = dir.path().join("static-bin");
        fs::write(&static_path, make_elf(1)).unwrap();
        assert!(ensure_static_elf(&static_path, "restic").is_ok());

        let dynamic_path = dir.path().join("dynamic-bin");
        fs::write(&dynamic_path, make_elf(3)).unwrap();
        let err = ensure_static_elf(&dynamic_path, "restic")
            .unwrap_err()
            .to_string();
        assert!(err.contains("dynamically linked"), "{err}");
    }

    proptest::proptest! {
        #[test]
        fn proptest_restic_tree_escapes_distinguish_raw_bytes_from_unicode(
            bytes in proptest::collection::vec(0x80u8..=255, 1..48),
            letter in proptest::char::range('一', '龥'),
        ) {
            use std::fmt::Write as _;

            let mut quoted = format!("\\u{:04x}", u32::from(letter));
            for byte in &bytes {
                write!(quoted, "\\x{byte:02x}").unwrap();
            }
            let mut expected = letter.to_string().into_bytes();
            expected.extend(&bytes);
            assert_eq!(unquote_restic_name(&quoted).unwrap(), expected);
            quoted.pop();
            assert!(unquote_restic_name(&quoted).is_err());
        }
    }

    #[test]
    fn unquote_restic_name_recovers_exact_bytes_and_distinguishes_fffd_from_invalid_utf8() {
        assert_eq!(unquote_restic_name("plain.txt").unwrap(), b"plain.txt");
        assert_eq!(
            unquote_restic_name("omit\u{FFFD}.tmp").unwrap(),
            b"omit\xef\xbf\xbd.tmp"
        );
        assert_eq!(
            unquote_restic_name(r"omit\xff.tmp").unwrap(),
            b"omit\xff.tmp"
        );
        assert_eq!(
            unquote_restic_name("omit\u{FFFD}\\xff.tmp").unwrap(),
            b"omit\xef\xbf\xbd\xff.tmp"
        );
        assert_eq!(
            unquote_restic_name(r"lit\\xff.tmp").unwrap(),
            b"lit\\xff.tmp"
        );
        assert_eq!(
            unquote_restic_name(r#"a\\b\"c\nd\te\rf\a\b\v\f\u0080\U0001f680"#).unwrap(),
            b"a\\b\"c\nd\te\rf\x07\x08\x0b\x0c\xc2\x80\xf0\x9f\x9a\x80"
        );
        assert!(unquote_restic_name(r"bad\q").is_err());
        assert!(unquote_restic_name(r"bad\x1").is_err());
    }

    #[test]
    fn isolates_conflicting_restic_and_rclone_vars_while_setting_cache() {
        let mut cmd = Command::new("restic");
        isolate_env(&mut cmd, Path::new("/cache/holo/restic"), Some("128M"));
        let envs: Vec<_> = cmd.get_envs().collect();
        for forbidden in [
            "RESTIC_PASSWORD_COMMAND",
            "RESTIC_REPOSITORY_FILE",
            "RCLONE_MAX_SIZE",
        ] {
            assert!(
                envs.iter()
                    .any(|(k, v)| *k == OsStr::new(forbidden) && v.is_none()),
                "missing removal of {forbidden}"
            );
        }
        assert!(envs.iter().any(|(k, v)| {
            *k == OsStr::new("RESTIC_CACHE_DIR") && *v == Some(OsStr::new("/cache/holo/restic"))
        }));
        assert!(envs.iter().any(|(k, v)| {
            *k == OsStr::new("RESTIC_FEATURES") && *v == Some(OsStr::new(HARDLINK_FEATURE))
        }));
    }

    #[test]
    fn exit_3_classifier_accepts_only_vanished_entries_strictly_below_root() {
        let ok = vec![BackupErrorRecord {
            item: "/apps/plex/tmp/a.tmp".to_owned(),
            message: "lstat /apps/plex/tmp/a.tmp: no such file or directory".to_owned(),
        }];
        assert!(only_vanished_below_root(&ok, "/apps/plex"));

        let rel_ok = vec![BackupErrorRecord {
            item: "apps/plex/tmp/a.tmp".to_owned(),
            message: "lstat apps/plex/tmp/a.tmp: no such file or directory".to_owned(),
        }];
        assert!(only_vanished_below_root(&rel_ok, "/apps/plex"));

        let root_missing = vec![BackupErrorRecord {
            item: "/apps/plex".to_owned(),
            message: "lstat /apps/plex: no such file or directory".to_owned(),
        }];
        assert!(!only_vanished_below_root(&root_missing, "/apps/plex"));

        let io_err = vec![BackupErrorRecord {
            item: "/apps/plex/db.sqlite".to_owned(),
            message: "read /apps/plex/db.sqlite: input/output error".to_owned(),
        }];
        assert!(!only_vanished_below_root(&io_err, "/apps/plex"));
        // A file whose name contains "no such file or directory" with EACCES
        // must NOT match as vanished.
        let spoofed_name = vec![BackupErrorRecord {
            item: "/apps/plex/no such file or directory".to_owned(),
            message: "open /apps/plex/no such file or directory: permission denied".to_owned(),
        }];
        assert!(!only_vanished_below_root(&spoofed_name, "/apps/plex"));
        assert!(!only_vanished_below_root(&[], "/apps/plex"));
    }

    #[test]
    fn parses_json_error_records_from_stderr_and_verbose_primary_errors() {
        let stdout = br#"{"message_type":"summary","snapshot_id":"abc123","data_added_packed":10,"total_files_processed":1,"total_bytes_processed":5}
"#;
        let stderr = br#"{"message_type":"error","error":{"message":"open /apps/plex/gone: no such file or directory"},"during":"archival","item":"/apps/plex/gone"}
{"message_type":"exit_error","code":3,"message":"Warning: at least one source file could not be read"}
"#;
        let parsed = parse_backup_json(stdout, stderr);
        assert_eq!(parsed.snapshot_id.as_deref(), Some("abc123"));
        assert_eq!(parsed.errors.len(), 1);
        assert_eq!(parsed.errors[0].item, "/apps/plex/gone");
        assert!(only_vanished_below_root(&parsed.errors, "/apps/plex"));

        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let two_line = b"first line secretpw\nsecond line detail\n";
        let quiet = format_primary_error(&config, "secretpw", two_line, b"", false);
        assert!(quiet.contains("first line ********"), "{quiet}");
        assert!(quiet.contains("run with -v"), "{quiet}");
        assert!(!quiet.contains("second line detail"), "{quiet}");

        let verbose = format_primary_error(&config, "secretpw", two_line, b"", true);
        assert_eq!(verbose, "first line ********\nsecond line detail");
    }

    #[test]
    fn ensure_private_dir_tightens_loose_permissions_and_rejects_symlinks() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        fs::set_permissions(&repo, fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&repo).unwrap();
        assert_eq!(
            fs::metadata(&repo).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let link = dir.path().join("repo-link");
        symlink(&repo, &link).unwrap();
        assert!(ensure_private_dir(&link).is_err());
    }

    #[test]
    fn tag_promotion_requires_changed_snapshots_equal_to_one() {
        let ok = br#"{"message_type":"changed","old_snapshot_id":"aaa","new_snapshot_id":"bbb"}
{"message_type":"summary","changed_snapshots":1}
"#;
        assert_eq!(parse_tag_promotion(ok, "aaa").unwrap(), "bbb");

        let zero = br#"{"message_type":"summary","changed_snapshots":0}"#;
        let err = parse_tag_promotion(zero, "aaa").unwrap_err().to_string();
        assert!(err.contains("changed_snapshots = 0"), "{err}");
    }

    #[test]
    fn password_dir_creates_private_files_and_cleans_up_on_drop() {
        let dir_path;
        {
            let pass_dir = PasswordDir::create().unwrap();
            let p1 = pass_dir.write_file("dst", "secret-pass").unwrap();
            let p2 = pass_dir.write_file("src", "secret-pass").unwrap();
            assert_ne!(p1, p2);
            assert_eq!(
                fs::metadata(&p1).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(fs::read_to_string(&p1).unwrap(), "secret-pass\n");
            dir_path = pass_dir.dir.path().to_path_buf();
            assert_eq!(
                fs::metadata(&dir_path).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        assert!(!dir_path.exists());
    }

    #[test]
    fn sanitize_redacts_rclone_config_parse_lines_and_keeps_safe_os_errors() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        let bad_line = "rclone: 2026/12/24 05:45:11 CRITICAL: Failed to load config file \"/tmp/rclone.conf\": could not parse line: raw-rclone-cred-999";
        let scrubbed = sanitize(&config, None, "", bad_line);
        assert!(!scrubbed.contains("raw-rclone-cred-999"), "{scrubbed}");
        assert!(
            scrubbed.ends_with("could not parse line: <redacted>"),
            "{scrubbed}"
        );

        let unknown_parse = "CRITICAL: Failed to load config file \"/tmp/rclone.conf\": unexpected token raw-rclone-cred-888";
        let scrubbed_unknown = sanitize(&config, None, "", unknown_parse);
        assert!(
            !scrubbed_unknown.contains("raw-rclone-cred-888"),
            "{scrubbed_unknown}"
        );
        assert!(
            scrubbed_unknown.contains("invalid configuration (content redacted)"),
            "{scrubbed_unknown}"
        );

        let safe_os = "CRITICAL: Failed to load config file \"/tmp/rclone.conf\": open /tmp/rclone.conf: permission denied";
        assert_eq!(sanitize(&config, None, "", safe_os), safe_os);

        // Payload commands passing empty stdout must never echo stdout secrets.
        let empty_err = format_primary_error(&config, "", b"", b"", false);
        assert_eq!(empty_err, "no diagnostic output");
    }

    #[test]
    fn sanitize_redacts_sas_and_credential_bearing_urls() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        let sas_err = "CRITICAL: Failed to create file system for \"copy:foo\": failed to parse SAS URL: parse \"\\\"https://acct.blob.core.windows.net/c?sv=2022&sig=MYSECRET_SAS\\\"\": bad";
        let scrubbed_sas = sanitize(&config, None, "", sas_err);
        assert!(!scrubbed_sas.contains("MYSECRET_SAS"), "{scrubbed_sas}");
        assert!(
            scrubbed_sas.contains("invalid remote configuration"),
            "{scrubbed_sas}"
        );

        let webdav_err = "Propfind \"https://user:p@ss@127.0.0.1:1/dav?token=MYSECRET_Q/foo\": dial tcp 127.0.0.1:1: connect: connection refused";
        let scrubbed_wd = sanitize(&config, None, "", webdav_err);
        assert_eq!(
            scrubbed_wd,
            "Propfind \"https://***@127.0.0.1:1/<redacted>\": dial tcp 127.0.0.1:1: connect: connection refused"
        );

        let ipv6_and_delims =
            "Propfind \"https://[::1]:1/dav?foo[]=1&token=SECa)SECb'c\": dial tcp [::1]:1";
        assert_eq!(
            sanitize(&config, None, "", ipv6_and_delims),
            "Propfind \"https://[::1]:1/<redacted>\": dial tcp [::1]:1"
        );
    }

    #[test]
    fn sanitize_redacts_malformed_http_targets_and_rclone_fs_errors() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        let malformed_propfind = "Propfind \"https:/user:FAKEPASS@127.0.0.1:1/dav/TOKEN123\": unsupported protocol scheme";
        assert_eq!(
            sanitize(&config, None, "", malformed_propfind),
            "Propfind \"<url redacted>\": unsupported protocol scheme"
        );

        let scheme_rel = "Propfind \"//127.0.0.1:1/dav/SCHEMEREL456\": dial tcp";
        assert_eq!(
            sanitize(&config, None, "", scheme_rel),
            "Propfind \"<url redacted>\": dial tcp"
        );

        let parse_err = "Failed to create file system: parse \"https://user:SECa/SECb@127.0.0.1:1/dav/\": invalid port \":SECa\"";
        assert_eq!(
            sanitize(&config, None, "", parse_err),
            "Failed to create file system: invalid remote configuration (details redacted; run `rclone config` to check)"
        );

        let config_item_err = "CRITICAL: Failed to create file system for \"copy:foo\": couldn't parse config item \"headers\" = \"Authorization: Bearer HDRSECRET\"";
        let scrubbed_ci = sanitize(&config, None, "", config_item_err);
        assert!(!scrubbed_ci.contains("HDRSECRET"), "{scrubbed_ci}");
        assert!(
            scrubbed_ci.contains("invalid remote configuration"),
            "{scrubbed_ci}"
        );
    }

    #[test]
    fn sanitize_masks_stored_url_secrets_before_url_redaction() {
        let dir = tempfile::tempdir().unwrap();
        let webhook = "https://discord.example.com:bad/api/webhooks/42/PATHTOKEN?wait=true";
        let base_url = "https://127.0.0.1:1";
        let userinfo_url = "https://user:pass@127.0.0.1:1/dav/PATHTOKEN987?wait=true";
        fs::write(
            dir.path().join("env.toml"),
            format!(
                "BASE_URL = \"{base_url}\"\n\
                 USERINFO_URL = \"{userinfo_url}\"\n\
                 WEBHOOK = \"{webhook}\"\n"
            ),
        )
        .unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        let line = format!("Propfind \"{webhook}\": dial tcp");
        assert_eq!(
            sanitize(&config, None, "", &line),
            "Propfind \"********\": dial tcp"
        );

        // Stored base URL prefix must NOT disable path/query redaction on a longer URL.
        let with_query = "Propfind \"https://127.0.0.1:1/dav?token=FAKEQUERY-1234/servers\": dial";
        let scrubbed_q = sanitize(&config, None, "", with_query);
        assert!(!scrubbed_q.contains("FAKEQUERY-1234"), "{scrubbed_q}");
        assert_eq!(scrubbed_q, "Propfind \"********/<redacted>\": dial");

        // Normalized path/encoding/username must never expose path tokens.
        let transformed = "Propfind \"https://me@x.example:***@127.0.0.1:1/My%20Folder/PATHTOKEN987?wait=true\": dial";
        let scrubbed_t = sanitize(&config, None, "", transformed);
        assert!(!scrubbed_t.contains("PATHTOKEN987"), "{scrubbed_t}");
        assert!(!scrubbed_t.contains("me@x.example"), "{scrubbed_t}");

        // Embedded `authorization:` inside a Go `parse "..."` URL must pick the earlier boundary.
        let embedded =
            "Failed: parse \"https://user:FAKE-Aauthorization:FAKE-B@127.0.0.1:bad/dav\": invalid";
        let scrubbed_e = sanitize(&config, None, "", embedded);
        assert!(
            !scrubbed_e.contains("FAKE-A") && !scrubbed_e.contains("FAKE-B"),
            "{scrubbed_e}"
        );
        assert_eq!(scrubbed_e, "Failed: parse <url redacted>");

        // Short stored secret (`a`) overlapping diagnostic phrases must not disable config redaction.
        let short_dir = tempfile::tempdir().unwrap();
        fs::write(short_dir.path().join("env.toml"), "SHORT = \"a\"\n").unwrap();
        let short_cfg = Config::load_from(short_dir.path().join("config.toml"), |_| None).unwrap();
        let cfg_err = "CRITICAL: Failed to load config file \"/tmp/rclone.conf\": could not parse line: RAWCRED99";
        let scrubbed_short = sanitize(&short_cfg, None, "", cfg_err);
        assert!(!scrubbed_short.contains("RAWCRED99"), "{scrubbed_short}");
    }

    #[test]
    fn sanitize_includes_registered_secret_scopes_and_multiline_bearer_errors() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("env.toml"), "TOKEN = \"rotated\"\n").unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        let _archived = holo_log::mask_secrets([
            "rotated-private-777".to_owned(),
            "https://hook.example.com/x/ARCHTOK?wait=true".to_owned(),
        ]);
        let helper_err = "restore file /apps/svc-rotated-private-777: permission denied";
        assert_eq!(
            sanitize(&config, None, "", helper_err),
            "restore file /apps/svc-********: permission denied"
        );
        let archived_url = "Propfind \"https://hook.example.com/x/ARCHTOK?wait=true\": dial";
        assert_eq!(
            sanitize(&config, None, "", archived_url),
            "Propfind \"********\": dial"
        );

        let multiline_bearer = b"rclone: 2026/12/24 CRITICAL: Failed to create file system for \"copy:foo\": failed to get bearer token using \"/tmp/tok.sh\": LINE1-TOK\nrclone: LINE2-TOK: exit status 1\nFatal: unable to open repository\n";
        let bearer_verbose = format_primary_error(&config, "", multiline_bearer, b"", true);
        assert!(
            !bearer_verbose.contains("LINE1-TOK")
                && !bearer_verbose.contains("LINE2-TOK")
                && !bearer_verbose.contains("/tmp/tok.sh"),
            "{bearer_verbose}"
        );
        assert!(
            bearer_verbose
                .contains("failed to get bearer token using configured command (output redacted)"),
            "{bearer_verbose}"
        );
        assert!(
            bearer_verbose.contains("Fatal: unable to open repository"),
            "{bearer_verbose}"
        );
    }

    #[test]
    fn sanitize_is_idempotent_across_canonical_rclone_errors() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        for canonical in RCLONE_FS_CANONICAL {
            let line =
                format!("CRITICAL: Failed to create file system for \"copy:foo\": {canonical}");
            let with_hint = format!("{line}{VERBOSE_HINT_SUFFIX}");
            let wrapped = format!("err (rclone: {line})");
            assert_eq!(sanitize(&config, None, "", &line), line);
            assert_eq!(sanitize(&config, None, "", &with_hint), with_hint);
            assert_eq!(sanitize(&config, None, "", &wrapped), wrapped);
        }
        for canonical in RCLONE_LOAD_CANONICAL {
            let line =
                format!("CRITICAL: Failed to load config file \"/tmp/rclone.conf\": {canonical}");
            assert_eq!(sanitize(&config, None, "", &line), line);
        }
    }

    #[test]
    fn sanitize_ignores_url_ports_and_skips_leading_rclone_notice() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        let scheme_4010 = "CRITICAL: Failed to create file system for \"copy:foo\": Propfind \"//127.0.0.1:4010/dav\": unsupported protocol scheme \"\"";
        assert!(
            sanitize(&config, None, "", scheme_4010).contains("invalid remote configuration"),
            "{}",
            sanitize(&config, None, "", scheme_4010)
        );
        let reset_403 = "CRITICAL: Failed to create file system for \"copy:foo\": Propfind \"http://127.0.0.1:18403/dav/x\": read tcp 127.0.0.1:54012->127.0.0.1:18403: read: connection reset by peer";
        assert!(
            sanitize(&config, None, "", reset_403).ends_with("connection reset by peer"),
            "{}",
            sanitize(&config, None, "", reset_403)
        );
        let reset_cert = "CRITICAL: Failed to create file system for \"copy:foo\": Propfind \"http://127.0.0.1:18500/certificates/x\": read tcp 127.0.0.1:50000->127.0.0.1:18500: read: connection reset by peer";
        assert!(
            sanitize(&config, None, "", reset_cert).ends_with("connection reset by peer"),
            "{}",
            sanitize(&config, None, "", reset_cert)
        );

        let with_notice = b"rclone: 2026/12/24 NOTICE: copy: This remote uses shared client_id\nrclone: 2026/12/24 CRITICAL: Failed to create file system for \"copy:foo\": denied: 403 Forbidden\nFatal: unable to open repository\n";
        let primary = format_primary_error(&config, "", with_notice, b"", false);
        assert!(
            primary.contains("authentication or permission denied"),
            "{primary}"
        );
        assert!(primary.ends_with(VERBOSE_HINT_SUFFIX), "{primary}");
        assert!(!primary.contains("NOTICE:"), "{primary}");
        assert_eq!(sanitize(&config, None, "", &primary), primary);
    }

    #[test]
    fn backup_progress_latches_total_only_after_scan_finishes() {
        let stream = concat!(
            r#"{"message_type":"status","total_bytes":7838315315,"bytes_done":1024}"#,
            "\n",
            r#"{"message_type":"status","total_bytes":7838315315,"bytes_done":2048,"seconds_remaining":0}"#,
            "\n",
            r#"{"message_type":"status","total_bytes":314928000000,"bytes_done":4096,"seconds_remaining":42}"#,
            "\n",
            r#"{"message_type":"status","total_bytes":314928000000,"bytes_done":8192}"#,
            "\n",
        );
        let mut observed = Vec::new();
        let _ = stream_backup_json_with(stream.as_bytes(), |total, done| {
            observed.push((total, done));
        });
        assert_eq!(
            observed,
            vec![
                (Total::Unknown, Some(1024)),
                (Total::Unknown, Some(2048)),
                (Total::Exact(314_928_000_000), Some(4096)),
                (Total::Exact(314_928_000_000), Some(8192)),
            ]
        );
    }

    #[test]
    fn restore_summary_treats_omitted_total_bytes_as_zero() {
        let unchanged = r#"{"message_type":"summary","files_skipped":4,"bytes_skipped":68}"#;
        assert_eq!(
            parse_restore_summary(unchanged),
            Some(RestoreSummary {
                total_bytes: 0,
                bytes_restored: 0,
                bytes_skipped: 68,
                files_restored: 0,
                files_skipped: 4,
            })
        );
        assert_eq!(
            parse_restore_summary(r#"{"message_type":"status","bytes_skipped":10}"#),
            None
        );
    }

    #[test]
    fn restore_stream_keeps_verifying_meter_until_bytes_restored_advances() {
        let stream = concat!(
            r#"{"holo_event":"phase","phase":"seed"}"#,
            "\n",
            r#"{"holo_event":"seed_progress","seeded_bytes":500,"seeded_files":2}"#,
            "\n",
            r#"{"holo_event":"phase","phase":"check"}"#,
            "\n",
            r#"{"message_type":"status","bytes_skipped":400,"total_bytes":10}"#,
            "\n",
            r#"{"message_type":"summary","total_bytes":10,"bytes_skipped":500}"#,
            "\n",
            r#"{"holo_event":"space_ok","estimated_bytes":10,"reserve_bytes":5,"free_bytes":100}"#,
            "\n",
            r#"{"holo_event":"phase","phase":"restore"}"#,
            "\n",
            // Mixed tree: first small changed file sets total_bytes=10 while bytes_restored stays 0.
            r#"{"message_type":"status","total_files":3,"total_bytes":10}"#,
            "\n",
            r#"{"message_type":"status","files_skipped":3,"total_bytes":10,"bytes_skipped":629145600}"#,
            "\n",
            r#"{"message_type":"status","files_skipped":7,"total_bytes":10,"bytes_skipped":1468006400}"#,
            "\n",
            r#"{"message_type":"status","total_bytes":10,"bytes_restored":6,"bytes_skipped":1468006400}"#,
            "\n",
            r#"{"message_type":"summary","total_bytes":10,"bytes_restored":10,"bytes_skipped":1468006400}"#,
            "\n",
        );
        let mut events = Vec::new();
        let result = stream_restore_json_with(stream.as_bytes(), true, |ev| events.push(ev));
        assert_eq!(
            events,
            vec![
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Seed),
                RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Seed,
                    total: Total::Unknown,
                    done: 500,
                },
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Check),
                RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Check,
                    total: Total::Unknown,
                    done: 400,
                },
                RestoreStreamEvent::SpaceOk(RestoreSpaceCheck {
                    estimated: 10,
                    reserve: 5,
                    free: 100,
                }),
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Verify),
                RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Verify,
                    total: Total::Unknown,
                    done: 0,
                },
                RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Verify,
                    total: Total::Unknown,
                    done: 629_145_600,
                },
                RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Verify,
                    total: Total::Unknown,
                    done: 1_468_006_400,
                },
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Restore),
                RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Restore,
                    total: Total::Exact(10),
                    done: 6,
                },
            ]
        );
        assert_eq!(
            result.summary,
            Some(RestoreSummary {
                total_bytes: 10,
                bytes_restored: 10,
                bytes_skipped: 1_468_006_400,
                files_restored: 0,
                files_skipped: 0,
            })
        );
        assert!(result.space_shortfall.is_none());
    }

    #[test]
    fn restore_stream_captures_space_shortfall_event() {
        let stream = concat!(
            r#"{"holo_event":"phase","phase":"check"}"#,
            "\n",
            r#"{"holo_event":"space_shortfall","estimated_bytes":200,"reserve_bytes":50,"free_bytes":180}"#,
            "\n",
        );
        let result = stream_restore_json_with(stream.as_bytes(), true, |_| {});
        assert_eq!(
            result.space_shortfall,
            Some(RestoreSpaceCheck {
                estimated: 200,
                reserve: 50,
                free: 180,
            })
        );
        assert!(result.summary.is_none());
    }

    #[test]
    fn fast_seeded_restore_summary_announces_restore_phase_only_when_bytes_restored() {
        let changed = concat!(
            r#"{"holo_event":"phase","phase":"seed"}"#,
            "\n",
            r#"{"holo_event":"phase","phase":"restore"}"#,
            "\n",
            r#"{"message_type":"summary","total_bytes":42,"bytes_restored":42,"bytes_skipped":0}"#,
            "\n",
        );
        let mut changed_events = Vec::new();
        let changed_res =
            stream_restore_json_with(changed.as_bytes(), true, |ev| changed_events.push(ev));
        assert_eq!(
            changed_events,
            vec![
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Seed),
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Verify),
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Restore),
            ]
        );
        assert_eq!(changed_res.summary.unwrap().bytes_restored, 42);

        let unchanged = concat!(
            r#"{"holo_event":"phase","phase":"seed"}"#,
            "\n",
            r#"{"holo_event":"phase","phase":"restore"}"#,
            "\n",
            r#"{"message_type":"summary","bytes_skipped":500,"files_skipped":3}"#,
            "\n",
        );
        let mut unchanged_events = Vec::new();
        let unchanged_res = stream_restore_json_with(unchanged.as_bytes(), true, |ev| {
            unchanged_events.push(ev);
        });
        assert_eq!(
            unchanged_events,
            vec![
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Seed),
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Verify),
            ]
        );
        assert_eq!(unchanged_res.summary.unwrap().bytes_skipped, 500);
    }

    #[test]
    fn tree_contains_dir_decodes_escaped_names_and_requires_dir_kind() {
        let blob = RawTreeBlob {
            nodes: Some(vec![
                RawTreeEntry {
                    name: r"c\u{FFFD}\u00a0d".replace(r"\u{FFFD}", "\u{FFFD}"),
                    kind: "dir".to_owned(),
                    size: 0,
                    subtree: Some("abc".to_owned()),
                },
                RawTreeEntry {
                    name: r"raw\xff".to_owned(),
                    kind: "dir".to_owned(),
                    size: 0,
                    subtree: Some("def".to_owned()),
                },
                RawTreeEntry {
                    name: "not-a-dir".to_owned(),
                    kind: "file".to_owned(),
                    size: 10,
                    subtree: None,
                },
            ]),
        };
        assert!(tree_contains_dir(&blob, "c\u{FFFD}\u{00A0}d".as_bytes()));
        assert!(!tree_contains_dir(&blob, "raw\u{FFFD}".as_bytes()));
        assert!(!tree_contains_dir(&blob, b"not-a-dir"));
        assert!(!tree_contains_dir(&blob, b"missing"));
    }

    struct BoundedBarrier {
        state: Mutex<usize>,
        cv: std::sync::Condvar,
        target: usize,
    }

    impl BoundedBarrier {
        fn new(target: usize) -> Self {
            Self {
                state: Mutex::new(0),
                cv: std::sync::Condvar::new(),
                target,
            }
        }

        fn wait(&self, timeout: std::time::Duration) -> bool {
            let mut count = self.state.lock().unwrap();
            *count += 1;
            if *count >= self.target {
                self.cv.notify_all();
                return true;
            }
            let deadline = std::time::Instant::now() + timeout;
            while *count < self.target {
                let Some(rem) = deadline.checked_duration_since(std::time::Instant::now()) else {
                    return false;
                };
                let (next, _) = self.cv.wait_timeout(count, rem).unwrap();
                count = next;
            }
            true
        }
    }

    #[test]
    fn run_bounded_parallel_bounds_workers_preserves_earliest_error_and_cancels() {
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        // 1. Concurrent execution capped at max_workers.
        let items = [0usize, 1, 2, 3, 4, 5];
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let barrier = BoundedBarrier::new(3);
        run_bounded_parallel(
            &items,
            3,
            || false,
            |&idx| {
                let now = active.fetch_add(1, Ordering::AcqRel) + 1;
                peak.fetch_max(now, Ordering::AcqRel);
                if idx < 3 {
                    ensure!(
                        barrier.wait(Duration::from_secs(2)),
                        "workers did not run in parallel"
                    );
                }
                std::thread::sleep(Duration::from_millis(10));
                active.fetch_sub(1, Ordering::AcqRel);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(peak.load(Ordering::Acquire), 3);

        // 2. Deterministic earliest-index error even when index 1 fails before index 0,
        //    and trailing queued items after earliest_err never run.
        let idx1_failed = AtomicBool::new(false);
        let ran: Vec<AtomicBool> = (0..6).map(|_| AtomicBool::new(false)).collect();
        let err = run_bounded_parallel(
            &items,
            2,
            || false,
            |&idx| {
                ran[idx].store(true, Ordering::Release);
                if idx == 1 {
                    idx1_failed.store(true, Ordering::Release);
                    bail!("err-1");
                }
                if idx == 0 {
                    let deadline = Instant::now() + Duration::from_secs(2);
                    while !idx1_failed.load(Ordering::Acquire) {
                        ensure!(Instant::now() < deadline, "idx 1 did not run concurrently");
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    bail!("err-0");
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("err-0"), "{err:#}");
        for (idx, flag) in ran.iter().enumerate().skip(2) {
            assert!(
                !flag.load(Ordering::Acquire),
                "index {idx} should not run after index 1 failed"
            );
        }

        // 3. Cancellation mid-flight returns Cancelled and skips queued items.
        let cancelled = AtomicBool::new(false);
        let started = AtomicUsize::new(0);
        let cancel_barrier = BoundedBarrier::new(2);
        let cancel_err = run_bounded_parallel(
            &items,
            2,
            || cancelled.load(Ordering::Acquire),
            |&idx| {
                started.fetch_add(1, Ordering::AcqRel);
                if idx < 2 {
                    ensure!(
                        cancel_barrier.wait(Duration::from_secs(2)),
                        "cancel workers did not run concurrently"
                    );
                    cancelled.store(true, Ordering::Release);
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert!(cancel_err.is::<Cancelled>(), "{cancel_err:#}");
        assert_eq!(
            started.load(Ordering::Acquire),
            2,
            "queued items after cancellation must not start"
        );
    }

    fn test_runner(cache_dir: PathBuf, temp_dir: Option<PathBuf>) -> Restic {
        Restic {
            bin: PathBuf::from("/usr/bin/restic"),
            password: "pw".to_owned(),
            cache_dir,
            drive_chunk_size: None,
            temp_dir,
            no_cache: false,
        }
    }

    #[test]
    fn prepare_command_sets_child_tmpdir_and_drops_on_exit() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let temp_root = dir.path().join("restic-tmp");
        ensure_private_dir(&temp_root).unwrap();
        let pass = dir.path().join("pass");
        let runner = test_runner(cache.clone(), Some(temp_root.clone()));

        let child_tmp = {
            let prep = runner.prepare_command("/repo", &pass, true).unwrap();
            assert!(!prep.cmd.get_args().any(|a| a == "--no-cache"));
            assert!(!cache.exists());
            let tmp = prep
                .cmd
                .get_envs()
                .find_map(|(k, v)| (k == OsStr::new("TMPDIR")).then(|| PathBuf::from(v.unwrap())))
                .unwrap();
            assert_eq!(tmp.parent(), Some(temp_root.as_path()));
            assert_eq!(
                fs::metadata(&tmp).unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert!(!pass.starts_with(&tmp));
            tmp
        };
        assert!(!child_tmp.exists(), "child TMPDIR must be removed on drop");
    }

    #[test]
    fn cache_guard_coordinates_locks_and_dry_run_no_cache() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        ensure_private_dir(&cache).unwrap();
        let pass = dir.path().join("pass");
        let runner = test_runner(cache.clone(), None);

        // Exclusive lock held -> non-blocking shared acquisition falls back to --no-cache.
        let excl = FileLock::try_exclusive(&cache.join(CACHE_LOCK_FILE))
            .unwrap()
            .unwrap();
        let prep_busy = runner.prepare_command("/repo", &pass, true).unwrap();
        assert!(prep_busy.cmd.get_args().any(|a| a == "--no-cache"));
        drop(excl);

        // Symlinked lock file -> falls back to --no-cache safely.
        let _ = fs::remove_file(cache.join(CACHE_LOCK_FILE));
        let target_file = dir.path().join("target");
        fs::write(&target_file, "").unwrap();
        symlink(&target_file, cache.join(CACHE_LOCK_FILE)).unwrap();
        assert!(runner.acquire_cache_guard().uses_no_cache());

        // Dry-run with_no_cache() never creates .holo-cache.lock or sets TMPDIR.
        let dry_cache = dir.path().join("dry-cache");
        ensure_private_dir(&dry_cache).unwrap();
        let dry_prep = test_runner(dry_cache.clone(), None)
            .with_no_cache()
            .prepare_command("/repo", &pass, true)
            .unwrap();
        assert!(dry_prep.cmd.get_args().any(|a| a == "--no-cache"));
        assert!(!dry_cache.join(CACHE_LOCK_FILE).exists());
        assert!(
            dry_prep
                .cmd
                .get_envs()
                .all(|(k, _)| k != OsStr::new("TMPDIR"))
        );
    }

    #[test]
    fn symlinked_cache_dir_with_trailing_slash_or_dot_stays_rejected() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real-target");
        fs::create_dir_all(&target).unwrap();
        let link = dir.path().join("cache-link");
        symlink(&target, &link).unwrap();

        for raw in [
            link.display().to_string(),
            format!("{}/", link.display()),
            format!("{}/.", link.display()),
            format!("{}//./", link.display()),
        ] {
            let path = PathBuf::from(&raw);
            assert!(!is_owned_real_dir(&path), "must reject {raw}");
            assert!(ensure_private_dir(&path).is_err(), "must reject {raw}");
            let guard = test_runner(path, None).acquire_cache_guard();
            assert!(guard.uses_no_cache(), "must use --no-cache for {raw}");
            assert!(!target.join(CACHE_LOCK_FILE).exists(), "locked via {raw}");
        }
    }

    #[test]
    fn repo_config_parses_version_and_id() {
        let full: RepoConfig = serde_json::from_str(
            r#"{"version":2,"id":"0123456789abcdef","chunker_polynomial":"1"}"#,
        )
        .unwrap();
        assert_eq!(
            full,
            RepoConfig {
                version: 2,
                id: "0123456789abcdef".to_owned(),
            }
        );
        let minimal: RepoConfig = serde_json::from_str(r#"{"version":2}"#).unwrap();
        assert_eq!(minimal.id, "");
    }

    #[test]
    fn sanitizer_strips_quoted_keywords_and_consumes_multiline_continuations() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTIC_DIAG_SANITIZE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_diag_sanitize_assertions();
            return;
        }
        run_isolated_restic_probe(
            "restic::tests::sanitizer_strips_quoted_keywords_and_consumes_multiline_continuations",
            PROBE_ENV,
        );
    }

    fn run_diag_sanitize_assertions() {
        let dir = crate::test_support::clean_tempdir();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        let quoted_keyword = "CRITICAL: Failed to create file system for \"copy:foo\": Propfind \"http://127.0.0.1:9/connection refused\": unknown boom";
        assert_eq!(
            sanitize(&config, None, "", quoted_keyword),
            "CRITICAL: Failed to create file system for \"copy:foo\": remote initialization failed (details redacted; run `rclone lsd` to diagnose)"
        );

        let multi = "line zero\nline one\nrclone: CRITICAL: Failed to create file system for \"copy:foo\": failed to get bearer token using \"/tmp/t\": SEC1\nrclone: could not parse line: SEC2\nrclone: could not parse line: SEC3\nFatal: parse \"https://bad/SEC4\"\n";
        let mut diag_spans = Vec::new();
        collect_diagnostic_spans(multi, &mut diag_spans);
        assert_eq!(diag_spans.len(), 2, "expected 1 multiline + 1 Fatal span");
        let scrubbed_multi = sanitize(&config, None, "", multi);
        for leaked in ["SEC1", "SEC2", "SEC3", "SEC4"] {
            assert!(!scrubbed_multi.contains(leaked), "{scrubbed_multi}");
        }
        assert!(
            scrubbed_multi.contains("Fatal: parse <url redacted>"),
            "{scrubbed_multi}"
        );

        // Non-rclone Fatal line at index >= 2 consumes continuation lines and advances `next_i`.
        let chunks = [
            "a\n",
            "b\n",
            "Fatal: failed to create file system: err\n",
            "continuation line\n",
            "Warning: next\n",
        ];
        let starts = [0, 2, 4, 45, 63];
        assert_eq!(
            rclone_continuation_end(&chunks, &starts, 2, chunks[2].trim_end()),
            (62, 4)
        );
        let single_chunks = ["a\n", "b\n", "Fatal: err\n", "Warning: next\n"];
        let single_starts = [0, 2, 4, 15];
        assert_eq!(
            rclone_continuation_end(&single_chunks, &single_starts, 2, "Fatal: err"),
            (14, 3)
        );
    }

    #[test]
    fn sanitizer_url_and_http_verb_boundaries_handle_quotes_and_identifiers() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTIC_URL_SANITIZE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_url_sanitize_assertions();
            return;
        }
        run_isolated_restic_probe(
            "restic::tests::sanitizer_url_and_http_verb_boundaries_handle_quotes_and_identifiers",
            PROBE_ENV,
        );
    }

    fn run_url_sanitize_assertions() {
        let dir = crate::test_support::clean_tempdir();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();

        let two_urls = "first \"s3+http://u:p@host.one/a b\" and second \\\"https://u2:p2@host.two/c d\\x\\\" tail";
        assert_eq!(
            sanitize(&config, None, "", two_urls),
            "first \"s3+http://***@host.one/<redacted>\" and second \\\"https://***@host.two/<redacted>\\\" tail"
        );
        assert_eq!(find_escaped_quoted_end(b"abc\"def"), 3);
        assert_eq!(find_escaped_quoted_end(b"abc\\ndef"), 8);
        assert_eq!(find_escaped_quoted_end(b"abc\ndef"), 3);
        assert_eq!(find_escaped_quoted_end(b"abc\\\"def"), 3);
        assert_eq!(find_scheme_start("prefix \"s3.v2-a+b://x", 17), 8);

        let verbs = "get \"//host/SECRET0\" my_get \"//host/KEEP1\" forget \"//host/KEEP2\" (post \"//host/SECRET3\")";
        let scrubbed_verbs = sanitize(&config, None, "", verbs);
        assert_eq!(
            scrubbed_verbs,
            "get \"<url redacted>\" my_get \"//host/KEEP1\" forget \"//host/KEEP2\" (post \"<url redacted>\")"
        );
    }

    fn run_isolated_restic_probe(test_name: &str, probe_env: &str) {
        let exe = env::current_exe().unwrap();
        let out = Command::new(&exe)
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

    #[test]
    fn take_hex_invalid_utf8_boundary_preserves_single_error_without_source_chain() {
        let err = unquote_restic_name("\\x0é").unwrap_err();
        assert_eq!(
            format!("{err:#}"),
            "invalid UTF-8 boundary in restic hex escape"
        );
    }

    #[test]
    fn snapshot_canonical_id_and_dir_ownership_helpers_cover_boundaries() {
        let with_orig = Snapshot {
            id: "new-id".to_owned(),
            original: Some("orig-id".to_owned()),
            hostname: "h".to_owned(),
            tags: Vec::new(),
            summary: None,
        };
        let without_orig = Snapshot {
            original: None,
            ..with_orig.clone()
        };
        assert_eq!(
            (with_orig.canonical_id(), without_orig.canonical_id()),
            ("orig-id", "new-id")
        );

        let tmp = crate::test_support::clean_tempdir();
        let real_dir = tmp.path().join("owned");
        fs::create_dir(&real_dir).unwrap();
        let regular_file = tmp.path().join("file");
        fs::write(&regular_file, "x").unwrap();
        assert_eq!(
            (
                is_owned_dir(&real_dir),
                is_owned_dir(Path::new("relative-dir")),
                is_owned_dir(&regular_file),
                is_owned_real_dir(&real_dir),
                is_owned_real_dir(&regular_file),
            ),
            (true, false, false, true, false)
        );
    }

    #[test]
    fn ensure_private_dir_tightens_raises_preserves_sticky_and_surfaces_create_errors() {
        let tmp = crate::test_support::clean_tempdir();
        let nested = tmp.path().join("a/b");
        ensure_private_dir(&nested).unwrap();
        assert_eq!(
            fs::metadata(&nested).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let tight = tmp.path().join("tight");
        fs::create_dir(&tight).unwrap();
        fs::set_permissions(&tight, fs::Permissions::from_mode(0o500)).unwrap();
        ensure_private_dir(&tight).unwrap();
        assert_eq!(
            fs::metadata(&tight).unwrap().permissions().mode() & 0o777,
            0o700
        );

        // Sticky bit 0o1700 satisfies owner-only rwx and must stay intact.
        let sticky = tmp.path().join("sticky");
        fs::create_dir(&sticky).unwrap();
        fs::set_permissions(&sticky, fs::Permissions::from_mode(0o1700)).unwrap();
        ensure_private_dir(&sticky).unwrap();
        assert_eq!(
            fs::metadata(&sticky).unwrap().permissions().mode() & 0o7777,
            0o1700
        );

        let too_long = tmp.path().join("x".repeat(256));
        let err = format!("{:#}", ensure_private_dir(&too_long).unwrap_err());
        assert!(err.contains("create "), "{err}");
    }

    fn make_test_elf(class: u8, endian: u8, phentsize: u16, phnum: u16, p_type: u32) -> Vec<u8> {
        let little = endian == 1;
        let put16 = |buf: &mut [u8], val: u16| {
            let bytes = if little {
                val.to_le_bytes()
            } else {
                val.to_be_bytes()
            };
            buf.copy_from_slice(&bytes);
        };
        let put32 = |buf: &mut [u8], val: u32| {
            let bytes = if little {
                val.to_le_bytes()
            } else {
                val.to_be_bytes()
            };
            buf.copy_from_slice(&bytes);
        };
        let put64 = |buf: &mut [u8], val: u64| {
            let bytes = if little {
                val.to_le_bytes()
            } else {
                val.to_be_bytes()
            };
            buf.copy_from_slice(&bytes);
        };
        let phoff = 64usize;
        let extra = usize::from(phentsize) * usize::from(phnum);
        let mut buf = vec![0u8; phoff + extra];
        buf[0..4].copy_from_slice(b"\x7fELF");
        buf[4] = class;
        buf[5] = endian;
        if class == 2 {
            put64(&mut buf[32..40], 64);
            put16(&mut buf[54..56], phentsize);
            put16(&mut buf[56..58], phnum);
        } else {
            put32(&mut buf[28..32], 64);
            put16(&mut buf[42..44], phentsize);
            put16(&mut buf[44..46], phnum);
        }
        if phnum > 0 && phentsize >= 4 {
            put32(&mut buf[phoff..phoff + 4], p_type);
        }
        buf
    }

    #[test]
    fn elf_checker_handles_32bit_big_endian_and_degenerate_phdrs() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTIC_ELF_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_elf_probe_assertions();
            return;
        }
        run_isolated_restic_probe(
            "restic::tests::elf_checker_handles_32bit_big_endian_and_degenerate_phdrs",
            PROBE_ENV,
        );
        #[cfg(debug_assertions)]
        {
            let tmp = crate::test_support::clean_tempdir();
            let dyn_path = tmp.path().join("dyn");
            fs::write(&dyn_path, make_test_elf(2, 1, 56, 1, 3)).unwrap();
            let exe = env::current_exe().unwrap();
            let ok_out = Command::new(&exe)
                .args([
                    "--exact",
                    "restic::tests::elf_checker_debug_override_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env(
                    "HOLO_TEST_RESTIC_ELF_DEBUG_OVERRIDE",
                    crate::test_support::probe_token(),
                )
                .env("HOLO_TEST_ALLOW_DYNAMIC_HELPER", "1")
                .env("HOLO_TEST_ELF_PATH", &dyn_path)
                .env("HOLO_TEST_EXPECT_OK", "1")
                .output()
                .unwrap();
            assert!(
                ok_out.status.success()
                    && String::from_utf8_lossy(&ok_out.stdout).contains("1 passed")
            );
            let err_out = Command::new(&exe)
                .args([
                    "--exact",
                    "restic::tests::elf_checker_debug_override_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env(
                    "HOLO_TEST_RESTIC_ELF_DEBUG_OVERRIDE",
                    crate::test_support::probe_token(),
                )
                .env("HOLO_TEST_ALLOW_DYNAMIC_HELPER", "0")
                .env("HOLO_TEST_ELF_PATH", &dyn_path)
                .env("HOLO_TEST_EXPECT_OK", "0")
                .output()
                .unwrap();
            assert!(
                err_out.status.success()
                    && String::from_utf8_lossy(&err_out.stdout).contains("1 passed")
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn elf_checker_debug_override_child() {
        if !crate::test_support::is_probe_child("HOLO_TEST_RESTIC_ELF_DEBUG_OVERRIDE") {
            return;
        }
        let path = PathBuf::from(env::var_os("HOLO_TEST_ELF_PATH").unwrap());
        let expect_ok = env::var_os("HOLO_TEST_EXPECT_OK").as_deref() == Some(OsStr::new("1"));
        assert_eq!(ensure_static_elf(&path, "restic").is_ok(), expect_ok);
    }

    fn run_elf_probe_assertions() {
        let tmp = crate::test_support::clean_tempdir();
        let cases = [
            ("elf32-le-static", make_test_elf(1, 1, 32, 1, 1), true),
            ("elf32-le-dyn", make_test_elf(1, 1, 32, 1, 3), false),
            ("elf64-be-static", make_test_elf(2, 2, 56, 1, 1), true),
            ("elf64-be-dyn", make_test_elf(2, 2, 56, 1, 3), false),
            ("no-phdrs", make_test_elf(2, 1, 56, 0, 3), true),
            ("short-phentsize", make_test_elf(2, 1, 3, 1, 3), true),
            ("exact4-phentsize-dyn", make_test_elf(2, 1, 4, 1, 3), false),
        ];
        for (name, bytes, expect_ok) in cases {
            let path = tmp.path().join(name);
            fs::write(&path, bytes).unwrap();
            assert_eq!(
                ensure_static_elf(&path, "restic").is_ok(),
                expect_ok,
                "{name}"
            );
        }
    }

    #[test]
    fn resolve_password_prefers_holo_env_and_skips_empty_values() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTIC_PW_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_resolve_password_case(&env::var("HOLO_TEST_PW_MODE").unwrap());
            return;
        }
        for (mode, env_pw) in [
            ("from-file", "env-pw"),
            ("empty-file", "env-pw"),
            ("empty-env", ""),
        ] {
            let exe = env::current_exe().unwrap();
            let out = Command::new(&exe)
                .args([
                    "--exact",
                    "restic::tests::resolve_password_prefers_holo_env_and_skips_empty_values",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env(PROBE_ENV, crate::test_support::probe_token())
                .env("HOLO_TEST_PW_MODE", mode)
                .env("RESTIC_PASSWORD", env_pw)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "{mode} failed:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    fn run_resolve_password_case(mode: &str) {
        let tmp = crate::test_support::clean_tempdir();
        match mode {
            "from-file" => {
                fs::write(
                    tmp.path().join("env.toml"),
                    "RESTIC_PASSWORD = \"file-pw\"\n",
                )
                .unwrap();
                let cfg = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
                assert_eq!(resolve_password(&cfg).unwrap(), "file-pw");
            }
            "empty-file" => {
                fs::write(tmp.path().join("env.toml"), "RESTIC_PASSWORD = \"\"\n").unwrap();
                let cfg = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
                assert_eq!(resolve_password(&cfg).unwrap(), "env-pw");
                assert_eq!(
                    sanitize(&cfg, None, "", "leak env-pw here"),
                    "leak ******** here"
                );
            }
            _ => {
                let cfg = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
                assert!(resolve_password(&cfg).is_err());
            }
        }
    }

    #[test]
    fn derived_url_secret_variants_and_span_merges_cover_boundaries() {
        let url_cases: &[(&str, &[&str])] = &[
            ("plain-secret", &[]),
            ("https://example.com/p", &[]),
            ("HTTPS://example.com/p", &["https://example.com/p"]),
            ("https://user:pw@Example.COM/p", &["https://example.com/p"]),
            (
                "HTTPS://Example.COM",
                &["https://example.com", "https://example.com"],
            ),
        ];
        for &(input, expected) in url_cases {
            let expected_vec: Vec<String> = expected.iter().map(|s| (*s).to_owned()).collect();
            assert_eq!(derived_url_secret_variants(input), expected_vec, "{input}");
        }
        assert_redaction_span_merges();
    }

    fn assert_redaction_span_merges() {
        let span = |start, end, replacement| RedactionSpan {
            start,
            end,
            replacement,
        };
        let cases = [
            (vec![span(2, 2, "X")], "012345"),
            (vec![span(0, 3, "A"), span(3, 6, "B")], "AB"),
            (vec![span(0, 6, "OUT"), span(2, 6, "IN")], "OUT"),
            (vec![span(0, 6, "OUT"), span(2, 4, "********")], "********"),
            (vec![span(0, 6, "********"), span(2, 4, "IN")], "********"),
            (vec![span(0, 4, "A"), span(2, 6, "B")], "********"),
        ];
        for (spans, expected) in cases {
            assert_eq!(apply_redaction_spans("012345", spans), expected);
        }
        let mut empty_userinfo = Vec::new();
        push_url_body_spans(8, "@host", &mut empty_userinfo);
        assert_eq!(empty_userinfo.len(), 0);
    }

    #[test]
    fn diagnostic_redaction_offsets_triggers_and_url_delimiters_hold() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTIC_TRIGGERS_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_trigger_redaction_assertions();
            run_url_delimiter_and_continuation_assertions();
            return;
        }
        run_isolated_restic_probe(
            "restic::tests::diagnostic_redaction_offsets_triggers_and_url_delimiters_hold",
            PROBE_ENV,
        );
    }

    fn run_trigger_redaction_assertions() {
        let tmp = crate::test_support::clean_tempdir();
        let cfg = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let cases = [
            (
                "hdr\nxx could not parse line: RAW1",
                "hdr\nxx could not parse line: <redacted>",
            ),
            (
                "hdr\nxx couldn't parse config item \"k\" = \"RAW2\"",
                "hdr\nxx couldn't parse config item (redacted)",
            ),
            (
                "hdr\nxx couldn't parse config item (redacted)",
                "hdr\nxx couldn't parse config item (redacted)",
            ),
            (
                "01234567890123456789\nxxx failed to load config file \"/c\": bad RAW3; run with -v to see every restic message",
                "01234567890123456789\nxxx failed to load config file \"/c\": invalid configuration (content redacted); run with -v to see every restic message",
            ),
            (
                "01234567890123456789\nxxx failed to create file system for \"r\": unknown RAW4; run with -v to see every restic message",
                "01234567890123456789\nxxx failed to create file system for \"r\": remote initialization failed (details redacted; run `rclone lsd` to diagnose); run with -v to see every restic message",
            ),
            (
                "hdr\nxx failed to parse sas url: RAW5",
                "hdr\nxx failed to parse sas url: <redacted>",
            ),
            (
                "hdr\nxx failed to parse sas url: <redacted>",
                "hdr\nxx failed to parse sas url: <redacted>",
            ),
            (
                "hdr\nxx failed to get bearer token using \"/bin/t\": RAW6",
                "hdr\nxx failed to get bearer token using configured command (output redacted)",
            ),
            (
                "hdr\nxx authorization: Bearer RAW7",
                "hdr\nxx authorization: <redacted>",
            ),
            (
                "01234567890123456789\nxxx parse \"https://u:p@h/RAW8\"; run with -v to see every restic message",
                "01234567890123456789\nxxx parse <url redacted>; run with -v to see every restic message",
            ),
            (
                "hdr\nxx parse \\\"https://u:p@h/RAW9\\\"",
                "hdr\nxx parse <url redacted>",
            ),
        ];
        for (raw, expected) in cases {
            assert_eq!(sanitize(&cfg, None, "", raw), expected, "{raw}");
        }
        assert_eq!(
            strip_quoted_for_classification("a \"in \\\"still\" connection refused"),
            "a  connection refused"
        );
        assert_eq!(
            (
                is_safe_rclone_config_reason("config file is encrypted"),
                is_safe_rclone_config_reason("open /c: no such file or directory"),
                is_safe_rclone_config_reason("open /c: is a directory"),
                is_safe_rclone_config_reason("open /c: permission denied"),
                is_safe_rclone_config_reason("bad syntax"),
            ),
            (true, true, true, true, false)
        );
    }

    fn run_url_delimiter_and_continuation_assertions() {
        let tmp = crate::test_support::clean_tempdir();
        let cfg = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let url_cases = [
            ("https://@host/path", "https://@host/<redacted>"),
            ("https://host?tok=1", "https://host?<redacted>"),
            ("https://host#frag", "https://host#<redacted>"),
            (
                "'https://u:p@host/sec' tail",
                "'https://***@host/<redacted>' tail",
            ),
            (
                "<https://u:p@host/sec> tail",
                "<https://***@host/<redacted>> tail",
            ),
            (
                "\"https://u:p@host/a\\\"b\" tail",
                "\"https://***@host/<redacted>\" tail",
            ),
            (
                "\\\"https://u:p@host/sec\\\" tail",
                "\\\"https://***@host/<redacted>\\\" tail",
            ),
            (
                "https://u:p@host/sec tail",
                "https://***@host/<redacted> tail",
            ),
            // Earliest trigger wins when inline precedes multiline on the same line.
            (
                "authorization: RAW couldn't parse config item \"k\"",
                "authorization: <redacted>",
            ),
        ];
        for (raw, expected) in url_cases {
            assert_eq!(sanitize(&cfg, None, "", raw), expected, "{raw}");
        }

        let chunks = ["a\n", "err\n", "more\n", "Fatal: stop\n"];
        let starts = [0, 2, 6, 11];
        assert_eq!(rclone_continuation_end(&chunks, &starts, 1, "err"), (10, 3));
        let json_chunks = ["a\n", "err\n", "{\"k\":1}\n"];
        let json_starts = [0, 2, 6];
        assert_eq!(
            rclone_continuation_end(&json_chunks, &json_starts, 1, "err"),
            (5, 2)
        );
    }

    #[test]
    fn stream_restore_backup_ls_and_error_formatters_cover_branches() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTIC_STREAM_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_stream_and_error_assertions();
            return;
        }
        run_isolated_restic_probe(
            "restic::tests::stream_restore_backup_ls_and_error_formatters_cover_branches",
            PROBE_ENV,
        );
    }

    fn run_stream_and_error_assertions() {
        let seeded_stream = concat!(
            r#"{"holo_event":"phase","phase":"seed"}"#,
            "\n",
            r#"{"holo_event":"seed_progress","seeded_bytes":20}"#,
            "\n",
            r#"{"holo_event":"phase","phase":"check"}"#,
            "\n",
            r#"{"holo_event":"seed_progress","seeded_bytes":99}"#,
            "\n",
            r#"{"message_type":"summary","total_bytes":5,"bytes_restored":5}"#,
            "\n",
            r#"{"holo_event":"space_ok","estimated_bytes":10,"reserve_bytes":5,"free_bytes":100}"#,
            "\n",
            r#"{"holo_event":"phase","phase":"restore"}"#,
            "\n",
            r#"{"message_type":"status","total_bytes":0,"bytes_restored":10}"#,
            "\n",
            r#"{"message_type":"summary","total_bytes":10,"bytes_restored":10}"#,
            "\n",
        );
        let (seeded_res, logs) = crate::test_support::capture_logs(|| {
            stream_restore_json(seeded_stream.as_bytes(), "plex", true)
        });
        assert_eq!(seeded_res.summary.unwrap().bytes_restored, 10);
        assert!(
            logs.contains("seeding unchanged files")
                && logs.contains("checking space needed")
                && logs.contains("verifying seeded files")
                && logs.contains("restoring changed files")
                && logs.contains("space check passed"),
            "{logs}"
        );

        let check_only = concat!(
            r#"{"holo_event":"phase","phase":"check"}"#,
            "\n",
            r#"{"holo_event":"seed_progress","seeded_bytes":99}"#,
            "\n",
            r#"{"message_type":"summary","total_bytes":5,"bytes_restored":5}"#,
            "\n",
        );
        let mut check_events = Vec::new();
        let check_res =
            stream_restore_json_with(check_only.as_bytes(), true, |ev| check_events.push(ev));
        assert!(check_res.summary.is_none());
        assert_eq!(
            check_events,
            vec![RestoreStreamEvent::StartPhase(RestoreMeterPhase::Check)]
        );

        let unseeded = concat!(
            r#"{"holo_event":"phase","phase":"restore"}"#,
            "\n",
            r#"{"message_type":"status","total_bytes":0,"bytes_restored":5}"#,
            "\n",
        );
        let mut unseeded_events = Vec::new();
        let _ = stream_restore_json_with(unseeded.as_bytes(), false, |ev| unseeded_events.push(ev));
        assert_eq!(
            unseeded_events,
            vec![
                RestoreStreamEvent::StartPhase(RestoreMeterPhase::Restore),
                RestoreStreamEvent::Update {
                    phase: RestoreMeterPhase::Restore,
                    total: Total::Unknown,
                    done: 5,
                },
            ]
        );
        run_backup_and_primary_error_assertions();
    }

    fn run_backup_and_primary_error_assertions() {
        let backup_stream = concat!(
            r#"{"message_type":"status","seconds_remaining":5,"total_bytes":0,"bytes_done":1}"#,
            "\n",
            r#"{"message_type":"error","item":"/a","error":{"message":"io boom"}}"#,
            "\n",
        );
        let mut totals = Vec::new();
        let parsed = stream_backup_json_with(backup_stream.as_bytes(), |t, _| totals.push(t));
        assert_eq!((totals, parsed.errors.len()), (vec![Total::Unknown], 1));
        assert_eq!(
            (
                parse_json_stderr_line(r#"{"message_type":"exit_error","message":"boom"}"#),
                parse_json_stderr_line(r#"{"message_type":"status"}"#),
            ),
            (
                Some(JsonStderrLine::ExitError {
                    message: "boom".to_owned(),
                }),
                Some(JsonStderrLine::Other),
            )
        );
        let ls_out = concat!(
            "\n",
            r#"{"message_type":"snapshot","id":"s1"}"#,
            "\n",
            r#"{"message_type":"node","path":"/apps/p","type":"dir","size":0}"#,
            "\n",
        );
        let nodes = parse_ls_json(ls_out.as_bytes()).unwrap();
        assert_eq!(
            (
                nodes.len(),
                nodes[0].path.as_str(),
                read_all_pipe(Some(&b"abc"[..])).unwrap(),
                read_all_pipe(None::<&[u8]>).unwrap(),
            ),
            (1, "/apps/p", b"abc".to_vec(), Vec::new())
        );
        assert_primary_error_and_verbose_logging();
        assert_select_primary_line_cases();
    }

    fn assert_primary_error_and_verbose_logging() {
        let tmp = crate::test_support::clean_tempdir();
        let cfg = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        assert_eq!(
            (
                format_primary_error(&cfg, "pw", b"only one pw\n", b"", false),
                format_primary_error(&cfg, "pw", b"", b"first\nlast pw\n\n", false),
                format_primary_error(
                    &cfg,
                    "pw",
                    br#"{"message_type":"exit_error","message":"bad\n\n"}"#,
                    b"",
                    false,
                ),
                primary_error(&cfg, "pw", b"plain pw\n", b""),
            ),
            (
                "only one ********".to_owned(),
                "last ********".to_owned(),
                "bad".to_owned(),
                "plain ********".to_owned(),
            )
        );
        let ((), debug_logs) = crate::test_support::capture_logs(|| {
            log_verbose_lines(&cfg, "pw", b"  \nline1 pw\n\nline2\n");
        });
        assert_eq!(debug_logs, "line1 ********\nline2");
        let no_debug =
            tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), || {
                log_verbose_lines(&cfg, "pw", b"line1\n");
                tracing::enabled!(tracing::Level::DEBUG)
            });
        assert!(!no_debug);
    }

    fn assert_select_primary_line_cases() {
        let pick = |items: &[&str]| {
            let owned: Vec<String> = items.iter().map(|s| (*s).to_owned()).collect();
            select_primary_line(&owned).to_owned()
        };
        let cases: &[(&[&str], &str)] = &[
            (
                &["rclone: NOTICE: error ok", "plain detail", "plain error"],
                "plain error",
            ),
            (
                &["rclone: NOTICE x", "plain detail", "plain critical"],
                "plain critical",
            ),
            (
                &["rclone: INFO: failed ok", "plain detail", "plain failed"],
                "plain failed",
            ),
            (
                &["rclone: INFO x", "plain detail", "plain fatal"],
                "plain fatal",
            ),
            (&["rclone: DEBUG: fatal ok", "plain detail"], "plain detail"),
            (&["rclone: DEBUG x", "plain detail"], "plain detail"),
            (
                &["rclone: INFO: first", "rclone: DEBUG: second"],
                "rclone: INFO: first",
            ),
        ];
        for &(input, expected) in cases {
            assert_eq!(pick(input), expected, "{input:?}");
        }
    }

    #[test]
    fn fffd_helpers_and_single_worker_parallel_path_work() {
        let nodes = vec![
            LsNode {
                path: "/apps/other/x\u{FFFD}".into(),
                kind: "file".into(),
                size: 1,
            },
            LsNode {
                path: "/apps/plex/clean/f".into(),
                kind: "file".into(),
                size: 1,
            },
            LsNode {
                path: "/apps/plex/d\u{FFFD}".into(),
                kind: "dir".into(),
                size: 0,
            },
            LsNode {
                path: "/apps/plex/a/b/c\u{FFFD}".into(),
                kind: "file".into(),
                size: 2,
            },
        ];
        let indexed = index_lossy_children("/apps/plex/", &nodes);
        assert!(!indexed.contains_key("/apps/other"));
        assert_eq!(indexed.get("/apps/plex/clean").unwrap().len(), 1);

        let dirs = collect_fffd_ancestor_dirs("/apps/plex", "/apps/plex/", &nodes);
        let expected: std::collections::BTreeSet<String> = [
            "/apps/plex",
            "/apps/plex/d\u{FFFD}",
            "/apps/plex/a",
            "/apps/plex/a/b",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(dirs, expected);

        let caller = std::thread::current().id();
        let seen_one = Mutex::new(Vec::new());
        run_bounded_parallel(
            &[1usize],
            4,
            || false,
            |&item| {
                assert_eq!(std::thread::current().id(), caller);
                seen_one.lock().unwrap().push(item);
                Ok(())
            },
        )
        .unwrap();
        let seen_two = Mutex::new(Vec::new());
        run_bounded_parallel(
            &[1usize, 2],
            1,
            || false,
            |&item| {
                assert_eq!(std::thread::current().id(), caller);
                seen_two.lock().unwrap().push(item);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            (
                seen_one.into_inner().unwrap(),
                seen_two.into_inner().unwrap()
            ),
            (vec![1], vec![1, 2])
        );
    }

    #[test]
    fn find_binary_mise_shim_and_check_version_resolve_correctly() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTIC_FIND_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_find_binary_and_version_assertions();
            return;
        }
        run_isolated_restic_probe(
            "restic::tests::find_binary_mise_shim_and_check_version_resolve_correctly",
            PROBE_ENV,
        );
    }

    fn run_find_binary_and_version_assertions() {
        use std::os::unix::fs::symlink;

        let exec = crate::test_support::exec_tempdir();
        let dir_only = exec.path().join("d1");
        let non_exec = exec.path().join("d2");
        let real_bin = exec.path().join("d3");
        fs::create_dir_all(dir_only.join("restic")).unwrap();
        fs::create_dir_all(&non_exec).unwrap();
        fs::write(non_exec.join("restic"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(non_exec.join("restic"), fs::Permissions::from_mode(0o644)).unwrap();
        fs::create_dir_all(&real_bin).unwrap();
        let restic_ok = real_bin.join("restic");
        crate::test_support::write_exec_script(
            &restic_ok,
            "#!/bin/sh\nprintf 'restic 2.3.4 compiled\\n'\n",
        );
        let restic_old = real_bin.join("restic-old");
        crate::test_support::write_exec_script(
            &restic_old,
            "#!/bin/sh\nprintf 'restic 0.17.9\\n'\n",
        );
        let restic_fail = real_bin.join("restic-fail");
        crate::test_support::write_exec_script(&restic_fail, "#!/bin/sh\nexit 1\n");

        // check_version accepts >= 0.18.0 (with and without CancelHandle) and rejects old/failed.
        let handle = CancelHandle::new();
        assert_eq!(check_version(&restic_ok, None).unwrap(), (2, 3, 4));
        assert_eq!(check_version(&restic_ok, Some(&handle)).unwrap(), (2, 3, 4));
        assert!(check_version(&restic_old, None).is_err());
        assert!(check_version(&restic_fail, None).is_err());

        // unwrap_mise_shim resolves both `/mise/shims/restic` (setting MISE_DATA_DIR) and symlink to `mise`.
        let mise_root = exec.path().join("mise");
        let shims = mise_root.join("shims");
        let mise_bin_dir = exec.path().join("mise-bin");
        fs::create_dir_all(&shims).unwrap();
        fs::create_dir_all(&mise_bin_dir).unwrap();
        let shim_restic = shims.join("restic");
        crate::test_support::write_exec_script(&shim_restic, "#!/bin/sh\nexit 99\n");
        let fake_mise = mise_bin_dir.join("mise");
        crate::test_support::write_exec_script(
            &fake_mise,
            &format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = which ] && [ \"$2\" = restic ]; then\n\
                   if [ -n \"$REQUIRE_DATA_DIR\" ] && [ \"$MISE_DATA_DIR\" != {} ]; then exit 2; fi\n\
                   printf '%s\\n' {}\n\
                   exit 0\n\
                 fi\n\
                 exit 1\n",
                holo_sys::fs::shell_path(&mise_root),
                holo_sys::fs::shell_path(&restic_ok)
            ),
        );
        let symlink_dir = exec.path().join("sym");
        fs::create_dir_all(&symlink_dir).unwrap();
        let sym_restic = symlink_dir.join("restic");
        symlink(&fake_mise, &sym_restic).unwrap();

        let exe = env::current_exe().unwrap();
        for (path_val, require_data, expect) in [
            (
                format!(
                    "{}:{}:{}",
                    dir_only.display(),
                    non_exec.display(),
                    real_bin.display()
                ),
                "",
                restic_ok.canonicalize().unwrap(),
            ),
            (
                format!("{}:{}", shims.display(), mise_bin_dir.display()),
                "1",
                restic_ok.canonicalize().unwrap(),
            ),
            (
                format!("{}:{}", symlink_dir.display(), mise_bin_dir.display()),
                "",
                restic_ok.canonicalize().unwrap(),
            ),
        ] {
            let out = Command::new(&exe)
                .args([
                    "--exact",
                    "restic::tests::find_binary_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env(
                    "HOLO_TEST_FIND_BIN_CHILD",
                    crate::test_support::probe_token(),
                )
                .env("PATH", &path_val)
                .env("REQUIRE_DATA_DIR", require_data)
                .env("EXPECT_BIN", &expect)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "PATH={path_val}:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn find_binary_child() {
        if !crate::test_support::is_probe_child("HOLO_TEST_FIND_BIN_CHILD") {
            return;
        }
        let expected = PathBuf::from(env::var_os("EXPECT_BIN").unwrap());
        assert_eq!(find_binary(None).unwrap(), expected);
        let handle = CancelHandle::new();
        assert_eq!(find_binary(Some(&handle)).unwrap(), expected);
    }

    const FAKE_RESTIC_OPS: &str = r#"#!/bin/sh
args="$*"
if [ -n "$FAKE_OPS_LOG" ]; then
  printf '%s\n' "$args" >> "$FAKE_OPS_LOG"
fi
if [ "$1" = version ]; then
  printf 'restic 0.18.1\n'
  exit 0
fi
if [ "$1" = cache ]; then
  case "$FAKE_CACHE_MODE" in
    fail) printf 'cache err pw-secret\n' >&2; exit 1 ;;
    warn) printf 'cache warn pw-secret\n' >&2; exit 0 ;;
    slow)
      if [ -n "$FAKE_CACHE_READY" ]; then : > "$FAKE_CACHE_READY"; fi
      i=0
      while [ "$i" -lt 200 ] && [ ! -f "$FAKE_CACHE_RELEASE" ]; do
        /bin/sleep 0.01
        i=$((i + 1))
      done
      exit 1 ;;
    *) exit 0 ;;
  esac
fi
# Skip global -r <repo> --password-file <pf> [--no-cache] [--quiet]
repo=""
while [ $# -gt 0 ]; do
  case "$1" in
    -r) repo="$2"; shift 2 ;;
    --password-file) shift 2 ;;
    --no-cache|--quiet) shift ;;
    *) break ;;
  esac
done
cmd="$1"; shift
case "$cmd" in
  cat)
    kind="$1"; shift
    [ "$1" = "--no-lock" ] && shift
    obj="$1"
    case "$kind:$obj" in
      config:*)
        case "$FAKE_CAT_CONFIG" in
          missing) exit 10 ;;
          wrongpw) printf 'wrong pw\n' >&2; exit 12 ;;
          locked) printf 'locked\n' >&2; exit 11 ;;
          *) printf 'noise\n{"version":2,"id":"rid-2"}\n'; exit 0 ;;
        esac ;;
      tree:s1:/apps)
        case "$FAKE_ROOT_MODE" in
          ok) printf '{"nodes":[{"name":"plex","type":"dir"}]}\n'; exit 0 ;;
          noapps|appsfail) printf 'tree read failed\n' >&2; exit 1 ;;
        esac ;;
      tree:s1:/)
        if [ "$FAKE_ROOT_MODE" = noapps ]; then
          printf '{"nodes":[{"name":"other","type":"dir"}]}\n'
        else
          printf '{"nodes":[{"name":"apps","type":"dir"}]}\n'
        fi
        exit 0 ;;
      tree:s-fffd:/apps/plex)
        printf 'noise\n%s\n' '{"nodes":[{"name":"bad\\xff","type":"dir","subtree":"sub-fffd"},{"name":"clean","type":"dir","subtree":"sub-clean"},{"name":"top.txt","type":"file","size":4}]}'
        exit 0 ;;
      blob:sub-fffd)
        printf '%s\n' '{"nodes":[{"name":"leaf\\xfe","type":"file","size":7}]}'
        exit 0 ;;
    esac ;;
  init) exit 0 ;;
  snapshots)
    case "$FAKE_SNAP_MODE" in
      missing) exit 10 ;;
      null) printf 'null\n'; exit 0 ;;
      *) printf '[{"id":"s1","hostname":"h","tags":["holo"]}]\n'; exit 0 ;;
    esac ;;
  stats)
    [ "$FAKE_STATS_MODE" = missing ] && exit 10
    printf '{"total_size":4242}\n'; exit 0 ;;
  dump)
    if [ "$FAKE_DUMP_FAIL" = 1 ]; then
      printf 'SECRET_STDOUT\n'
      exit 1
    fi
    printf 'payload-bytes'; exit 0 ;;
  ls)
    if [ "$FAKE_LS_MODE" = fffd ]; then
      printf '{"message_type":"node","path":"/apps/plex","type":"dir","size":0}\n'
      printf '{"message_type":"node","path":"/apps/plex/bad\357\277\275","type":"dir","size":0}\n'
      printf '{"message_type":"node","path":"/apps/plex/bad\357\277\275/leaf\357\277\275","type":"file","size":7}\n'
      printf '{"message_type":"node","path":"/apps/plex/clean","type":"dir","size":0}\n'
      printf '{"message_type":"node","path":"/apps/plex/clean/sub","type":"dir","size":0}\n'
      printf '{"message_type":"node","path":"/apps/plex/clean/sub/ok.txt","type":"file","size":3}\n'
      printf '{"message_type":"node","path":"/apps/plex/top.txt","type":"file","size":4}\n'
    elif [ "$FAKE_LS_MODE" = noroot ]; then
      printf '{"message_type":"node","path":"/apps/other","type":"dir","size":0}\n'
      printf '{"message_type":"node","path":"/apps/plex/a.txt","type":"file","size":5}\n'
    else
      printf '{"message_type":"node","path":"/apps/plex","type":"dir","size":0}\n'
      printf '{"message_type":"node","path":"/apps/plex/a.txt","type":"file","size":5}\n'
    fi
    exit 0 ;;
  backup)
    printf '{"message_type":"summary","snapshot_id":"b1","data_added_packed":1,"total_files_processed":1,"total_bytes_processed":2}\n'
    exit "${FAKE_BACKUP_EXIT:-0}" ;;
  tag)
    printf '{"message_type":"changed","old_snapshot_id":"p1","new_snapshot_id":"p2"}\n'
    printf '{"message_type":"summary","changed_snapshots":1}\n'
    exit 0 ;;
  rewrite|copy|check|restore) exit 0 ;;
  forget) printf 'forgot pw-secret\n'; exit 0 ;;
  prune) printf 'pruned pw-secret\n'; exit 0 ;;
  unlock)
    [ "$FAKE_LOCK_MODE" = missing ] && exit 10
    exit 0 ;;
  list)
    [ "$FAKE_LOCK_MODE" = active ] && printf 'lock-1\n'
    exit 0 ;;
esac
exit 1
"#;

    #[test]
    fn restic_runner_methods_cache_cleanup_and_tree_queries_work() {
        const PROBE_ENV: &str = "HOLO_TEST_RESTIC_RUNNER_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_restic_runner_probe();
            return;
        }
        let exec = crate::test_support::exec_tempdir();
        let fake = exec.path().join("restic");
        crate::test_support::write_exec_script(&fake, FAKE_RESTIC_OPS);
        let exe = env::current_exe().unwrap();
        let out = Command::new(&exe)
            .args([
                "--exact",
                "restic::tests::restic_runner_methods_cache_cleanup_and_tree_queries_work",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(PROBE_ENV, crate::test_support::probe_token())
            .env("PATH", exec.path())
            .env("RESTIC_PASSWORD", "pw-secret")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn run_restic_runner_probe() {
        let tmp = crate::test_support::clean_tempdir();
        let work = tmp.path().canonicalize().unwrap();
        let cfg = Config::load_from(work.join("config.toml"), |_| None).unwrap();
        let cache = work.join("cache");
        ensure_private_dir(&cache).unwrap();
        let restic = Restic::prepare(&cfg, &cache, Some("64M"), None)
            .unwrap()
            .with_temp_dir(work.join("tmp"));
        ensure_private_dir(&work.join("tmp")).unwrap();
        assert_eq!(restic.password(), "pw-secret");
        assert_eq!(restic.cache_dir(), cache.as_path());
        assert_eq!(restic.drive_chunk_size(), Some("64M"));
        assert!(!restic.acquire_cache_guard().uses_no_cache());

        let file_parent = work.join("not-dir");
        fs::write(&file_parent, "x").unwrap();
        assert!(
            test_runner(file_parent.join("child"), None)
                .acquire_cache_guard()
                .uses_no_cache()
        );
        let pass = work.join("pass");
        let no_cache_prep = restic.prepare_command("/repo", &pass, false).unwrap();
        assert!(no_cache_prep.cmd.get_args().any(|a| a == "--no-cache"));

        // ensure_static checks the configured binary.
        let static_bin = work.join("static-bin");
        fs::write(&static_bin, make_test_elf(2, 1, 56, 1, 1)).unwrap();
        let dyn_bin = work.join("dyn-bin");
        fs::write(&dyn_bin, make_test_elf(2, 1, 56, 1, 3)).unwrap();
        assert!(
            Restic::for_test(static_bin, "pw", cache.clone())
                .ensure_static()
                .is_ok()
        );
        assert!(
            Restic::for_test(dyn_bin, "pw", cache)
                .ensure_static()
                .is_err()
        );

        run_restic_cache_cleanup_assertions(&restic, &cfg, &work);
        run_restic_repo_op_assertions(&restic, &cfg, &work);
        run_restic_tree_and_root_check_assertions(&restic, &cfg, &work);
    }

    fn run_restic_cache_cleanup_assertions(restic: &Restic, cfg: &Config, work: &Path) {
        let ops_log = work.join("ops.log");
        let spawn_cleanup = |mode: &str, expect_warn: &str| {
            let exe = env::current_exe().unwrap();
            let out = Command::new(&exe)
                .args([
                    "--exact",
                    "restic::tests::cleanup_cache_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env(
                    "HOLO_TEST_CLEANUP_CACHE_CHILD",
                    crate::test_support::probe_token(),
                )
                .env("HOLO_TEST_BIN", restic.bin())
                .env("HOLO_TEST_CFG", cfg.path())
                .env("HOLO_TEST_CACHE", restic.cache_dir())
                .env("HOLO_TEST_TMP", work.join("tmp"))
                .env("FAKE_OPS_LOG", &ops_log)
                .env("FAKE_CACHE_MODE", mode)
                .env("HOLO_TEST_EXPECT_WARN", expect_warn)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "mode={mode}:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        };
        spawn_cleanup("ok", "");
        spawn_cleanup("warn", "cache cleanup warning: cache warn ********");
        spawn_cleanup("fail", "cache err ********");
        spawn_cleanup("badbin", "restic cache cleanup failed:");
        spawn_cleanup("cancel-mid", "");
        spawn_cleanup("skip-nocache", "");
        spawn_cleanup("skip-cancelled", "");
        spawn_cleanup("skip-missing-dir", "");
        let excl_lock = FileLock::try_exclusive(&restic.cache_dir().join(CACHE_LOCK_FILE))
            .unwrap()
            .unwrap();
        spawn_cleanup("ok", "");
        drop(excl_lock);
        let logged = fs::read_to_string(&ops_log).unwrap();
        assert_eq!(
            logged
                .lines()
                .filter(|l| *l == "cache --cleanup --no-size")
                .count(),
            4
        );

        // with_prepared_temp_dir creates $XDG_CACHE_HOME/holo/restic-tmp.
        let exe = env::current_exe().unwrap();
        let xdg_cache = work.join("xdg-cache");
        let prep_out = Command::new(&exe)
            .args([
                "--exact",
                "restic::tests::with_prepared_temp_dir_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(
                "HOLO_TEST_PREP_TMP_CHILD",
                crate::test_support::probe_token(),
            )
            .env("HOLO_TEST_BIN", restic.bin())
            .env("XDG_CACHE_HOME", &xdg_cache)
            .output()
            .unwrap();
        assert!(prep_out.status.success());
        assert!(xdg_cache.join("holo/restic-tmp").is_dir());
    }

    #[test]
    fn cleanup_cache_child() {
        if !crate::test_support::is_probe_child("HOLO_TEST_CLEANUP_CACHE_CHILD") {
            return;
        }
        let mode = env::var("FAKE_CACHE_MODE").unwrap();
        let bin = if mode == "badbin" {
            PathBuf::from("/nonexistent-restic-binary")
        } else {
            PathBuf::from(env::var_os("HOLO_TEST_BIN").unwrap())
        };
        let cfg = Config::load_from(PathBuf::from(env::var_os("HOLO_TEST_CFG").unwrap()), |_| {
            None
        })
        .unwrap();
        let cache = if mode == "skip-missing-dir" {
            PathBuf::from(env::var_os("HOLO_TEST_TMP").unwrap()).join("missing-cache-dir")
        } else {
            PathBuf::from(env::var_os("HOLO_TEST_CACHE").unwrap())
        };
        let tmp = PathBuf::from(env::var_os("HOLO_TEST_TMP").unwrap());
        let runner = Restic {
            bin,
            password: "pw-secret".to_owned(),
            cache_dir: cache,
            drive_chunk_size: None,
            temp_dir: Some(tmp.clone()),
            no_cache: mode == "skip-nocache",
        };
        let interrupt = Interrupt::new(&cfg).unwrap();
        if mode == "skip-cancelled" {
            interrupt.cancel_for_test();
        }
        let expect_warn = env::var("HOLO_TEST_EXPECT_WARN").unwrap();
        let ((), events) = crate::test_support::capture_log_events(|| {
            if mode == "cancel-mid" {
                run_cleanup_cancel_mid(&runner, &cfg, &tmp, &interrupt);
            } else {
                runner.cleanup_cache(&cfg, &interrupt);
            }
        });
        let warns: Vec<_> = events
            .into_iter()
            .filter(|(lvl, _)| *lvl == tracing::Level::WARN)
            .map(|(_, msg)| msg)
            .collect();
        if expect_warn.is_empty() {
            assert_eq!(warns, Vec::<String>::new());
        } else {
            assert!(
                warns.iter().any(|w| w.contains(&expect_warn))
                    && warns.iter().all(|w| !w.contains("pw-secret")),
                "expected `{expect_warn}` without raw password in {warns:?}"
            );
        }
    }

    fn run_cleanup_cancel_mid(runner: &Restic, cfg: &Config, tmp: &Path, interrupt: &Interrupt) {
        let ready = tmp.join("cache-ready");
        let release = tmp.join("cache-release");
        let wrapper = crate::test_support::exec_tempdir();
        let slow_bin = wrapper.path().join("slow-restic");
        crate::test_support::write_exec_script(
            &slow_bin,
            &format!(
                "#!/bin/sh\n\
                 export FAKE_CACHE_MODE=slow FAKE_CACHE_READY={} FAKE_CACHE_RELEASE={}\n\
                 exec {} \"$@\"\n",
                holo_sys::fs::shell_path(&ready),
                holo_sys::fs::shell_path(&release),
                holo_sys::fs::shell_path(runner.bin())
            ),
        );
        let slow_runner = Restic {
            bin: slow_bin,
            ..runner.clone()
        };
        std::thread::scope(|scope| {
            let r = &ready;
            let rel = &release;
            scope.spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while !r.exists() && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                interrupt.cancel_for_test();
                let _ = fs::write(rel, "");
            });
            slow_runner.cleanup_cache(cfg, interrupt);
        });
    }

    #[test]
    fn with_prepared_temp_dir_child() {
        if !crate::test_support::is_probe_child("HOLO_TEST_PREP_TMP_CHILD") {
            return;
        }
        let bin = PathBuf::from(env::var_os("HOLO_TEST_BIN").unwrap());
        let prepared = Restic::for_test(bin, "pw", PathBuf::from("/tmp/c"))
            .with_prepared_temp_dir()
            .unwrap();
        assert!(
            prepared
                .temp_dir
                .as_ref()
                .unwrap()
                .ends_with("holo/restic-tmp")
        );
    }

    fn run_restic_repo_op_assertions(restic: &Restic, cfg: &Config, work: &Path) {
        let exe = env::current_exe().unwrap();
        let ops_log = work.join("repo-ops.log");
        let out = Command::new(&exe)
            .args([
                "--exact",
                "restic::tests::restic_happy_ops_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(
                "HOLO_TEST_HAPPY_OPS_CHILD",
                crate::test_support::probe_token(),
            )
            .env("HOLO_TEST_BIN", restic.bin())
            .env("HOLO_TEST_CFG", cfg.path())
            .env("HOLO_TEST_WORK", work)
            .env("FAKE_OPS_LOG", &ops_log)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let logged = fs::read_to_string(&ops_log).unwrap();
        let lines: Vec<&str> = logged.lines().collect();
        let rewrite_suffix = format!(
            " rewrite --forget s1 --exclude-file {} --retry-lock 30s",
            work.join("ex").display()
        );
        let restore_suffix = format!(" restore s1 --target {} --no-lock", work.display());
        let exact_suffixes = [
            " init --repository-version 2",
            rewrite_suffix.as_str(),
            " forget --retry-lock 30s --prune --max-unused 5% --compression auto --pack-size 64 s1",
            " forget --retry-lock 30s s1",
            " prune --max-unused 5% --compression auto --pack-size 64 --retry-lock 30s --dry-run",
            " check --retry-lock 30s --read-data",
            " check --retry-lock 30s --read-data-subset 1/5",
            " unlock",
            " list locks --no-lock",
            restore_suffix.as_str(),
        ];
        for expected in exact_suffixes {
            assert!(
                lines.iter().any(|l| l.ends_with(expected)),
                "missing `{expected}` in:\n{logged}"
            );
        }
        assert!(
            lines.iter().any(|l| l
                .contains(" init --from-repo /src --copy-chunker-params --from-password-file "))
                && lines.iter().any(|l| {
                    l.contains(" copy --from-repo /src --from-password-file ")
                        && l.ends_with(" --compression auto --pack-size 64 s1")
                }),
            "missing init/copy --from-repo lines in:\n{logged}"
        );
        run_restic_error_and_edge_variants(restic, cfg, work);
    }

    #[test]
    fn restic_happy_ops_child() {
        if !crate::test_support::is_probe_child("HOLO_TEST_HAPPY_OPS_CHILD") {
            return;
        }
        let bin = PathBuf::from(env::var_os("HOLO_TEST_BIN").unwrap());
        let cfg = Config::load_from(PathBuf::from(env::var_os("HOLO_TEST_CFG").unwrap()), |_| {
            None
        })
        .unwrap();
        let work = PathBuf::from(env::var_os("HOLO_TEST_WORK").unwrap());
        let restic = Restic::for_test(bin, "pw-secret", work.join("cache"));
        assert_restic_read_ops(&restic, &cfg);
        assert_restic_write_ops(&restic, &cfg, &work);
    }

    fn assert_restic_read_ops(restic: &Restic, cfg: &Config) {
        let interrupt = Interrupt::new(cfg).unwrap();
        let handle = CancelHandle::new();
        assert_eq!(
            (
                restic.repo_version(cfg, "/repo", None).unwrap(),
                restic.repo_config(cfg, "/repo", None).unwrap().unwrap().id,
                restic
                    .snapshots(cfg, "/repo", None, Some(&handle))
                    .unwrap()
                    .unwrap()
                    .len(),
                restic
                    .snapshots_cleanup(cfg, "/repo", &interrupt)
                    .unwrap()
                    .unwrap()
                    .len(),
                restic.raw_size(cfg, "/repo", None, Some(&handle)).unwrap(),
                restic
                    .dump(cfg, "/repo", "s1", "/manifest.toml", None)
                    .unwrap(),
                restic.ls(cfg, "/repo", "s1", None).unwrap().len(),
            ),
            (
                Some(2),
                "rid-2".to_owned(),
                1,
                1,
                Some(4242),
                b"payload-bytes".to_vec(),
                2
            )
        );
    }

    fn assert_restic_write_ops(restic: &Restic, cfg: &Config, work: &Path) {
        let interrupt = Interrupt::new(cfg).unwrap();
        restic.init(cfg, "/repo", None, &interrupt).unwrap();
        restic.init(cfg, "/repo", Some("/src"), &interrupt).unwrap();
        let backup = restic
            .backup_staging_dir(cfg, "/repo", work, "h", &["t1".into()], &interrupt)
            .unwrap();
        let promoted = restic
            .promote_config_tag(cfg, "/repo", "p1", "state:complete", &interrupt)
            .unwrap();
        restic
            .rewrite_exclude(cfg, "/repo", "s1", &work.join("ex"), &interrupt)
            .unwrap();
        let empty_copy_err = restic.copy(cfg, "/dst", "/src", &[], &interrupt).is_err();
        restic
            .copy(cfg, "/dst", "/src", &["s1".into()], &interrupt)
            .unwrap();
        let forgot = restic
            .forget(cfg, "/repo", &["s1".into()], Some("5%"), &interrupt)
            .unwrap();
        restic
            .forget_cleanup(cfg, "/repo", &["s1".into()], &interrupt)
            .unwrap();
        let pruned = restic.prune(cfg, "/repo", "5%", true, &interrupt).unwrap();
        restic.check(cfg, "/repo", true, None, &interrupt).unwrap();
        restic
            .check(cfg, "/repo", false, Some("1/5"), &interrupt)
            .unwrap();
        restic.preflight_locks(cfg, "/repo", &interrupt).unwrap();
        restic
            .restore_host(cfg, "/repo", "s1", work, true, Some(&interrupt))
            .unwrap();
        assert_eq!(
            (
                backup.exit_code,
                promoted.as_str(),
                empty_copy_err,
                forgot.contains("forgot ********"),
                pruned.contains("pruned ********"),
            ),
            (0, "p2", true, true, true)
        );
    }

    fn run_restic_error_and_edge_variants(restic: &Restic, cfg: &Config, work: &Path) {
        let exe = env::current_exe().unwrap();
        let out = Command::new(&exe)
            .args([
                "--exact",
                "restic::tests::restic_edge_variants_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("HOLO_TEST_EDGE_CHILD", crate::test_support::probe_token())
            .env("HOLO_TEST_BIN", restic.bin())
            .env("HOLO_TEST_CFG", cfg.path())
            .env("HOLO_TEST_WORK", work)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn restic_edge_variants_child() {
        if !crate::test_support::is_probe_child("HOLO_TEST_EDGE_CHILD") {
            return;
        }
        let bin = PathBuf::from(env::var_os("HOLO_TEST_BIN").unwrap());
        let cfg = Config::load_from(PathBuf::from(env::var_os("HOLO_TEST_CFG").unwrap()), |_| {
            None
        })
        .unwrap();
        let work = PathBuf::from(env::var_os("HOLO_TEST_WORK").unwrap());
        let restic = Restic::for_test(bin, "pw-secret", work.join("cache"));
        let exe = env::current_exe().unwrap();
        for (env_k, env_v, case) in [
            ("FAKE_CAT_CONFIG", "missing", "cat-missing"),
            ("FAKE_CAT_CONFIG", "wrongpw", "cat-wrongpw"),
            ("FAKE_CAT_CONFIG", "locked", "cat-locked"),
            ("FAKE_SNAP_MODE", "missing", "snap-missing"),
            ("FAKE_SNAP_MODE", "null", "snap-null"),
            ("FAKE_STATS_MODE", "missing", "stats-missing"),
            ("FAKE_DUMP_FAIL", "1", "dump-fail"),
            ("FAKE_BACKUP_EXIT", "3", "backup-3"),
            ("FAKE_BACKUP_EXIT", "1", "backup-1"),
            ("FAKE_LOCK_MODE", "missing", "lock-missing"),
            ("FAKE_LOCK_MODE", "active", "lock-active"),
            ("FAKE_LS_MODE", "fffd", "ls-fffd"),
            ("FAKE_LS_MODE", "noroot", "ls-noroot"),
            ("FAKE_ROOT_MODE", "noapps", "root-noapps"),
            ("FAKE_ROOT_MODE", "appsfail", "root-appsfail"),
        ] {
            let out = Command::new(&exe)
                .args([
                    "--exact",
                    "restic::tests::restic_single_variant_child",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env(
                    "HOLO_TEST_SINGLE_VARIANT",
                    crate::test_support::probe_token(),
                )
                .env("HOLO_TEST_BIN", restic.bin())
                .env("HOLO_TEST_CFG", cfg.path())
                .env("HOLO_TEST_WORK", &work)
                .env("HOLO_TEST_CASE", case)
                .env(env_k, env_v)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "case={case}:\n{stdout}\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn restic_single_variant_child() {
        if !crate::test_support::is_probe_child("HOLO_TEST_SINGLE_VARIANT") {
            return;
        }
        let bin = PathBuf::from(env::var_os("HOLO_TEST_BIN").unwrap());
        let cfg = Config::load_from(PathBuf::from(env::var_os("HOLO_TEST_CFG").unwrap()), |_| {
            None
        })
        .unwrap();
        let work = PathBuf::from(env::var_os("HOLO_TEST_WORK").unwrap());
        let restic = Restic::for_test(bin, "pw-secret", work.join("cache"));
        let case = env::var("HOLO_TEST_CASE").unwrap();
        if !run_restic_variant_part1(&restic, &cfg, &case) {
            run_restic_variant_part2(&restic, &cfg, &work, &case);
        }
    }

    fn run_restic_variant_part1(restic: &Restic, cfg: &Config, case: &str) -> bool {
        match case {
            "cat-missing" => assert_eq!(restic.repo_config(cfg, "/r", None).unwrap(), None),
            "cat-wrongpw" => {
                let err = format!("{:#}", restic.repo_config(cfg, "/r", None).unwrap_err());
                assert!(err.contains("does not unlock"), "{err}");
            }
            "cat-locked" => {
                let err = format!("{:#}", restic.repo_config(cfg, "/r", None).unwrap_err());
                assert!(err.contains("is locked"), "{err}");
            }
            "snap-missing" => assert!(restic.snapshots(cfg, "/r", None, None).unwrap().is_none()),
            "snap-null" => assert_eq!(
                restic
                    .snapshots(cfg, "/r", None, None)
                    .unwrap()
                    .unwrap()
                    .len(),
                0
            ),
            "stats-missing" => assert_eq!(restic.raw_size(cfg, "/r", None, None).unwrap(), None),
            "dump-fail" => {
                let err = format!(
                    "{:#}",
                    restic.dump(cfg, "/r", "s1", "/m", None).unwrap_err()
                );
                assert!(
                    err.contains("no diagnostic output") && !err.contains("SECRET_STDOUT"),
                    "{err}"
                );
            }
            _ => return false,
        }
        true
    }

    fn run_restic_variant_part2(restic: &Restic, cfg: &Config, work: &Path, case: &str) {
        let interrupt = Interrupt::new(cfg).unwrap();
        match case {
            "backup-3" => {
                let res = restic
                    .backup_staging_dir(cfg, "/r", work, "h", &[], &interrupt)
                    .unwrap();
                assert_eq!(res.exit_code, EXIT_INCOMPLETE_BACKUP);
            }
            "backup-1" => {
                assert!(
                    restic
                        .backup_staging_dir(cfg, "/r", work, "h", &[], &interrupt)
                        .is_err()
                );
            }
            "lock-missing" => restic.preflight_locks(cfg, "/r", &interrupt).unwrap(),
            "lock-active" => assert!(restic.preflight_locks(cfg, "/r", &interrupt).is_err()),
            "ls-fffd" => assert_ls_fffd_nodes(restic, cfg),
            "ls-noroot" => {
                let nodes = restic
                    .ls_exact_app_nodes(cfg, "/r", "s1", "/apps/plex", None)
                    .unwrap();
                let rels: Vec<Vec<u8>> = nodes.into_iter().map(|n| n.raw_rel).collect();
                assert_eq!(rels, vec![b"a.txt".to_vec()]);
            }
            "root-noapps" => {
                let err = format!(
                    "{:#}",
                    restic
                        .verify_app_root_dirs(cfg, "/r", &[("s1", "plex")], None)
                        .unwrap_err()
                );
                assert!(err.contains("does not contain /apps/plex"), "{err}");
            }
            "root-appsfail" => {
                let err = format!(
                    "{:#}",
                    restic
                        .verify_app_root_dirs(cfg, "/r", &[("s1", "plex")], None)
                        .unwrap_err()
                );
                assert!(
                    err.contains("check snapshot s1 for app `plex`")
                        && err.contains("tree read failed"),
                    "{err}"
                );
            }
            other => panic!("unexpected case {other}"),
        }
    }

    fn assert_ls_fffd_nodes(restic: &Restic, cfg: &Config) {
        let nodes = restic
            .ls_exact_app_nodes(cfg, "/r", "s-fffd", "/apps/plex", None)
            .unwrap();
        let rels: Vec<Vec<u8>> = nodes.into_iter().map(|n| n.raw_rel).collect();
        for expected in [
            b"bad\xff".to_vec(),
            b"bad\xff/leaf\xfe".to_vec(),
            b"clean/sub/ok.txt".to_vec(),
            b"top.txt".to_vec(),
            Vec::new(),
        ] {
            assert!(rels.contains(&expected), "missing {expected:?} in {rels:?}");
        }
    }

    fn run_restic_tree_and_root_check_assertions(restic: &Restic, cfg: &Config, work: &Path) {
        let clean = restic
            .ls_exact_app_nodes(cfg, "/repo", "s1", "/apps/plex/", None)
            .unwrap();
        let rels: Vec<Vec<u8>> = clean.into_iter().map(|n| n.raw_rel).collect();
        assert_eq!(rels, vec![b"a.txt".to_vec(), Vec::new()]);

        // RootCheckCtx verify_one happy path (using FAKE_ROOT_MODE=ok via child) + Cancelled pass-through.
        let cancelled = Interrupt::new(cfg).unwrap();
        cancelled.cancel_for_test();
        let pass = work.join("pass");
        fs::write(&pass, "pw\n").unwrap();
        let ctx = RootCheckCtx {
            restic,
            config: cfg,
            repo: "/repo",
            pass: &pass,
            interrupt: Some(&cancelled),
        };
        let cancel_err = ctx.verify_one("s1", "plex").unwrap_err();
        assert_eq!(
            (cancel_err.is::<Cancelled>(), format!("{cancel_err:#}")),
            (true, "backup or restore interrupted".to_owned())
        );

        let exe = env::current_exe().unwrap();
        let ok_root = Command::new(&exe)
            .args([
                "--exact",
                "restic::tests::root_check_ok_child",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(
                "HOLO_TEST_ROOT_OK_CHILD",
                crate::test_support::probe_token(),
            )
            .env("HOLO_TEST_BIN", restic.bin())
            .env("HOLO_TEST_CFG", cfg.path())
            .env("HOLO_TEST_WORK", work)
            .env("FAKE_ROOT_MODE", "ok")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&ok_root.stdout);
        assert!(
            ok_root.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&ok_root.stderr)
        );
    }

    #[test]
    fn root_check_ok_child() {
        if !crate::test_support::is_probe_child("HOLO_TEST_ROOT_OK_CHILD") {
            return;
        }
        let bin = PathBuf::from(env::var_os("HOLO_TEST_BIN").unwrap());
        let cfg = Config::load_from(PathBuf::from(env::var_os("HOLO_TEST_CFG").unwrap()), |_| {
            None
        })
        .unwrap();
        let work = PathBuf::from(env::var_os("HOLO_TEST_WORK").unwrap());
        let restic = Restic::for_test(bin, "pw-secret", work.join("cache"));
        restic
            .verify_app_root_dirs(&cfg, "/repo", &[("s1", "plex")], None)
            .unwrap();
    }
}

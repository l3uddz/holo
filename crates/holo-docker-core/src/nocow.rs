//! Declarative `holo.btrfs.nocow` label parsing and mount-aware container-to-host
//! path resolution.
//!
//! Shared across `holo-docker` (deployment validation and preparation),
//! `holo-templates` (uninterpolated template validation), `holo-backup`
//! (migration and restore), and `holo-system` (`doctor` and `btrfs nocow`).

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use holo_sys::btrfs::is_btrfs_statfs;
use holo_sys::fs::existing_prefix_or_dangling;
use serde_json::Value;

use crate::compose;

/// Compose label listing container directory paths to mark `nodatacow` (`+C`)
/// on btrfs.
pub const LABEL: &str = "holo.btrfs.nocow";

/// Prefix for host bind sources under `data_dir` in uninterpolated templates.
const TEMPLATE_DATA_DIR: &str = "${HOLO_DATA_DIR}/";

/// One validated, normalized container path parsed from `holo.btrfs.nocow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// 1-based line number within the label value.
    pub line: usize,
    /// Normalized absolute container directory path (never `/`, no `..` or NUL).
    pub path: PathBuf,
}

/// Kind of container mount participating in longest-prefix shadowing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MountKind {
    /// Host bind mount.
    Bind {
        /// Host path (unescaped for resolved Compose, raw for template/inspect).
        source: PathBuf,
        /// Whether the mount is read-only (or not guaranteed writable).
        read_only: bool,
    },
    /// Named/anonymous volume, `tmpfs`, or another non-bind mount that shadows
    /// parent bind mounts inside the container.
    Other(&'static str),
}

/// One mount point inside a container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// Normalized absolute container destination path.
    pub target: PathBuf,
    /// Mount type and bind details.
    pub kind: MountKind,
}

/// A resolved host directory target strictly inside canonical `data_dir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Service or container name that declared this target.
    pub service: String,
    /// Normalized container directory path from `holo.btrfs.nocow`.
    pub container_path: PathBuf,
    /// Canonical host bind-mount source strictly inside canonical `data_dir`.
    pub bind_source: PathBuf,
    /// Resolved host directory (`bind_source` joined with the relative suffix).
    pub host_path: PathBuf,
}

/// Reason a syntactically valid `holo.btrfs.nocow` entry was skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    /// No container mount covers this path.
    Unmapped,
    /// Longest-matching mount is not a bind mount (for example `tmpfs` or a
    /// named volume).
    Shadowed(&'static str),
    /// Longest-matching mount is a read-only bind mount.
    ReadOnly,
    /// Longest-matching writable bind mount points outside `data_dir` (or at
    /// `data_dir` itself).
    OutsideDataDir,
    /// Bind-mount source contains `..` or could not be canonicalized.
    InvalidBindSource,
}

/// A syntactically valid `holo.btrfs.nocow` entry that did not resolve to a
/// writable bind mount strictly inside `data_dir`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// Service or container name.
    pub service: String,
    /// 1-based line number within the label value.
    pub line: usize,
    /// Normalized container path.
    pub container_path: PathBuf,
    /// Why this entry was skipped.
    pub reason: SkipReason,
}

impl Skipped {
    /// Formats a user-facing warning message (callers should mask stored
    /// `holo env` values before logging).
    #[must_use]
    pub fn warning(&self, data_dir: &Path) -> String {
        let path = self.container_path.display();
        match self.reason {
            SkipReason::Unmapped | SkipReason::OutsideDataDir => format!(
                "service `{}`: `{LABEL}` path `{path}` does not map to a writable bind mount under {}; skipping",
                self.service,
                data_dir.display()
            ),
            SkipReason::Shadowed(kind) => format!(
                "service `{}`: `{LABEL}` path `{path}` is shadowed by a {kind} mount; skipping",
                self.service
            ),
            SkipReason::ReadOnly => format!(
                "service `{}`: `{LABEL}` path `{path}` maps to a read-only bind mount; skipping",
                self.service
            ),
            SkipReason::InvalidBindSource => format!(
                "service `{}`: `{LABEL}` path `{path}` has an invalid bind source; skipping",
                self.service
            ),
        }
    }
}

/// Output of resolving `holo.btrfs.nocow` across one or more services.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// Deduplicated, ancestor-pruned targets strictly inside `data_dir`,
    /// sorted by `host_path`.
    pub targets: Vec<Target>,
    /// Valid entries that were skipped with a warning reason.
    pub skipped: Vec<Skipped>,
}

/// Parsed fields from one line of `docker inspect --format` for `doctor`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectContainer {
    /// Container name without leading `/`.
    pub name: String,
    /// Raw value of `holo.btrfs.nocow` (without `$$` unescaping), if set.
    pub label: Option<String>,
    /// All container mounts (`.Mounts` plus `.HostConfig.Tmpfs`).
    pub mounts: Vec<Mount>,
}

/// Parses and validates a `holo.btrfs.nocow` label value without echoing the
/// raw value on error.
///
/// # Errors
///
/// Fails when any non-empty entry is relative, normalizes to `/`, or contains
/// `..` or a NUL byte.
pub fn parse_entries(service: &str, raw: &str) -> Result<Vec<Entry>> {
    let non_empty: Vec<(usize, &str)> = raw
        .split('\n')
        .enumerate()
        .filter_map(|(index, line)| {
            let trimmed = line.trim();
            (!trimmed.is_empty()).then_some((index + 1, trimmed))
        })
        .collect();
    if non_empty.is_empty() || (non_empty.len() == 1 && non_empty[0].1 == "none") {
        return Ok(Vec::new());
    }
    let mut entries = Vec::with_capacity(non_empty.len());
    for (line, text) in non_empty {
        let path =
            normalize_container_path(text).ok_or_else(|| invalid_entry_error(service, line))?;
        entries.push(Entry { line, path });
    }
    Ok(entries)
}

/// Extracts `holo.btrfs.nocow` from a Compose service's `labels` field
/// (supporting map and list forms).
///
/// # Errors
///
/// Fails without echoing raw values if the label value has an unsupported JSON
/// type.
pub fn extract_label(
    service_name: &str,
    service: &Value,
    unescape: bool,
) -> Result<Option<String>> {
    match service.get("labels") {
        Some(Value::Object(map)) => match map.get(LABEL) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(decode(text, unescape))),
            Some(_) => Err(invalid_entry_error(service_name, 1)),
        },
        Some(Value::Array(items)) => Ok(extract_label_list(items, unescape)),
        _ => Ok(None),
    }
}

fn extract_label_list(items: &[Value], unescape: bool) -> Option<String> {
    let mut found = None;
    let prefix = format!("{LABEL}=");
    for item in items {
        let Some(text) = item.as_str() else {
            continue;
        };
        if text == LABEL {
            found = Some(String::new());
        } else if let Some(val) = text.strip_prefix(&prefix) {
            found = Some(decode(val, unescape));
        }
    }
    found
}

/// Adapter 1: extracts all container mounts (`volumes` and `tmpfs`) from a
/// resolved `docker compose config --format json` service, unescaping `$$`.
#[must_use]
pub fn mounts_from_resolved(service: &Value) -> Vec<Mount> {
    let mut mounts = Vec::new();
    for item in service
        .get("volumes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(mount) = parse_resolved_volume(item) {
            mounts.push(mount);
        }
    }
    parse_tmpfs_field(service, true, &mut mounts);
    mounts
}

/// Adapter 1: validates and resolves `holo.btrfs.nocow` across every service
/// in a resolved `docker compose config --format json` document.
///
/// # Errors
///
/// Fails on invalid `holo.btrfs.nocow` syntax (naming service and line number
/// without echoing raw values) or if `data_dir` cannot be resolved.
pub fn resolve_compose(compose_json: &Value, data_dir: &Path) -> Result<Resolution> {
    let Some(services) = compose_json.get("services").and_then(Value::as_object) else {
        return Ok(Resolution::default());
    };
    let mut names: Vec<&str> = services.keys().map(String::as_str).collect();
    names.sort_unstable();

    let mut canon_data: Option<PathBuf> = None;
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    for name in names {
        let service = &services[name];
        let Some(raw) = extract_label(name, service, true)? else {
            continue;
        };
        let entries = parse_entries(name, &raw)?;
        if entries.is_empty() {
            continue;
        }
        let canon = match &canon_data {
            Some(path) => path.as_path(),
            None => canon_data.insert(existing_prefix_or_dangling(data_dir)?),
        };
        let mounts = mounts_from_resolved(service);
        resolve_entries(name, &entries, &mounts, canon, &mut targets, &mut skipped);
    }
    Ok(Resolution {
        targets: prune_targets(targets),
        skipped,
    })
}

/// Maps a Compose service name to its owning service folder in `folders` by
/// exact match or longest `<folder>-*` prefix.
#[must_use]
pub fn owning_folder_by_name<'a>(
    compose_service: &str,
    folders: &'a BTreeSet<String>,
) -> Option<&'a str> {
    if let Some(exact) = folders.get(compose_service) {
        return Some(exact.as_str());
    }
    folders
        .iter()
        .filter(|folder| {
            compose_service
                .strip_prefix(folder.as_str())
                .is_some_and(|rest| rest.starts_with('-'))
        })
        .max_by_key(|folder| folder.len())
        .map(String::as_str)
}

/// Resolves the owning service folder of `target`, checking
/// [`owning_folder_by_name`] first and falling back to the top directory name
/// beneath `canon_data` when no folder claims the Compose service name.
#[must_use]
pub fn target_service_folder<'a>(
    target: &Target,
    canon_data: &Path,
    folders: &'a BTreeSet<String>,
) -> Option<&'a str> {
    if let Some(owner) = owning_folder_by_name(&target.service, folders) {
        return Some(owner);
    }
    let first = target
        .host_path
        .strip_prefix(canon_data)
        .ok()?
        .components()
        .next()?;
    let Component::Normal(name) = first else {
        return None;
    };
    folders.get(name.to_str()?).map(String::as_str)
}

/// Resolves `holo.btrfs.nocow` for a single service or container given its
/// already-decoded label and mounts (shared by `doctor` and `restore`).
///
/// # Errors
///
/// Fails on invalid `holo.btrfs.nocow` syntax or if `data_dir` cannot be
/// resolved.
pub fn resolve_service(
    service: &str,
    label: Option<&str>,
    mounts: &[Mount],
    data_dir: &Path,
) -> Result<Resolution> {
    let Some(raw) = label else {
        return Ok(Resolution::default());
    };
    let entries = parse_entries(service, raw)?;
    if entries.is_empty() {
        return Ok(Resolution::default());
    }
    let canon_data = existing_prefix_or_dangling(data_dir)?;
    let mut targets = Vec::new();
    let mut skipped = Vec::new();
    resolve_entries(
        service,
        &entries,
        mounts,
        &canon_data,
        &mut targets,
        &mut skipped,
    );
    Ok(Resolution {
        targets: prune_targets(targets),
        skipped,
    })
}

/// Resolves `holo.btrfs.nocow` for `holo restore` without following live
/// symlinks beneath `data_dir`, returning `(app_name, relative_dir)` pairs.
///
/// Matches container paths against all container mounts (same longest-prefix
/// shadowing rules as [`resolve_service`]), then lexically strips `canon_data`
/// or `raw_data_dir` from each winning writable bind source so a live symlink
/// inside the app directory being replaced cannot redirect `+C` marking to
/// another app.
///
/// # Errors
///
/// Fails on invalid `holo.btrfs.nocow` syntax.
pub fn resolve_service_for_restore(
    service: &str,
    label: Option<&str>,
    mounts: &[Mount],
    raw_data_dir: &Path,
    canon_data: &Path,
) -> Result<Vec<(String, PathBuf)>> {
    let Some(raw) = label else {
        return Ok(Vec::new());
    };
    let entries = parse_entries(service, raw)?;
    let mut out = Vec::new();
    for entry in &entries {
        if let Some(pair) = resolve_restore_entry(entry, mounts, raw_data_dir, canon_data) {
            out.push(pair);
        }
    }
    Ok(out)
}

fn resolve_restore_entry(
    entry: &Entry,
    mounts: &[Mount],
    raw_data_dir: &Path,
    canon_data: &Path,
) -> Option<(String, PathBuf)> {
    let mount = winning_mount(&entry.path, mounts)?;
    let MountKind::Bind {
        source,
        read_only: false,
    } = &mount.kind
    else {
        return None;
    };
    let rel_bind = strip_data_dir_for_restore(source, raw_data_dir, canon_data)?;
    // Match deployment: a bind rooted at `data_dir` itself is not strictly
    // inside `data_dir`.
    if rel_bind.as_os_str().is_empty() {
        return None;
    }
    let suffix = entry.path.strip_prefix(&mount.target).ok()?;
    let rel_full = if suffix.as_os_str().is_empty() {
        rel_bind
    } else {
        rel_bind.join(suffix)
    };
    let mut parts = rel_full.components();
    let Component::Normal(app) = parts.next()? else {
        return None;
    };
    let app_name = app.to_str()?.to_owned();
    let sub: PathBuf = parts.collect();
    let rel_dir = if sub.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        sub
    };
    Some((app_name, rel_dir))
}

/// Strips `data_dir` from `source` for restore without following symlinks
/// beneath `data_dir`, while still honoring stable host aliases (e.g.
/// `/alias -> /data`) outside the restored tree.
fn strip_data_dir_for_restore(
    source: &Path,
    raw_data_dir: &Path,
    canon_data: &Path,
) -> Option<PathBuf> {
    let normalized = normalize_host_path(source)?;
    if let Ok(rel) = normalized
        .strip_prefix(canon_data)
        .or_else(|_| normalized.strip_prefix(raw_data_dir))
    {
        return Some(rel.to_path_buf());
    }
    let mut prefix = PathBuf::new();
    let mut iter = normalized.components();
    while let Some(comp) = iter.next() {
        prefix.push(comp.as_os_str());
        if matches!(comp, Component::RootDir) {
            continue;
        }
        let Ok(canon) = prefix.canonicalize() else {
            continue;
        };
        if let Ok(inner) = canon.strip_prefix(canon_data) {
            let tail = iter.as_path();
            return Some(if tail.as_os_str().is_empty() {
                inner.to_path_buf()
            } else {
                inner.join(tail)
            });
        }
    }
    None
}

fn normalize_host_path(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }
    out.is_absolute().then_some(out)
}

/// Adapter 2: validates `holo.btrfs.nocow` across every service of an
/// uninterpolated template (`docker compose config --no-interpolate
/// --no-path-resolution --format json`).
///
/// Literal entries without `$` must resolve across all `volumes` and `tmpfs`
/// mounts to a writable bind mount under `${HOLO_DATA_DIR}/`. Error messages
/// name service and line number without echoing raw values.
///
/// # Errors
///
/// Fails when any entry has invalid syntax or any literal entry does not map
/// to a writable bind mount under `${HOLO_DATA_DIR}/`.
pub fn check_template(compose_json: &Value) -> Result<()> {
    let Some(services) = compose_json.get("services").and_then(Value::as_object) else {
        return Ok(());
    };
    let mut names: Vec<&str> = services.keys().map(String::as_str).collect();
    names.sort_unstable();
    for name in names {
        check_template_service(name, &services[name])?;
    }
    Ok(())
}

fn check_template_service(name: &str, service: &Value) -> Result<()> {
    let Some(raw) = extract_label(name, service, false)? else {
        return Ok(());
    };
    let entries = parse_entries(name, &raw)?;
    if entries.is_empty() {
        return Ok(());
    }
    let mounts = mounts_from_template(service);
    for entry in entries {
        if entry.path.to_string_lossy().contains('$') {
            continue;
        }
        check_template_entry(name, &entry, &mounts)?;
    }
    Ok(())
}

fn check_template_entry(service: &str, entry: &Entry, mounts: &[Mount]) -> Result<()> {
    let line = entry.line;
    match winning_mount(&entry.path, mounts) {
        None => bail!(
            "service `{service}`: `{LABEL}` entry on line {line} does not map to a writable bind mount under `{TEMPLATE_DATA_DIR}`"
        ),
        Some(Mount {
            kind: MountKind::Other(kind),
            ..
        }) => bail!(
            "service `{service}`: `{LABEL}` entry on line {line} is shadowed by a {kind} mount"
        ),
        Some(Mount {
            kind: MountKind::Bind {
                read_only: true, ..
            },
            ..
        }) => bail!(
            "service `{service}`: `{LABEL}` entry on line {line} maps to a read-only bind mount"
        ),
        Some(Mount {
            kind:
                MountKind::Bind {
                    source,
                    read_only: false,
                },
            ..
        }) => {
            if !is_template_data_dir_source(&source.to_string_lossy()) {
                bail!(
                    "service `{service}`: `{LABEL}` entry on line {line} does not map to a writable bind mount under `{TEMPLATE_DATA_DIR}`"
                );
            }
            Ok(())
        }
    }
}

/// Adapter 3: parses one line emitted by
/// `docker inspect --format '{{json .Name}} {{json .Mounts}} {{json .HostConfig.Tmpfs}} {{json (index .Config.Labels "holo.btrfs.nocow")}}'`.
///
/// Does not call `compose::unescape`, because Docker stores already-unescaped
/// runtime strings.
///
/// # Errors
///
/// Fails when the line does not contain four valid JSON values with expected
/// types.
pub fn parse_inspect_line(line: &str) -> Result<InspectContainer> {
    let values: Vec<Value> = serde_json::Deserializer::from_str(line)
        .into_iter::<Value>()
        .collect::<std::result::Result<_, _>>()
        .context("failed to parse docker inspect JSON output")?;
    let [name_val, mounts_val, tmpfs_val, label_val] = values.as_slice() else {
        bail!(
            "unexpected docker inspect output (expected 4 JSON fields, got {})",
            values.len()
        );
    };
    let name = name_val
        .as_str()
        .context("missing container name in docker inspect output")?
        .trim_start_matches('/')
        .to_owned();
    let mounts = mounts_from_inspect(mounts_val, tmpfs_val);
    let label = match label_val {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) => Some(s.clone()),
        _ => bail!("invalid `{LABEL}` JSON value in docker inspect output"),
    };
    Ok(InspectContainer {
        name,
        label,
        mounts,
    })
}

fn mounts_from_inspect(mounts_val: &Value, tmpfs_val: &Value) -> Vec<Mount> {
    let mut mounts = Vec::new();
    for item in mounts_val.as_array().into_iter().flatten() {
        if let Some(mount) = parse_inspect_mount(item) {
            mounts.push(mount);
        }
    }
    for key in tmpfs_val
        .as_object()
        .into_iter()
        .flat_map(serde_json::Map::keys)
    {
        if let Some(target) = normalize_mount_target(key) {
            mounts.push(Mount {
                target,
                kind: MountKind::Other("tmpfs"),
            });
        }
    }
    mounts
}

fn parse_inspect_mount(item: &Value) -> Option<Mount> {
    let dest = item.get("Destination").and_then(Value::as_str)?;
    let target = normalize_mount_target(dest)?;
    let kind = match item.get("Type").and_then(Value::as_str) {
        Some("bind") => {
            let source = item.get("Source").and_then(Value::as_str)?;
            let read_only = !item.get("RW").and_then(Value::as_bool).unwrap_or(false);
            MountKind::Bind {
                source: PathBuf::from(source),
                read_only,
            }
        }
        Some("tmpfs") => MountKind::Other("tmpfs"),
        _ => MountKind::Other("volume"),
    };
    Some(Mount { target, kind })
}

fn parse_resolved_volume(item: &Value) -> Option<Mount> {
    if let Some(spec) = item.as_str() {
        return parse_volume_shorthand(&compose::unescape(spec), false);
    }
    let target_raw = item.get("target").and_then(Value::as_str)?;
    let target = normalize_mount_target(&compose::unescape(target_raw))?;
    let kind = match item.get("type").and_then(Value::as_str) {
        Some("bind") => {
            let source = item
                .get("source")
                .and_then(Value::as_str)
                .map(compose::unescape)?;
            let read_only = item
                .get("read_only")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            MountKind::Bind {
                source: PathBuf::from(source),
                read_only,
            }
        }
        Some("tmpfs") => MountKind::Other("tmpfs"),
        _ => MountKind::Other("volume"),
    };
    Some(Mount { target, kind })
}

fn mounts_from_template(service: &Value) -> Vec<Mount> {
    let mut mounts = Vec::new();
    for item in service
        .get("volumes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(mount) = parse_template_volume(item) {
            mounts.push(mount);
        }
    }
    parse_tmpfs_field(service, false, &mut mounts);
    mounts
}

fn parse_template_volume(item: &Value) -> Option<Mount> {
    if let Some(spec) = item.as_str() {
        return parse_volume_shorthand(spec, true);
    }
    let target_raw = item.get("target").and_then(Value::as_str)?;
    let target = normalize_mount_target(target_raw)?;
    let ty = item.get("type").and_then(Value::as_str);
    let source = item.get("source").and_then(Value::as_str).unwrap_or("");
    // In uninterpolated Compose, `read_only` may be a variable; only an absent
    // field or explicit `false` guarantees writability.
    let read_only = !matches!(item.get("read_only"), None | Some(Value::Bool(false)));
    let kind = match ty {
        Some("tmpfs") => MountKind::Other("tmpfs"),
        // Short-syntax `${HOLO_DATA_DIR}/app:/config` is typed as `volume` when
        // Compose runs with `--no-interpolate --no-path-resolution`.
        Some("bind") => MountKind::Bind {
            source: PathBuf::from(source),
            read_only,
        },
        Some("volume") if source.starts_with(TEMPLATE_DATA_DIR) => MountKind::Bind {
            source: PathBuf::from(source),
            read_only,
        },
        _ => MountKind::Other("volume"),
    };
    Some(Mount { target, kind })
}

fn parse_volume_shorthand(spec: &str, template_mode: bool) -> Option<Mount> {
    let mut parts = spec.splitn(3, ':');
    let first = parts.next()?;
    let Some(second) = parts.next() else {
        // Anonymous volume: `/target`
        return Some(Mount {
            target: normalize_mount_target(first)?,
            kind: MountKind::Other("volume"),
        });
    };
    let target = normalize_mount_target(second)?;
    let opts = parts.next().unwrap_or("");
    let read_only = opts.split(',').any(|opt| opt == "ro");
    let is_bind = first.starts_with('/')
        || first.starts_with('.')
        || first.starts_with('~')
        || (template_mode && first.starts_with(TEMPLATE_DATA_DIR));
    let kind = if is_bind {
        MountKind::Bind {
            source: PathBuf::from(first),
            read_only,
        }
    } else {
        MountKind::Other("volume")
    };
    Some(Mount { target, kind })
}

fn parse_tmpfs_field(service: &Value, unescape: bool, out: &mut Vec<Mount>) {
    match service.get("tmpfs") {
        Some(Value::String(spec)) => push_tmpfs(spec, unescape, out),
        Some(Value::Array(items)) => {
            for item in items.iter().filter_map(Value::as_str) {
                push_tmpfs(item, unescape, out);
            }
        }
        _ => {}
    }
}

fn push_tmpfs(spec: &str, unescape: bool, out: &mut Vec<Mount>) {
    let decoded = decode(spec, unescape);
    let dest = decoded.split_once(':').map_or(decoded.as_str(), |(t, _)| t);
    if let Some(target) = normalize_mount_target(dest) {
        out.push(Mount {
            target,
            kind: MountKind::Other("tmpfs"),
        });
    }
}

fn resolve_entries(
    service: &str,
    entries: &[Entry],
    mounts: &[Mount],
    canon_data: &Path,
    targets: &mut Vec<Target>,
    skipped: &mut Vec<Skipped>,
) {
    for entry in entries {
        match resolve_one(service, entry, mounts, canon_data) {
            Ok(target) => targets.push(target),
            Err(reason) => skipped.push(Skipped {
                service: service.to_owned(),
                line: entry.line,
                container_path: entry.path.clone(),
                reason,
            }),
        }
    }
}

fn resolve_one(
    service: &str,
    entry: &Entry,
    mounts: &[Mount],
    canon_data: &Path,
) -> std::result::Result<Target, SkipReason> {
    let mount = winning_mount(&entry.path, mounts).ok_or(SkipReason::Unmapped)?;
    let (source, read_only) = match &mount.kind {
        MountKind::Other(kind) => return Err(SkipReason::Shadowed(kind)),
        MountKind::Bind { source, read_only } => (source, *read_only),
    };
    if read_only {
        return Err(SkipReason::ReadOnly);
    }
    if has_parent_dir(source) {
        return Err(SkipReason::InvalidBindSource);
    }
    let clean_source = strip_cur_dir(source);
    let bind_source =
        existing_prefix_or_dangling(&clean_source).map_err(|_| SkipReason::InvalidBindSource)?;
    if has_parent_dir(&bind_source) {
        return Err(SkipReason::InvalidBindSource);
    }
    if !bind_source.starts_with(canon_data) || bind_source == canon_data {
        return Err(SkipReason::OutsideDataDir);
    }
    let suffix = entry
        .path
        .strip_prefix(&mount.target)
        .map_err(|_| SkipReason::Unmapped)?;
    let host_path = if suffix.as_os_str().is_empty() {
        bind_source.clone()
    } else {
        bind_source.join(suffix)
    };
    Ok(Target {
        service: service.to_owned(),
        container_path: entry.path.clone(),
        bind_source,
        host_path,
    })
}

/// Picks the mount whose `target` has the longest component-wise prefix of
/// `container_path`. On an exact target tie, a non-writable-bind mount wins so
/// shadowing is never missed.
fn winning_mount<'a>(container_path: &Path, mounts: &'a [Mount]) -> Option<&'a Mount> {
    let mut best: Option<(usize, bool, &'a Mount)> = None;
    for mount in mounts {
        if !container_path.starts_with(&mount.target) {
            continue;
        }
        let depth = mount.target.components().count();
        let shadows = !matches!(
            mount.kind,
            MountKind::Bind {
                read_only: false,
                ..
            }
        );
        let replaces = match best {
            None => true,
            Some((best_depth, best_shadows, _)) => {
                depth > best_depth || (depth == best_depth && shadows && !best_shadows)
            }
        };
        if replaces {
            best = Some((depth, shadows, mount));
        }
    }
    best.map(|(_, _, mount)| mount)
}

/// Prunes duplicates and nested descendants on the same filesystem mount,
/// returning targets sorted by `host_path`. Descendants on a different device
/// or btrfs boundary (for example a btrfs submount under an ext4 parent) are
/// kept so they are still inspected independently.
#[must_use]
pub fn prune_targets(mut targets: Vec<Target>) -> Vec<Target> {
    targets.sort_by(|a, b| {
        a.host_path
            .components()
            .count()
            .cmp(&b.host_path.components().count())
            .then_with(|| a.host_path.cmp(&b.host_path))
            .then_with(|| a.service.cmp(&b.service))
    });
    let mut kept: Vec<Target> = Vec::with_capacity(targets.len());
    for candidate in targets {
        let covered = kept.iter().any(|ancestor| {
            candidate.host_path == ancestor.host_path
                || (candidate.host_path.starts_with(&ancestor.host_path)
                    && same_fs_boundary(&ancestor.host_path, &candidate.host_path))
        });
        if covered {
            continue;
        }
        kept.push(candidate);
    }
    kept.sort_by(|a, b| a.host_path.cmp(&b.host_path));
    kept
}

fn same_fs_boundary(ancestor: &Path, descendant: &Path) -> bool {
    let Some((parent_path, parent_dev)) = deepest_existing_dev(ancestor) else {
        return true;
    };
    let Some((child_path, child_dev)) = deepest_existing_dev(descendant) else {
        return true;
    };
    if parent_dev != child_dev {
        return false;
    }
    match (is_btrfs_statfs(&parent_path), is_btrfs_statfs(&child_path)) {
        (Ok(a), Ok(b)) => a == b,
        _ => true,
    }
}

fn deepest_existing_dev(path: &Path) -> Option<(PathBuf, u64)> {
    let mut cur = path;
    loop {
        if let Ok(meta) = fs::symlink_metadata(cur) {
            return Some((cur.to_path_buf(), meta.dev()));
        }
        cur = cur.parent()?;
    }
}

/// Normalizes an absolute container path for `holo.btrfs.nocow`.
/// Rejects relative paths, `/`, `..`, and NUL bytes.
fn normalize_container_path(text: &str) -> Option<PathBuf> {
    let segments = normalize_segments(text)?;
    if segments.is_empty() {
        return None;
    }
    Some(build_absolute(&segments))
}

/// Normalizes an absolute container mount destination (allowing `/`).
fn normalize_mount_target(text: &str) -> Option<PathBuf> {
    let segments = normalize_segments(text)?;
    Some(build_absolute(&segments))
}

fn normalize_segments(text: &str) -> Option<Vec<&str>> {
    if text.contains('\0') || !text.starts_with('/') {
        return None;
    }
    let mut segments = Vec::new();
    for part in text.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            normal => segments.push(normal),
        }
    }
    Some(segments)
}

fn build_absolute(segments: &[&str]) -> PathBuf {
    let mut out = PathBuf::from("/");
    for segment in segments {
        out.push(segment);
    }
    out
}

fn is_template_data_dir_source(source: &str) -> bool {
    source.strip_prefix(TEMPLATE_DATA_DIR).is_some_and(|rest| {
        !rest.contains('$')
            && !rest.split('/').any(|part| part == "..")
            && rest.split('/').any(|part| !matches!(part, "" | "."))
    })
}

fn has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| component == Component::ParentDir)
}

fn strip_cur_dir(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        if component != Component::CurDir {
            out.push(component.as_os_str());
        }
    }
    out
}

fn decode(text: &str, unescape: bool) -> String {
    if unescape {
        compose::unescape(text)
    } else {
        text.to_owned()
    }
}

fn invalid_entry_error(service: &str, line: usize) -> anyhow::Error {
    anyhow!(
        "service `{service}`: invalid `{LABEL}` entry on line {line}; use an absolute container directory path without `..` or NUL"
    )
}

impl fmt::Display for SkipReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unmapped => f.write_str("unmapped"),
            Self::Shadowed(kind) => write!(f, "shadowed by {kind}"),
            Self::ReadOnly => f.write_str("read-only"),
            Self::OutsideDataDir => f.write_str("outside data_dir"),
            Self::InvalidBindSource => f.write_str("invalid bind source"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    proptest::proptest! {
        #[test]
        fn proptest_nocow_paths_normalize_without_losing_label_line_numbers(
            parts in proptest::collection::vec("[a-z]{1,12}", 1..8), blank in 0..12usize,
        ) {
            let prefix = "\n".repeat(blank);
            let raw = format!("{prefix}  //{}/  \n", parts.join("//./"));
            let entries = parse_entries("web", &raw).unwrap();
            assert_eq!(
                entries,
                [Entry { line: blank + 1, path: PathBuf::from(format!("/{}", parts.join("/"))) }]
            );
            let invalid = format!("{prefix}/{}/../private-token", parts.join("/"));
            let err = parse_entries("web", &invalid).unwrap_err().to_string();
            assert!(err.contains(&format!("line {};", blank + 1)));
            assert!(!err.contains("private-token"));
        }

        #[test]
        fn proptest_restore_obeys_nested_mounts_without_hiding_similar_siblings(
            child in "[a-z]{1,12}", leaf in "[a-z]{1,12}", reverse in proptest::bool::ANY,
        ) {
            let mut mounts = [
                Mount {
                    target: "/config".into(),
                    kind: MountKind::Bind { source: "/data/web".into(), read_only: false },
                },
                Mount {
                    target: format!("/config/{child}").into(),
                    kind: MountKind::Other("tmpfs"),
                },
            ];
            if reverse {
                mounts.reverse();
            }
            let label = format!("/config/{child}/{leaf}\n/config/{child}-old/{leaf}");
            let root = Path::new("/data");
            let targets =
                resolve_service_for_restore("web", Some(&label), &mounts, root, root).unwrap();
            assert_eq!(targets, [("web".into(), PathBuf::from(format!("{child}-old/{leaf}")))]);
        }
    }

    #[test]
    fn parses_multiline_entries_and_normalizes_paths() {
        let entries = parse_entries(
            "plex",
            "\n  /config/Library/Application Support/Plex Media Server/Plug-in Support/Databases/ \n\n /config/./wal//sub \n",
        )
        .unwrap();
        assert_eq!(
            entries,
            [
                Entry {
                    line: 2,
                    path: PathBuf::from(
                        "/config/Library/Application Support/Plex Media Server/Plug-in Support/Databases"
                    ),
                },
                Entry {
                    line: 4,
                    path: PathBuf::from("/config/wal/sub"),
                },
            ]
        );
    }

    #[test]
    fn empty_and_none_disable_the_label() {
        for raw in ["", "   \n\t\n", "none", "  none  \n"] {
            assert_eq!(parse_entries("plex", raw).unwrap(), []);
        }
    }

    #[test]
    fn invalid_entries_fail_with_line_and_never_echo_raw_value() {
        for (raw, expected_line, forbidden) in [
            ("../secret-dir", 1, "secret-dir"),
            ("relative/secret-path", 1, "secret-path"),
            ("/config/ok\n/config/../secret-two", 2, "secret-two"),
            ("/config/ok\n/", 2, "ok"),
            ("/config/ok\n/./", 2, "ok"),
            ("/config/ok\n/bad\0secret", 2, "secret"),
            ("/config/ok\nnone", 2, "none"),
        ] {
            let err = parse_entries("plex", raw).unwrap_err().to_string();
            assert!(err.contains("service `plex`"), "{err}");
            assert!(err.contains(&format!("line {expected_line}")), "{err}");
            assert!(!err.contains(forbidden), "leaked `{forbidden}` in: {err}");
        }
    }

    #[test]
    fn extracts_map_and_list_labels_and_handles_unescape() {
        let map_svc = json!({"labels": {"holo.btrfs.nocow": "/config/db$$1"}});
        assert_eq!(
            extract_label("app", &map_svc, true).unwrap(),
            Some("/config/db$1".to_owned())
        );
        assert_eq!(
            extract_label("app", &map_svc, false).unwrap(),
            Some("/config/db$$1".to_owned())
        );

        let list_svc = json!({"labels": [
            "other=1",
            "holo.btrfs.nocow=/config/a",
            "holo.btrfs.nocow=/config/b"
        ]});
        assert_eq!(
            extract_label("app", &list_svc, false).unwrap(),
            Some("/config/b".to_owned())
        );

        let bad_type = json!({"labels": {"holo.btrfs.nocow": 42}});
        let err = extract_label("app", &bad_type, true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("line 1") && !err.contains("42"), "{err}");
    }

    #[test]
    fn longest_prefix_wins_and_shadowing_blocks_fallback() {
        let tmp = TempDir::new().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let compose = json!({
            "services": {
                "app": {
                    "labels": {
                        "holo.btrfs.nocow": "/config/db/data\n/config/tmp/work\n/config/ro/sub\n/config/vol/sub\n/external/db"
                    },
                    "volumes": [
                        {"type": "bind", "source": data.join("app/config"), "target": "/config"},
                        {"type": "bind", "source": data.join("app/db"), "target": "/config/db"},
                        {"type": "bind", "source": data.join("app/ro"), "target": "/config/ro", "read_only": true},
                        {"type": "volume", "source": "named_vol", "target": "/config/vol"},
                        {"type": "bind", "source": "/srv/other", "target": "/external"}
                    ],
                    "tmpfs": ["/config/tmp:rw,size=64m"]
                }
            }
        });
        let res = resolve_compose(&compose, &data).unwrap();
        assert_eq!(
            res.targets,
            [Target {
                service: "app".to_owned(),
                container_path: PathBuf::from("/config/db/data"),
                bind_source: data.join("app/db"),
                host_path: data.join("app/db/data"),
            }]
        );
        let reasons: Vec<(&Path, &SkipReason)> = res
            .skipped
            .iter()
            .map(|s| (s.container_path.as_path(), &s.reason))
            .collect();
        assert_eq!(
            reasons,
            [
                (
                    Path::new("/config/tmp/work"),
                    &SkipReason::Shadowed("tmpfs")
                ),
                (Path::new("/config/ro/sub"), &SkipReason::ReadOnly),
                (
                    Path::new("/config/vol/sub"),
                    &SkipReason::Shadowed("volume")
                ),
                (Path::new("/external/db"), &SkipReason::OutsideDataDir),
            ]
        );
    }

    #[test]
    fn prunes_overlapping_descendants_and_canonicalizes_symlinked_bind_source() {
        let tmp = TempDir::new().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        fs::create_dir_all(data.join("app/config")).unwrap();
        symlink(data.join("app"), data.join("alias")).unwrap();

        let compose = json!({
            "services": {
                "app": {
                    "labels": {"holo.btrfs.nocow": "/config/db/wal\n/config/db"},
                    "volumes": [
                        {"type": "bind", "source": data.join("alias/config"), "target": "/config"}
                    ]
                }
            }
        });
        let res = resolve_compose(&compose, &data).unwrap();
        assert_eq!(res.skipped, []);
        assert_eq!(
            res.targets,
            [Target {
                service: "app".to_owned(),
                container_path: PathBuf::from("/config/db"),
                bind_source: data.join("app/config"),
                host_path: data.join("app/config/db"),
            }]
        );
    }

    #[test]
    fn template_check_accepts_short_and_long_binds_and_rejects_shadowed() {
        let good = json!({
            "services": {
                "plex": {
                    "labels": ["holo.btrfs.nocow=/config/Databases\n/config/${VAR}"],
                    "volumes": [
                        {"type": "volume", "source": "${HOLO_DATA_DIR}/plex/config", "target": "/config"}
                    ]
                }
            }
        });
        check_template(&good).unwrap();

        let shadowed = json!({
            "services": {
                "plex": {
                    "labels": {"holo.btrfs.nocow": "/config/cache/db"},
                    "volumes": [
                        {"type": "bind", "source": "${HOLO_DATA_DIR}/plex/config", "target": "/config"}
                    ],
                    "tmpfs": ["/config/cache"]
                }
            }
        });
        let err = check_template(&shadowed).unwrap_err().to_string();
        assert!(
            err.contains("service `plex`")
                && err.contains("line 1")
                && err.contains("tmpfs")
                && !err.contains("cache"),
            "{err}"
        );
    }

    #[test]
    fn inspect_line_preserves_literal_dollars_and_reads_host_tmpfs() {
        let tmp = TempDir::new().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let src = data.join("app/config");
        let line = format!(
            r#""/plex" [{{"Type":"bind","Source":"{}","Destination":"/config","RW":true}}] {{"/config/tmp":"rw,size=64m"}} "/config/db$$dir\n/config/tmp/work""#,
            src.display()
        );
        let parsed = parse_inspect_line(&line).unwrap();
        assert_eq!(parsed.name, "plex");
        assert_eq!(
            parsed.label.as_deref(),
            Some("/config/db$$dir\n/config/tmp/work")
        );
        let res =
            resolve_service(&parsed.name, parsed.label.as_deref(), &parsed.mounts, &data).unwrap();
        assert_eq!(res.targets.len(), 1);
        assert_eq!(res.targets[0].host_path, src.join("db$$dir"));
        assert_eq!(res.skipped.len(), 1);
        assert_eq!(res.skipped[0].reason, SkipReason::Shadowed("tmpfs"));
    }

    #[test]
    fn resolves_owning_service_folder_by_prefix_and_data_dir_fallback() {
        let folders = BTreeSet::from([
            "app".to_owned(),
            "app-worker".to_owned(),
            "nextcloud".to_owned(),
        ]);
        assert_eq!(owning_folder_by_name("app", &folders), Some("app"));
        assert_eq!(owning_folder_by_name("app-db", &folders), Some("app"));
        assert_eq!(
            owning_folder_by_name("app-worker-sidecar", &folders),
            Some("app-worker")
        );
        assert_eq!(owning_folder_by_name("postgres", &folders), None);

        let data = Path::new("/opt");
        let custom = Target {
            service: "postgres".to_owned(),
            container_path: PathBuf::from("/var/lib/postgresql/data"),
            bind_source: PathBuf::from("/opt/nextcloud/pgdata"),
            host_path: PathBuf::from("/opt/nextcloud/pgdata"),
        };
        assert_eq!(
            target_service_folder(&custom, data, &folders),
            Some("nextcloud")
        );

        let orphan = Target {
            service: "postgres".to_owned(),
            container_path: PathBuf::from("/var/lib/postgresql/data"),
            bind_source: PathBuf::from("/opt/shared/pgdata"),
            host_path: PathBuf::from("/opt/shared/pgdata"),
        };
        assert_eq!(target_service_folder(&orphan, data, &folders), None);
    }

    #[test]
    fn resolve_service_for_restore_ignores_live_symlinks_inside_data_dir() {
        let tmp = TempDir::new().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let plex_cfg = data.join("plex/config");
        let other_cfg = data.join("other/config");
        fs::create_dir_all(data.join("plex")).unwrap();
        fs::create_dir_all(&other_cfg).unwrap();
        symlink(&other_cfg, &plex_cfg).unwrap();

        let mounts = vec![Mount {
            target: PathBuf::from("/config"),
            kind: MountKind::Bind {
                source: plex_cfg,
                read_only: false,
            },
        }];
        let resolved =
            resolve_service_for_restore("plex", Some("/config/Databases"), &mounts, &data, &data)
                .unwrap();
        assert_eq!(
            resolved,
            vec![("plex".to_owned(), PathBuf::from("config/Databases"))]
        );
    }

    #[test]
    fn resolve_service_for_restore_rejects_data_dir_root_and_preserves_outer_alias() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let data = root.join("real-data");
        let alias = root.join("alias-data");
        fs::create_dir_all(data.join("plex")).unwrap();
        fs::create_dir_all(data.join("other/config")).unwrap();
        symlink(&data, &alias).unwrap();
        // Live symlink inside the app tree must still NOT redirect to `other`.
        symlink(data.join("other/config"), data.join("plex/config")).unwrap();

        // Bind rooted at `data_dir` itself (or its alias) must be rejected.
        let root_bind = vec![Mount {
            target: PathBuf::from("/config"),
            kind: MountKind::Bind {
                source: data.clone(),
                read_only: false,
            },
        }];
        assert_eq!(
            resolve_service_for_restore(
                "plex",
                Some("/config/plex/Databases"),
                &root_bind,
                &data,
                &data
            )
            .unwrap(),
            Vec::new()
        );
        let alias_root_bind = vec![Mount {
            target: PathBuf::from("/config"),
            kind: MountKind::Bind {
                source: alias.clone(),
                read_only: false,
            },
        }];
        assert_eq!(
            resolve_service_for_restore(
                "plex",
                Some("/config/plex/Databases"),
                &alias_root_bind,
                &data,
                &data
            )
            .unwrap(),
            Vec::new()
        );

        // Bind through stable outer alias `/alias/plex/config` resolves to `plex`.
        let alias_app_bind = vec![Mount {
            target: PathBuf::from("/config"),
            kind: MountKind::Bind {
                source: alias.join("plex/config"),
                read_only: false,
            },
        }];
        let resolved = resolve_service_for_restore(
            "plex",
            Some("/config/Databases"),
            &alias_app_bind,
            &data,
            &data,
        )
        .unwrap();
        assert_eq!(
            resolved,
            vec![("plex".to_owned(), PathBuf::from("config/Databases"))]
        );
    }

    #[test]
    fn parse_helpers_handle_null_empty_tmpfs_and_shorthand_variants() {
        let null_line = r#""/app" [{"Type":"tmpfs","Destination":"/tmp"}] {} null"#;
        let parsed_null = parse_inspect_line(null_line).unwrap();
        assert_eq!(parsed_null.label, None);
        assert_eq!(
            parsed_null.mounts,
            [Mount {
                target: PathBuf::from("/tmp"),
                kind: MountKind::Other("tmpfs"),
            }]
        );
        let empty_line = r#""/app" [] {} """#;
        assert_eq!(parse_inspect_line(empty_line).unwrap().label, None);

        assert_eq!(
            parse_resolved_volume(&json!({"type": "tmpfs", "target": "/run"})),
            Some(Mount {
                target: PathBuf::from("/run"),
                kind: MountKind::Other("tmpfs"),
            })
        );
        assert_eq!(
            parse_template_volume(&json!({"type": "tmpfs", "target": "/run"})),
            Some(Mount {
                target: PathBuf::from("/run"),
                kind: MountKind::Other("tmpfs"),
            })
        );
        assert_eq!(
            parse_template_volume(&json!({"type": "volume", "source": "named", "target": "/data"})),
            Some(Mount {
                target: PathBuf::from("/data"),
                kind: MountKind::Other("volume"),
            })
        );

        let mut single_tmpfs = Vec::new();
        parse_tmpfs_field(&json!({"tmpfs": "/cache:rw"}), false, &mut single_tmpfs);
        assert_eq!(
            single_tmpfs,
            [Mount {
                target: PathBuf::from("/cache"),
                kind: MountKind::Other("tmpfs"),
            }]
        );
    }

    #[test]
    fn parse_volume_shorthand_classifies_binds_volumes_and_readonly_flags() {
        let cases = [
            (
                "/host/a:/cfg:ro",
                false,
                MountKind::Bind {
                    source: PathBuf::from("/host/a"),
                    read_only: true,
                },
            ),
            (
                "/host/a:/cfg:rw",
                false,
                MountKind::Bind {
                    source: PathBuf::from("/host/a"),
                    read_only: false,
                },
            ),
            (
                "./rel:/cfg",
                false,
                MountKind::Bind {
                    source: PathBuf::from("./rel"),
                    read_only: false,
                },
            ),
            (
                "~/home:/cfg",
                false,
                MountKind::Bind {
                    source: PathBuf::from("~/home"),
                    read_only: false,
                },
            ),
            (
                "${HOLO_DATA_DIR}/app:/cfg",
                true,
                MountKind::Bind {
                    source: PathBuf::from("${HOLO_DATA_DIR}/app"),
                    read_only: false,
                },
            ),
            (
                "${HOLO_DATA_DIR}/app:/cfg",
                false,
                MountKind::Other("volume"),
            ),
            ("named_vol:/cfg", true, MountKind::Other("volume")),
        ];
        for (spec, template_mode, expected_kind) in cases {
            assert_eq!(
                parse_volume_shorthand(spec, template_mode),
                Some(Mount {
                    target: PathBuf::from("/cfg"),
                    kind: expected_kind,
                }),
                "{spec} (template={template_mode})"
            );
        }
    }

    #[test]
    fn winning_mount_prefers_deeper_then_shadowing_then_first_entry() {
        let rw_a = Mount {
            target: PathBuf::from("/config"),
            kind: MountKind::Bind {
                source: PathBuf::from("/opt/a"),
                read_only: false,
            },
        };
        let rw_b = Mount {
            target: PathBuf::from("/config"),
            kind: MountKind::Bind {
                source: PathBuf::from("/opt/b"),
                read_only: false,
            },
        };
        let tmpfs = Mount {
            target: PathBuf::from("/config"),
            kind: MountKind::Other("tmpfs"),
        };
        let vol = Mount {
            target: PathBuf::from("/config"),
            kind: MountKind::Other("volume"),
        };
        let deep_rw = Mount {
            target: PathBuf::from("/config/db"),
            kind: MountKind::Bind {
                source: PathBuf::from("/opt/db"),
                read_only: false,
            },
        };

        assert_eq!(
            winning_mount(Path::new("/config/x"), &[rw_a.clone(), rw_b]),
            Some(&rw_a)
        );
        assert_eq!(
            winning_mount(Path::new("/config/x"), &[rw_a.clone(), tmpfs.clone()]),
            Some(&tmpfs)
        );
        assert_eq!(
            winning_mount(Path::new("/config/x"), &[tmpfs.clone(), rw_a]),
            Some(&tmpfs)
        );
        assert_eq!(
            winning_mount(Path::new("/config/x"), &[tmpfs.clone(), vol]),
            Some(&tmpfs)
        );
        assert_eq!(
            winning_mount(Path::new("/config/db/x"), &[tmpfs, deep_rw.clone()]),
            Some(&deep_rw)
        );
    }

    #[test]
    fn template_source_parent_dir_and_skip_reason_display_enforce_rules() {
        for (src, expected) in [
            ("${HOLO_DATA_DIR}/app", true),
            ("${HOLO_DATA_DIR}", false),
            ("${HOLO_DATA_DIR}/.", false),
            ("${HOLO_DATA_DIR}/$VAR", false),
            ("${HOLO_DATA_DIR}/../escape", false),
            ("/opt/app", false),
        ] {
            assert_eq!(is_template_data_dir_source(src), expected, "{src}");
        }
        assert!(has_parent_dir(Path::new("/opt/app/../secret")));
        assert!(!has_parent_dir(Path::new("/opt/app")));

        for (reason, expected) in [
            (SkipReason::Unmapped, "unmapped"),
            (SkipReason::Shadowed("tmpfs"), "shadowed by tmpfs"),
            (SkipReason::ReadOnly, "read-only"),
            (SkipReason::OutsideDataDir, "outside data_dir"),
            (SkipReason::InvalidBindSource, "invalid bind source"),
        ] {
            assert_eq!(reason.to_string(), expected);
        }
    }

    #[test]
    fn same_fs_boundary_and_deepest_existing_dev_detect_device_changes() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let expected_dev = fs::symlink_metadata(&root).unwrap().dev();
        assert_eq!(
            deepest_existing_dev(&root.join("missing/nested")),
            Some((root.clone(), expected_dev))
        );
        assert!(same_fs_boundary(&root, &root.join("missing")));
        assert!(!same_fs_boundary(&root, Path::new("/proc")));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn same_fs_boundary_detects_simulated_btrfs_boundary() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let non_btrfs = root.join("ext4");
        fs::create_dir(&non_btrfs).unwrap();
        let state = root.join("btrfs-state");
        fs::write(
            &state,
            format!(
                "root {}\nnonbtrfs {}\n",
                root.display(),
                non_btrfs.display()
            ),
        )
        .unwrap();
        holo_sys::btrfs::with_test_state(&state, || {
            assert!(!same_fs_boundary(&root, &non_btrfs));
            assert!(same_fs_boundary(&root, &root.join("sub")));
        });
    }
}

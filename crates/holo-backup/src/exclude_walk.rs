//! Faithful `.gitignore` pre-walk, mount-boundary detection, Restic
//! `--exclude-file` escaping, and post-backup mutable-source race checking.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, ensure};
use ignore::gitignore::Gitignore;
use tracing::warn;

use crate::restic::RawLsNode;

/// Result of collecting exact Restic `--exclude-file` patterns.
#[derive(Debug, Default)]
pub(crate) struct ExcludeWalk {
    pub patterns: Vec<String>,
    pub warnings: u64,
    pub special_warnings: Vec<String>,
    pub interrupted: bool,
}

/// Walks `root` (e.g. `/apps/<app>`) with `exclude` (`.gitignore` rules) and
/// `mounts` (from `/proc/self/mountinfo`), producing exact Restic
/// `--exclude-file` patterns with zero process-argument exposure.
pub(crate) fn walk_excludes(
    root: &Path,
    snapshot: bool,
    exclude: &Gitignore,
    mounts: &HashSet<PathBuf>,
    cancelled: Option<&AtomicBool>,
) -> Result<ExcludeWalk> {
    let meta = fs::symlink_metadata(root)
        .with_context(|| format!("inspect app folder {}", root.display()))?;
    ensure!(meta.is_dir(), "{} must be a real directory", root.display());
    let root_escaped = escape_root_path(root);
    let mut walk = ExcludeWalk::default();
    walk_dir(
        root,
        root,
        &root_escaped,
        snapshot,
        exclude,
        mounts,
        cancelled,
        &mut walk,
    )?;
    Ok(walk)
}

#[allow(clippy::too_many_arguments)]
fn walk_dir(
    root: &Path,
    dir: &Path,
    escaped_dir: &std::result::Result<String, String>,
    snapshot: bool,
    exclude: &Gitignore,
    mounts: &HashSet<PathBuf>,
    cancelled: Option<&AtomicBool>,
    walk: &mut ExcludeWalk,
) -> Result<()> {
    if cancelled.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        walk.interrupted = true;
        return Ok(());
    }
    let entries = match read_dir_entries(dir) {
        Ok(entries) => entries,
        Err(err) if dir != root && is_not_found(&err) => {
            warn!("{} removed while read", dir.display());
            walk.warnings += 1;
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    let mut preserved_names: Vec<String> = Vec::new();
    let mut non_utf8_preserved: Vec<Vec<u8>> = Vec::new();
    let mut excluded_entries: Vec<ExcludedEntry> = Vec::new();
    let mut subdirs: Vec<(PathBuf, std::ffi::OsString)> = Vec::new();
    classify_entries(
        root,
        entries,
        snapshot,
        exclude,
        mounts,
        &mut preserved_names,
        &mut non_utf8_preserved,
        &mut excluded_entries,
        &mut subdirs,
        walk,
    )?;
    emit_excluded(
        root,
        escaped_dir,
        &excluded_entries,
        &preserved_names,
        &non_utf8_preserved,
        walk,
    )?;
    for (subdir, name) in subdirs {
        let child_escaped = extend_escaped_dir(
            escaped_dir,
            &name,
            &preserved_names,
            &non_utf8_preserved,
            &subdir,
        );
        walk_dir(
            root,
            &subdir,
            &child_escaped,
            snapshot,
            exclude,
            mounts,
            cancelled,
            walk,
        )?;
        if walk.interrupted {
            return Ok(());
        }
    }
    Ok(())
}

struct DirChild {
    path: PathBuf,
    name: std::ffi::OsString,
    meta: Metadata,
}

struct ExcludedEntry {
    path: PathBuf,
    name: std::ffi::OsString,
    keep_dir_empty: bool,
}

fn read_dir_entries(dir: &Path) -> Result<Vec<DirChild>> {
    read_dir_entries_with(dir, |path| fs::symlink_metadata(path))
}

fn read_dir_entries_with(
    dir: &Path,
    mut metadata: impl FnMut(&Path) -> std::io::Result<Metadata>,
) -> Result<Vec<DirChild>> {
    let mut children = Vec::new();
    for item in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let item = item.with_context(|| format!("read entry in {}", dir.display()))?;
        let path = item.path();
        let meta = match metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(err).with_context(|| format!("inspect {}", path.display())),
        };
        children.push(DirChild {
            path,
            name: item.file_name(),
            meta,
        });
    }
    children.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(children)
}

#[allow(clippy::too_many_arguments)]
fn classify_entries(
    root: &Path,
    entries: Vec<DirChild>,
    snapshot: bool,
    exclude: &Gitignore,
    mounts: &HashSet<PathBuf>,
    preserved_names: &mut Vec<String>,
    non_utf8_preserved: &mut Vec<Vec<u8>>,
    excluded_entries: &mut Vec<ExcludedEntry>,
    subdirs: &mut Vec<(PathBuf, std::ffi::OsString)>,
    walk: &mut ExcludeWalk,
) -> Result<()> {
    for child in entries {
        let mounted = mounts.contains(&child.path);
        let rel = child.path.strip_prefix(root).unwrap_or(&child.path);
        let is_dir = child.meta.is_dir();
        let ignored = exclude.matched(rel, is_dir).is_ignore();
        if handle_special_or_excluded(
            &child,
            rel,
            snapshot,
            mounted,
            ignored,
            preserved_names,
            non_utf8_preserved,
            excluded_entries,
            walk,
        )? {
            continue;
        }
        if snapshot {
            check_snapshot_inode(&child.path, is_dir, entry_inode(&child.path, &child.meta))?;
        }
        record_preserved_name(&child.name, preserved_names, non_utf8_preserved);
        if is_dir {
            subdirs.push((child.path, child.name));
        }
    }
    Ok(())
}

fn record_preserved_name(
    name: &std::ffi::OsStr,
    preserved_names: &mut Vec<String>,
    non_utf8_preserved: &mut Vec<Vec<u8>>,
) {
    use std::os::unix::ffi::OsStrExt as _;
    match name.to_str() {
        Some(text) => preserved_names.push(text.to_owned()),
        None => non_utf8_preserved.push(name.as_bytes().to_vec()),
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_special_or_excluded(
    child: &DirChild,
    rel: &Path,
    snapshot: bool,
    mounted: bool,
    ignored: bool,
    preserved_names: &mut Vec<String>,
    non_utf8_preserved: &mut Vec<Vec<u8>>,
    excluded_entries: &mut Vec<ExcludedEntry>,
    walk: &mut ExcludeWalk,
) -> Result<bool> {
    use std::os::unix::ffi::OsStrExt as _;
    let ty = child.meta.file_type();
    let is_special = !ty.is_file() && !ty.is_dir() && !ty.is_symlink();
    let needs_exclude = mounted || ignored || is_special;
    if !snapshot && needs_exclude && rel.as_os_str().as_bytes().contains(&b'\n') {
        // Restic's `--exclude-file` is newline-delimited, so a pre-walk wildcard
        // (`?`/`[^...]`) on a mutable source could swallow a sibling created
        // before Restic scans, while deferring would read and upload excluded
        // bytes. Fail closed before Restic runs.
        anyhow::bail!(
            "cannot safely exclude path {} containing a newline during live or stopped backup; \
             use a btrfs snapshot or rename the entry",
            child.path.display()
        );
    }
    if mounted {
        warn!("skip mount point {}", child.path.display());
        walk.warnings += 1;
        if ty.is_dir() {
            record_preserved_name(&child.name, preserved_names, non_utf8_preserved);
        }
        excluded_entries.push(ExcludedEntry {
            path: child.path.clone(),
            name: child.name.clone(),
            keep_dir_empty: ty.is_dir(),
        });
        return Ok(true);
    }
    if ignored {
        if ty.is_dir() {
            record_preserved_name(&child.name, preserved_names, non_utf8_preserved);
        }
        excluded_entries.push(ExcludedEntry {
            path: child.path.clone(),
            name: child.name.clone(),
            keep_dir_empty: ty.is_dir(),
        });
        return Ok(true);
    }
    if is_special {
        if !ty.is_socket() {
            warn!("skip special file {}", child.path.display());
            walk.warnings += 1;
        }
        excluded_entries.push(ExcludedEntry {
            path: child.path.clone(),
            name: child.name.clone(),
            keep_dir_empty: false,
        });
        return Ok(true);
    }
    Ok(false)
}

fn emit_excluded(
    root: &Path,
    escaped_parent: &std::result::Result<String, String>,
    excluded: &[ExcludedEntry],
    preserved_siblings: &[String],
    non_utf8_preserved: &[Vec<u8>],
    walk: &mut ExcludeWalk,
) -> Result<()> {
    if excluded.is_empty() {
        return Ok(());
    }
    let parent_escaped = match escaped_parent {
        Ok(escaped) => escaped,
        Err(reason) => anyhow::bail!("{reason}"),
    };
    for entry in excluded {
        ensure!(
            entry.path != root,
            "refusing to exclude app root {}",
            root.display()
        );
        let name = entry.name.to_str().with_context(|| {
            format!(
                "cannot represent excluded non-UTF-8 path {} in restic exclude file",
                entry.path.display()
            )
        })?;
        let comp = escape_component(name, preserved_siblings, non_utf8_preserved, &entry.path)?;
        let pattern = if entry.keep_dir_empty {
            format!("{parent_escaped}/{comp}/*")
        } else {
            format!("{parent_escaped}/{comp}")
        };
        walk.patterns.push(pattern);
    }
    Ok(())
}

type RawChild<'a> = (&'a RawLsNode, &'a [u8]);
type ParentGroups<'a> = BTreeMap<(usize, Vec<u8>), Vec<RawChild<'a>>>;

/// Checks a mutable-source (`live` or `stopped`) snapshot's exact raw-byte
/// nodes against `exclude` and special file types, returning exact
/// `--exclude-file` patterns to pass to `restic rewrite --forget` if any
/// raced entry snuck in between the pre-walk and Restic's scan.
///
/// Fails closed if any raced excluded/special entry (or its ancestor) contains
/// non-UTF-8 bytes that cannot be represented in Restic's UTF-8 exclude file.
pub(crate) fn find_raced_excludes(
    app_root: &str,
    nodes: &[RawLsNode],
    exclude: &Gitignore,
) -> Result<ExcludeWalk> {
    let root = app_root.trim_end_matches('/');
    let mut by_parent: ParentGroups<'_> = BTreeMap::new();
    let mut dir_has_children: BTreeSet<Vec<u8>> = BTreeSet::new();
    for node in nodes {
        if node.raw_rel.is_empty() {
            continue;
        }
        let (parent, name) = split_parent_name_bytes(&node.raw_rel);
        let depth = if parent.is_empty() {
            0
        } else {
            parent.split(|&b| b == b'/').count()
        };
        dir_has_children.insert(parent.to_vec());
        by_parent
            .entry((depth, parent.to_vec()))
            .or_default()
            .push((node, name));
    }

    let mut walk = ExcludeWalk::default();
    let mut excluded_dirs: Vec<Vec<u8>> = Vec::new();
    let mut escaped_parents: BTreeMap<Vec<u8>, std::result::Result<String, String>> =
        BTreeMap::new();
    escaped_parents.insert(Vec::new(), escape_root_path(Path::new(root)));
    for ((_, parent), children) in by_parent {
        if is_under_excluded_dir(&parent, &excluded_dirs) {
            continue;
        }
        let parent_escaped = escaped_parents
            .get(&parent)
            .cloned()
            .unwrap_or_else(|| escape_rel_parent_fallback(root, &parent));
        collect_raced_in_dir(
            root,
            &parent_escaped,
            &children,
            &dir_has_children,
            exclude,
            &mut excluded_dirs,
            &mut escaped_parents,
            &mut walk,
        )?;
    }
    Ok(walk)
}

fn is_under_excluded_dir(parent: &[u8], excluded_dirs: &[Vec<u8>]) -> bool {
    excluded_dirs.iter().any(|ancestor| {
        parent
            .strip_prefix(ancestor.as_slice())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"/"))
    })
}

fn escape_rel_parent_fallback(root: &str, parent: &[u8]) -> std::result::Result<String, String> {
    let Ok(rel_str) = std::str::from_utf8(parent) else {
        return Err(format!(
            "cannot exclude raced path under non-UTF-8 directory {root}/{}",
            String::from_utf8_lossy(parent)
        ));
    };
    let full = if rel_str.is_empty() {
        root.to_owned()
    } else {
        format!("{root}/{rel_str}")
    };
    escape_path_fallback(&full)
}

#[allow(clippy::too_many_arguments)]
fn collect_raced_in_dir(
    root: &str,
    parent_escaped: &std::result::Result<String, String>,
    children: &[(&RawLsNode, &[u8])],
    dir_has_children: &BTreeSet<Vec<u8>>,
    exclude: &Gitignore,
    excluded_dirs: &mut Vec<Vec<u8>>,
    escaped_parents: &mut BTreeMap<Vec<u8>, std::result::Result<String, String>>,
    walk: &mut ExcludeWalk,
) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let mut kept_siblings = Vec::new();
    let mut non_utf8_preserved = Vec::new();
    let mut kept_dirs = Vec::new();
    let mut raced = Vec::new();
    for &(node, name) in children {
        let is_kept = classify_raced_node(
            root,
            node,
            name,
            dir_has_children,
            exclude,
            excluded_dirs,
            &mut kept_siblings,
            &mut non_utf8_preserved,
            &mut raced,
            walk,
        );
        if is_kept && node.kind == "dir" {
            kept_dirs.push((node, name));
        }
    }
    for (node, name) in kept_dirs {
        let full_display = format!("{root}/{}", String::from_utf8_lossy(&node.raw_rel));
        let child_escaped = extend_escaped_dir(
            parent_escaped,
            OsStr::from_bytes(name),
            &kept_siblings,
            &non_utf8_preserved,
            Path::new(&full_display),
        );
        escaped_parents.insert(node.raw_rel.clone(), child_escaped);
    }
    emit_raced_patterns(
        root,
        parent_escaped,
        &raced,
        &kept_siblings,
        &non_utf8_preserved,
        walk,
    )
}

#[allow(clippy::too_many_arguments)]
fn classify_raced_node<'a>(
    root: &str,
    node: &'a RawLsNode,
    name: &'a [u8],
    dir_has_children: &BTreeSet<Vec<u8>>,
    exclude: &Gitignore,
    excluded_dirs: &mut Vec<Vec<u8>>,
    kept_siblings: &mut Vec<String>,
    non_utf8_preserved: &mut Vec<Vec<u8>>,
    raced: &mut Vec<(&'a RawLsNode, &'a [u8], bool)>,
    walk: &mut ExcludeWalk,
) -> bool {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let is_dir = node.kind == "dir";
    let ignored = exclude
        .matched(Path::new(OsStr::from_bytes(&node.raw_rel)), is_dir)
        .is_ignore();
    let is_special = matches!(node.kind.as_str(), "fifo" | "dev" | "chardev" | "socket");
    if ignored && is_dir {
        excluded_dirs.push(node.raw_rel.clone());
        // Excluded directories stay empty in the snapshot, so sibling newline
        // patterns must not match and delete them.
        record_preserved_name(OsStr::from_bytes(name), kept_siblings, non_utf8_preserved);
        if dir_has_children.contains(&node.raw_rel) {
            raced.push((node, name, true));
        }
        false
    } else if ignored {
        raced.push((node, name, false));
        false
    } else if is_special {
        if node.kind != "socket" {
            walk.special_warnings
                .push(format!("{root}/{}", String::from_utf8_lossy(&node.raw_rel)));
            walk.warnings += 1;
        }
        raced.push((node, name, false));
        false
    } else {
        record_preserved_name(OsStr::from_bytes(name), kept_siblings, non_utf8_preserved);
        true
    }
}

fn emit_raced_patterns(
    root: &str,
    parent_escaped: &std::result::Result<String, String>,
    raced: &[(&RawLsNode, &[u8], bool)],
    kept_siblings: &[String],
    non_utf8_preserved: &[Vec<u8>],
    walk: &mut ExcludeWalk,
) -> Result<()> {
    if raced.is_empty() {
        return Ok(());
    }
    let parent_escaped = match parent_escaped {
        Ok(escaped) => escaped,
        Err(reason) => anyhow::bail!("{reason}"),
    };
    for &(node, name, keep_dir_empty) in raced {
        let full_display = format!("{root}/{}", String::from_utf8_lossy(&node.raw_rel));
        let name_str = std::str::from_utf8(name).with_context(|| {
            format!(
                "cannot exclude raced non-UTF-8 path {full_display}; \
                 Restic --exclude-file requires valid UTF-8 paths"
            )
        })?;
        let comp = escape_component(
            name_str,
            kept_siblings,
            non_utf8_preserved,
            Path::new(&full_display),
        )?;
        let pattern = if keep_dir_empty {
            format!("{parent_escaped}/{comp}/*")
        } else {
            format!("{parent_escaped}/{comp}")
        };
        walk.patterns.push(pattern);
    }
    Ok(())
}

fn split_parent_name_bytes(rel: &[u8]) -> (&[u8], &[u8]) {
    match rel.iter().rposition(|&b| b == b'/') {
        Some(idx) => (&rel[..idx], &rel[idx + 1..]),
        None => (&[], rel),
    }
}

/// Writes `patterns` into a mode-`0600` file for `restic --exclude-file`.
pub(crate) fn write_exclude_file(path: &Path, patterns: &[String]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("open exclude file {}", path.display()))?;
    for pattern in patterns {
        file.write_all(pattern.as_bytes())
            .context("write exclude file")?;
        file.write_all(b"\n").context("write exclude file")?;
    }
    Ok(())
}

fn escape_root_path(path: &Path) -> std::result::Result<String, String> {
    let Some(text) = path.to_str() else {
        return Err(format!(
            "cannot represent non-UTF-8 parent path {} in restic exclude file",
            path.display()
        ));
    };
    escape_path_fallback(text)
}

fn escape_path_fallback(text: &str) -> std::result::Result<String, String> {
    let leading = text.starts_with('/');
    let mut parts = Vec::new();
    for seg in text.split('/').filter(|s| !s.is_empty()) {
        let escaped =
            escape_component(seg, &[], &[], Path::new(text)).map_err(|e| format!("{e:#}"))?;
        parts.push(escaped);
    }
    let joined = parts.join("/");
    Ok(if leading {
        format!("/{joined}")
    } else {
        joined
    })
}

fn extend_escaped_dir(
    parent: &std::result::Result<String, String>,
    name: &std::ffi::OsStr,
    kept_siblings: &[String],
    non_utf8_preserved: &[Vec<u8>],
    full_path: &Path,
) -> std::result::Result<String, String> {
    let Some(name_str) = name.to_str() else {
        return Err(format!(
            "cannot represent non-UTF-8 parent path {} in restic exclude file",
            full_path.display()
        ));
    };
    extend_escaped_str_with_raw(
        parent,
        name_str,
        kept_siblings,
        non_utf8_preserved,
        full_path,
    )
}

fn extend_escaped_str_with_raw(
    parent: &std::result::Result<String, String>,
    name: &str,
    kept_siblings: &[String],
    non_utf8_preserved: &[Vec<u8>],
    full_path: &Path,
) -> std::result::Result<String, String> {
    let parent = match parent {
        Ok(p) => p,
        Err(err) => return Err(err.clone()),
    };
    let others: Vec<String> = if name.contains('\n') {
        kept_siblings
            .iter()
            .filter(|sib| sib.as_str() != name)
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let comp = escape_component(name, &others, non_utf8_preserved, full_path)
        .map_err(|e| format!("{e:#}"))?;
    Ok(format!("{parent}/{comp}"))
}

fn escape_plain_str(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        push_escaped_char(&mut out, ch);
    }
    out
}

fn push_escaped_char(out: &mut String, ch: char) {
    match ch {
        '$' => out.push_str("$$"),
        '\\' | '*' | '?' | '[' | ']' => {
            out.push('\\');
            out.push(ch);
        }
        c if c.is_whitespace() => {
            out.push('[');
            out.push(c);
            out.push(']');
        }
        other => out.push(other),
    }
}

/// Escapes one path component for Restic's `--exclude-file` parser:
/// - `$` -> `$$` (prevents env var expansion)
/// - `\ * ? [ ]` -> backslash-escaped
/// - non-newline whitespace -> `[<ch>]` (prevents `strings.TrimSpace`)
/// - `\n` -> sibling-disjoint negated class `[^...]` (or `?` when no preserved
///   sibling collides at that position). For names with multiple newlines, each
///   colliding sibling is blocked at a newline index where that sibling holds a
///   non-newline character.
fn escape_component(
    name: &str,
    preserved_siblings: &[String],
    non_utf8_preserved: &[Vec<u8>],
    full_path: &Path,
) -> Result<String> {
    if !name.contains('\n') {
        return Ok(escape_plain_str(name));
    }
    let target: Vec<char> = name.chars().collect();
    let nl_positions: Vec<usize> = target
        .iter()
        .enumerate()
        .filter_map(|(idx, &ch)| (ch == '\n').then_some(idx))
        .collect();
    // Guard against matching a preserved non-UTF-8 sibling via `?` / `[^...]`.
    // Go's `filepath.Match` decodes each invalid byte via `utf8.DecodeRuneInString`
    // (1 byte -> U+FFFD), so use `go_runes` rather than Rust's maximal-subpart lossy decode.
    for raw in non_utf8_preserved {
        let runes = go_runes(raw);
        ensure!(
            !matches_ignoring_newlines(&target, &runes),
            "cannot disambiguate excluded path {} containing a newline from a non-UTF-8 sibling",
            full_path.display()
        );
    }
    let colliding: Vec<Vec<char>> = preserved_siblings
        .iter()
        .filter(|sib| sib.as_str() != name)
        .map(|s| s.chars().collect::<Vec<char>>())
        .filter(|sib| matches_ignoring_newlines(&target, sib))
        .collect();
    let mut blocked_at: BTreeMap<usize, BTreeSet<char>> = BTreeMap::new();
    for sib in &colliding {
        let Some(pos) = nl_positions.iter().copied().find(|&p| sib[p] != '\n') else {
            anyhow::bail!(
                "cannot disambiguate excluded path {} containing a newline",
                full_path.display()
            );
        };
        blocked_at.entry(pos).or_default().insert(sib[pos]);
    }
    let mut out = String::with_capacity(name.len() + 8);
    for (idx, &ch) in target.iter().enumerate() {
        if ch != '\n' {
            push_escaped_char(&mut out, ch);
            continue;
        }
        match blocked_at.get(&idx) {
            None => out.push('?'),
            Some(blocked) => push_negated_class(&mut out, blocked),
        }
    }
    Ok(out)
}

pub(crate) fn go_runes_string(bytes: &[u8]) -> String {
    go_runes(bytes).into_iter().collect()
}

fn go_runes(mut bytes: &[u8]) -> Vec<char> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        match std::str::from_utf8(bytes) {
            Ok(valid) => {
                out.extend(valid.chars());
                break;
            }
            Err(err) => {
                let valid_len = err.valid_up_to();
                if let Ok(prefix) = std::str::from_utf8(&bytes[..valid_len]) {
                    out.extend(prefix.chars());
                }
                out.push('\u{FFFD}');
                // Go's utf8.DecodeRuneInString advances 1 byte on any invalid sequence.
                bytes = bytes[valid_len..].get(1..).unwrap_or(&[]);
            }
        }
    }
    out
}

fn matches_ignoring_newlines(target: &[char], candidate: &[char]) -> bool {
    target.len() == candidate.len()
        && target
            .iter()
            .zip(candidate)
            .all(|(&t, &c)| t == '\n' || t == c)
}

fn push_negated_class(out: &mut String, blocked: &BTreeSet<char>) {
    out.push_str("[^");
    for &ch in blocked {
        match ch {
            '$' => out.push_str("$$"),
            '\\' | ']' | '-' | '^' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out.push(']');
}

fn entry_inode(path: &Path, meta: &Metadata) -> u64 {
    #[cfg(debug_assertions)]
    if std::env::var_os("HOLO_TEST_PLACEHOLDER")
        .is_some_and(|fake_path| Path::new(&fake_path) == path)
    {
        return 2;
    }
    #[cfg(not(debug_assertions))]
    let _ = path;
    meta.ino()
}

fn check_snapshot_inode(path: &Path, is_dir: bool, inode: u64) -> Result<()> {
    ensure!(
        !is_dir || inode != 2,
        "{} is a nested subvolume, which the snapshot can't read; exclude it with a \
         backup rule or --exclude",
        path.display()
    );
    Ok(())
}

fn is_not_found(err: &anyhow::Error) -> bool {
    err.downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == ErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::matcher;

    #[test]
    fn escapes_dollar_whitespace_globs_and_disjoint_newlines_for_exclude_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("test$secret "), b"drop").unwrap();
        fs::write(root.join("test$$secret "), b"keep").unwrap();
        fs::write(root.join("nl\nfile"), b"drop").unwrap();
        fs::write(root.join("nlXfile"), b"keep").unwrap();
        fs::write(root.join("a]b[c*d?e"), b"drop").unwrap();

        let rules = matcher([r"test$secret\ ", "nl*", "!nlXfile", "a]b[c*d?e"]).unwrap();
        let walk = walk_excludes(root, true, &rules, &HashSet::new(), None).unwrap();
        let p = root.display().to_string();
        assert!(
            walk.patterns.contains(&format!("{p}/test$$secret[ ]")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/nl[^X]file")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/a\\]b\\[c\\*d\\?e")),
            "{:?}",
            walk.patterns
        );
        assert_eq!(walk.patterns.len(), 3, "{:?}", walk.patterns);
    }

    #[test]
    fn mutable_walk_fails_closed_on_newline_exclusions_and_mounts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a\nb"), b"drop").unwrap();
        let rules = matcher(["a[[:space:]]b"]).unwrap();

        let err = walk_excludes(root, false, &rules, &HashSet::new(), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("containing a newline"), "{err}");

        // Mount points with a newline also fail closed on mutable sources.
        let dir2 = tempfile::tempdir().unwrap();
        let root2 = dir2.path();
        fs::create_dir(root2.join("mnt\npoint")).unwrap();
        let mounts = HashSet::from([root2.join("mnt\npoint")]);
        let empty = matcher(std::iter::empty::<&str>()).unwrap();
        let err2 = walk_excludes(root2, false, &empty, &mounts, None)
            .unwrap_err()
            .to_string();
        assert!(err2.contains("containing a newline"), "{err2}");

        // A kept directory with a newline and no excluded children still succeeds.
        let dir3 = tempfile::tempdir().unwrap();
        let root3 = dir3.path();
        fs::create_dir(root3.join("kept\ndir")).unwrap();
        fs::write(root3.join("kept\ndir/ok.txt"), b"keep").unwrap();
        let ok = walk_excludes(root3, false, &empty, &HashSet::new(), None).unwrap();
        assert!(ok.patterns.is_empty(), "{:?}", ok.patterns);
    }

    #[test]
    fn distinguishes_file_mounts_dir_mounts_empty_excluded_dirs_and_specials() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("Cache")).unwrap();
        fs::write(root.join("Cache/item"), b"x").unwrap();
        fs::create_dir(root.join("dir_mount")).unwrap();
        fs::write(root.join("dir_mount/inside"), b"y").unwrap();
        fs::write(root.join("file_mount"), b"z").unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, root.join("pipe1"), rustix::fs::Mode::RUSR).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, root.join("pipe2"), rustix::fs::Mode::RUSR).unwrap();
        let _sock = std::os::unix::net::UnixListener::bind(root.join("sock")).unwrap();

        let mounts = HashSet::from([root.join("dir_mount"), root.join("file_mount")]);
        // Slashless rule matching a directory must keep that directory empty (`Cache/*`).
        let rules = matcher(["Cache"]).unwrap();
        let walk = walk_excludes(root, false, &rules, &mounts, None).unwrap();
        let p = escape_root_path(root).unwrap();
        assert!(
            walk.patterns.contains(&format!("{p}/Cache/*")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/dir_mount/*")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/file_mount")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/pipe1")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/pipe2")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/sock")),
            "{:?}",
            walk.patterns
        );
        // 2 mount warnings + 2 FIFO warnings; socket is silent.
        assert_eq!(walk.warnings, 4);
    }

    #[test]
    fn find_raced_excludes_catches_files_negated_rules_and_nonempty_excluded_dirs() {
        let rules = matcher(["*.tmp", "NewCache/", "*", "!/keep.txt"]).unwrap();
        let nodes = vec![
            RawLsNode {
                raw_rel: b"keep.txt".to_vec(),
                kind: "file".into(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"raced.tmp".to_vec(),
                kind: "file".into(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"NewCache".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"NewCache/junk".to_vec(),
                kind: "file".into(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"EmptyCache".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
        ];
        let walk = find_raced_excludes("/apps/plex", &nodes, &rules).unwrap();
        assert!(
            walk.patterns.contains(&"/apps/plex/raced.tmp".to_owned()),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&"/apps/plex/NewCache/*".to_owned()),
            "{:?}",
            walk.patterns
        );
        // Empty excluded dir already has no children, so no rewrite pattern needed for it.
        assert!(
            !walk.patterns.iter().any(|p| p.contains("EmptyCache")),
            "{:?}",
            walk.patterns
        );
        assert!(
            !walk.patterns.iter().any(|p| p.contains("keep.txt")),
            "{:?}",
            walk.patterns
        );
    }

    #[test]
    fn escapes_newlines_in_ancestor_directories_with_sibling_disambiguation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("dir\nparent")).unwrap();
        fs::write(root.join("dir\nparent/drop.tmp"), b"x").unwrap();
        fs::write(root.join("dir\nparent/keep.txt"), b"y").unwrap();
        fs::create_dir(root.join("dirXparent")).unwrap();
        fs::write(root.join("dirXparent/keep.txt"), b"z").unwrap();

        let rules = matcher(["*.tmp"]).unwrap();
        let walk = walk_excludes(root, true, &rules, &HashSet::new(), None).unwrap();
        let p = root.display().to_string();
        assert_eq!(walk.patterns, [format!("{p}/dir[^X]parent/drop.tmp")]);

        // Also works in find_raced_excludes for mutable-source snapshots.
        let nodes = vec![
            RawLsNode {
                raw_rel: b"dir\nparent".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"dirXparent".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"dir\nparent/raced.tmp".to_vec(),
                kind: "file".into(),
                size: 1,
            },
        ];
        let raced = find_raced_excludes("/apps/plex", &nodes, &rules).unwrap();
        assert_eq!(raced.patterns, ["/apps/plex/dir[^X]parent/raced.tmp"]);
    }

    #[test]
    fn preserves_excluded_empty_dirs_and_disambiguates_multi_newline_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Rule `a*b` excludes file `a\nb` AND directory `aXb` (which must stay empty).
        fs::write(root.join("a\nb"), b"drop-file").unwrap();
        fs::create_dir(root.join("aXb")).unwrap();
        fs::write(root.join("aXb/child"), b"drop-child").unwrap();

        // Multi-newline ancestors `a\nb\nc` and `a\nbXc` must disambiguate via `a?b[^X]c`.
        fs::create_dir(root.join("a\nb\nc")).unwrap();
        fs::write(root.join("a\nb\nc/omit.tmp"), b"drop").unwrap();
        fs::create_dir(root.join("a\nbXc")).unwrap();
        fs::write(root.join("a\nbXc/keep.txt"), b"keep").unwrap();

        let rules = matcher(["a*b", "*.tmp"]).unwrap();
        let walk = walk_excludes(root, true, &rules, &HashSet::new(), None).unwrap();
        let p = root.display().to_string();
        assert!(
            walk.patterns.contains(&format!("{p}/a[^X]b")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/aXb/*")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/a?b[^X]c/omit.tmp")),
            "{:?}",
            walk.patterns
        );
    }

    #[test]
    fn refuses_newline_wildcard_that_could_match_non_utf8_preserved_sibling() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a\nb"), b"drop").unwrap();
        fs::write(root.join(OsStr::from_bytes(b"a\xffb")), b"keep").unwrap();

        let rules = matcher(["a[[:space:]]b"]).unwrap();
        let err = walk_excludes(root, true, &rules, &HashSet::new(), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("non-UTF-8 sibling"), "{err}");

        // Also catch incomplete multi-byte UTF-8 prefixes where Go advances 1 byte per rune.
        let dir2 = tempfile::tempdir().unwrap();
        let root2 = dir2.path();
        fs::write(root2.join("a\n\nb"), b"drop").unwrap();
        fs::write(root2.join(OsStr::from_bytes(b"a\xe2\x82b")), b"keep").unwrap();

        let rules2 = matcher(["a[[:space:]][[:space:]]b"]).unwrap();
        let err2 = walk_excludes(root2, true, &rules2, &HashSet::new(), None)
            .unwrap_err()
            .to_string();
        assert!(err2.contains("non-UTF-8 sibling"), "{err2}");
    }

    #[test]
    fn find_raced_excludes_distinguishes_literal_fffd_from_invalid_utf8_and_mixed_names() {
        let nodes = vec![
            RawLsNode {
                raw_rel: b"omit\xef\xbf\xbd.tmp".to_vec(),
                kind: "file".to_owned(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"dir\xef\xbf\xbd".to_vec(),
                kind: "dir".to_owned(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"dir\xef\xbf\xbd/keep.txt".to_vec(),
                kind: "file".to_owned(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"keep.txt".to_vec(),
                kind: "file".to_owned(),
                size: 1,
            },
        ];

        // Literal UTF-8 U+FFFD (3 bytes) must NEVER be dropped by 1-byte patterns.
        for pattern in ["omit?.tmp", "omit[!a].tmp", "dir?/"] {
            let rules = matcher([pattern]).unwrap();
            let found = find_raced_excludes("/apps/alpha", &nodes, &rules).unwrap();
            assert!(
                found.patterns.is_empty(),
                "pattern {pattern} wrongly matched literal U+FFFD: {:?}",
                found.patterns
            );
        }

        // Mixed literal U+FFFD + invalid byte (4 bytes) under `omit????.tmp` must fail closed.
        let mixed_nodes = vec![RawLsNode {
            raw_rel: b"omit\xef\xbf\xbd\xff.tmp".to_vec(),
            kind: "file".to_owned(),
            size: 1,
        }];
        let mixed_rules = matcher(["omit????.tmp"]).unwrap();
        let err = find_raced_excludes("/apps/alpha", &mixed_nodes, &mixed_rules)
            .unwrap_err()
            .to_string();
        assert!(err.contains("non-UTF-8"), "{err}");

        // Non-UTF-8 file kept by negated pattern (`*` + `!/keep?.txt`) stays untouched.
        let kept_non_utf8 = vec![RawLsNode {
            raw_rel: b"keep\xff.txt".to_vec(),
            kind: "file".to_owned(),
            size: 1,
        }];
        let negated_rules = matcher(["*", "!/keep?.txt"]).unwrap();
        let kept_res = find_raced_excludes("/apps/alpha", &kept_non_utf8, &negated_rules).unwrap();
        assert!(kept_res.patterns.is_empty(), "{:?}", kept_res.patterns);
    }

    #[test]
    fn raced_excludes_skip_excluded_subtrees_and_warn_on_fifos_only() {
        let rules = matcher(["Cache/", "*.tmp"]).unwrap();
        let nodes = vec![
            RawLsNode {
                raw_rel: b"Cache".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"Cache/sub".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"Cache/sub/deep.tmp".to_vec(),
                kind: "file".into(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"Cache2".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"Cache2/raced.tmp".to_vec(),
                kind: "file".into(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"orphan/drop.tmp".to_vec(),
                kind: "file".into(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"pipe1".to_vec(),
                kind: "fifo".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"pipe2".to_vec(),
                kind: "fifo".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"sock".to_vec(),
                kind: "socket".into(),
                size: 0,
            },
        ];
        let walk = find_raced_excludes("/apps/plex", &nodes, &rules).unwrap();
        for expected in [
            "/apps/plex/Cache/*",
            "/apps/plex/Cache2/raced.tmp",
            "/apps/plex/orphan/drop.tmp",
            "/apps/plex/pipe1",
            "/apps/plex/sock",
        ] {
            assert!(
                walk.patterns.iter().any(|p| p == expected),
                "missing {expected} in {:?}",
                walk.patterns
            );
        }
        assert!(!walk.patterns.iter().any(|p| p.contains("Cache/sub")));
        assert_eq!((walk.warnings, walk.special_warnings.len()), (2, 2));
    }

    #[test]
    fn raced_parent_helpers_enforce_boundaries_and_kept_dirs_only() {
        let excluded = vec![b"Cache".to_vec()];
        assert_eq!(
            [
                is_under_excluded_dir(b"Cache", &excluded),
                is_under_excluded_dir(b"Cache/sub", &excluded),
                is_under_excluded_dir(b"Cache2", &excluded),
                is_under_excluded_dir(b"Cac", &excluded),
            ],
            [true, true, false, false]
        );
        assert_eq!(
            (
                escape_rel_parent_fallback("/apps/p", b"").unwrap(),
                escape_rel_parent_fallback("/apps/p", b"a/b").unwrap(),
                escape_rel_parent_fallback("/apps/p", b"bad\xff").is_err(),
            ),
            ("/apps/p".to_owned(), "/apps/p/a/b".to_owned(), true)
        );

        let depth_rules = matcher(["*.tmp"]).unwrap();
        let depth_nodes = [
            RawLsNode {
                raw_rel: b"long_dir".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"long_dir/drop.tmp".to_vec(),
                kind: "file".into(),
                size: 1,
            },
            RawLsNode {
                raw_rel: b"a".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"a/b".to_vec(),
                kind: "dir".into(),
                size: 0,
            },
            RawLsNode {
                raw_rel: b"a/b/drop.tmp".to_vec(),
                kind: "file".into(),
                size: 1,
            },
        ];
        assert_eq!(
            find_raced_excludes("/apps/p", &depth_nodes, &depth_rules)
                .unwrap()
                .patterns,
            ["/apps/p/long_dir/drop.tmp", "/apps/p/a/b/drop.tmp"]
        );

        let rules = matcher(["Cache/"]).unwrap();
        let mut escaped_parents = BTreeMap::new();
        let mut excluded_dirs = Vec::new();
        let mut dir_walk = ExcludeWalk::default();
        let kept_dir = RawLsNode {
            raw_rel: b"keepdir".to_vec(),
            kind: "dir".into(),
            size: 0,
        };
        let kept_file = RawLsNode {
            raw_rel: b"keepfile".to_vec(),
            kind: "file".into(),
            size: 1,
        };
        let drop_dir = RawLsNode {
            raw_rel: b"Cache".to_vec(),
            kind: "dir".into(),
            size: 0,
        };
        let children = [
            (&kept_dir, b"keepdir".as_slice()),
            (&kept_file, b"keepfile".as_slice()),
            (&drop_dir, b"Cache".as_slice()),
        ];
        collect_raced_in_dir(
            "/apps/p",
            &Ok("/apps/p".to_owned()),
            &children,
            &BTreeSet::new(),
            &rules,
            &mut excluded_dirs,
            &mut escaped_parents,
            &mut dir_walk,
        )
        .unwrap();
        assert_eq!(
            escaped_parents.keys().cloned().collect::<Vec<_>>(),
            vec![b"keepdir".to_vec()]
        );
    }

    #[test]
    fn exclude_file_and_go_runes_work() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("excludes.txt");
        write_exclude_file(&file, &["/a".to_owned(), "/b/*".to_owned()]).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "/a\n/b/*\n");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(write_exclude_file(dir.path(), &[]).is_err());
        assert_eq!(go_runes_string(b"a\xe2\x82b"), "a\u{FFFD}\u{FFFD}b");
    }

    #[test]
    fn inode_and_is_not_found_checks_work() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("item");
        fs::write(&file, b"x").unwrap();
        let meta = fs::symlink_metadata(&file).unwrap();
        assert_eq!(entry_inode(&file, &meta), meta.ino());
        assert!(entry_inode(&file, &meta) > 1);
        check_snapshot_inode(&file, false, 2).unwrap();
        check_snapshot_inode(&file, true, 3).unwrap();
        assert!(check_snapshot_inode(&file, true, 2).is_err());

        assert!(is_not_found(&anyhow::Error::new(std::io::Error::from(
            ErrorKind::NotFound
        ))));
        assert!(!is_not_found(&anyhow::Error::new(std::io::Error::from(
            ErrorKind::PermissionDenied
        ))));
        assert!(!is_not_found(&anyhow::anyhow!("other")));
    }

    #[test]
    fn walk_dir_and_read_dir_entries_distinguish_vanished_from_other_errors() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("regular");
        fs::write(&file, b"x").unwrap();

        let empty = matcher(std::iter::empty::<&str>()).unwrap();
        let root_escaped = escape_root_path(dir.path());
        let mut walk = ExcludeWalk::default();
        walk_dir(
            dir.path(),
            &dir.path().join("vanished"),
            &root_escaped,
            false,
            &empty,
            &HashSet::new(),
            None,
            &mut walk,
        )
        .unwrap();
        assert_eq!(walk.warnings, 1);

        let missing_root = dir.path().join("missing-root");
        let mut walk_root = ExcludeWalk::default();
        assert!(
            walk_dir(
                &missing_root,
                &missing_root,
                &root_escaped,
                false,
                &empty,
                &HashSet::new(),
                None,
                &mut walk_root,
            )
            .is_err()
        );
        assert!(
            walk_dir(
                dir.path(),
                &file,
                &root_escaped,
                false,
                &empty,
                &HashSet::new(),
                None,
                &mut walk_root,
            )
            .is_err()
        );

        let unsearchable = dir.path().join("no-exec");
        fs::create_dir(&unsearchable).unwrap();
        fs::write(unsearchable.join("item"), b"x").unwrap();
        fs::set_permissions(&unsearchable, fs::Permissions::from_mode(0o400)).unwrap();
        let can_stat = fs::symlink_metadata(unsearchable.join("item")).is_ok();
        let res = read_dir_entries(&unsearchable);
        fs::set_permissions(&unsearchable, fs::Permissions::from_mode(0o700)).unwrap();
        if !can_stat {
            assert!(res.is_err(), "EACCES must not be skipped as NotFound");
        }

        let probe_dir = dir.path().join("vanish-probe");
        fs::create_dir(&probe_dir).unwrap();
        let kept = probe_dir.join("kept");
        let gone = probe_dir.join("gone");
        fs::write(&kept, b"k").unwrap();
        fs::write(&gone, b"g").unwrap();
        let entries = read_dir_entries_with(&probe_dir, |path| {
            if path == gone {
                Err(std::io::Error::from(ErrorKind::NotFound))
            } else {
                fs::symlink_metadata(path)
            }
        })
        .unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, kept);
        assert!(
            read_dir_entries_with(&probe_dir, |_| {
                Err(std::io::Error::from(ErrorKind::PermissionDenied))
            })
            .is_err()
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn entry_inode_respects_test_placeholder_only_for_exact_path() {
        const PROBE_ENV: &str = "HOLO_TEST_INODE_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let target = PathBuf::from(std::env::var_os("HOLO_TEST_PLACEHOLDER").unwrap());
            let other = PathBuf::from(std::env::var_os("HOLO_TEST_OTHER_PATH").unwrap());
            let target_meta = fs::symlink_metadata(&target).unwrap();
            let other_meta = fs::symlink_metadata(&other).unwrap();
            assert_eq!(entry_inode(&target, &target_meta), 2);
            assert_eq!(entry_inode(&other, &other_meta), other_meta.ino());
            assert_ne!(entry_inode(&other, &other_meta), 2);
            return;
        }
        let dir = crate::test_support::clean_tempdir();
        let target = dir.path().join("subvol");
        let other = dir.path().join("plain");
        fs::create_dir(&target).unwrap();
        fs::create_dir(&other).unwrap();
        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "exclude_walk::tests::entry_inode_respects_test_placeholder_only_for_exact_path",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("HOLO_TEST_PLACEHOLDER", &target)
            .env("HOLO_TEST_OTHER_PATH", &other)
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

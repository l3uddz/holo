//! Faithful `.gitignore` pre-walk, mount-boundary detection, Restic
//! `--exclude-file` escaping, and post-backup mutable-source race checking.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use ignore::gitignore::Gitignore;
use tracing::warn;

use crate::restic::LsNode;

/// Result of collecting exact Restic `--exclude-file` patterns.
#[allow(dead_code)]
#[derive(Debug, Default)]
pub(crate) struct ExcludeWalk {
    pub patterns: Vec<String>,
    pub warnings: u64,
}

/// Walks `root` (e.g. `/apps/<app>`) with `exclude` (`.gitignore` rules) and
/// `mounts` (from `/proc/self/mountinfo`), producing exact Restic
/// `--exclude-file` patterns with zero process-argument exposure.
#[allow(dead_code)]
pub(crate) fn walk_excludes(
    root: &Path,
    snapshot: bool,
    exclude: &Gitignore,
    mounts: &HashSet<PathBuf>,
) -> Result<ExcludeWalk> {
    let meta = fs::symlink_metadata(root)
        .with_context(|| format!("inspect app folder {}", root.display()))?;
    ensure!(meta.is_dir(), "{} must be a real directory", root.display());
    let mut walk = ExcludeWalk::default();
    walk_dir(root, root, snapshot, exclude, mounts, &mut walk)?;
    Ok(walk)
}

fn walk_dir(
    root: &Path,
    dir: &Path,
    snapshot: bool,
    exclude: &Gitignore,
    mounts: &HashSet<PathBuf>,
    walk: &mut ExcludeWalk,
) -> Result<()> {
    let entries = match read_dir_entries(dir) {
        Ok(entries) => entries,
        Err(err) if dir != root && is_not_found(&err) => {
            warn!("{} removed while read", dir.display());
            walk.warnings += 1;
            return Ok(());
        }
        Err(err) => return Err(err),
    };
    let mut kept_names: Vec<String> = Vec::new();
    let mut excluded_entries: Vec<ExcludedEntry> = Vec::new();
    let mut subdirs: Vec<PathBuf> = Vec::new();
    classify_entries(
        root,
        entries,
        snapshot,
        exclude,
        mounts,
        &mut kept_names,
        &mut excluded_entries,
        &mut subdirs,
        walk,
    )?;
    emit_excluded(root, dir, &excluded_entries, &kept_names, walk)?;
    for subdir in subdirs {
        walk_dir(root, &subdir, snapshot, exclude, mounts, walk)?;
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
    let mut children = Vec::new();
    for item in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let item = item.with_context(|| format!("read entry in {}", dir.display()))?;
        let path = item.path();
        let meta = match fs::symlink_metadata(&path) {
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
    kept_names: &mut Vec<String>,
    excluded_entries: &mut Vec<ExcludedEntry>,
    subdirs: &mut Vec<PathBuf>,
    walk: &mut ExcludeWalk,
) -> Result<()> {
    for child in entries {
        let mounted = mounts.contains(&child.path);
        let rel = child.path.strip_prefix(root).unwrap_or(&child.path);
        let is_dir = child.meta.is_dir();
        let ignored = exclude.matched(rel, is_dir).is_ignore();
        if handle_special_or_excluded(&child, mounted, ignored, excluded_entries, walk) {
            continue;
        }
        if snapshot {
            check_snapshot_inode(&child.path, is_dir, entry_inode(&child.path, &child.meta))?;
        }
        if let Some(name) = child.name.to_str() {
            kept_names.push(name.to_owned());
        }
        if is_dir {
            subdirs.push(child.path);
        }
    }
    Ok(())
}

fn handle_special_or_excluded(
    child: &DirChild,
    mounted: bool,
    ignored: bool,
    excluded_entries: &mut Vec<ExcludedEntry>,
    walk: &mut ExcludeWalk,
) -> bool {
    let ty = child.meta.file_type();
    if mounted {
        warn!("skip mount point {}", child.path.display());
        walk.warnings += 1;
        excluded_entries.push(ExcludedEntry {
            path: child.path.clone(),
            name: child.name.clone(),
            keep_dir_empty: ty.is_dir(),
        });
        return true;
    }
    if ignored {
        excluded_entries.push(ExcludedEntry {
            path: child.path.clone(),
            name: child.name.clone(),
            keep_dir_empty: ty.is_dir(),
        });
        return true;
    }
    if !ty.is_file() && !ty.is_dir() && !ty.is_symlink() {
        if !ty.is_socket() {
            warn!("skip special file {}", child.path.display());
            walk.warnings += 1;
        }
        excluded_entries.push(ExcludedEntry {
            path: child.path.clone(),
            name: child.name.clone(),
            keep_dir_empty: false,
        });
        return true;
    }
    false
}

fn emit_excluded(
    root: &Path,
    parent: &Path,
    excluded: &[ExcludedEntry],
    kept_siblings: &[String],
    walk: &mut ExcludeWalk,
) -> Result<()> {
    if excluded.is_empty() {
        return Ok(());
    }
    let parent_escaped = escape_ancestor_path(parent)?;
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
        let comp = escape_component(name, kept_siblings, &entry.path)?;
        let pattern = if entry.keep_dir_empty {
            format!("{parent_escaped}/{comp}/*")
        } else {
            format!("{parent_escaped}/{comp}")
        };
        walk.patterns.push(pattern);
    }
    Ok(())
}

/// Checks a mutable-source (`live` or `stopped`) snapshot's `restic ls --json`
/// nodes against `exclude` and special file types, returning exact
/// `--exclude-file` patterns to pass to `restic rewrite --forget` if any
/// raced entry snuck in between the pre-walk and Restic's scan.
#[allow(dead_code)]
pub(crate) fn find_raced_excludes(
    app_root: &str,
    nodes: &[LsNode],
    exclude: &Gitignore,
) -> Result<ExcludeWalk> {
    let root = app_root.trim_end_matches('/');
    let prefix = format!("{root}/");
    let mut by_parent: BTreeMap<String, Vec<(&LsNode, &str)>> = BTreeMap::new();
    let mut dir_has_children: BTreeSet<String> = BTreeSet::new();
    for node in nodes {
        let Some(rel) = node.path.strip_prefix(&prefix) else {
            continue;
        };
        if rel.is_empty() {
            continue;
        }
        let (parent, name) = split_parent_name(&node.path);
        dir_has_children.insert(parent.to_owned());
        by_parent
            .entry(parent.to_owned())
            .or_default()
            .push((node, name));
    }

    let mut walk = ExcludeWalk::default();
    let mut excluded_dirs: Vec<String> = Vec::new();
    for (parent, children) in by_parent {
        if excluded_dirs
            .iter()
            .any(|anc| parent == *anc || parent.starts_with(&format!("{anc}/")))
        {
            continue;
        }
        collect_raced_in_dir(
            &prefix,
            &parent,
            &children,
            &dir_has_children,
            exclude,
            &mut excluded_dirs,
            &mut walk,
        )?;
    }
    Ok(walk)
}

fn collect_raced_in_dir(
    prefix: &str,
    parent: &str,
    children: &[(&LsNode, &str)],
    dir_has_children: &BTreeSet<String>,
    exclude: &Gitignore,
    excluded_dirs: &mut Vec<String>,
    walk: &mut ExcludeWalk,
) -> Result<()> {
    let mut kept_siblings = Vec::new();
    let mut raced = Vec::new();
    for &(node, name) in children {
        classify_raced_node(
            prefix,
            node,
            name,
            dir_has_children,
            exclude,
            excluded_dirs,
            &mut kept_siblings,
            &mut raced,
            walk,
        );
    }
    emit_raced_patterns(parent, &raced, &kept_siblings, walk)
}

#[allow(clippy::too_many_arguments)]
fn classify_raced_node<'a>(
    prefix: &str,
    node: &'a LsNode,
    name: &'a str,
    dir_has_children: &BTreeSet<String>,
    exclude: &Gitignore,
    excluded_dirs: &mut Vec<String>,
    kept_siblings: &mut Vec<String>,
    raced: &mut Vec<(&'a LsNode, &'a str, bool)>,
    walk: &mut ExcludeWalk,
) {
    let rel = node.path.strip_prefix(prefix).unwrap_or(&node.path);
    let is_dir = node.kind == "dir";
    let ignored = exclude.matched(rel, is_dir).is_ignore();
    let is_special = matches!(node.kind.as_str(), "fifo" | "dev" | "chardev" | "socket");
    if ignored && is_dir {
        excluded_dirs.push(node.path.clone());
        if dir_has_children.contains(&node.path) {
            raced.push((node, name, true));
        }
    } else if ignored {
        raced.push((node, name, false));
    } else if is_special {
        if node.kind != "socket" {
            warn!("skip special file {}", node.path);
            walk.warnings += 1;
        }
        raced.push((node, name, false));
    } else {
        kept_siblings.push(name.to_owned());
    }
}

fn emit_raced_patterns(
    parent: &str,
    raced: &[(&LsNode, &str, bool)],
    kept_siblings: &[String],
    walk: &mut ExcludeWalk,
) -> Result<()> {
    if raced.is_empty() {
        return Ok(());
    }
    let parent_escaped = escape_ancestor_path(Path::new(parent))?;
    for &(node, name, keep_dir_empty) in raced {
        let comp = escape_component(name, kept_siblings, Path::new(&node.path))?;
        let pattern = if keep_dir_empty {
            format!("{parent_escaped}/{comp}/*")
        } else {
            format!("{parent_escaped}/{comp}")
        };
        walk.patterns.push(pattern);
    }
    Ok(())
}

fn split_parent_name(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some((parent, name)) => (parent, name),
        None => ("", path),
    }
}

/// Writes `patterns` into a mode-`0600` file for `restic --exclude-file`.
#[allow(dead_code)]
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

fn escape_ancestor_path(path: &Path) -> Result<String> {
    let text = path.to_str().with_context(|| {
        format!(
            "cannot represent non-UTF-8 parent path {} in restic exclude file",
            path.display()
        )
    })?;
    ensure!(
        !text.contains('\n'),
        "cannot represent ancestor directory with newline {} in restic exclude file",
        path.display()
    );
    Ok(escape_plain_str(text))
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
/// - `\n` -> sibling-disjoint negated class `[^...]` (or `?` when no kept
///   sibling collides at the non-newline characters)
fn escape_component(name: &str, kept_siblings: &[String], full_path: &Path) -> Result<String> {
    if !name.contains('\n') {
        return Ok(escape_plain_str(name));
    }
    let target: Vec<char> = name.chars().collect();
    let colliding: Vec<Vec<char>> = kept_siblings
        .iter()
        .map(|s| s.chars().collect::<Vec<char>>())
        .filter(|sib| matches_ignoring_newlines(&target, sib))
        .collect();
    let mut out = String::with_capacity(name.len() + 8);
    for (idx, &ch) in target.iter().enumerate() {
        if ch != '\n' {
            push_escaped_char(&mut out, ch);
            continue;
        }
        let blocked: BTreeSet<char> = colliding
            .iter()
            .filter_map(|sib| sib.get(idx).copied())
            .collect();
        ensure!(
            !blocked.contains(&'\n'),
            "cannot disambiguate excluded path {} containing a newline",
            full_path.display()
        );
        if blocked.is_empty() {
            out.push('?');
        } else {
            push_negated_class(&mut out, &blocked);
        }
    }
    Ok(out)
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
        let walk = walk_excludes(root, false, &rules, &HashSet::new()).unwrap();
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
    fn distinguishes_file_mounts_dir_mounts_empty_excluded_dirs_and_specials() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("Cache")).unwrap();
        fs::write(root.join("Cache/item"), b"x").unwrap();
        fs::create_dir(root.join("dir_mount")).unwrap();
        fs::write(root.join("dir_mount/inside"), b"y").unwrap();
        fs::write(root.join("file_mount"), b"z").unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, root.join("pipe"), rustix::fs::Mode::RUSR).unwrap();
        let _sock = std::os::unix::net::UnixListener::bind(root.join("sock")).unwrap();

        let mounts = HashSet::from([root.join("dir_mount"), root.join("file_mount")]);
        // Slashless rule matching a directory must keep that directory empty (`Cache/*`).
        let rules = matcher(["Cache"]).unwrap();
        let walk = walk_excludes(root, false, &rules, &mounts).unwrap();
        let p = root.display().to_string();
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
            walk.patterns.contains(&format!("{p}/pipe")),
            "{:?}",
            walk.patterns
        );
        assert!(
            walk.patterns.contains(&format!("{p}/sock")),
            "{:?}",
            walk.patterns
        );
        // 2 mount warnings + 1 FIFO warning; socket is silent.
        assert_eq!(walk.warnings, 3);
    }

    #[test]
    fn find_raced_excludes_catches_files_negated_rules_and_nonempty_excluded_dirs() {
        let rules = matcher(["*.tmp", "NewCache/", "*", "!/keep.txt"]).unwrap();
        let nodes = vec![
            LsNode {
                path: "/apps/plex".into(),
                kind: "dir".into(),
            },
            LsNode {
                path: "/apps/plex/keep.txt".into(),
                kind: "file".into(),
            },
            LsNode {
                path: "/apps/plex/raced.tmp".into(),
                kind: "file".into(),
            },
            LsNode {
                path: "/apps/plex/NewCache".into(),
                kind: "dir".into(),
            },
            LsNode {
                path: "/apps/plex/NewCache/junk".into(),
                kind: "file".into(),
            },
            LsNode {
                path: "/apps/plex/EmptyCache".into(),
                kind: "dir".into(),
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
}

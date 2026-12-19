use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::{Config, Key};
use holo_log::{detail, note, step};
use rustix::fs::{CWD, RenameFlags};
use rustix::io::Errno;
use tempfile::{NamedTempFile, TempDir};
use tracing::warn;

use crate::extract::{self, Owner};
use crate::manifest::{self, CONFIG_ARCHIVE, Kind, Manifest};
use crate::signals::Interrupt;
use crate::{helper, verify, walk};

use super::keep_stack_entry;

pub(crate) struct ConfigPlan {
    // Keeps the staged config and stack files alive until they are copied.
    _temp: TempDir,
    pub data: PathBuf,
    pub services: BTreeSet<String>,
    /// The stacks that the restored configuration registers.
    pub stacks: BTreeMap<String, PathBuf>,
    writes: Vec<WritePlan>,
    owner: Owner,
}

struct WritePlan {
    source: PathBuf,
    target: PathBuf,
    action: Action,
    modes: DirectoryModes,
}

enum Action {
    Skip,
    Write,
    Replace(PathBuf),
}

type DirectoryModes = BTreeMap<PathBuf, u32>;

struct ConfigInput<'a> {
    current: &'a Config,
    manifest: &'a Manifest,
    temp: &'a Path,
    modes: &'a DirectoryModes,
    skipped: &'a [PathBuf],
    owner: Owner,
    overwrite: bool,
    time: &'a str,
}

impl ConfigPlan {
    pub(crate) fn build(
        current: &Config,
        dir: &Path,
        manifest: &Manifest,
        owner: Owner,
        overwrite: bool,
    ) -> Result<Self> {
        let archive = manifest
            .archives
            .iter()
            .find(|entry| entry.kind == Kind::Config)
            .context("run has no config archive")?;
        let input = verify::checked_file(archive, &dir.join(CONFIG_ARCHIVE))?;
        let (temp, modes) = unpack_config(input, &std::env::temp_dir(), manifest.stacks.len())?;
        let time = manifest::now()?;
        let Destinations {
            data,
            services,
            stacks,
            writes,
        } = stage_config(&ConfigInput {
            current,
            manifest,
            temp: temp.path(),
            modes: &modes,
            skipped: &archive.skipped,
            owner,
            overwrite,
            time: &time,
        })?;
        protect_destinations(&writes, &data, dir, &services)?;
        Ok(Self {
            _temp: temp,
            data,
            services,
            stacks,
            writes,
            owner,
        })
    }

    pub(crate) fn report(&self) {
        for write in &self.writes {
            match &write.action {
                Action::Skip => detail!("skip identical {}", write.target.display()),
                Action::Write => detail!("write {}", write.target.display()),
                Action::Replace(old) => detail!(
                    "move {} to {} and write its replacement",
                    write.target.display(),
                    old.display()
                ),
            }
        }
    }

    /// Returns whether it wrote any file; identical files are skipped.
    pub(crate) fn apply(&self, interrupt: &Interrupt) -> Result<bool> {
        step!("restoring the config and stacks");
        let mut staged = Vec::new();
        // Prepare every replacement before moving any existing file aside.
        for write in &self.writes {
            interrupt.check()?;
            if matches!(write.action, Action::Skip) {
                detail!("skip identical {}", write.target.display());
            } else {
                staged.push((write, write.stage()?));
            }
        }
        // Publish the registry last, after its stack directories are in place.
        for (write, stage) in staged.iter_mut().rev() {
            interrupt.check()?;
            write.apply(stage)?;
        }
        if staged
            .iter()
            .any(|(write, _)| write.source.file_name() == Some(OsStr::new("rewritten-config.toml")))
        {
            note!(
                "wrote target uid {} and gid {} into the restored config",
                self.owner.uid,
                self.owner.gid
            );
        }
        Ok(!staged.is_empty())
    }
}

fn unpack_config(file: File, parent: &Path, stacks: usize) -> Result<(TempDir, DirectoryModes)> {
    let dir = private_dir_in(parent)?;
    let root = dir.path();
    let mut modes = BTreeMap::new();
    config_members(file, stacks, |entry, path| {
        extract::check_parents(root, path)?;
        if entry.header().entry_type().is_dir() {
            // Keep staging directories writable until the final copy is ready.
            fs::create_dir_all(root.join(path))?;
            modes.insert(path.to_path_buf(), entry.header().mode()?);
        } else {
            ensure!(
                entry.unpack_in(root)?,
                "invalid config archive member {}",
                path.display()
            );
        }
        Ok(())
    })?;
    Ok((dir, modes))
}

pub(crate) fn verify(input: impl io::Read, stacks: usize) -> Result<()> {
    config_members(input, stacks, |entry, _| {
        io::copy(entry, &mut io::sink())?;
        Ok(())
    })
}

fn config_members<R: io::Read>(
    input: R,
    stacks: usize,
    mut consume: impl FnMut(
        &mut tar::Entry<'_, zstd::Decoder<'_, io::BufReader<R>>>,
        &Path,
    ) -> Result<()>,
) -> Result<()> {
    let mut archive = tar::Archive::new(zstd::Decoder::new(input)?);
    archive.set_preserve_permissions(true);
    archive.set_overwrite(false);
    let mut seen = HashMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = extract::checked_member(&entry.path()?)?;
        let kind = entry.header().entry_type();
        check_config_member(&path, kind, stacks)?;
        entry.header().mode()?;
        if kind.is_symlink() {
            ensure!(
                entry
                    .link_name()?
                    .is_some_and(|target| !target.as_os_str().is_empty()),
                "stack member {} has no link target",
                path.display()
            );
        }
        extract::record_member(&mut seen, &path, kind)?;
        consume(&mut entry, &path)?;
    }
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    Ok(())
}

fn check_config_member(path: &Path, kind: tar::EntryType, stacks: usize) -> Result<()> {
    if matches!(
        path.to_str(),
        Some("config/config.toml" | "config/env.toml")
    ) {
        ensure!(
            kind.is_file(),
            "config archive member {} must be a regular file",
            path.display()
        );
        return Ok(());
    }
    let mut parts = path.components();
    let is_stacks = parts
        .next()
        .is_some_and(|part| part.as_os_str() == "stacks");
    let valid_index = parts
        .next()
        .and_then(|part| part.as_os_str().to_str())
        .is_some_and(|text| {
            text.parse::<usize>()
                .is_ok_and(|index| index < stacks && index.to_string() == text)
        });
    ensure!(
        is_stacks && valid_index,
        "invalid config archive member {}",
        path.display()
    );
    if parts.next().is_none() {
        ensure!(
            kind.is_dir(),
            "stack archive root {} must be a directory",
            path.display()
        );
    } else {
        ensure!(
            kind.is_file() || kind.is_gnu_sparse() || kind.is_dir() || kind.is_symlink(),
            "invalid config archive member {}",
            path.display()
        );
    }
    Ok(())
}

struct Destinations {
    data: PathBuf,
    services: BTreeSet<String>,
    stacks: BTreeMap<String, PathBuf>,
    writes: Vec<WritePlan>,
}

fn stage_config(input: &ConfigInput<'_>) -> Result<Destinations> {
    let source = input.temp.join("config/config.toml");
    let archived = read_or_empty(&source)?;
    let parsed = Config::load_from(source, |key| match key {
        "HOLO_UID" | "HOLO_GID" => None,
        _ => std::env::var(key).ok(),
    })
    .map_err(|err| {
        anyhow::anyhow!("the archived config.toml or env.toml is not valid for this holo: {err:#}")
    })?;
    let stacks = paths_for_stacks(&parsed, input.manifest)?;
    let data = manifest::existing_prefix(&parsed.data_dir())?;
    let mut writes = plan_preferences(input, &archived, &parsed, &stacks)?;
    let services = plan_stacks(input, &stacks, &mut writes)?;
    Ok(Destinations {
        data,
        services,
        stacks,
        writes,
    })
}

fn plan_preferences(
    input: &ConfigInput<'_>,
    archived: &[u8],
    parsed: &Config,
    stacks: &BTreeMap<String, PathBuf>,
) -> Result<Vec<WritePlan>> {
    let rewritten = input.temp.join("rewritten-config.toml");
    rewrite_config(&rewritten, archived, stacks, input.owner)?;
    let current = input.current;
    let same_layout = parsed.stacks() == stacks;
    let identical_original = fs::symlink_metadata(current.path()).is_ok_and(|meta| meta.is_file())
        && fs::read(current.path())? == archived;
    let owner_changed = Owner::current(parsed) != input.owner
        || [Key::Uid, Key::Gid].into_iter().any(|key| {
            current.source(key) == Some(holo_config::Source::Env)
                && parsed.get(key) != current.get(key)
        });
    let config = Planner {
        overwrite: input.overwrite || (identical_original && same_layout && owner_changed),
        time: input.time,
        identical_original: identical_original && same_layout && !owner_changed,
        skipped: &BTreeSet::new(),
    }
    .plan(rewritten, current.path().to_path_buf())?;
    let mut writes = vec![config];
    let env = input.temp.join("config/env.toml");
    if env.is_file() {
        writes.push(
            Planner::new(input.time, input.overwrite)
                .plan(env, current.env_path().to_path_buf())?,
        );
    }
    Ok(writes)
}

fn read_or_empty(path: &Path) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(err) => Err(err).with_context(|| format!("read {}", path.display())),
    }
}

fn paths_for_stacks(config: &Config, manifest: &Manifest) -> Result<BTreeMap<String, PathBuf>> {
    let mut targets = BTreeMap::new();
    for stack in &manifest.stacks {
        let target = if let Some(relative) = stack
            .relative
            .as_deref()
            .filter(|_| manifest.default_stacks_dir)
        {
            ensure!(
                relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_))),
                "invalid relative path for stack {}",
                stack.name
            );
            config
                .stacks_dir()
                .context("set HOME or stacks_dir to restore the stack folders")?
                .join(relative)
        } else {
            stack.path.clone()
        };
        ensure!(
            target.is_absolute()
                && target
                    .components()
                    .all(|part| matches!(part, Component::RootDir | Component::Normal(_))),
            "invalid destination for stack {}",
            stack.name
        );
        ensure!(
            targets.insert(stack.name.clone(), target).is_none(),
            "duplicate stack name {}",
            stack.name
        );
    }
    Ok(targets)
}

fn rewrite_config(
    path: &Path,
    archived: &[u8],
    stacks: &BTreeMap<String, PathBuf>,
    owner: Owner,
) -> Result<()> {
    let text = std::str::from_utf8(archived).context("archived config.toml is not UTF-8")?;
    let mut table: toml::Table =
        toml::from_str(text).map_err(|_| anyhow::anyhow!("archived config.toml is invalid"))?;
    let registered: toml::Table = stacks
        .iter()
        .map(|(name, path)| (name.clone(), path.display().to_string().into()))
        .collect();
    table.insert("stacks".to_owned(), toml::Value::Table(registered));
    table.insert("uid".to_owned(), owner.uid.to_string().into());
    table.insert("gid".to_owned(), owner.gid.to_string().into());
    fs::create_dir_all(holo_sys::fs::parent_dir(path))?;
    fs::write(
        path,
        toml::to_string(&table)
            .map_err(|_| anyhow::anyhow!("could not render the restored preferences"))?,
    )?;
    Ok(())
}

fn plan_stacks(
    input: &ConfigInput<'_>,
    stacks: &BTreeMap<String, PathBuf>,
    writes: &mut Vec<WritePlan>,
) -> Result<BTreeSet<String>> {
    let mut services = BTreeSet::new();
    for (i, stack) in input.manifest.stacks.iter().enumerate() {
        let prefix = Path::new("stacks").join(i.to_string());
        let staged = input.temp.join(&prefix);
        let target = stacks
            .get(&stack.name)
            .context("stack destination missing")?;
        services.extend(holo_docker_core::view::staged_services(&staged)?);
        let target_real = target.canonicalize().unwrap_or_else(|_| target.clone());
        let skipped = input
            .skipped
            .iter()
            .filter_map(|path| {
                path.strip_prefix(&stack.path)
                    .or_else(|_| path.strip_prefix(&target_real))
                    .ok()
                    .map(Path::to_path_buf)
            })
            .collect();
        let mut write = Planner {
            overwrite: input.overwrite,
            time: input.time,
            identical_original: false,
            skipped: &skipped,
        }
        .plan(staged, target.clone())?;
        write.modes = input
            .modes
            .iter()
            .filter_map(|(path, mode)| {
                path.strip_prefix(&prefix)
                    .ok()
                    .map(|relative| (relative.to_path_buf(), *mode))
            })
            .collect();
        writes.push(write);
    }
    Ok(services)
}

fn protect_destinations(
    writes: &[WritePlan],
    data: &Path,
    run: &Path,
    services: &BTreeSet<String>,
) -> Result<()> {
    let mut targets = Vec::new();
    for write in writes
        .iter()
        .filter(|write| !matches!(write.action, Action::Skip))
    {
        let target = manifest::existing_prefix(&write.target)?;
        protect_target(&target, data, run, services)?;
        ensure!(
            !targets
                .iter()
                .any(|other: &PathBuf| other.starts_with(&target) || target.starts_with(other)),
            "overlapping restore destination {}",
            target.display()
        );
        targets.push(target);
    }
    Ok(())
}

fn protect_target(
    target: &Path,
    data: &Path,
    run: &Path,
    services: &BTreeSet<String>,
) -> Result<()> {
    protect_run(target, run)?;
    let app = target
        .strip_prefix(data)
        .ok()
        .and_then(|path| path.components().next())
        .and_then(|part| part.as_os_str().to_str());
    ensure!(
        !data.starts_with(target) && !app.is_some_and(|name| services.contains(name)),
        "restore destination {} overlaps app data",
        target.display()
    );
    Ok(())
}

pub(crate) fn protect_run(target: &Path, run: &Path) -> Result<()> {
    ensure!(
        !run.starts_with(target) && !target.starts_with(run),
        "restore destination {} overlaps the backup run",
        target.display()
    );
    Ok(())
}

struct Planner<'a> {
    overwrite: bool,
    time: &'a str,
    identical_original: bool,
    skipped: &'a BTreeSet<PathBuf>,
}

impl<'a> Planner<'a> {
    fn new(time: &'a str, overwrite: bool) -> Self {
        static EMPTY: BTreeSet<PathBuf> = BTreeSet::new();
        Self {
            overwrite,
            time,
            identical_original: false,
            skipped: &EMPTY,
        }
    }

    fn plan(&self, source: PathBuf, target: PathBuf) -> Result<WritePlan> {
        let action = match fs::symlink_metadata(&target) {
            Ok(meta)
                if self.identical_original
                    || same_content(&source, &target, &meta, self.skipped)? =>
            {
                Action::Skip
            }
            Ok(_) => {
                ensure!(
                    self.overwrite,
                    "{} differs; use --overwrite-config to keep it aside",
                    target.display()
                );
                let old = aside(&target, self.time)?;
                ensure!(!old.try_exists()?, "{} already exists", old.display());
                Action::Replace(old)
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Action::Write,
            Err(err) => return Err(err).with_context(|| format!("inspect {}", target.display())),
        };
        Ok(WritePlan {
            source,
            target,
            action,
            modes: BTreeMap::new(),
        })
    }
}

impl WritePlan {
    fn apply(&self, stage: &mut Stage) -> Result<()> {
        match &self.action {
            Action::Replace(old) => {
                if let Err(failure) = replace_target(stage.path(), &self.target, old) {
                    if failure.previous_in_stage {
                        let kept = stage.keep();
                        warn!("previous copy stays in {}", kept.display());
                    }
                    return Err(failure.err);
                }
                detail!("previous copy is in {}", old.display());
            }
            Action::Write => rename(stage.path(), &self.target)?,
            Action::Skip => return Ok(()),
        }
        holo_sys::fs::sync_dir(holo_sys::fs::parent_dir(&self.target))?;
        detail!("wrote {}", self.target.display());
        Ok(())
    }

    fn stage(&self) -> Result<Stage> {
        let parent = holo_sys::fs::parent_dir(&self.target);
        fs::create_dir_all(parent)?;
        if self.source.is_dir() {
            let stage = Stage::directory(private_dir_in(parent)?);
            copy_tree(&self.source, stage.path())?;
            apply_directory_modes(stage.path(), &self.modes)?;
            Ok(stage)
        } else {
            let mut stage = NamedTempFile::new_in(parent)?;
            io::copy(&mut File::open(&self.source)?, stage.as_file_mut())?;
            stage.as_file().sync_all()?;
            Ok(Stage::file(stage))
        }
    }
}

enum StageInner {
    File(NamedTempFile),
    Directory(TempDir),
}

struct Stage {
    path: PathBuf,
    inner: Option<StageInner>,
}

impl Stage {
    fn file(file: NamedTempFile) -> Self {
        Self {
            path: file.path().to_path_buf(),
            inner: Some(StageInner::File(file)),
        }
    }

    fn directory(dir: TempDir) -> Self {
        Self {
            path: dir.path().to_path_buf(),
            inner: Some(StageInner::Directory(dir)),
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    /// Disarms automatic cleanup so a double-faulted exchange never deletes
    /// the user's previous copy stored at the stage path.
    fn keep(&mut self) -> &Path {
        match self.inner.take() {
            Some(StageInner::File(file)) => {
                let _ = file.keep();
            }
            Some(StageInner::Directory(dir)) => {
                let _ = dir.keep();
            }
            None => {}
        }
        &self.path
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(StageInner::Directory(dir)) = &self.inner
            && dir.path().exists()
        {
            make_writable_tree(dir.path());
        }
    }
}

/// Restores owner write/search bits across a staged directory tree before
/// `TempDir::drop` deletes it on an aborted restore.
fn make_writable_tree(dir: &Path) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.file_type().is_dir() {
        return;
    }
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(mode | 0o700));
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            make_writable_tree(&entry.path());
        }
    }
}

#[derive(Debug)]
struct ReplaceError {
    err: anyhow::Error,
    previous_in_stage: bool,
}

/// Replaces `target` with `stage` and moves the old `target` to `old`.
/// Uses `RENAME_EXCHANGE` so `target` never disappears, falling back to a
/// two-step rename only when the filesystem reports `EXCHANGE` unsupported.
fn replace_target(stage: &Path, target: &Path, old: &Path) -> Result<(), ReplaceError> {
    match rustix::fs::renameat_with(CWD, stage, CWD, target, RenameFlags::EXCHANGE) {
        Ok(()) => {
            if let Err(err) = rename(stage, old) {
                let previous_in_stage = if let Err(back) =
                    rustix::fs::renameat_with(CWD, stage, CWD, target, RenameFlags::EXCHANGE)
                {
                    warn!("could not put the previous copy back: {back}");
                    true
                } else {
                    false
                };
                return Err(ReplaceError {
                    err,
                    previous_in_stage,
                });
            }
            Ok(())
        }
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => {
            rename(target, old).map_err(|err| ReplaceError {
                err,
                previous_in_stage: false,
            })?;
            if let Err(err) = rename(stage, target) {
                if let Err(back) = rename(old, target) {
                    warn!("could not put the previous copy back: {back:#}");
                }
                return Err(ReplaceError {
                    err,
                    previous_in_stage: false,
                });
            }
            Ok(())
        }
        Err(err) => Err(ReplaceError {
            err: anyhow::Error::new(io::Error::from(err)).context(format!(
                "exchange {} and {}",
                stage.display(),
                target.display()
            )),
            previous_in_stage: false,
        }),
    }
}

fn aside(path: &Path, time: &str) -> Result<PathBuf> {
    let mut name = path
        .file_name()
        .context("destination has no file name")?
        .to_owned();
    name.push(format!(".replaced-{time}"));
    Ok(path.with_file_name(name))
}

fn rename(from: &Path, to: &Path) -> Result<()> {
    rustix::fs::renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)
        .with_context(|| format!("rename {} to {}", from.display(), to.display()))
}

fn same_content(
    source: &Path,
    target: &Path,
    meta: &Metadata,
    skipped: &BTreeSet<PathBuf>,
) -> Result<bool> {
    if source.is_dir() && (meta.is_dir() || (meta.is_symlink() && target.is_dir())) {
        let mut skipped = skipped.clone();
        let source = fingerprint(source, &mut skipped, None)?;
        let target = fingerprint(&target.canonicalize()?, &mut skipped, Some(&source))?;
        return Ok(source
            .iter()
            .filter(|(path, _)| !is_skipped(path, &skipped, None))
            .eq(target
                .iter()
                .filter(|(path, _)| !is_skipped(path, &skipped, Some(&source)))));
    }
    if source.is_file() && meta.is_file() {
        return Ok(hash(source)? == hash(target)?);
    }
    Ok(false)
}

/// Whether `path` or a folder above it was skipped. The manifest spells a
/// name that is not UTF-8 with U+FFFD, so for a live path the lossy
/// spelling counts too, but only where the archive, `archived`, holds no
/// member of those exact bytes: a skipped name never hides an archived one.
fn is_skipped(
    path: &Path,
    skipped: &BTreeSet<PathBuf>,
    archived: Option<&BTreeMap<PathBuf, Member>>,
) -> bool {
    path.ancestors().any(|ancestor| {
        skipped.contains(ancestor)
            || archived.is_some_and(|archived| {
                !archived.contains_key(ancestor)
                    && skipped.contains(Path::new(ancestor.to_string_lossy().as_ref()))
            })
    })
}

#[derive(PartialEq, Eq)]
enum Member {
    File(String, u64),
    Directory,
    Link(PathBuf),
    Special,
}

/// The members below `root`. `archived` is the archive's fingerprint when
/// `root` is the live copy; see [`is_skipped`].
fn fingerprint(
    root: &Path,
    skipped: &mut BTreeSet<PathBuf>,
    archived: Option<&BTreeMap<PathBuf, Member>>,
) -> Result<BTreeMap<PathBuf, Member>> {
    let mut result = BTreeMap::new();
    for entry in stack_walk(root) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                skip_unreadable_directory(root, &err, skipped)?;
                continue;
            }
        };
        let path = entry.path();
        let relative = path.strip_prefix(root)?;
        if is_skipped(relative, skipped, archived) {
            continue;
        }
        match fingerprint_member(&entry) {
            Ok(member) => {
                result.insert(relative.to_path_buf(), member);
            }
            Err(err)
                if err
                    .downcast_ref::<io::Error>()
                    .is_some_and(|err| err.kind() == ErrorKind::PermissionDenied) =>
            {
                skip_comparison(path, relative, skipped);
            }
            Err(err) => return Err(err),
        }
    }
    Ok(result)
}

fn fingerprint_member(entry: &ignore::DirEntry) -> Result<Member> {
    match entry.file_type() {
        Some(ty) if ty.is_dir() => Ok(Member::Directory),
        Some(ty) if ty.is_symlink() => Ok(Member::Link(fs::read_link(entry.path())?)),
        Some(ty) if ty.is_file() => {
            let (hash, size) = hash(entry.path())?;
            Ok(Member::File(hash, size))
        }
        _ => Ok(Member::Special),
    }
}

fn skip_unreadable_directory(
    root: &Path,
    err: &ignore::Error,
    skipped: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    match err {
        ignore::Error::WithDepth { err, .. } => skip_unreadable_directory(root, err, skipped),
        ignore::Error::WithPath { path, err }
            if err
                .io_error()
                .is_some_and(|err| err.kind() == ErrorKind::PermissionDenied) =>
        {
            skip_comparison(path, path.strip_prefix(root)?, skipped);
            Ok(())
        }
        _ => anyhow::bail!("could not compare stack files: {err}"),
    }
}

fn skip_comparison(path: &Path, relative: &Path, skipped: &mut BTreeSet<PathBuf>) {
    // A stack found identical keeps its live copy, so say what was unseen.
    note!(
        "not compared, holo can't read it: {}; it keeps its live copy",
        path.display()
    );
    skipped.insert(relative.to_path_buf());
}

fn hash(path: &Path) -> Result<(String, u64)> {
    helper::hash_copy(walk::open_file(path)?, io::sink(), |_| {})
}

fn copy_tree(root: &Path, target: &Path) -> Result<()> {
    for entry in stack_walk(root) {
        let entry = entry?;
        let path = entry.path();
        let target = target.join(path.strip_prefix(root)?);
        let meta = fs::symlink_metadata(path)?;
        copy_entry(path, &target, &meta, entry.depth())?;
    }
    Ok(())
}

/// A temporary folder that only the owner can enter, so staged stack files
/// such as `.env` stay private until their archived modes are applied.
fn private_dir_in(parent: &Path) -> io::Result<TempDir> {
    tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
}

fn apply_directory_modes(root: &Path, modes: &DirectoryModes) -> Result<()> {
    let mut ordered: Vec<_> = modes.iter().collect();
    ordered.sort_unstable_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (relative, mode) in ordered {
        fs::set_permissions(root.join(relative), fs::Permissions::from_mode(*mode))?;
    }
    Ok(())
}

fn stack_walk(root: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .filter_entry(keep_stack_entry)
        .build()
}

fn copy_entry(src: &Path, target: &Path, meta: &Metadata, depth: usize) -> Result<()> {
    if depth == 0 {
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir(target)?;
    } else if meta.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(src)?, target)?;
    } else {
        ensure!(meta.is_file(), "unsupported stack member {}", src.display());
        fs::copy(src, target)?;
        fs::set_permissions(
            target,
            fs::Permissions::from_mode(meta.permissions().mode()),
        )?;
        File::open(target)?.sync_all()?;
    }
    Ok(())
}

pub(crate) fn report_preferences(config: &Config) {
    note!("check these restored preferences with `holo config` before deploying");
    for key in [
        Key::Hostname,
        Key::PublicIp,
        Key::LanIp,
        Key::Uid,
        Key::Gid,
        Key::DockerGid,
        Key::DataDir,
    ] {
        detail!("{} = {}", key.name(), config.get(key).unwrap_or("(unset)"));
    }
}

#[cfg(test)]
mod tests {
    use tar::{Builder, EntryType, Header};

    use super::super::write;
    use super::*;

    #[test]
    fn generated_names_are_excluded_only_for_non_directories_in_the_stack_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let stack = root.join("media");
        let service = "compose.auto-reports.yml";
        fs::create_dir_all(stack.join(service)).unwrap();
        fs::create_dir_all(stack.join("web/conf")).unwrap();
        let kept = [
            ("compose.auto-reports.yml/compose.yml", "services: {}\n"),
            ("web/conf/compose.auto.yml", "nested\n"),
        ];
        for (path, body) in kept {
            fs::write(stack.join(path), body).unwrap();
        }
        let generated = [".compose.auto.yml", "compose.auto.labels.yml"];
        for path in generated {
            fs::write(stack.join(path), "generated\n").unwrap();
        }
        let file = root.join("config.toml");
        fs::write(&file, format!("[stacks]\nmedia = '{}'\n", stack.display())).unwrap();
        let config = Config::load_from(file, |_| None).unwrap();
        let mut manifest = Manifest::new(&config, "0.10.0", "20260301T000000Z".to_owned()).unwrap();
        let run = root.join("run");
        fs::create_dir(&run).unwrap();
        manifest.archives.push(write(&config, &run).unwrap());

        let plan =
            ConfigPlan::build(&config, &run, &manifest, Owner::current(&config), false).unwrap();
        assert!(plan.services.contains(service));
        let stack_write = plan
            .writes
            .iter()
            .find(|write| write.target == stack)
            .unwrap();
        assert!(matches!(stack_write.action, Action::Skip));
        let staged = stack_write.stage().unwrap();
        for (path, body) in kept {
            assert_eq!(fs::read_to_string(staged.path().join(path)).unwrap(), body);
        }
        assert_eq!(
            generated.map(|path| stack_write.source.join(path).exists()),
            [false, false]
        );
    }

    #[test]
    fn invalid_archived_preferences_report_the_key_or_line_without_the_value() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("live/config.toml"), |_| None).unwrap();
        let time = "20260301T000000Z";
        let manifest = Manifest::new(&config, "0.10.0", time.to_owned()).unwrap();
        let staged = dir.path().join("staged");
        fs::create_dir_all(staged.join("config")).unwrap();
        let input = ConfigInput {
            current: &config,
            manifest: &manifest,
            temp: &staged,
            modes: &BTreeMap::new(),
            skipped: &[],
            owner: Owner::current(&config),
            overwrite: false,
            time,
        };
        for (file, text, expected, hidden) in [
            (
                "config.toml",
                "public_domain = \"Example.com\"\n",
                "public_domain must be in lower case",
                "Example.com",
            ),
            (
                "env.toml",
                "OK = 'value'\nBROKEN = private-value\n",
                "invalid TOML at line 2",
                "private-value",
            ),
        ] {
            let archived = staged.join("config").join(file);
            fs::write(&archived, text).unwrap();
            let Err(err) = stage_config(&input) else {
                panic!("accepted invalid {file}");
            };
            let message = err.to_string();
            assert!(
                message.starts_with(
                    "the archived config.toml or env.toml is not valid for this holo: "
                )
            );
            assert!(message.contains(expected), "{message}");
            assert!(!message.contains(hidden), "{message}");
            fs::remove_file(archived).unwrap();
        }
    }

    #[test]
    fn invalid_config_members_leave_the_staging_parent_empty() {
        let fixtures: &[(&str, &[(EntryType, &str)])] = &[
            (
                "invalid config archive member",
                &[(EntryType::Regular, "outside")],
            ),
            (
                "invalid config archive member",
                &[(EntryType::Directory, "stacks/1")],
            ),
            (
                "invalid config archive member",
                &[(EntryType::Link, "stacks/0/hard")],
            ),
            ("must be a directory", &[(EntryType::Regular, "stacks/0")]),
            (
                "unsafe archive member",
                &[(EntryType::Regular, "stacks/0/../bad")],
            ),
            (
                "unsafe archive member",
                &[(EntryType::Regular, "/stacks/0/bad")],
            ),
            (
                "duplicate archive member",
                &[
                    (EntryType::Regular, "config/config.toml"),
                    (EntryType::Regular, "config/./config.toml"),
                ],
            ),
        ];
        for (expected, members) in fixtures {
            let root = tempfile::tempdir().unwrap();
            let mut tar = Builder::new(Vec::new());
            // Make each refusal clean up an entry that was already unpacked.
            raw_member(&mut tar, EntryType::Regular, "config/env.toml");
            for &(kind, path) in *members {
                raw_member(&mut tar, kind, path);
            }
            let mut file = tempfile::tempfile().unwrap();
            zstd::stream::copy_encode(tar.into_inner().unwrap().as_slice(), &mut file, 1).unwrap();
            io::Seek::rewind(&mut file).unwrap();
            match unpack_config(file, root.path(), 1) {
                Ok(_) => panic!("accepted {members:?}"),
                Err(err) => assert!(err.to_string().contains(expected), "{members:?}: {err:#}"),
            }
            assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0, "{members:?}");
        }
    }

    #[test]
    fn unpacks_the_config_archive_into_a_private_folder() {
        let root = tempfile::tempdir().unwrap();
        let mut tar = Builder::new(Vec::new());
        raw_member(&mut tar, EntryType::Regular, "config/env.toml");
        let mut file = tempfile::tempfile().unwrap();
        zstd::stream::copy_encode(tar.into_inner().unwrap().as_slice(), &mut file, 1).unwrap();
        io::Seek::rewind(&mut file).unwrap();

        let (staged, _) = unpack_config(file, root.path(), 1).unwrap();
        assert_eq!(mode_of(staged.path()), 0o700);
    }

    #[test]
    fn a_staged_stack_gets_its_archived_mode_after_the_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(source.join(".env"), "KEY=value\n").unwrap();
        for mode in [0o755, 0o750] {
            let write = WritePlan {
                source: source.clone(),
                target: dir.path().join("target/media"),
                action: Action::Write,
                modes: BTreeMap::from([(PathBuf::new(), mode)]),
            };
            let staged = write.stage().unwrap();
            assert_eq!(mode_of(staged.path()), mode);
        }
    }

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn raw_member(tar: &mut Builder<Vec<u8>>, kind: EntryType, path: &str) {
        let mut header = Header::new_gnu();
        header.set_size(0);
        header.set_mode(0o700);
        header.set_entry_type(kind);
        header.as_gnu_mut().unwrap().name[..path.len()].copy_from_slice(path.as_bytes());
        if kind.is_hard_link() {
            header.set_link_name("stacks/0/file").unwrap();
        }
        header.set_cksum();
        tar.append(&header, io::empty()).unwrap();
    }

    #[test]
    fn stack_paths_use_the_new_home_only_for_default_relative_paths() {
        let target = tempfile::tempdir().unwrap();
        let file = target.path().join("config.toml");
        let load = || {
            Config::load_from(file.clone(), |key| {
                (key == "HOME").then_some("/home/restored".to_owned())
            })
            .unwrap()
        };
        let mut manifest = Manifest::new(&load(), "0.10.0", "20260301T000000Z".to_owned()).unwrap();
        manifest.default_stacks_dir = true;
        manifest.stacks.push(manifest::Stack {
            name: "media".to_owned(),
            path: PathBuf::from("/home/original/holo/media"),
            relative: Some(PathBuf::from("media")),
            labels_unread: false,
        });
        assert_eq!(
            paths_for_stacks(&load(), &manifest).unwrap()["media"],
            Path::new("/home/restored/holo/media")
        );
        fs::write(&file, "stacks_dir = '/srv/stacks'\n").unwrap();
        assert_eq!(
            paths_for_stacks(&load(), &manifest).unwrap()["media"],
            Path::new("/srv/stacks/media")
        );
        manifest.default_stacks_dir = false;
        assert_eq!(
            paths_for_stacks(&load(), &manifest).unwrap()["media"],
            manifest.stacks[0].path
        );
        for path in ["/srv/../media", "relative"] {
            manifest.stacks[0].path = PathBuf::from(path);
            assert!(paths_for_stacks(&load(), &manifest).is_err(), "{path}");
        }
        manifest.default_stacks_dir = true;
        manifest.stacks[0].relative = Some(PathBuf::from("../media"));
        assert!(paths_for_stacks(&load(), &manifest).is_err());
    }

    #[test]
    fn stage_drop_cleans_up_read_only_staged_directories() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        let nested = source.join("readonly/sub");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("compose.yml"), "services: {}\n").unwrap();

        let write = WritePlan {
            source,
            target: dir.path().join("dest/media"),
            action: Action::Write,
            modes: BTreeMap::from([
                (PathBuf::new(), 0o500),
                (PathBuf::from("readonly"), 0o500),
                (PathBuf::from("readonly/sub"), 0o500),
            ]),
        };
        let staged = write.stage().unwrap();
        let staged_path = staged.path().to_path_buf();
        assert_eq!(mode_of(&staged_path), 0o500);
        drop(staged);
        assert!(
            !staged_path.exists(),
            "read-only staged directory should have been removed on drop"
        );
    }

    #[test]
    fn replace_target_swaps_atomically_and_rolls_back_when_old_path_exists() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("config.toml");
        let old = dir.path().join("config.toml.replaced-now");
        fs::write(&target, "old\n").unwrap();

        let mut stage = NamedTempFile::new_in(dir.path()).unwrap();
        io::Write::write_all(stage.as_file_mut(), b"new\n").unwrap();
        replace_target(stage.path(), &target, &old).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(&old).unwrap(), "old\n");

        // When `old` already exists, rollback restores `target` and keeps the rename error.
        let mut stage2 = NamedTempFile::new_in(dir.path()).unwrap();
        io::Write::write_all(stage2.as_file_mut(), b"third\n").unwrap();
        let failure = replace_target(stage2.path(), &target, &old).unwrap_err();
        assert!(!failure.previous_in_stage);
        assert_eq!(fs::read_to_string(&target).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(&old).unwrap(), "old\n");

        // Disarming a stage keeps its contents on disk after drop.
        let mut kept = Stage::directory(private_dir_in(dir.path()).unwrap());
        let kept_path = kept.keep().to_path_buf();
        drop(kept);
        assert!(kept_path.is_dir());
    }
}

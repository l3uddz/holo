//! Stages `config.toml`, `env.toml`, and registered stacks for the Restic
//! `kind:config` snapshot, commits + promotes it atomically, and validates +
//! applies config/stack restoration from a Restic `kind:config` snapshot.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{Config, Key};
use holo_log::{detail, note, step};
use rustix::fs::{AtFlags, CWD, RenameFlags, Timespec, Timestamps, futimens, utimensat};
use rustix::io::Errno;
use tempfile::{NamedTempFile, TempDir};
use tracing::warn;

use crate::extract::Owner;
use crate::helper;
use crate::manifest::{self, Archive, Kind, MANIFEST_FILE, Manifest};
use crate::repo::{self, RepoTarget};
use crate::restic::{self, Restic};
use crate::signals::Interrupt;

/// Keeps every entry in a stack walk except generated Compose files in the
/// stack root.
pub(crate) fn keep_stack_entry(entry: &ignore::DirEntry) -> bool {
    if entry.depth() != 1 || entry.file_type().is_some_and(|kind| kind.is_dir()) {
        return true;
    }
    let name = entry.file_name();
    !(holo_docker_core::is_generated_compose_file(name)
        || holo_docker_core::is_legacy_generated_compose_file(name))
}

/// Private mode-`0700` temporary directory that ensures any read-only nested
/// directories become writable before `TempDir` removes the tree on drop.
struct WritableTempDir(TempDir);

impl WritableTempDir {
    fn new(prefix: &str) -> Result<Self> {
        Ok(Self(restic::runtime_temp_dir(prefix)?))
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for WritableTempDir {
    fn drop(&mut self) {
        make_writable_tree(self.0.path());
    }
}

/// Private mode-`0700` staging directory holding `config/` and `stacks/`
/// ready for `manifest.toml` and `restic backup .`.
pub(crate) struct StagedConfig {
    dir: WritableTempDir,
    pub archive: Archive,
}

/// Committed and promoted `kind:config` snapshot details.
pub(crate) struct CommittedConfig {
    pub snapshot_id: String,
    pub data_added_packed: u64,
    pub total_bytes: u64,
}

/// Stages `config.toml`, `env.toml` (when present), and every registered stack
/// into a private mode-`0700` temporary directory at run start.
pub(crate) fn stage(config: &Config, password: &str) -> Result<StagedConfig> {
    let dir = WritableTempDir::new("holo-config-stage-")?;
    let mut staged = StagedConfig {
        dir,
        archive: Archive::new(Kind::Config, "holo".to_owned(), None, "live"),
    };
    stage_config_file(
        config.path(),
        &staged.dir.path().join("config/config.toml"),
        &mut staged.archive,
    )?;
    stage_config_file(
        config.env_path(),
        &staged.dir.path().join("config/env.toml"),
        &mut staged.archive,
    )?;
    for (index, root) in config.stacks().values().enumerate() {
        let canonical = root
            .canonicalize()
            .with_context(|| format!("open registered stack {}", root.display()))?;
        let dst = staged.dir.path().join("stacks").join(index.to_string());
        fs::create_dir_all(&dst)?;
        stage_stack(config, password, &canonical, &dst, &mut staged.archive)?;
    }
    Ok(staged)
}

fn stage_config_file(src: &Path, dst: &Path, info: &mut Archive) -> Result<()> {
    match File::open(src) {
        Ok(file) => copy_regular_file(file, src, dst, info),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("read {}", src.display())),
    }
}

fn copy_regular_file(mut file: File, src: &Path, dst: &Path, info: &mut Archive) -> Result<()> {
    let meta = file.metadata()?;
    ensure!(
        meta.is_file(),
        "config snapshot member {} must be a regular file",
        src.display()
    );
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dst)
        .with_context(|| format!("stage {}", dst.display()))?;
    let copied = io::copy(&mut file, &mut out)?;
    let _ = futimens(&out, &metadata_times(&meta));
    // Apply exact permission bits after creation so the process umask never
    // strips group/other bits from staged stack files, while keeping owner
    // read permission so Restic can read staged copies of non-owned files.
    out.set_permissions(fs::Permissions::from_mode(
        (meta.permissions().mode() & 0o7777) | 0o400,
    ))
    .with_context(|| format!("set permissions on {}", dst.display()))?;
    info.files += 1;
    info.bytes_read += copied;
    Ok(())
}

fn metadata_times(meta: &Metadata) -> Timestamps {
    Timestamps {
        last_access: Timespec {
            tv_sec: meta.atime(),
            tv_nsec: meta.atime_nsec(),
        },
        last_modification: Timespec {
            tv_sec: meta.mtime(),
            tv_nsec: meta.mtime_nsec(),
        },
    }
}

fn stage_stack(
    config: &Config,
    password: &str,
    root: &Path,
    dst_root: &Path,
    info: &mut Archive,
) -> Result<()> {
    let mut dir_meta: Vec<(PathBuf, u32, Timestamps)> = Vec::new();
    // Capture the stack root metadata BEFORE opening/reading the directory so
    // its access timestamp is recorded prior to traversal.
    if let Ok(meta) = fs::symlink_metadata(root) {
        dir_meta.push((
            dst_root.to_path_buf(),
            meta.permissions().mode(),
            metadata_times(&meta),
        ));
    }
    info.files += 1;
    stage_stack_dir(config, password, root, dst_root, 1, info, &mut dir_meta)?;
    // Apply timestamps and recorded directory modes bottom-up so read-only
    // folders stay writable while staging children and keep owner read/search
    // for Restic.
    dir_meta.sort_by_key(|(path, _, _)| std::cmp::Reverse(path.components().count()));
    for (path, mode, times) in dir_meta {
        let _ = utimensat(CWD, &path, &times, AtFlags::SYMLINK_NOFOLLOW);
        let safe_mode = (mode & 0o7777) | 0o500;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(safe_mode));
    }
    Ok(())
}

fn is_generated_root_compose(name: &OsStr) -> bool {
    holo_docker_core::is_generated_compose_file(name)
        || holo_docker_core::is_legacy_generated_compose_file(name)
}

#[allow(clippy::too_many_arguments)]
fn stage_stack_dir(
    config: &Config,
    password: &str,
    src_dir: &Path,
    dst_dir: &Path,
    depth: usize,
    info: &mut Archive,
    dir_meta: &mut Vec<(PathBuf, u32, Timestamps)>,
) -> Result<()> {
    let Ok(read) = fs::read_dir(src_dir) else {
        record_skipped(config, password, src_dir, info);
        return Ok(());
    };
    let mut children: Vec<(std::ffi::OsString, PathBuf)> = Vec::new();
    for item in read {
        let Ok(entry) = item else {
            record_skipped(config, password, src_dir, info);
            continue;
        };
        children.push((entry.file_name(), entry.path()));
    }
    children.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (name, src) in children {
        let Ok(meta) = fs::symlink_metadata(&src) else {
            record_skipped(config, password, &src, info);
            continue;
        };
        let ty = meta.file_type();
        if depth == 1 && !ty.is_dir() && is_generated_root_compose(&name) {
            continue;
        }
        let dst = dst_dir.join(&name);
        stage_stack_child(config, password, &src, &dst, &meta, depth, info, dir_meta)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn stage_stack_child(
    config: &Config,
    password: &str,
    src: &Path,
    dst: &Path,
    meta: &Metadata,
    depth: usize,
    info: &mut Archive,
    dir_meta: &mut Vec<(PathBuf, u32, Timestamps)>,
) -> Result<()> {
    let ty = meta.file_type();
    if ty.is_dir() {
        let times = metadata_times(meta);
        fs::create_dir_all(dst)?;
        dir_meta.push((dst.to_path_buf(), meta.permissions().mode(), times));
        info.files += 1;
        stage_stack_dir(config, password, src, dst, depth + 1, info, dir_meta)?;
    } else if ty.is_symlink() {
        // Capture symlink timestamps from `meta` BEFORE `read_link` updates atime.
        let times = metadata_times(meta);
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(target, dst)?;
        let _ = utimensat(CWD, dst, &times, AtFlags::SYMLINK_NOFOLLOW);
        info.files += 1;
    } else if ty.is_file() {
        match open_nonblocking(src) {
            Ok(file) => copy_regular_file(file, src, dst, info)?,
            Err(_) => record_skipped(config, password, src, info),
        }
    } else {
        record_skipped(config, password, src, info);
    }
    Ok(())
}

const NONBLOCK_NOFOLLOW: rustix::fs::OFlags =
    rustix::fs::OFlags::NOFOLLOW.union(rustix::fs::OFlags::NONBLOCK);

fn open_nonblocking(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(NONBLOCK_NOFOLLOW.bits().cast_signed())
        .open(path)
}

fn record_skipped(config: &Config, password: &str, path: &Path, info: &mut Archive) {
    let display = path.to_string_lossy();
    let masked = restic::sanitize(config, None, password, &display);
    warn!("skip unreadable or unsupported stack member {masked}");
    info.skipped.push(PathBuf::from(display.into_owned()));
    info.warnings += 1;
}

/// Writes `manifest.toml` (format `2`), backs up the staging directory tagged
/// `state:pending`, forgets on any non-zero exit (including `3`), and promotes
/// via `restic tag --retry-lock 30s --json` confirming `changed_snapshots == 1`.
pub(crate) fn commit(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    staged: &StagedConfig,
    manifest: &Manifest,
    interrupt: &Interrupt,
) -> Result<CommittedConfig> {
    let redacted = manifest.redact_for_storage(config, restic.password());
    redacted.validate()?;
    let rendered = toml::to_string(&redacted).context("render manifest.toml")?;
    let manifest_path = staged.dir.path().join(MANIFEST_FILE);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&manifest_path)
        .context("write manifest.toml into config staging dir")?;
    io::Write::write_all(&mut file, rendered.as_bytes())?;
    file.sync_all()?;

    let (apps_total, complete_apps, failed_apps, logical_bytes, modes) =
        summarize_for_tags(manifest);
    let tags = repo::build_config_tags(
        &manifest.time,
        apps_total,
        complete_apps,
        logical_bytes,
        &modes,
    );
    let result = restic.backup_staging_dir(
        config,
        repo_arg,
        staged.dir.path(),
        &manifest.host,
        &tags,
        interrupt,
    )?;
    if result.exit_code != 0 {
        if let Some(id) = &result.snapshot_id {
            let _ = restic.forget(config, repo_arg, std::slice::from_ref(id), None, interrupt);
        }
        bail!(
            "config snapshot exited with status {} and was not published",
            result.exit_code
        );
    }
    let pending_id = result
        .snapshot_id
        .context("restic backup for config snapshot reported no snapshot ID")?;
    let final_state = if failed_apps == 0 {
        repo::TAG_STATE_COMPLETE.to_owned()
    } else {
        format!("state:failed:{failed_apps}")
    };
    let promoted_id =
        match restic.promote_config_tag(config, repo_arg, &pending_id, &final_state, interrupt) {
            Ok(id) => id,
            Err(err) => {
                let _ = restic.forget(
                    config,
                    repo_arg,
                    std::slice::from_ref(&pending_id),
                    None,
                    interrupt,
                );
                return Err(err).context("promote config snapshot");
            }
        };
    Ok(CommittedConfig {
        snapshot_id: promoted_id,
        data_added_packed: result.summary.data_added_packed,
        total_bytes: result.summary.total_bytes_processed,
    })
}

pub(crate) fn expected_summary_tags(manifest: &Manifest) -> repo::ConfigSummaryTags {
    let (apps_total, complete_apps, failed_apps, logical_bytes, modes) =
        summarize_for_tags(manifest);
    let state = if failed_apps == 0 {
        repo::RunState::Complete
    } else {
        repo::RunState::Failed(failed_apps)
    };
    repo::ConfigSummaryTags {
        state,
        apps_total,
        complete_apps,
        logical_bytes,
        modes,
    }
}

fn summarize_for_tags(manifest: &Manifest) -> (usize, usize, usize, u64, Vec<String>) {
    let mut total = 0usize;
    let mut complete = 0usize;
    let mut failed = 0usize;
    let mut logical = 0u64;
    let mut modes = BTreeSet::new();
    for archive in &manifest.archives {
        logical = logical.saturating_add(archive.bytes_read);
        if archive.kind == Kind::App {
            total += 1;
            if archive.status == manifest::Status::Complete {
                complete += 1;
            } else {
                failed += 1;
            }
            modes.insert(archive.mode.clone());
        }
    }
    (
        total,
        complete,
        failed,
        logical,
        modes.into_iter().collect(),
    )
}

/// Reads stored secret values from `config/env.toml` inside a `kind:config`
/// snapshot when present so `holo backup show` masks rotated secrets too.
/// Returns `Ok(Vec::new())` only when the snapshot contains no
/// `config/env.toml`; fails closed if it exists but cannot be read or parsed.
pub(crate) fn snapshot_env_secrets(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    config_snap_id: &str,
    interrupt: Option<&Interrupt>,
) -> Result<Vec<String>> {
    let nodes = restic.ls(config, repo_arg, config_snap_id, interrupt)?;
    let has_env = nodes
        .iter()
        .any(|node| node.path.trim_start_matches('/') == "config/env.toml");
    if !has_env {
        return Ok(Vec::new());
    }
    let bytes = restic
        .dump(
            config,
            repo_arg,
            config_snap_id,
            "/config/env.toml",
            interrupt,
        )
        .context("read archived config/env.toml to mask rotated secrets")?;
    let text =
        std::str::from_utf8(&bytes).context("archived config/env.toml is not valid UTF-8")?;
    let table: toml::Table = toml::from_str(text)
        .map_err(|_| anyhow::anyhow!("archived config/env.toml is not valid TOML"))?;
    Ok(table
        .values()
        .filter_map(toml::Value::as_str)
        .filter(|val| !val.is_empty())
        .map(str::to_owned)
        .collect())
}

/// Restorable configuration and stack plan backed by a Restic `kind:config`
/// snapshot restored into a private mode-`0700` temporary directory.
pub(crate) struct ConfigPlan {
    _temp: WritableTempDir,
    pub data: PathBuf,
    pub services: BTreeSet<String>,
    pub stacks: BTreeMap<String, PathBuf>,
    writes: Vec<WritePlan>,
    owner: Owner,
}

struct WritePlan {
    source: PathBuf,
    target: PathBuf,
    action: Action,
    modes: DirectoryModes,
    times: EntryTimes,
}

enum Action {
    Skip,
    Write,
    Replace(PathBuf),
}

type DirectoryModes = BTreeMap<PathBuf, u32>;
type EntryTimes = BTreeMap<PathBuf, Timestamps>;

struct ConfigInput<'a> {
    current: &'a Config,
    manifest: &'a Manifest,
    temp: &'a Path,
    modes: &'a DirectoryModes,
    times: &'a EntryTimes,
    skipped: &'a [PathBuf],
    owner: Owner,
    overwrite: bool,
    time: &'a str,
}

impl ConfigPlan {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_from_restic(
        restic: &Restic,
        current: &Config,
        repo: &RepoTarget,
        config_snap_id: &str,
        manifest: &Manifest,
        owner: Owner,
        overwrite: bool,
        interrupt: Option<&Interrupt>,
    ) -> Result<Self> {
        let archive = manifest
            .archives
            .iter()
            .find(|entry| entry.kind == Kind::Config)
            .context("run has no config snapshot record")?;
        let temp = WritableTempDir::new("holo-config-restore-")?;
        restic.restore_host(
            current,
            &repo.restic_arg(),
            config_snap_id,
            temp.path(),
            !repo.is_remote(),
            interrupt,
        )?;
        let (modes, times) = validate_restored_tree(temp.path(), manifest.stacks.len())?;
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
            times: &times,
            skipped: &archive.skipped,
            owner,
            overwrite,
            time: &time,
        })?;
        protect_destinations(&writes, &data, repo.local_path(), &services)?;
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

    pub(crate) fn apply(&self, interrupt: &Interrupt) -> Result<bool> {
        step!("restoring the config and stacks");
        let mut staged = Vec::new();
        for write in &self.writes {
            interrupt.check()?;
            if matches!(write.action, Action::Skip) {
                detail!("skip identical {}", write.target.display());
            } else {
                staged.push((write, write.stage()?));
            }
        }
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

/// Validates that the restored `kind:config` snapshot contains ONLY
/// `manifest.toml`, `config/config.toml`, `config/env.toml`, and
/// `stacks/<index>/...` without unexpected paths or symlink escapes, and
/// records original directory modes and entry timestamps before staging reads
/// any files or makes read-only folders writable.
fn validate_restored_tree(root: &Path, stacks: usize) -> Result<(DirectoryModes, EntryTimes)> {
    let mut modes = BTreeMap::new();
    let mut times = BTreeMap::new();
    validate_dir(root, root, stacks, &mut modes, &mut times)?;
    Ok((modes, times))
}

fn validate_dir(
    root: &Path,
    dir: &Path,
    stacks: usize,
    modes: &mut DirectoryModes,
    times: &mut EntryTimes,
) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let rel = path.strip_prefix(root)?;
        let meta = fs::symlink_metadata(&path)?;
        check_allowed_member(rel, &meta, stacks)?;
        times.insert(rel.to_path_buf(), metadata_times(&meta));
        if meta.is_dir() {
            let mode = meta.permissions().mode();
            modes.insert(rel.to_path_buf(), mode);
            let writable = mode | 0o700;
            if writable != mode {
                fs::set_permissions(&path, fs::Permissions::from_mode(writable))?;
            }
            validate_dir(root, &path, stacks, modes, times)?;
        }
    }
    Ok(())
}

fn check_allowed_member(rel: &Path, meta: &Metadata, stacks: usize) -> Result<()> {
    if rel == Path::new(MANIFEST_FILE) {
        ensure!(meta.is_file(), "manifest.toml must be a regular file");
        return Ok(());
    }
    if rel == Path::new("config") || rel == Path::new("stacks") {
        ensure!(meta.is_dir(), "{} must be a directory", rel.display());
        return Ok(());
    }
    if matches!(rel.to_str(), Some("config/config.toml" | "config/env.toml")) {
        ensure!(
            meta.is_file(),
            "config snapshot member {} must be a regular file",
            rel.display()
        );
        return Ok(());
    }
    let mut parts = rel.components();
    let is_stacks = parts.next().is_some_and(|p| p.as_os_str() == "stacks");
    let valid_index = parts
        .next()
        .and_then(|p| p.as_os_str().to_str())
        .is_some_and(|text| {
            text.parse::<usize>()
                .is_ok_and(|idx| idx < stacks && idx.to_string() == text)
        });
    ensure!(
        is_stacks && valid_index,
        "invalid config snapshot member {}",
        rel.display()
    );
    if parts.next().is_none() {
        ensure!(
            meta.is_dir(),
            "stack root {} must be a directory",
            rel.display()
        );
    } else {
        let ty = meta.file_type();
        ensure!(
            ty.is_file() || ty.is_dir() || ty.is_symlink(),
            "invalid config snapshot member {}",
            rel.display()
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
        write.times = input
            .times
            .iter()
            .filter_map(|(path, ts)| {
                path.strip_prefix(&prefix)
                    .ok()
                    .map(|relative| (relative.to_path_buf(), ts.clone()))
            })
            .collect();
        writes.push(write);
    }
    Ok(services)
}

fn protect_destinations(
    writes: &[WritePlan],
    data: &Path,
    local_repo: Option<&Path>,
    services: &BTreeSet<String>,
) -> Result<()> {
    let mut targets = Vec::new();
    for write in writes
        .iter()
        .filter(|write| !matches!(write.action, Action::Skip))
    {
        let target = manifest::existing_prefix(&write.target)?;
        protect_target(&target, data, local_repo, services)?;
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
    local_repo: Option<&Path>,
    services: &BTreeSet<String>,
) -> Result<()> {
    if let Some(repo) = local_repo {
        protect_repo(target, repo)?;
    }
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

pub(crate) fn protect_repo(target: &Path, repo: &Path) -> Result<()> {
    let resolved_repo = manifest::existing_prefix(repo)?;
    ensure!(
        !resolved_repo.starts_with(target) && !target.starts_with(&resolved_repo),
        "restore destination {} overlaps the backup repository",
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
            times: BTreeMap::new(),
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
            copy_tree(&self.source, stage.path(), &self.times)?;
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

fn make_writable_tree(dir: &Path) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.file_type().is_dir() {
        return;
    }
    let mode = meta.permissions().mode();
    let writable = mode | 0o700;
    if writable != mode {
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(writable));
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
            Err(err) => skip_permission_denied(err, path, relative, skipped)?,
        }
    }
    Ok(result)
}

fn skip_permission_denied(
    err: anyhow::Error,
    path: &Path,
    relative: &Path,
    skipped: &mut BTreeSet<PathBuf>,
) -> Result<()> {
    if err
        .downcast_ref::<io::Error>()
        .is_some_and(|io_err| io_err.kind() == ErrorKind::PermissionDenied)
    {
        skip_comparison(path, relative, skipped);
        Ok(())
    } else {
        Err(err)
    }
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
        _ => bail!("could not compare stack files: {err}"),
    }
}

fn skip_comparison(path: &Path, relative: &Path, skipped: &mut BTreeSet<PathBuf>) {
    note!(
        "not compared, holo can't read it: {}; it keeps its live copy",
        path.display()
    );
    skipped.insert(relative.to_path_buf());
}

fn hash(path: &Path) -> Result<(String, u64)> {
    helper::hash_copy(open_nonblocking(path)?, io::sink(), |_| {})
}

fn copy_tree(root: &Path, target: &Path, saved_times: &EntryTimes) -> Result<()> {
    let mut dir_times: Vec<(PathBuf, Timestamps)> = Vec::new();
    for entry in stack_walk(root) {
        let entry = entry?;
        let path = entry.path();
        let rel = path.strip_prefix(root)?;
        let dst = target.join(rel);
        let meta = fs::symlink_metadata(path)?;
        let times = saved_times
            .get(rel)
            .cloned()
            .unwrap_or_else(|| metadata_times(&meta));
        if meta.is_dir() {
            dir_times.push((dst.clone(), times.clone()));
        }
        copy_entry(path, &dst, &meta, &times, entry.depth())?;
    }
    dir_times.sort_by_key(|(path, _)| std::cmp::Reverse(path.components().count()));
    for (dir, times) in dir_times {
        let _ = utimensat(CWD, &dir, &times, AtFlags::SYMLINK_NOFOLLOW);
    }
    Ok(())
}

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

fn copy_entry(
    src: &Path,
    target: &Path,
    meta: &Metadata,
    times: &Timestamps,
    depth: usize,
) -> Result<()> {
    if depth == 0 {
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir(target)?;
    } else if meta.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(src)?, target)?;
        let _ = utimensat(CWD, target, times, AtFlags::SYMLINK_NOFOLLOW);
    } else {
        ensure!(meta.is_file(), "unsupported stack member {}", src.display());
        fs::copy(src, target)?;
        let file = File::open(target)?;
        let _ = futimens(&file, times);
        fs::set_permissions(
            target,
            fs::Permissions::from_mode(meta.permissions().mode() & 0o7777),
        )?;
        file.sync_all()?;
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
    use super::*;

    #[test]
    fn validate_restored_tree_rejects_unexpected_paths_outside_config_and_stacks() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("config")).unwrap();
        fs::write(dir.path().join("manifest.toml"), "format = 2\n").unwrap();
        fs::write(dir.path().join("config/config.toml"), "").unwrap();
        fs::create_dir_all(dir.path().join("stacks/0")).unwrap();
        assert!(validate_restored_tree(dir.path(), 1).is_ok());

        fs::write(dir.path().join("escape.txt"), "bad").unwrap();
        let err = validate_restored_tree(dir.path(), 1)
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid config snapshot member"), "{err}");
    }

    #[test]
    fn replace_target_swaps_atomically_and_stage_drop_handles_readonly_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let live = dir.path().join("stack");
        let staged = dir.path().join("staged");
        let old = dir.path().join("stack.replaced-1");
        fs::create_dir(&live).unwrap();
        fs::write(live.join("f"), "old").unwrap();
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("f"), "new").unwrap();
        replace_target(&staged, &live, &old).unwrap();
        assert_eq!(fs::read_to_string(live.join("f")).unwrap(), "new");
        assert_eq!(fs::read_to_string(old.join("f")).unwrap(), "old");

        // Stage drop makes read-only directories writable before removal.
        let ro_root = private_dir_in(dir.path()).unwrap();
        let ro_path = ro_root.path().to_path_buf();
        let nested = ro_path.join("ro");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("a"), "x").unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o500)).unwrap();
        drop(Stage::directory(ro_root));
        assert!(!ro_path.exists());
    }

    #[test]
    fn stage_preserves_exact_modes_and_mtimes_and_cleans_readonly_dirs_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let stack = dir.path().join("stack");
        let ro_sub = stack.join("ro_dir");
        fs::create_dir_all(&ro_sub).unwrap();
        let file = stack.join("compose.yml");
        fs::write(&file, "services: {}\n").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o660)).unwrap();
        let target_mtime = Timespec {
            tv_sec: 1_700_000_000,
            tv_nsec: 0,
        };
        utimensat(
            CWD,
            &file,
            &Timestamps {
                last_access: target_mtime,
                last_modification: target_mtime,
            },
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .unwrap();
        fs::write(ro_sub.join("inside.txt"), "data").unwrap();
        fs::set_permissions(&ro_sub, fs::Permissions::from_mode(0o500)).unwrap();

        let cfg_path = dir.path().join("config.toml");
        fs::write(
            &cfg_path,
            format!("[stacks]\napps = \"{}\"\n", stack.display()),
        )
        .unwrap();
        fs::write(dir.path().join("env.toml"), "TOKEN = \"secret\"\n").unwrap();
        let config = Config::load_from(cfg_path, |_| None).unwrap();

        let staged = stage(&config, "restic-pw").unwrap();
        let staged_root = staged.dir.path().to_path_buf();
        let staged_file = staged_root.join("stacks/0/compose.yml");
        let meta = fs::metadata(&staged_file).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o660);
        assert_eq!(meta.mtime(), 1_700_000_000);
        assert!(staged_root.join("config/env.toml").is_file());

        // Dropping StagedConfig without commit must still remove the 0500 dir
        // and plaintext config/env.toml cleanly.
        drop(staged);
        assert!(!staged_root.exists());

        // Restore write permission so tempfile::TempDir cleans up the fixture.
        fs::set_permissions(&ro_sub, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[test]
    fn keep_stack_entry_and_generated_compose_filter_only_root_non_dirs() {
        let dir = crate::test_support::clean_tempdir();
        let root = dir.path();
        fs::write(root.join(".compose.auto.yml"), "gen").unwrap();
        fs::write(root.join("compose.auto.yml"), "legacy").unwrap();
        fs::write(root.join("compose.yml"), "real").unwrap();
        fs::create_dir(root.join(".compose.auto.labels.yml")).unwrap();
        fs::create_dir(root.join("svc")).unwrap();
        fs::write(root.join("svc/.compose.auto.yml"), "nested").unwrap();
        fs::write(root.join("svc/compose.yml"), "svc").unwrap();

        let kept: BTreeSet<PathBuf> = stack_walk(root)
            .map(|entry| {
                entry
                    .unwrap()
                    .path()
                    .strip_prefix(root)
                    .unwrap()
                    .to_path_buf()
            })
            .collect();
        for omitted in [".compose.auto.yml", "compose.auto.yml"] {
            assert!(!kept.contains(Path::new(omitted)), "should omit {omitted}");
        }
        for retained in [
            "compose.yml",
            ".compose.auto.labels.yml",
            "svc/.compose.auto.yml",
            "svc/compose.yml",
        ] {
            assert!(kept.contains(Path::new(retained)), "should keep {retained}");
        }
        assert!(is_generated_root_compose(OsStr::new(".compose.auto.yml")));
        assert!(is_generated_root_compose(OsStr::new("compose.auto.yml")));
        assert!(!is_generated_root_compose(OsStr::new("compose.yml")));
    }

    #[test]
    fn stage_tracks_counts_modes_symlinks_skips_fifos_and_filters_root_generated() {
        use std::os::unix::fs::symlink;

        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let stack = root.join("stack");
        let ro_sub = stack.join("ro_dir");
        let writable_sub = stack.join("rw_dir");
        fs::create_dir_all(&ro_sub).unwrap();
        fs::create_dir_all(&writable_sub).unwrap();
        fs::write(stack.join(".compose.auto.yml"), "skip-root").unwrap();
        fs::write(stack.join("compose.auto.yml"), "skip-legacy").unwrap();
        fs::write(stack.join("compose.yml"), "12345").unwrap();
        fs::write(stack.join("second.txt"), "1234567").unwrap();
        fs::write(ro_sub.join(".compose.auto.yml"), "keep-nested").unwrap();
        symlink("compose.yml", stack.join("link")).unwrap();
        make_fifo(&stack.join("pipe1"));
        make_fifo(&stack.join("pipe2"));
        fs::set_permissions(&ro_sub, fs::Permissions::from_mode(0o500)).unwrap();
        fs::set_permissions(&writable_sub, fs::Permissions::from_mode(0o750)).unwrap();

        let cfg_path = root.join("config.toml");
        let cfg_text = format!("[stacks]\napps = \"{}\"\n", stack.display());
        fs::write(&cfg_path, &cfg_text).unwrap();
        let config = Config::load_from(cfg_path, |_| None).unwrap();

        let staged = stage(&config, "secret-pw").unwrap();
        assert_staged_stack_layout(&staged, cfg_text.len() as u64);

        let mut info = Archive::new(Kind::Config, "holo".into(), None, "live");
        stage_config_file(&root.join("absent.toml"), &root.join("out.toml"), &mut info).unwrap();
        assert!(
            stage_config_file(
                &root.join("config.toml/bad"),
                &root.join("out.toml"),
                &mut info
            )
            .is_err()
        );
        fs::set_permissions(&ro_sub, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn assert_staged_stack_layout(staged: &StagedConfig, cfg_bytes: u64) {
        let sroot = staged.dir.path();
        assert!(!sroot.join("stacks/0/.compose.auto.yml").exists());
        assert!(!sroot.join("stacks/0/compose.auto.yml").exists());
        assert!(sroot.join("stacks/0/ro_dir/.compose.auto.yml").is_file());
        assert_eq!(
            fs::read_link(sroot.join("stacks/0/link")).unwrap(),
            PathBuf::from("compose.yml")
        );
        assert_eq!(
            (
                fs::metadata(sroot.join("stacks/0/ro_dir"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                fs::metadata(sroot.join("stacks/0/rw_dir"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
            ),
            (0o500, 0o750)
        );
        // 1 config.toml + 1 stack root + 2 subdirs + 3 regular files + 1 symlink = 8
        assert_eq!(
            (
                staged.archive.files,
                staged.archive.bytes_read,
                staged.archive.warnings,
                staged.archive.skipped.len(),
            ),
            (8, cfg_bytes + 5 + 7 + 11, 2, 2)
        );
    }

    fn make_fifo(path: &Path) {
        rustix::fs::mknodat(
            CWD,
            path,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
    }

    #[test]
    fn open_nonblocking_rejects_symlinks_and_never_blocks_on_fifo() {
        const PROBE_ENV: &str = "HOLO_TEST_CFG_OPEN_NONBLOCK_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let work = PathBuf::from(std::env::var_os("HOLO_TEST_WORK").unwrap());
            let reg = work.join("reg");
            fs::write(&reg, b"ok").unwrap();
            assert!(open_nonblocking(&reg).is_ok());

            let link = work.join("link");
            std::os::unix::fs::symlink(&reg, &link).unwrap();
            assert!(open_nonblocking(&link).is_err());

            let fifo = work.join("pipe");
            make_fifo(&fifo);
            assert!(open_nonblocking(&fifo).is_ok());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let work = crate::test_support::clean_tempdir();
        let mut child = std::process::Command::new(&exe)
            .args([
                "--exact",
                "config_snapshot::tests::open_nonblocking_rejects_symlinks_and_never_blocks_on_fifo",
                "--nocapture",
            ])
            .env_clear()
            .env("HOLO_TEST_WORK", work.path())
            .env(PROBE_ENV, crate::test_support::probe_token())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if child.try_wait().unwrap().is_some() {
                let out = child.wait_with_output().unwrap();
                let stdout = String::from_utf8_lossy(&out.stdout);
                assert!(
                    out.status.success() && stdout.contains("1 passed"),
                    "stdout:\n{stdout}\nstderr:\n{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                return;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("open_nonblocking blocked on FIFO");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn summarize_for_tags_and_expected_summary_tags_count_apps_bytes_and_modes() {
        let mut m = Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261220T030000Z".into(),
            host: "nuc".into(),
            data_dir: PathBuf::from("/data"),
            stacks_dir: None,
            default_stacks_dir: true,
            uid: 1000,
            gid: 1000,
            stacks: Vec::new(),
            archives: vec![Archive {
                bytes_read: 50,
                ..Archive::new(Kind::Config, "holo".into(), None, "live")
            }],
        };
        let empty = expected_summary_tags(&m);
        assert_eq!(
            (
                empty.state,
                empty.apps_total,
                empty.complete_apps,
                empty.logical_bytes,
                empty.modes,
            ),
            (repo::RunState::Complete, 0, 0, 50, Vec::new())
        );

        m.archives.push(Archive {
            bytes_read: 100,
            ..Archive::new(Kind::App, "plex".into(), Some("media".into()), "snapshot")
        });
        m.archives.push(Archive {
            bytes_read: 250,
            ..Archive::new(Kind::App, "radarr".into(), Some("media".into()), "live")
        });
        let ok = expected_summary_tags(&m);
        assert_eq!(
            (
                ok.state,
                ok.apps_total,
                ok.complete_apps,
                ok.logical_bytes,
                ok.modes,
            ),
            (
                repo::RunState::Complete,
                2,
                2,
                400,
                vec!["live".to_owned(), "snapshot".to_owned()]
            )
        );

        let mut fail1 = Archive::new(Kind::App, "a".into(), Some("media".into()), "stopped");
        fail1.status = manifest::Status::Failed;
        fail1.bytes_read = 10;
        let mut fail2 = Archive::new(Kind::App, "b".into(), Some("media".into()), "stopped");
        fail2.status = manifest::Status::Failed;
        fail2.bytes_read = 20;
        m.archives.push(fail1);
        m.archives.push(fail2);
        let partial = expected_summary_tags(&m);
        assert_eq!(
            (
                partial.state,
                partial.apps_total,
                partial.complete_apps,
                partial.logical_bytes,
                partial.modes,
            ),
            (
                repo::RunState::Failed(2),
                4,
                2,
                430,
                vec![
                    "live".to_owned(),
                    "snapshot".to_owned(),
                    "stopped".to_owned(),
                ]
            )
        );
    }

    #[test]
    fn validate_dir_paths_for_stacks_and_protections_enforce_boundaries() {
        let tmp = crate::test_support::clean_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let tree = root.join("tree");
        let ro = tree.join("stacks/0/ro");
        fs::create_dir_all(tree.join("config")).unwrap();
        fs::create_dir_all(&ro).unwrap();
        fs::write(tree.join("manifest.toml"), "format = 2\n").unwrap();
        fs::write(tree.join("config/config.toml"), "").unwrap();
        fs::write(ro.join("f"), "x").unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o550)).unwrap();

        let (modes, _) = validate_restored_tree(&tree, 1).unwrap();
        assert_eq!(
            modes.get(Path::new("stacks/0/ro")).copied().unwrap() & 0o777,
            0o550
        );
        assert_eq!(
            fs::metadata(&ro).unwrap().permissions().mode() & 0o777,
            0o750
        );

        fs::create_dir_all(tree.join("stacks/1")).unwrap();
        assert!(validate_restored_tree(&tree, 1).is_err());
        fs::remove_dir(tree.join("stacks/1")).unwrap();
        fs::create_dir_all(tree.join("stacks/00")).unwrap();
        assert!(validate_restored_tree(&tree, 2).is_err());

        verify_paths_and_protections(&root);
    }

    fn verify_paths_and_protections(root: &Path) {
        assert_eq!(
            read_or_empty(&root.join("missing")).unwrap(),
            Vec::<u8>::new()
        );
        let sample = root.join("sample.toml");
        fs::write(&sample, b"abc").unwrap();
        assert_eq!(read_or_empty(&sample).unwrap(), b"abc");
        assert!(read_or_empty(root).is_err());

        let stacks_root = root.join("my-stacks");
        let cfg = Config::load_from(root.join("cfg.toml"), |k| match k {
            "HOLO_STACKS_DIR" => Some(stacks_root.display().to_string()),
            _ => None,
        })
        .unwrap();
        let make_manifest = |default_stacks_dir, stacks| Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261220T030000Z".into(),
            host: "nuc".into(),
            data_dir: root.join("data"),
            stacks_dir: None,
            default_stacks_dir,
            uid: 1000,
            gid: 1000,
            stacks,
            archives: Vec::new(),
        };
        let stack_entry = |name: &str, path: PathBuf, rel: Option<&str>| manifest::Stack {
            name: name.into(),
            path,
            relative: rel.map(PathBuf::from),
            labels_unread: false,
        };
        let mapped = paths_for_stacks(
            &cfg,
            &make_manifest(
                true,
                vec![
                    stack_entry("apps", root.join("old/apps"), Some("apps")),
                    stack_entry("ext", root.join("ext-stack"), None),
                ],
            ),
        )
        .unwrap();
        let fixed = paths_for_stacks(
            &cfg,
            &make_manifest(
                false,
                vec![stack_entry("apps", root.join("old/apps"), Some("apps"))],
            ),
        )
        .unwrap();
        assert_eq!(
            (
                mapped["apps"].as_path(),
                mapped["ext"].as_path(),
                fixed["apps"].as_path()
            ),
            (
                stacks_root.join("apps").as_path(),
                root.join("ext-stack").as_path(),
                root.join("old/apps").as_path(),
            )
        );
        assert!(
            paths_for_stacks(
                &cfg,
                &make_manifest(true, vec![stack_entry("bad", root.join("a"), Some("../x"))])
            )
            .is_err()
        );
        assert!(
            paths_for_stacks(
                &cfg,
                &make_manifest(
                    false,
                    vec![
                        stack_entry("dup", root.join("a"), None),
                        stack_entry("dup", root.join("b"), None),
                    ]
                )
            )
            .is_err()
        );
        assert_rewrite_config(root, &mapped);
        assert_protections_and_aside(root);
    }

    fn assert_rewrite_config(root: &Path, mapped: &BTreeMap<String, PathBuf>) {
        let rewritten = root.join("sub/rewritten.toml");
        rewrite_config(
            &rewritten,
            b"hostname = \"nuc\"\n",
            mapped,
            Owner {
                uid: 1001,
                gid: 1002,
            },
        )
        .unwrap();
        let text = fs::read_to_string(&rewritten).unwrap();
        assert!(
            text.contains("uid = \"1001\"")
                && text.contains("gid = \"1002\"")
                && text.contains("[stacks]"),
            "{text}"
        );
    }

    fn assert_protections_and_aside(root: &Path) {
        let data = root.join("data");
        let repo = root.join("repo");
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&repo).unwrap();
        let services: BTreeSet<String> = ["plex".to_owned()].into_iter().collect();

        protect_repo(&root.join("other"), &repo).unwrap();
        assert!(protect_repo(&repo.join("child"), &repo).is_err());
        assert!(protect_repo(root, &repo).is_err());

        protect_target(&data.join("other"), &data, Some(&repo), &services).unwrap();
        assert!(protect_target(&data.join("plex/sub"), &data, Some(&repo), &services).is_err());
        assert!(protect_target(root, &data, Some(&repo), &services).is_err());

        let mk_write = |target: PathBuf, action: Action| WritePlan {
            source: root.join("src"),
            target,
            action,
            modes: BTreeMap::new(),
            times: BTreeMap::new(),
        };
        let skipped_overlap = vec![
            mk_write(root.join("dir"), Action::Skip),
            mk_write(root.join("dir/sub"), Action::Write),
        ];
        protect_destinations(&skipped_overlap, &data, Some(&repo), &services).unwrap();
        let active_overlap = vec![
            mk_write(root.join("dir"), Action::Write),
            mk_write(root.join("dir/sub"), Action::Write),
        ];
        assert!(protect_destinations(&active_overlap, &data, Some(&repo), &services).is_err());
        assert_eq!(
            aside(&root.join("config.toml"), "20261220T030000Z").unwrap(),
            root.join("config.toml.replaced-20261220T030000Z")
        );
        assert!(aside(Path::new("/"), "t").is_err());
    }

    #[test]
    fn same_content_is_skipped_fingerprint_and_planner_cover_all_branches() {
        use std::os::unix::fs::symlink;

        let tmp = crate::test_support::clean_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let f1 = root.join("f1");
        let f2 = root.join("f2");
        let f3 = root.join("f3");
        fs::write(&f1, b"hello").unwrap();
        fs::write(&f2, b"hello").unwrap();
        fs::write(&f3, b"world").unwrap();
        assert_eq!(hash(&f1).unwrap().1, 5);
        assert_ne!(hash(&f1).unwrap(), hash(&f3).unwrap());

        let empty = BTreeSet::new();
        assert!(same_content(&f1, &f2, &fs::symlink_metadata(&f2).unwrap(), &empty).unwrap());
        assert!(!same_content(&f1, &f3, &fs::symlink_metadata(&f3).unwrap(), &empty).unwrap());

        let d1 = root.join("d1");
        let d2 = root.join("d2");
        for d in [&d1, &d2] {
            fs::create_dir_all(d.join("sub")).unwrap();
            fs::write(d.join("sub/a"), b"same").unwrap();
            symlink("sub/a", d.join("lnk")).unwrap();
            make_fifo(&d.join("pipe"));
        }
        assert_dir_same_content(&root, &f1, &d1, &d2);
        assert_is_skipped_and_unreadable(&root);
        assert_planner_branches(&root, &f1, &f3);
    }

    fn assert_dir_same_content(root: &Path, f1: &Path, d1: &Path, d2: &Path) {
        use std::os::unix::fs::symlink;

        let empty = BTreeSet::new();
        let dangling = root.join("dangling-link");
        symlink(root.join("does-not-exist"), &dangling).unwrap();
        let d2_link = root.join("d2-link");
        symlink(d2, &d2_link).unwrap();
        assert_eq!(
            [
                same_content(f1, d1, &fs::symlink_metadata(d1).unwrap(), &empty).unwrap(),
                same_content(d1, f1, &fs::symlink_metadata(f1).unwrap(), &empty).unwrap(),
                same_content(
                    &root.join("missing-src"),
                    d1,
                    &fs::symlink_metadata(d1).unwrap(),
                    &empty,
                )
                .unwrap(),
                same_content(
                    d1,
                    &dangling,
                    &fs::symlink_metadata(&dangling).unwrap(),
                    &empty
                )
                .unwrap(),
                same_content(d1, d2, &fs::symlink_metadata(d2).unwrap(), &empty).unwrap(),
                same_content(
                    d1,
                    &d2_link,
                    &fs::symlink_metadata(&d2_link).unwrap(),
                    &empty
                )
                .unwrap(),
            ],
            [false, false, false, false, true, true]
        );

        let mut fp_skipped = BTreeSet::new();
        let fp = fingerprint(d1, &mut fp_skipped, None).unwrap();
        assert_eq!(
            [
                matches!(fp.get(Path::new("sub")), Some(Member::Directory)),
                matches!(fp.get(Path::new("lnk")), Some(Member::Link(p)) if p == Path::new("sub/a")),
                matches!(fp.get(Path::new("sub/a")), Some(Member::File(_, 4))),
                matches!(fp.get(Path::new("pipe")), Some(Member::Special)),
            ],
            [true; 4]
        );

        fs::write(d2.join("sub/a"), b"changed").unwrap();
        let skipped: BTreeSet<PathBuf> = [PathBuf::from("sub/a")].into_iter().collect();
        assert_eq!(
            [
                same_content(d1, d2, &fs::symlink_metadata(d2).unwrap(), &empty).unwrap(),
                same_content(d1, d2, &fs::symlink_metadata(d2).unwrap(), &skipped).unwrap(),
            ],
            [false, true]
        );
    }

    fn assert_is_skipped_and_unreadable(root: &Path) {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt as _;

        let mut skipped: BTreeSet<PathBuf> = [PathBuf::from("secret")].into_iter().collect();
        let raw_dir = PathBuf::from(OsStr::from_bytes(b"bad\xff"));
        let raw_child = PathBuf::from(OsStr::from_bytes(b"bad\xff/child"));
        let other_raw = PathBuf::from(OsStr::from_bytes(b"other\xff/child"));
        let mut lossy_skipped: BTreeSet<PathBuf> =
            [PathBuf::from("bad\u{FFFD}")].into_iter().collect();
        let mut archived = BTreeMap::new();
        let before = [
            is_skipped(Path::new("secret/key"), &skipped, None),
            is_skipped(Path::new("other"), &skipped, None),
            is_skipped(&raw_child, &lossy_skipped, Some(&archived)),
            is_skipped(&other_raw, &lossy_skipped, Some(&archived)),
        ];
        archived.insert(raw_dir, Member::Directory);
        assert_eq!(
            (
                before,
                is_skipped(&raw_child, &lossy_skipped, Some(&archived)),
            ),
            ([true, false, true, false], false)
        );
        assert_fingerprint_permission_handling(root, &mut lossy_skipped, &mut skipped);
    }

    fn assert_fingerprint_permission_handling(
        root: &Path,
        lossy_skipped: &mut BTreeSet<PathBuf>,
        skipped: &mut BTreeSet<PathBuf>,
    ) {
        skip_permission_denied(
            anyhow::Error::new(io::Error::from(ErrorKind::PermissionDenied)),
            &root.join("denied"),
            Path::new("denied"),
            lossy_skipped,
        )
        .unwrap();
        let non_denied = skip_permission_denied(
            anyhow::Error::new(io::Error::from(ErrorKind::NotFound)),
            &root.join("gone"),
            Path::new("gone"),
            lossy_skipped,
        )
        .is_err();
        let non_io = skip_permission_denied(
            anyhow::anyhow!("non-io"),
            &root.join("other"),
            Path::new("other"),
            lossy_skipped,
        )
        .is_err();
        assert_eq!(
            [
                lossy_skipped.contains(Path::new("denied")),
                non_denied,
                !lossy_skipped.contains(Path::new("gone")),
                non_io,
            ],
            [true; 4]
        );

        let perm_dir = root.join("perm-fp");
        fs::create_dir(&perm_dir).unwrap();
        let locked = perm_dir.join("locked");
        fs::write(&locked, b"secret").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let can_open = File::open(&locked).is_ok();
        let mut fp_skipped = BTreeSet::new();
        let fp_res = fingerprint(&perm_dir, &mut fp_skipped, None);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o600)).unwrap();
        if !can_open {
            fp_res.unwrap();
            assert!(fp_skipped.contains(Path::new("locked")));
        }

        let perm_err = ignore::Error::WithDepth {
            depth: 1,
            err: Box::new(ignore::Error::WithPath {
                path: root.join("unreadable"),
                err: Box::new(ignore::Error::Io(io::Error::from(
                    ErrorKind::PermissionDenied,
                ))),
            }),
        };
        skip_unreadable_directory(root, &perm_err, lossy_skipped).unwrap();
        let other_err = ignore::Error::WithPath {
            path: root.join("broken"),
            err: Box::new(ignore::Error::Io(io::Error::other("boom"))),
        };
        assert_eq!(
            [
                lossy_skipped.contains(Path::new("unreadable")),
                skip_unreadable_directory(root, &other_err, skipped).is_err(),
            ],
            [true, true]
        );
    }

    fn assert_planner_branches(root: &Path, f1: &Path, f3: &Path) {
        let absent = root.join("absent");
        let p_write = Planner::new("T1", false)
            .plan(f1.to_path_buf(), absent)
            .unwrap();
        assert!(matches!(p_write.action, Action::Write));

        let p_ident = Planner {
            overwrite: false,
            time: "T1",
            identical_original: true,
            skipped: &BTreeSet::new(),
        }
        .plan(f1.to_path_buf(), f3.to_path_buf())
        .unwrap();
        assert!(matches!(p_ident.action, Action::Skip));

        assert!(
            Planner::new("T1", false)
                .plan(f1.to_path_buf(), f3.to_path_buf())
                .is_err()
        );
        let p_rep = Planner::new("T1", true)
            .plan(f1.to_path_buf(), f3.to_path_buf())
            .unwrap();
        fs::write(aside(f3, "T1").unwrap(), "taken").unwrap();
        assert_eq!(
            (
                matches!(p_rep.action, Action::Replace(_)),
                Planner::new("T1", true)
                    .plan(f1.to_path_buf(), f3.to_path_buf())
                    .is_err(),
                Planner::new("T1", false)
                    .plan(f1.to_path_buf(), f1.join("child"))
                    .is_err(),
            ),
            (true, true, true)
        );
    }

    const FAKE_CFG_RESTIC: &str = r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
cmd=""
target=""
prev=""
tags=""
snap=""
nolock="lock"
for a in "$@"; do
  if [ "$prev" = "--target" ]; then target="$a"; fi
  if [ "$prev" = "--add" ]; then tags="$tags $a"; fi
  if [ "$a" = "--no-lock" ]; then nolock="no-lock"; fi
  case "$a" in
    backup|tag|forget|ls|dump|restore|cat) cmd="$a" ;;
    *)
      if [ "$cmd" = "tag" ] || [ "$cmd" = "forget" ]; then
        case "$prev" in
          -r|--password-file|--retry-lock|--remove|--add) ;;
          *)
            case "$a" in
              -*) ;;
              *) snap="$a" ;;
            esac
            ;;
        esac
      fi
      ;;
  esac
  prev="$a"
done
case "$XDG_CACHE_HOME" in
  /*)
    if [ -d "$XDG_CACHE_HOME" ]; then
      if [ "$cmd" = "restore" ]; then
        printf 'restore|%s\n' "$nolock" >> "$XDG_CACHE_HOME/restic.log"
      else
        printf '%s|%s|%s\n' "$cmd" "$snap" "$tags" >> "$XDG_CACHE_HOME/restic.log"
      fi
    fi
    ;;
esac
case "$cmd" in
  backup)
    if [ -f "$XDG_CACHE_HOME/backup-exit3" ]; then
      printf '{"message_type":"summary","snapshot_id":"pend-bad","data_added_packed":1,"total_bytes_processed":2}\n'
      exit 3
    fi
    printf '{"message_type":"summary","snapshot_id":"pend-1","data_added_packed":120,"total_bytes_processed":450}\n'
    exit 0
    ;;
  tag)
    if [ -f "$XDG_CACHE_HOME/tag-fail" ]; then exit 1; fi
    printf '{"message_type":"changed","new_snapshot_id":"prom-1"}\n{"message_type":"summary","changed_snapshots":1}\n'
    exit 0
    ;;
  forget) exit 0 ;;
  ls)
    if [ -f "$XDG_CACHE_HOME/no-env" ]; then
      printf '{"message_type":"node","path":"/config/config.toml","type":"file"}\n'
    else
      printf '{"message_type":"node","path":"/config/config.toml","type":"file"}\n{"message_type":"node","path":"/config/env.toml","type":"file"}\n'
    fi
    exit 0
    ;;
  dump)
    if [ -f "$XDG_CACHE_HOME/bad-env" ]; then
      printf 'not = [valid\n'
    else
      printf 'API_KEY = "rot-secret"\nEMPTY = ""\nNUM = 7\n'
    fi
    exit 0
    ;;
  restore)
    /bin/mkdir -p "$target/config" "$target/stacks/0/app" "$target/stacks/0/ro"
    printf 'format = 2\n' > "$target/manifest.toml"
    /bin/cat "$XDG_CACHE_HOME/archived-config.toml" > "$target/config/config.toml"
    printf 'TOKEN = "restored-secret"\n' > "$target/config/env.toml"
    printf 'services:\n  app:\n    image: busybox\n' > "$target/stacks/0/app/compose.yml"
    /bin/chmod 0640 "$target/stacks/0/app/compose.yml"
    printf 'nested\n' > "$target/stacks/0/ro/item.txt"
    /bin/chmod 0550 "$target/stacks/0/ro"
    /bin/ln -s app/compose.yml "$target/stacks/0/link"
    exit 0
    ;;
esac
exit 1
"#;

    #[test]
    fn commit_snapshot_env_secrets_and_config_plan_work_with_fake_restic() {
        const PROBE_ENV: &str = "HOLO_TEST_CFG_SNAP_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_config_snapshot_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let cache_dir = crate::test_support::clean_tempdir();
        let cache = cache_dir.path().canonicalize().unwrap();
        crate::test_support::write_exec_script(&bin_root.join("restic"), FAKE_CFG_RESTIC);

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "config_snapshot::tests::commit_snapshot_env_secrets_and_config_plan_work_with_fake_restic",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", &cache)
            .env("RESTIC_PASSWORD", "cfg-pw")
            .env("HOLO_UID", "2000")
            .env("HOLO_GID", "2001")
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

    fn run_config_snapshot_probe(root: &Path) {
        let cache = PathBuf::from(std::env::var_os("XDG_CACHE_HOME").unwrap());
        let repo_dir = root.join("repo");
        let data_dir = root.join("data");
        let stack_dst = root.join("stacks/apps");
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        let cfg_path = root.join("live/config.toml");
        let archived_cfg = format!(
            "hostname = \"nuc\"\ndata_dir = \"{}\"\nuid = \"1000\"\ngid = \"1000\"\n[stacks]\napps = \"{}\"\n",
            data_dir.display(),
            stack_dst.display()
        );
        fs::write(cache.join("archived-config.toml"), &archived_cfg).unwrap();
        let current = Config::load_from(cfg_path, |k| match k {
            "HOLO_DATA_DIR" => Some(data_dir.display().to_string()),
            "HOLO_UID" => Some("2000".into()),
            "HOLO_GID" => Some("2001".into()),
            _ => None,
        })
        .unwrap();
        let restic = Restic::prepare(&current, cache.clone(), None, None).unwrap();
        let interrupt = Interrupt::new(&current).unwrap();

        verify_commit_and_env_secrets(&restic, &current, &repo_dir, &cache, &interrupt);
        verify_config_plan_build_and_apply(
            &restic,
            &current,
            &repo_dir,
            &data_dir,
            &stack_dst,
            &archived_cfg,
            &interrupt,
        );
    }

    fn verify_commit_and_env_secrets(
        restic: &Restic,
        cfg: &Config,
        repo_dir: &Path,
        cache: &Path,
        interrupt: &Interrupt,
    ) {
        let repo_arg = repo_dir.display().to_string();
        let manifest = Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261220T030000Z".into(),
            host: "nuc".into(),
            data_dir: cfg.data_dir(),
            stacks_dir: None,
            default_stacks_dir: false,
            uid: 1000,
            gid: 1000,
            stacks: Vec::new(),
            archives: vec![Archive::new(Kind::Config, "holo".into(), None, "live")],
        };
        let log_path = cache.join("restic.log");
        let before_ok = fs::read_to_string(&log_path).unwrap_or_default();
        let staged = stage(cfg, "cfg-pw").unwrap();
        let committed = commit(restic, cfg, &repo_arg, &staged, &manifest, interrupt).unwrap();
        let after_ok = fs::read_to_string(&log_path).unwrap();
        let ok_log = &after_ok[before_ok.len()..];
        assert_eq!(
            (
                committed.snapshot_id.as_str(),
                committed.data_added_packed,
                committed.total_bytes,
            ),
            ("prom-1", 120, 450)
        );
        assert!(
            ok_log.contains("tag|pend-1| state:complete\n") && !ok_log.contains("state:failed:"),
            "{ok_log}"
        );

        let mut fail_manifest = manifest.clone();
        let mut failed_app = Archive::new(Kind::App, "plex".into(), Some("apps".into()), "live");
        failed_app.status = manifest::Status::Failed;
        fail_manifest.archives.push(failed_app);
        let staged2 = stage(cfg, "cfg-pw").unwrap();
        commit(restic, cfg, &repo_arg, &staged2, &fail_manifest, interrupt).unwrap();
        let after_fail = fs::read_to_string(&log_path).unwrap();
        let fail_log = &after_fail[after_ok.len()..];
        assert!(
            fail_log.contains("tag|pend-1| state:failed:1\n")
                && !fail_log.contains("state:complete"),
            "{fail_log}"
        );

        verify_commit_errors_and_env_secrets(restic, cfg, &repo_arg, cache, &manifest, interrupt);
    }

    fn verify_commit_errors_and_env_secrets(
        restic: &Restic,
        cfg: &Config,
        repo_arg: &str,
        cache: &Path,
        manifest: &Manifest,
        interrupt: &Interrupt,
    ) {
        let log_path = cache.join("restic.log");
        let before_e3 = fs::read_to_string(&log_path).unwrap_or_default();
        fs::write(cache.join("backup-exit3"), "").unwrap();
        let staged3 = stage(cfg, "cfg-pw").unwrap();
        let e3_res = commit(restic, cfg, repo_arg, &staged3, manifest, interrupt);
        fs::remove_file(cache.join("backup-exit3")).unwrap();
        let after_e3 = fs::read_to_string(&log_path).unwrap();
        assert!(
            e3_res.is_err() && after_e3[before_e3.len()..].contains("forget|pend-bad|\n"),
            "{}",
            &after_e3[before_e3.len()..]
        );

        fs::write(cache.join("tag-fail"), "").unwrap();
        let staged4 = stage(cfg, "cfg-pw").unwrap();
        let tag_res = commit(restic, cfg, repo_arg, &staged4, manifest, interrupt);
        fs::remove_file(cache.join("tag-fail")).unwrap();
        let after_tag = fs::read_to_string(&log_path).unwrap();
        assert!(
            tag_res.is_err() && after_tag[after_e3.len()..].contains("forget|pend-1|\n"),
            "{}",
            &after_tag[after_e3.len()..]
        );

        fs::write(cache.join("no-env"), "").unwrap();
        assert_eq!(
            snapshot_env_secrets(restic, cfg, repo_arg, "c1", Some(interrupt)).unwrap(),
            Vec::<String>::new()
        );
        fs::remove_file(cache.join("no-env")).unwrap();
        assert_eq!(
            snapshot_env_secrets(restic, cfg, repo_arg, "c1", Some(interrupt)).unwrap(),
            vec!["rot-secret".to_owned()]
        );
        fs::write(cache.join("bad-env"), "").unwrap();
        assert!(snapshot_env_secrets(restic, cfg, repo_arg, "c1", Some(interrupt)).is_err());
        fs::remove_file(cache.join("bad-env")).unwrap();
    }

    fn verify_config_plan_build_and_apply(
        restic: &Restic,
        current: &Config,
        repo_dir: &Path,
        data_dir: &Path,
        stack_dst: &Path,
        archived_cfg: &str,
        interrupt: &Interrupt,
    ) {
        let manifest = Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261220T030000Z".into(),
            host: "nuc".into(),
            data_dir: data_dir.to_path_buf(),
            stacks_dir: None,
            default_stacks_dir: false,
            uid: 1000,
            gid: 1000,
            stacks: vec![manifest::Stack {
                name: "apps".into(),
                path: stack_dst.to_path_buf(),
                relative: None,
                labels_unread: false,
            }],
            archives: vec![Archive::new(Kind::Config, "holo".into(), None, "live")],
        };
        let target = RepoTarget::Local(repo_dir.to_path_buf());
        let log_path = restic.cache_dir().join("restic.log");
        let before_local = fs::read_to_string(&log_path).unwrap_or_default();
        let plan = ConfigPlan::build_from_restic(
            restic,
            current,
            &target,
            "prom-1",
            &manifest,
            Owner {
                uid: 2000,
                gid: 2001,
            },
            false,
            Some(interrupt),
        )
        .unwrap();
        let after_local = fs::read_to_string(&log_path).unwrap();
        assert_eq!(after_local[before_local.len()..].trim(), "restore|no-lock");
        let remote_target = RepoTarget::Remote {
            url: "rclone:r2:bucket/nuc/repo".into(),
            rclone_path: "r2:bucket/nuc/repo".into(),
        };
        let _remote_plan = ConfigPlan::build_from_restic(
            restic,
            current,
            &remote_target,
            "prom-1",
            &manifest,
            Owner {
                uid: 2000,
                gid: 2001,
            },
            false,
            Some(interrupt),
        )
        .unwrap();
        let after_remote = fs::read_to_string(&log_path).unwrap();
        assert_eq!(after_remote[after_local.len()..].trim(), "restore|lock");
        assert!(plan.services.contains("app"));
        let ((), report_logs) = crate::test_support::capture_logs(|| plan.report());
        assert!(report_logs.contains("write "), "{report_logs}");

        let (applied, apply_logs) =
            crate::test_support::capture_logs(|| plan.apply(interrupt).unwrap());
        assert!(applied);
        assert!(
            apply_logs.contains("wrote target uid 2000 and gid 2001"),
            "{apply_logs}"
        );
        assert_eq!(
            (
                fs::metadata(stack_dst.join("app/compose.yml"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                fs::metadata(stack_dst.join("ro"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                fs::read_link(stack_dst.join("link")).unwrap(),
            ),
            (0o640, 0o550, PathBuf::from("app/compose.yml"))
        );

        verify_config_plan_skip_and_replace(
            restic,
            current,
            &target,
            &manifest,
            stack_dst,
            archived_cfg,
            interrupt,
        );
    }

    fn verify_config_plan_skip_and_replace(
        restic: &Restic,
        current: &Config,
        target: &RepoTarget,
        manifest: &Manifest,
        stack_dst: &Path,
        archived_cfg: &str,
        interrupt: &Interrupt,
    ) {
        fs::set_permissions(stack_dst.join("ro"), fs::Permissions::from_mode(0o700)).unwrap();
        let same_owner_cfg = Config::load_from(current.path().to_path_buf(), |_| None).unwrap();
        let plan2 = ConfigPlan::build_from_restic(
            restic,
            &same_owner_cfg,
            target,
            "prom-1",
            manifest,
            Owner {
                uid: 2000,
                gid: 2001,
            },
            false,
            Some(interrupt),
        )
        .unwrap();
        let ((), rep2) = crate::test_support::capture_logs(|| plan2.report());
        assert!(rep2.contains("skip identical"), "{rep2}");
        assert!(!plan2.apply(interrupt).unwrap());

        fs::remove_file(current.env_path()).unwrap();
        let plan_env_only = ConfigPlan::build_from_restic(
            restic,
            &same_owner_cfg,
            target,
            "prom-1",
            manifest,
            Owner {
                uid: 2000,
                gid: 2001,
            },
            false,
            Some(interrupt),
        )
        .unwrap();
        let (env_applied, env_logs) =
            crate::test_support::capture_logs(|| plan_env_only.apply(interrupt).unwrap());
        assert!(env_applied);
        assert!(
            !env_logs.contains("wrote target uid"),
            "env-only apply must not report rewritten config: {env_logs}"
        );

        fs::write(current.path(), archived_cfg).unwrap();
        let plan3 = ConfigPlan::build_from_restic(
            restic,
            current,
            target,
            "prom-1",
            manifest,
            Owner {
                uid: 2000,
                gid: 2001,
            },
            false,
            Some(interrupt),
        )
        .unwrap();
        let ((), rep3) = crate::test_support::capture_logs(|| plan3.report());
        assert!(rep3.contains("move "), "{rep3}");
        let (cfg_applied, cfg_logs) =
            crate::test_support::capture_logs(|| plan3.apply(interrupt).unwrap());
        assert!(cfg_applied);
        assert!(
            cfg_logs.contains("wrote target uid 2000 and gid 2001"),
            "{cfg_logs}"
        );

        let ((), pref_logs) = crate::test_support::capture_logs(|| report_preferences(current));
        assert!(
            pref_logs.contains("hostname =") && pref_logs.contains("data_dir ="),
            "{pref_logs}"
        );
    }

    #[test]
    fn stage_stack_dir_increments_depth_so_nested_generated_name_is_kept() {
        let tmp = crate::test_support::clean_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let cfg = Config::load_from(root.join("config.toml"), |_| None).unwrap();
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("sub/.compose.auto.yml"), "nested: true\n").unwrap();
        let mut info = Archive::new(Kind::Config, "holo".into(), None, "live");
        let mut dir_meta = Vec::new();
        stage_stack_dir(&cfg, "", &src, &dst, 2, &mut info, &mut dir_meta).unwrap();
        assert!(
            dst.join("sub/.compose.auto.yml").is_file(),
            "depth must increase from 2 to 3 rather than dropping back to 1"
        );
    }

    struct PrefCase<'a> {
        name: &'a str,
        archived: &'a str,
        live_text: &'a str,
        parsed: &'a Config,
        stacks: &'a BTreeMap<String, PathBuf>,
        owner: Owner,
    }

    fn is_skip_plan(plan: &Result<WritePlan>) -> bool {
        matches!(
            plan,
            Ok(WritePlan {
                action: Action::Skip,
                ..
            })
        )
    }

    fn is_replace_plan(plan: &Result<WritePlan>) -> bool {
        matches!(
            plan,
            Ok(WritePlan {
                action: Action::Replace(_),
                ..
            })
        )
    }

    #[test]
    fn plan_preferences_enforces_owner_env_and_layout_rules() {
        let tmp = crate::test_support::clean_tempdir();
        let root = tmp.path().canonicalize().unwrap();
        let stack_a = root.join("stacks/apps");
        let stacks_same = BTreeMap::from([("apps".to_owned(), stack_a.clone())]);
        let stacks_diff = BTreeMap::from([("apps".to_owned(), root.join("stacks/other"))]);
        let with_uid = format!(
            "hostname = \"nuc\"\nuid = \"1000\"\ngid = \"1000\"\n[stacks]\napps = {:?}\n",
            stack_a.display().to_string()
        );
        let no_uid = format!(
            "hostname = \"nuc\"\n[stacks]\napps = {:?}\n",
            stack_a.display().to_string()
        );
        let parsed_uid = parse_test_config(&root, "p-uid.toml", &with_uid);
        let parsed_no_uid = parse_test_config(&root, "p-nouid.toml", &no_uid);
        let default_owner = Owner::current(&parsed_no_uid);
        let uid_str = default_owner.uid.to_string();
        let same = Owner {
            uid: 1000,
            gid: 1000,
        };
        let next = Owner {
            uid: 2000,
            gid: 2001,
        };
        let base = PrefCase {
            name: "c1",
            archived: &with_uid,
            live_text: &with_uid,
            parsed: &parsed_uid,
            stacks: &stacks_same,
            owner: same,
        };
        let c1 = run_plan_pref(&root, &base, |_| None);
        let c2 = run_plan_pref(
            &root,
            &PrefCase {
                name: "c2",
                owner: next,
                ..base
            },
            |_| None,
        );
        let c3 = run_plan_pref(&root, &PrefCase { name: "c3", ..base }, |k| {
            matches!(k, "HOLO_UID" | "HOLO_GID").then(|| "1000".into())
        });
        let c4 = run_plan_pref(
            &root,
            &PrefCase {
                name: "c4",
                archived: &no_uid,
                live_text: &no_uid,
                parsed: &parsed_no_uid,
                owner: default_owner,
                ..base
            },
            |k| (k == "HOLO_UID").then(|| uid_str.clone()),
        );
        let c5 = run_plan_pref(
            &root,
            &PrefCase {
                name: "c5",
                live_text: "hostname = \"changed\"\n",
                owner: next,
                ..base
            },
            |_| None,
        );
        let c6 = run_plan_pref(
            &root,
            &PrefCase {
                name: "c6",
                stacks: &stacks_diff,
                owner: next,
                ..base
            },
            |_| None,
        );
        assert_eq!(
            [
                is_skip_plan(&c1),
                is_replace_plan(&c2),
                is_skip_plan(&c3),
                is_replace_plan(&c4),
                c5.is_err(),
                c6.is_err(),
            ],
            [true; 6]
        );
    }

    fn parse_test_config(root: &Path, name: &str, text: &str) -> Config {
        let path = root.join(name);
        fs::write(&path, text).unwrap();
        Config::load_from(path, |_| None).unwrap()
    }

    fn run_plan_pref(
        root: &Path,
        case: &PrefCase<'_>,
        env_fn: impl Fn(&str) -> Option<String>,
    ) -> Result<WritePlan> {
        let case_dir = root.join(case.name);
        let temp = case_dir.join("tmp");
        fs::create_dir_all(&temp).unwrap();
        let cfg_path = case_dir.join("config.toml");
        fs::write(&cfg_path, case.live_text).unwrap();
        let current = Config::load_from(cfg_path, env_fn).unwrap();
        let manifest = Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261220T030000Z".into(),
            host: "nuc".into(),
            data_dir: root.join("data"),
            stacks_dir: None,
            default_stacks_dir: false,
            uid: 1000,
            gid: 1000,
            stacks: Vec::new(),
            archives: Vec::new(),
        };
        let input = ConfigInput {
            current: &current,
            manifest: &manifest,
            temp: &temp,
            modes: &BTreeMap::new(),
            times: &BTreeMap::new(),
            skipped: &[],
            owner: case.owner,
            overwrite: false,
            time: "20261220T030000Z",
        };
        let mut writes =
            plan_preferences(&input, case.archived.as_bytes(), case.parsed, case.stacks)?;
        Ok(writes.remove(0))
    }
}

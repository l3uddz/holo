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

fn open_nonblocking(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                .bits()
                .cast_signed(),
        )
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
            if mode & 0o700 != 0o700 {
                fs::set_permissions(&path, fs::Permissions::from_mode(mode | 0o700))?;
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
}

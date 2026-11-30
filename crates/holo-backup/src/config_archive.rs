use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::{Config, Key};
use holo_log::{detail, note, step};
use rustix::fs::{CWD, RenameFlags};
use tar::{Builder, Header};
use tempfile::{NamedTempFile, TempDir};
use tracing::warn;

use crate::extract::{self, Owner};
use crate::manifest::{self, Archive, CONFIG_ARCHIVE, Kind, Manifest};
use crate::signals::Interrupt;
use crate::{helper, verify, walk};

pub(crate) fn write(config: &Config, base: &Path) -> Result<Archive> {
    let file = manifest::private_file(&base.join(CONFIG_ARCHIVE))?;
    let mut encoder = zstd::Encoder::new(file, 3)?;
    encoder.include_checksum(true)?;
    let mut tar = Builder::new(encoder);
    let mut info = Archive::new(Kind::Config, "holo".to_owned(), None, "live");
    append_config(&mut tar, config.path(), "config/config.toml", &mut info)?;
    append_config(&mut tar, config.env_path(), "config/env.toml", &mut info)?;
    for (i, root) in config.stacks().values().enumerate() {
        write_stack(
            &mut tar,
            &root.canonicalize()?,
            Path::new("stacks").join(i.to_string()).as_path(),
            &mut info,
        )?;
    }
    let file = tar.into_inner()?.finish()?;
    file.sync_all()?;
    let (hash, size) = helper::hash_copy(File::open(base.join(CONFIG_ARCHIVE))?, io::sink())?;
    info.sha256 = Some(hash);
    info.size = size;
    Ok(info)
}

fn append_config(
    tar: &mut Builder<impl Write>,
    src: &Path,
    dst: &str,
    archive: &mut Archive,
) -> Result<()> {
    match File::open(src) {
        Ok(file) => append_file(tar, file, Path::new(dst), archive),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("read {}", src.display())),
    }
}

fn write_stack(
    tar: &mut Builder<impl Write>,
    root: &Path,
    prefix: &Path,
    info: &mut Archive,
) -> Result<()> {
    let filter = |entry: &ignore::DirEntry| !generated(entry.file_name());
    let walker = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .filter_entry(filter)
        .sort_by_file_name(OsStr::cmp)
        .build();
    tar.follow_symlinks(false);
    for item in walker {
        match item {
            Ok(entry) => {
                let target = prefix.join(entry.path().strip_prefix(root)?);
                write_stack_entry(tar, &entry, &target, info)?;
            }
            Err(err) => skip_walk_entry(&err, info)?,
        }
    }
    Ok(())
}

fn generated(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name.starts_with("compose.auto")
            && Path::new(name).extension().is_some_and(|ext| ext == "yml")
    })
}

fn skip_walk_entry(err: &ignore::Error, info: &mut Archive) -> Result<()> {
    if let ignore::Error::WithPath { path, err } = err
        && err.is_io()
    {
        skipped(path, info);
        return Ok(());
    }
    if let ignore::Error::WithDepth { err, .. } = err {
        return skip_walk_entry(err, info);
    }
    anyhow::bail!("could not walk a registered stack: {err}");
}

fn write_stack_entry(
    tar: &mut Builder<impl Write>,
    entry: &ignore::DirEntry,
    target: &Path,
    info: &mut Archive,
) -> Result<()> {
    let src = entry.path();
    let kind = entry.file_type().context("stack member type is missing")?;
    if kind.is_file() {
        match walk::open_file(src) {
            Ok(file) => append_file(tar, file, target, info)?,
            Err(_) => skipped(src, info),
        }
    } else if kind.is_dir() || kind.is_symlink() {
        tar.append_path_with_name(src, target)?;
        info.files += 1;
    } else {
        skipped(src, info);
    }
    Ok(())
}

fn skipped(path: &Path, info: &mut Archive) {
    warn!(
        "skip unreadable or unsupported stack member {}",
        path.display()
    );
    info.skipped.push(path.to_path_buf());
}

fn append_file(
    tar: &mut Builder<impl Write>,
    file: File,
    target: &Path,
    info: &mut Archive,
) -> Result<()> {
    let mut header = Header::new_gnu();
    let meta = file.metadata()?;
    header.set_metadata(&meta);
    let mut padded = walk::Padded {
        reader: file,
        left: meta.len(),
        read: 0,
    };
    tar.append_data(&mut header, target, &mut padded)?;
    info.files += 1;
    info.bytes_read += padded.read;
    Ok(())
}

pub(crate) struct ConfigPlan {
    // Keeps the staged config and stack files alive until they are copied.
    _temp: TempDir,
    pub data: PathBuf,
    pub services: BTreeSet<String>,
    writes: Vec<WritePlan>,
}

struct WritePlan {
    source: PathBuf,
    target: PathBuf,
    action: Action,
}

enum Action {
    Skip,
    Write,
    Replace(PathBuf),
}

struct ConfigInput<'a> {
    current: &'a Config,
    manifest: &'a Manifest,
    temp: &'a Path,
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
        let temp = tempfile::tempdir()?;
        unpack_config(input, temp.path(), manifest.stacks.len())?;
        let time = manifest::now()?;
        let Destinations {
            data,
            services,
            writes,
        } = stage_config(&ConfigInput {
            current,
            manifest,
            temp: temp.path(),
            owner,
            overwrite,
            time: &time,
        })?;
        protect_destinations(&writes, &data, dir, &services)?;
        Ok(Self {
            _temp: temp,
            data,
            services,
            writes,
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

    pub(crate) fn apply(&self, interrupt: &Interrupt) -> Result<()> {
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
        for (write, stage) in staged.iter().rev() {
            interrupt.check()?;
            write.apply(stage)?;
        }
        Ok(())
    }
}

fn unpack_config(file: File, root: &Path, stacks: usize) -> Result<()> {
    let mut archive = tar::Archive::new(zstd::Decoder::new(file)?);
    archive.set_preserve_permissions(true);
    let mut seen = BTreeSet::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = extract::checked_member(&entry.path()?)?;
        check_config_member(&path, entry.header().entry_type(), stacks)?;
        ensure!(
            seen.insert(path.clone()),
            "duplicate config archive member {}",
            path.display()
        );
        extract::check_parents(root, &path)?;
        if entry.header().entry_type().is_dir() {
            // Staging directories need to stay writable while their children
            // unpack, even when the archived directories were read-only.
            fs::create_dir_all(root.join(&path))?;
        } else {
            ensure!(
                entry.unpack_in(root)?,
                "invalid config archive member {}",
                path.display()
            );
        }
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
    writes: Vec<WritePlan>,
}

fn stage_config(input: &ConfigInput<'_>) -> Result<Destinations> {
    let ConfigInput {
        current,
        manifest,
        temp,
        owner,
        overwrite,
        time,
    } = *input;
    let source = temp.join("config/config.toml");
    let archived = read_or_empty(&source)?;
    let parsed = Config::load_from(source.clone(), |key| std::env::var(key).ok())
        .map_err(|_| anyhow::anyhow!("archived config.toml or env.toml is invalid"))?;
    let stacks = paths_for_stacks(&parsed, manifest)?;
    let unchanged_stacks = parsed.stacks() == &stacks;
    let rewritten = temp.join("rewritten-config.toml");
    rewrite_config(&rewritten, &archived, &stacks, owner)?;
    let data = manifest::existing_prefix(&parsed.data_dir())?;
    let mut writes = Vec::new();
    let identical_original = unchanged_stacks
        && Owner::current(&parsed) == owner
        && fs::symlink_metadata(current.path()).is_ok_and(|meta| meta.is_file())
        && fs::read(current.path())? == archived;
    let config = WritePlan::plan(
        rewritten,
        current.path().to_path_buf(),
        overwrite,
        time,
        identical_original,
    )?;
    writes.push(config);
    let env = temp.join("config/env.toml");
    if env.is_file() {
        writes.push(WritePlan::plan(
            env,
            current.env_path().to_path_buf(),
            overwrite,
            time,
            false,
        )?);
    }
    let services = plan_stacks(temp, manifest, &stacks, overwrite, time, &mut writes)?;
    Ok(Destinations {
        data,
        services,
        writes,
    })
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
    fs::create_dir_all(parent(path))?;
    fs::write(
        path,
        toml::to_string(&table)
            .map_err(|_| anyhow::anyhow!("could not render the restored preferences"))?,
    )?;
    Ok(())
}

fn plan_stacks(
    temp: &Path,
    manifest: &Manifest,
    stacks: &BTreeMap<String, PathBuf>,
    overwrite: bool,
    time: &str,
    writes: &mut Vec<WritePlan>,
) -> Result<BTreeSet<String>> {
    let mut services = BTreeSet::new();
    for (i, stack) in manifest.stacks.iter().enumerate() {
        let staged = temp.join("stacks").join(i.to_string());
        let target = stacks
            .get(&stack.name)
            .context("stack destination missing")?;
        services.extend(
            holo_docker::view::backup_services(&staged)?
                .into_iter()
                .map(|service| service.name),
        );
        writes.push(WritePlan::plan(
            staged,
            target.clone(),
            overwrite,
            time,
            false,
        )?);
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
    ensure!(
        !run.starts_with(target) && !target.starts_with(run),
        "restore destination {} overlaps the backup run",
        target.display()
    );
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

impl WritePlan {
    fn plan(
        source: PathBuf,
        target: PathBuf,
        overwrite: bool,
        time: &str,
        identical_original: bool,
    ) -> Result<Self> {
        let action = match fs::symlink_metadata(&target) {
            Ok(meta) if identical_original || same_content(&source, &target, &meta)? => {
                Action::Skip
            }
            Ok(_) => {
                ensure!(
                    overwrite,
                    "{} differs; use --overwrite-config to keep it aside",
                    target.display()
                );
                let old = aside(&target, time)?;
                ensure!(!old.try_exists()?, "{} already exists", old.display());
                Action::Replace(old)
            }
            Err(err) if err.kind() == ErrorKind::NotFound => Action::Write,
            Err(err) => return Err(err).with_context(|| format!("inspect {}", target.display())),
        };
        Ok(Self {
            source,
            target,
            action,
        })
    }

    fn apply(&self, stage: &Stage) -> Result<()> {
        if let Action::Replace(old) = &self.action {
            rename(&self.target, old)?;
            detail!("previous copy is in {}", old.display());
        }
        if let Err(err) = rename(stage.path(), &self.target) {
            if let Action::Replace(old) = &self.action {
                rename(old, &self.target).context("could not put the previous copy back")?;
            }
            return Err(err);
        }
        File::open(parent(&self.target))?.sync_all()?;
        detail!("wrote {}", self.target.display());
        Ok(())
    }

    fn stage(&self) -> Result<Stage> {
        let parent = parent(&self.target);
        fs::create_dir_all(parent)?;
        if self.source.is_dir() {
            let stage = tempfile::tempdir_in(parent)?;
            copy_tree(&self.source, stage.path())?;
            Ok(Stage::Directory(stage))
        } else {
            let mut stage = NamedTempFile::new_in(parent)?;
            io::copy(&mut File::open(&self.source)?, stage.as_file_mut())?;
            stage.as_file().sync_all()?;
            Ok(Stage::File(stage))
        }
    }
}

enum Stage {
    File(NamedTempFile),
    Directory(TempDir),
}

impl Stage {
    fn path(&self) -> &Path {
        match self {
            Self::File(file) => file.path(),
            Self::Directory(dir) => dir.path(),
        }
    }
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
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

fn same_content(source: &Path, target: &Path, meta: &Metadata) -> Result<bool> {
    if source.is_dir() && (meta.is_dir() || (meta.is_symlink() && target.is_dir())) {
        return Ok(fingerprint(source)? == fingerprint(&target.canonicalize()?)?);
    }
    if source.is_file() && meta.is_file() {
        return Ok(hash(source)? == hash(target)?);
    }
    Ok(false)
}

#[derive(PartialEq, Eq)]
enum Member {
    File(String, u64),
    Directory,
    Link(PathBuf),
    Special,
}

fn fingerprint(root: &Path) -> Result<BTreeMap<PathBuf, Member>> {
    let mut result = BTreeMap::new();
    for entry in stack_walk(root) {
        let entry = entry?;
        let path = entry.path();
        let member = match entry.file_type() {
            Some(ty) if ty.is_dir() => Member::Directory,
            Some(ty) if ty.is_symlink() => Member::Link(fs::read_link(path)?),
            Some(ty) if ty.is_file() => {
                let (hash, size) = hash(path)?;
                Member::File(hash, size)
            }
            _ => Member::Special,
        };
        result.insert(path.strip_prefix(root)?.to_path_buf(), member);
    }
    Ok(result)
}

fn hash(path: &Path) -> Result<(String, u64)> {
    helper::hash_copy(walk::open_file(path)?, io::sink())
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

fn stack_walk(root: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .filter_entry(|entry| entry.depth() == 0 || !generated(entry.file_name()))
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

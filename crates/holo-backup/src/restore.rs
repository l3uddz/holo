use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use clap::Args;
use holo_config::{BackupLock, Config};
use holo_log::{detail, done, note, step};

use crate::extract::{self, Owner, Remap};
use crate::helper::{self, Helper};
use crate::manifest::{self, Archive, Kind, Manifest};
use crate::signals::Interrupt;
use crate::snapshot::Host;
use crate::stops::{self, Containers, Stopped};
use crate::verify;

/// Arguments for `holo restore`.
#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// Run name, run folder, or latest.
    run: String,
    /// Apps as name or stack/name. Defaults to every app in the run.
    #[arg(value_name = "ADDRESS", conflicts_with = "apps")]
    addresses: Vec<String>,
    /// Restore app data only.
    #[arg(long)]
    apps: bool,
    /// Delete the old app folder after its containers restart.
    #[arg(long)]
    discard_old: bool,
    /// Check the run and show the changes without making them.
    #[arg(long)]
    dry_run: bool,
}

struct AppRestore {
    name: String,
    file: File,
    paths: Paths,
}

pub(crate) struct Paths {
    pub live: PathBuf,
    pub stage: PathBuf,
    pub old: PathBuf,
}

impl Paths {
    fn new(data: &Path, app: &str, time: &str) -> Self {
        Self {
            live: data.join(app),
            stage: data.join(format!(".{app}.restore-{time}")),
            old: data.join(format!(".{app}.replaced-{time}")),
        }
    }

    fn check(&self, host: &Host) -> Result<()> {
        extract::directory(&self.live)?;
        ensure!(
            !host.has_app_root(&self.live)?,
            "{} is a mount point or subvolume root",
            self.live.display()
        );
        for path in [&self.stage, &self.old] {
            ensure!(!path.try_exists()?, "{} already exists", path.display());
        }
        Ok(())
    }
}

pub(crate) fn run(args: &RestoreArgs, config: &Config) -> Result<ExitCode> {
    let dir = verify::run_dir(config, &args.run)?;
    let manifest = Manifest::read(&dir)?;
    let selected = select(&manifest, &args.addresses)?;
    let data = manifest::existing_prefix(&config.data_dir())?;
    let (apps, remap) = plan(config, &manifest, &dir, &data, selected)?;
    leftovers(&data)?;
    if args.dry_run {
        dry_run(config, &apps, &data, args.discard_old)?;
        return Ok(ExitCode::SUCCESS);
    }
    let _lock = BackupLock::take(config.path())?;
    let interrupt = Interrupt::new(config)?;
    let result = execute(config, &data, apps, remap, args.discard_old, &interrupt);
    if interrupt.cancelled() {
        note!("restore interrupted");
        return Ok(ExitCode::from(130));
    }
    result?;
    note!("run `holo docker up` when ready to deploy the restored stacks");
    Ok(ExitCode::SUCCESS)
}

fn select<'a>(manifest: &'a Manifest, addresses: &[String]) -> Result<Vec<&'a Archive>> {
    let apps: BTreeMap<_, _> = manifest
        .archives
        .iter()
        .filter(|archive| archive.kind == Kind::App)
        .map(|archive| (archive.name.as_str(), archive))
        .collect();
    if addresses.is_empty() {
        return Ok(apps.into_values().collect());
    }
    let mut selected = BTreeMap::new();
    for address in addresses {
        let (stack, name) = address
            .split_once('/')
            .map_or((None, address.as_str()), |(stack, name)| {
                (Some(stack), name)
            });
        let app = apps
            .get(name)
            .filter(|app| stack.is_none_or(|stack| app.stack.as_deref() == Some(stack)))
            .with_context(|| format!("app `{address}` was not in run {}", manifest.time))?;
        selected.insert(name, *app);
    }
    Ok(selected.into_values().collect())
}

fn registered(config: &Config) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for root in config.stacks().values() {
        names.extend(
            holo_docker::view::backup_services(root)?
                .into_iter()
                .map(|service| service.name),
        );
    }
    Ok(names)
}

fn plan(
    config: &Config,
    manifest: &Manifest,
    dir: &Path,
    data: &Path,
    selected: Vec<&Archive>,
) -> Result<(Vec<AppRestore>, Remap)> {
    let names = registered(config)?;
    let host = Host::read(data)?;
    let time = manifest::now()?;
    let mut apps = Vec::new();
    let needed = selected
        .iter()
        .map(|archive| archive.bytes_read)
        .fold(0_u64, u64::saturating_add);
    for archive in selected {
        apps.push(plan_app(archive, &names, &host, dir, data, &time)?);
    }
    ensure!(
        verify::free_space(data)? >= needed,
        "not enough free space in data_dir {}: need {needed} bytes",
        data.display()
    );
    let remap = Remap {
        from: Owner {
            uid: manifest.uid,
            gid: manifest.gid,
        },
        to: Owner::current(config),
    };
    if remap.from != remap.to {
        note!(
            "remap UID {} to {}, GID {} to {}",
            remap.from.uid,
            remap.to.uid,
            remap.from.gid,
            remap.to.gid
        );
    }
    Ok((apps, remap))
}

fn plan_app(
    archive: &Archive,
    names: &BTreeSet<String>,
    host: &Host,
    dir: &Path,
    data: &Path,
    time: &str,
) -> Result<AppRestore> {
    let name = &archive.name;
    ensure!(names.contains(name), "app `{name}` is not registered");
    let file = verify::checked_file(archive, &verify::archive_path(dir, archive))
        .with_context(|| format!("check app {name} in run {}", dir.display()))?;
    let paths = Paths::new(data, name, time);
    paths.check(host)?;
    Ok(AppRestore {
        name: name.clone(),
        file,
        paths,
    })
}

fn dry_run(config: &Config, apps: &[AppRestore], data: &Path, discard: bool) -> Result<()> {
    let containers = Containers::read(config)?;
    for app in apps {
        let paths = &app.paths;
        note!("restore {} to {}", app.name, paths.live.display());
        if extract::directory(&paths.live)? {
            if discard {
                detail!("discard the old app folder after containers restart");
            } else {
                detail!("move the old app folder to {}", paths.old.display());
            }
        }
        for id in containers.for_app(&paths.live, data, true)?.iter().rev() {
            detail!("stop container {id}");
        }
    }
    Ok(())
}

fn execute(
    config: &Config,
    data: &Path,
    apps: Vec<AppRestore>,
    remap: Remap,
    discard: bool,
    interrupt: &Interrupt,
) -> Result<()> {
    stops::recover(config)?;
    helper::sweep(config)?;
    if apps.is_empty() {
        return Ok(());
    }
    prepare_data(data)?;
    let helper = Helper::prepare(config, interrupt)?;
    for (index, app) in apps.into_iter().enumerate() {
        interrupt.check()?;
        restore_app(config, &helper, data, app, remap, discard, index)?;
    }
    Ok(())
}

fn prepare_data(data: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o750)
        .create(data)
        .with_context(|| format!("prepare data_dir {}", data.display()))
}

fn restore_app(
    config: &Config,
    helper: &Helper<'_>,
    data: &Path,
    app: AppRestore,
    remap: Remap,
    discard: bool,
    index: usize,
) -> Result<()> {
    let paths = app.paths;
    step!("extracting {}", app.name);
    if let Err(err) = helper.extract(data, &paths.stage, app.file, remap, index) {
        return Err(err).with_context(|| format!("extract {}", app.name));
    }
    let ids = Containers::read(config)?.for_app(&paths.live, data, true)?;
    let mut stopped = Stopped::stop(config, &app.name, ids)?;
    let exchanged = helper.exchange(data, &paths, index);
    stopped.start()?;
    exchanged?;
    if discard {
        helper.remove(data, &paths.old, index)?;
    } else if paths.old.is_dir() {
        note!("old data is in {}", paths.old.display());
    }
    done!("restored {}", app.name);
    Ok(())
}

fn leftovers(data: &Path) -> Result<()> {
    let entries = match fs::read_dir(data) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err).with_context(|| format!("list {}", data.display())),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.')
            && (name.contains(".restore-") || name.contains(".replaced-"))
            && entry.file_type()?.is_dir()
        {
            note!("existing restore folder {}", entry.path().display());
        }
    }
    Ok(())
}

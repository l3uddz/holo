use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use clap::Args;
use holo_config::{BackupLock, Config};
use holo_docker_core::nocow;
use holo_log::{detail, done, note, step};
use tracing::warn;

use crate::config_archive::{self, ConfigPlan};
use crate::extract::{self, Owner, Remap};
use crate::helper::{ExtractInput, Helper};
use crate::manifest::{self, Archive, Kind, Manifest, Status};
use crate::overview::size;
use crate::signals::{Cancelled, Interrupt};
use crate::snapshot::Host;
use crate::stops::{Containers, Stopped};
use crate::verify;

/// Arguments for `holo restore`.
#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// Run name, run folder, or latest.
    run: String,
    /// Apps as name or stack/name. An address restores only app data, as
    /// `--apps` does. Defaults to every app in the run.
    #[arg(value_name = "ADDRESS", conflicts_with = "config")]
    addresses: Vec<String>,
    #[command(flatten)]
    scope: Scope,
    /// Keep existing different config files and stacks under replacement names.
    #[arg(long, conflicts_with_all = ["apps", "addresses"])]
    overwrite_config: bool,
    /// Delete the old app folder after its containers restart.
    #[arg(long)]
    discard_old: bool,
    /// Check the run and show the changes without making them.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Debug, Args)]
struct Scope {
    /// Restore app data only: of every app, or of the given addresses.
    #[arg(long)]
    apps: bool,
    /// Restore host preferences, stored variables and stacks only.
    #[arg(long, conflicts_with = "apps")]
    config: bool,
}

struct AppRestore {
    name: String,
    input: ExtractInput,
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
        ensure!(
            !host.has_mount_below(&self.live),
            "{} contains a mount point",
            self.live.display()
        );
        for path in [&self.stage, &self.old] {
            ensure!(!path.try_exists()?, "{} already exists", path.display());
        }
        Ok(())
    }
}

pub(crate) fn run(args: &RestoreArgs, config: &Config) -> Result<ExitCode> {
    let _lock = BackupLock::take(config.path())?;
    let interrupt = if args.dry_run {
        crate::run::prepare(config, true)?;
        None
    } else {
        let interrupt = Interrupt::new(config)?;
        interrupt.finish("restore", crate::run::prepare(config, false))?;
        Some(interrupt)
    };
    let dir = verify::run_dir(config, &args.run)?;
    let manifest = Manifest::read(&dir)?;
    let remap = Remap {
        from: Owner {
            uid: manifest.uid,
            gid: manifest.gid,
        },
        to: Owner::current(config),
    };
    let Some(interrupt) = interrupt else {
        let plan = Plan::build(args, config, &dir, &manifest, remap)?;
        plan.preview(config, args.discard_old)?;
        return Ok(plan.status());
    };
    let result = restore(args, config, &dir, &manifest, remap, &interrupt);
    let (status, hint) = interrupt.finish("restore", result)?;
    print_hint(config, hint);
    Ok(status)
}

/// What the user still has to deploy after a restore.
enum Hint {
    /// Config or stack files changed.
    Deploy,
    /// These apps had no running container that holo could restart.
    Start(Vec<String>),
}

impl Hint {
    fn new(wrote_config: bool, idle: Vec<String>) -> Option<Self> {
        if wrote_config {
            Some(Self::Deploy)
        } else if idle.is_empty() {
            None
        } else {
            Some(Self::Start(idle))
        }
    }
}

fn print_hint(config: &Config, hint: Option<Hint>) {
    match hint {
        Some(Hint::Deploy) => {
            note!("run `holo docker up` when ready to deploy the restored stacks");
        }
        Some(Hint::Start(apps)) => {
            let stacks = stacks_of(config, &apps);
            note!(
                "run `holo docker up {}` to start {}",
                stacks.join(" "),
                apps.join(", ")
            );
        }
        None => {}
    }
}

/// The registered stacks that hold the services `apps`, in name order. A
/// bare `holo docker up` would deploy every stack, so the hint names them.
fn stacks_of(config: &Config, apps: &[String]) -> Vec<String> {
    config
        .stacks()
        .iter()
        .filter(|(_, root)| {
            holo_docker_core::view::backup_services(root)
                .is_ok_and(|services| services.iter().any(|s| apps.contains(&s.name)))
        })
        .map(|(name, _)| name.clone())
        .collect()
}

fn restore(
    args: &RestoreArgs,
    config: &Config,
    dir: &Path,
    manifest: &Manifest,
    remap: Remap,
    interrupt: &Interrupt,
) -> Result<(ExitCode, Option<Hint>)> {
    let plan = Plan::build(args, config, dir, manifest, remap)?;
    let status = plan.status();
    interrupt.check()?;
    let mut wrote_config = false;
    let mut post_config = None;
    if let Some(staged) = plan.config {
        wrote_config = staged.apply(interrupt)?;
        let restored =
            Config::load().map_err(|_| anyhow::anyhow!("could not read the restored config"))?;
        config_archive::report_preferences(&restored);
        post_config = Some(restored);
    }
    interrupt.check()?;
    let nocow_by_app = resolve_restore_nocow(
        post_config.as_ref().unwrap_or(config),
        &plan.data,
        &plan.apps,
        interrupt,
    )?;
    interrupt.check()?;
    let idle = RestoreContext {
        config,
        post_config: post_config.as_ref(),
        data: &plan.data,
        remap,
        discard: args.discard_old,
        nocow_by_app: &nocow_by_app,
        interrupt,
    }
    .execute(plan.apps)?;
    Ok((status, Hint::new(wrote_config, idle)))
}

fn resolve_restore_nocow(
    config: &Config,
    data: &Path,
    apps: &[AppRestore],
    interrupt: &Interrupt,
) -> Result<BTreeMap<String, Vec<PathBuf>>> {
    if apps.is_empty() || !has_btrfs_for_restore(data) {
        return Ok(BTreeMap::new());
    }
    let views_result = interrupt.with_cancel_handle(|cancel| {
        holo_docker_core::view::backup_view_cancellable(config, cancel)
    });
    interrupt.check()?;
    let Ok(views) = views_result else {
        warn!(
            "could not read stack views for btrfs nodatacow; restored files may stay \
             copy-on-write — check `holo system doctor` or run `holo system btrfs nocow`"
        );
        return Ok(BTreeMap::new());
    };
    let raw_data_dir = config.data_dir();
    let mut by_app: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for stack in views {
        let Ok(services) = stack.compose else {
            warn!(
                "could not resolve stack `{}` for btrfs nodatacow; restored files for its \
                 services may stay copy-on-write — check `holo system doctor` or run \
                 `holo system btrfs nocow`",
                stack.name
            );
            continue;
        };
        for service in services {
            collect_service_nocow(&service, &raw_data_dir, data, &mut by_app);
        }
    }
    for dirs in by_app.values_mut() {
        prune_relative_dirs(dirs);
    }
    Ok(by_app)
}

fn collect_service_nocow(
    service: &holo_docker_core::view::ComposeService,
    raw_data_dir: &Path,
    data: &Path,
    by_app: &mut BTreeMap<String, Vec<PathBuf>>,
) {
    let Ok(pairs) = nocow::resolve_service_for_restore(
        &service.name,
        service.nocow_label.as_deref(),
        &service.mounts,
        raw_data_dir,
        data,
    ) else {
        return;
    };
    for (app_name, rel_dir) in pairs {
        by_app.entry(app_name).or_default().push(rel_dir);
    }
}

fn prune_relative_dirs(dirs: &mut Vec<PathBuf>) {
    dirs.sort_by(|a, b| {
        let depth = |p: &Path| {
            if p == Path::new(".") {
                0
            } else {
                p.components().count()
            }
        };
        depth(a).cmp(&depth(b)).then_with(|| a.cmp(b))
    });
    let mut kept: Vec<PathBuf> = Vec::with_capacity(dirs.len());
    for candidate in dirs.drain(..) {
        if kept
            .iter()
            .any(|ancestor| ancestor == Path::new(".") || candidate.starts_with(ancestor))
        {
            continue;
        }
        kept.push(candidate);
    }
    *dirs = kept;
}

fn has_btrfs_for_restore(data: &Path) -> bool {
    let mut probe = data;
    loop {
        match holo_sys::btrfs::is_btrfs_path(probe) {
            Ok(true) => return true,
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let Some(parent) = probe.parent() else {
                    break;
                };
                probe = parent;
            }
            Ok(false) | Err(_) => break,
        }
    }
    crate::walk::read_mountinfo().is_ok_and(|raw| {
        holo_sys::mountinfo::parse(&raw)
            .into_iter()
            .any(|mount| mount.fstype == "btrfs" && mount.path.starts_with(data))
    })
}

struct Plan {
    config: Option<ConfigPlan>,
    data: PathBuf,
    apps: Vec<AppRestore>,
    skipped_failed: bool,
}

impl Plan {
    fn build(
        args: &RestoreArgs,
        current: &Config,
        dir: &Path,
        manifest: &Manifest,
        remap: Remap,
    ) -> Result<Self> {
        let (selected, skipped_failed) = if args.scope.config {
            (Vec::new(), false)
        } else {
            select(manifest, &args.addresses)?
        };
        let with_config = args.scope.config || (!args.scope.apps && args.addresses.is_empty());
        let config = with_config
            .then(|| ConfigPlan::build(current, dir, manifest, remap.to, args.overwrite_config))
            .transpose()?;
        let data = config.as_ref().map_or_else(
            || manifest::existing_prefix(&current.data_dir()),
            |cfg| Ok(cfg.data.clone()),
        )?;
        let apps = if args.scope.config {
            Vec::new()
        } else {
            let names = config
                .as_ref()
                .map_or_else(|| registered(current), |cfg| Ok(cfg.services.clone()))?;
            // App data must stay out of the stacks registered now and of
            // those that the restored configuration registers.
            let stacks: Vec<_> = current
                .stacks()
                .iter()
                .chain(config.iter().flat_map(|cfg| &cfg.stacks))
                .collect();
            plan_apps(dir, &data, &names, selected, &stacks, current)?
        };
        leftovers(&data)?;
        if remap.from != remap.to {
            note!(
                "remap UID {} to {}, GID {} to {}",
                remap.from.uid,
                remap.to.uid,
                remap.from.gid,
                remap.to.gid
            );
        }
        Ok(Self {
            config,
            data,
            apps,
            skipped_failed,
        })
    }

    fn status(&self) -> ExitCode {
        if self.skipped_failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    }

    fn preview(&self, current: &Config, discard: bool) -> Result<()> {
        if let Some(config) = &self.config {
            config.report();
        }
        if self.apps.is_empty() {
            return Ok(());
        }
        dry_run(current, &self.apps, &self.data, discard)
    }
}

fn select<'a>(manifest: &'a Manifest, addresses: &[String]) -> Result<(Vec<&'a Archive>, bool)> {
    let apps: BTreeMap<_, _> = manifest
        .archives
        .iter()
        .filter(|archive| archive.kind == Kind::App)
        .map(|archive| (archive.name.as_str(), archive))
        .collect();
    if addresses.is_empty() {
        let (complete, failed): (Vec<_>, Vec<_>) = apps
            .into_values()
            .partition(|app| app.status == Status::Complete);
        for app in &failed {
            warn!("skipping app {}: archive failed in this run", app.name);
        }
        return Ok((complete, !failed.is_empty()));
    }
    let mut selected = BTreeMap::new();
    for address in addresses {
        let (stack, name) = address
            .split_once('/')
            .map_or((None, address.as_str()), |(stack, name)| {
                (Some(stack), name)
            });
        crate::apps::check_name(name)?;
        let app = apps
            .get(name)
            .filter(|app| stack.is_none_or(|stack| app.stack.as_deref() == Some(stack)))
            .with_context(|| format!("app `{address}` was not in run {}", manifest.time))?;
        ensure!(
            app.status == Status::Complete,
            "app {name}: archive failed in run {}",
            manifest.time
        );
        selected.insert(name, *app);
    }
    Ok((selected.into_values().collect(), false))
}

fn registered(config: &Config) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for root in config.stacks().values() {
        names.extend(
            holo_docker_core::view::backup_services(root)?
                .into_iter()
                .map(|service| service.name),
        );
    }
    Ok(names)
}

struct PlanContext<'a> {
    dir: &'a Path,
    data: &'a Path,
    names: &'a BTreeSet<String>,
    host: &'a Host,
    time: &'a str,
    stacks: &'a [(&'a String, &'a PathBuf)],
    config_paths: Vec<PathBuf>,
}

impl PlanContext<'_> {
    fn plan_app(&self, archive: &Archive) -> Result<AppRestore> {
        let name = &archive.name;
        ensure!(self.names.contains(name), "app `{name}` is not registered");
        let paths = Paths::new(self.data, name, self.time);
        config_archive::protect_run(&manifest::existing_prefix(&paths.live)?, self.dir)?;
        crate::apps::protect_stacks(self.stacks.iter().copied(), name, &paths.live)?;
        protect_config(&self.config_paths, name, &paths.live)?;
        let file = verify::checked_file(archive, &verify::archive_path(self.dir, archive))
            .with_context(|| format!("check app {name} in run {}", self.dir.display()))?;
        paths.check(self.host)?;
        Ok(AppRestore {
            name: name.clone(),
            input: ExtractInput {
                file,
                size: archive.size,
            },
            paths,
        })
    }
}

/// The configuration can sit beside the app. Only a path the exchange
/// would take away or replace prevents the restore.
pub(crate) fn protect_config(paths: &[PathBuf], name: &str, live: &Path) -> Result<()> {
    for path in paths {
        ensure!(
            !path.starts_with(live),
            "restoring app `{name}` would replace active configuration at {}. \
             Keep the holo configuration and its locks outside the app folder",
            path.display()
        );
    }
    Ok(())
}

/// Protect both the configuration folder (even a link out of the app)
/// and the targets of individual links into the app.
pub(crate) fn active_config_paths(config: &Config) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let [preferences, backup] = holo_config::lock_paths(config.path())?;
    for entry in [
        config.path(),
        config.env_path(),
        &preferences,
        &backup,
        &holo_docker_core::stack_locks_dir(config),
        &crate::stops::journal(config),
        &crate::run::estimate_cache_path(config),
    ] {
        add_config_path(&mut paths, &std::path::absolute(entry)?)?;
    }
    Ok(paths)
}

/// A link can lead into an app and another back out. Keep each link
/// along the way, including links in the target's parent folders.
fn add_config_path(paths: &mut Vec<PathBuf>, path: &Path) -> Result<()> {
    for entry in path.ancestors() {
        let Some(name) = entry.file_name() else {
            continue;
        };
        // Resolve the parent only. Rejoining the name drops a trailing
        // slash and keeps the link itself visible even if its target is missing.
        let parent = holo_sys::fs::parent_dir(entry);
        let parent = match parent.canonicalize() {
            Ok(dir) => dir,
            // The walk will reach the missing folder or broken link next.
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(err).with_context(|| format!("resolve {}", parent.display())),
        };
        let location = parent.join(name);
        if paths.contains(&location) {
            continue;
        }
        paths.push(location.clone());
        if location.is_symlink() {
            let target = fs::read_link(&location)
                .with_context(|| format!("read link {}", location.display()))?;
            add_config_path(paths, &parent.join(target))?;
        }
    }
    Ok(())
}

fn plan_apps(
    dir: &Path,
    data: &Path,
    names: &BTreeSet<String>,
    selected: Vec<&Archive>,
    stacks: &[(&String, &PathBuf)],
    current: &Config,
) -> Result<Vec<AppRestore>> {
    let host = Host::read(data)?;
    let time = manifest::now()?;
    let needed = selected
        .iter()
        .map(|archive| archive.bytes_read)
        .fold(0_u64, u64::saturating_add);
    let ctx = PlanContext {
        dir,
        data,
        names,
        host: &host,
        time: &time,
        stacks,
        config_paths: active_config_paths(current)?,
    };
    let apps = selected
        .into_iter()
        .map(|archive| ctx.plan_app(archive))
        .collect::<Result<_>>()?;
    let free = verify::free_space(data)?;
    ensure!(
        free >= needed,
        "not enough free space in data_dir {}: need {}, {} free",
        data.display(),
        size(needed),
        size(free)
    );
    Ok(apps)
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
        for target in containers.for_restore(&paths.live, data)?.iter().rev() {
            detail!("stop container {}", target.name);
        }
    }
    Ok(())
}

struct RestoreContext<'a> {
    config: &'a Config,
    post_config: Option<&'a Config>,
    data: &'a Path,
    remap: Remap,
    discard: bool,
    nocow_by_app: &'a BTreeMap<String, Vec<PathBuf>>,
    interrupt: &'a Interrupt,
}

impl RestoreContext<'_> {
    fn execute(&self, apps: Vec<AppRestore>) -> Result<Vec<String>> {
        let mut idle = Vec::new();
        if apps.is_empty() {
            return Ok(idle);
        }
        prepare_data(self.data)?;
        let helper =
            Helper::prepare(self.config, self.interrupt)?.with_extra_mask(self.post_config);
        for app in apps {
            self.interrupt.check()?;
            let name = app.name.clone();
            if !self.restore_app(&helper, app)? {
                idle.push(name);
            }
        }
        Ok(idle)
    }

    fn restore_app(&self, helper: &Helper<'_>, app: AppRestore) -> Result<bool> {
        let paths = app.paths;
        let nocow_dirs = self
            .nocow_by_app
            .get(&app.name)
            .map_or(&[][..], Vec::as_slice);
        step!("extracting {}", app.name);
        if let Err(err) = helper.extract(
            self.data,
            &paths.stage,
            &app.name,
            app.input,
            self.remap,
            nocow_dirs,
        ) {
            cleanup_extract_stage(helper, self.data, &paths.stage);
            return Err(err).with_context(|| format!("extract {}", app.name));
        }
        let mut stopped = self.stop_or_cleanup(helper, &app.name, &paths)?;
        let restarted = stopped.any();
        finish_exchange(helper.exchange(self.data, &paths), stopped.start())?;
        if self.discard {
            helper.remove(self.data, &paths.old)?;
        } else if paths.old.is_dir() {
            note!("old data is in {}", paths.old.display());
        }
        done!("restored {}", app.name);
        Ok(restarted)
    }

    fn stop_or_cleanup(
        &self,
        helper: &Helper<'_>,
        app: &str,
        paths: &Paths,
    ) -> Result<Stopped<'_>> {
        match stop_for_restore(self.config, app, &paths.live, self.data, self.interrupt) {
            Ok(stopped) => Ok(stopped),
            Err(err) => Err(match helper.remove_cleanup(self.data, &paths.stage) {
                Ok(()) => err,
                Err(cleanup) => {
                    warn!(
                        "the unpacked copy stays in {}; remove it",
                        paths.stage.display()
                    );
                    err.context(format!("could not remove the staged app: {cleanup:#}"))
                }
            }),
        }
    }
}

fn cleanup_extract_stage(helper: &Helper<'_>, data: &Path, stage: &Path) {
    if fs::symlink_metadata(stage).is_ok()
        && let Err(cleanup) = helper.remove_cleanup(data, stage)
    {
        warn!(
            "the unpacked copy stays in {}; remove it ({cleanup:#})",
            stage.display()
        );
    }
}

fn finish_exchange(exchanged: Result<()>, started: Result<()>) -> Result<()> {
    if let Err(start_err) = started {
        if let Err(exchange_err) = exchanged
            && !exchange_err.is::<Cancelled>()
        {
            warn!("exchange app folders failed: {exchange_err:#}");
        }
        return Err(start_err);
    }
    exchanged
}

fn prepare_data(data: &Path) -> Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o750)
        .create(data)
        .with_context(|| format!("prepare data_dir {}", data.display()))
}

fn stop_for_restore<'a>(
    config: &'a Config,
    app: &str,
    live: &Path,
    data: &Path,
    interrupt: &Interrupt,
) -> Result<Stopped<'a>> {
    let targets = Containers::read(config)?.for_restore(live, data)?;
    Stopped::stop(config, app, targets, interrupt)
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
        if !name.starts_with('.') || !entry.file_type()?.is_dir() {
            continue;
        }
        if let Some(message) = leftover_note(&name) {
            note!("{} {message}", entry.path().display());
        }
    }
    Ok(())
}

fn leftover_note(name: &str) -> Option<&'static str> {
    if name.contains(".replaced-") {
        Some("holds old data from an earlier restore; remove it when you no longer need it")
    } else if name.contains(".restore-") {
        Some(
            "is left from an interrupted restore; it holds an unfinished copy, or your old data if the restore stopped at its last step; check it before you remove it",
        )
    } else if name.contains(".nocow-old-") {
        Some(
            "holds old Copy-on-Write data from an earlier nocow migration; remove it when you no longer need it",
        )
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn restore_protects_the_link_to_the_config_folder_under_an_alias() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("real");
        let app = data.join("alpha");
        fs::create_dir_all(&app).unwrap();
        symlink(&data, dir.path().join("alias")).unwrap();
        symlink(dir.path(), app.join("config")).unwrap();
        let path = dir.path().join("alias/alpha/config/config.toml");
        let config = Config::load_from(path, |_| None).unwrap();
        let paths = active_config_paths(&config).unwrap();
        let err = protect_config(&paths, "alpha", &app).unwrap_err();
        assert!(err.to_string().contains("app `alpha`"));
        protect_config(&paths, "beta", &data.join("beta")).unwrap();
    }

    #[test]
    fn restore_protects_both_ends_of_a_linked_stack_lock_folder() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let app = dir.path().join("alpha");
        fs::create_dir_all(app.join("stack-locks")).unwrap();
        symlink(app.join("stack-locks"), dir.path().join("locks")).unwrap();
        let paths = active_config_paths(&config).unwrap();
        for name in ["locks", "alpha"] {
            let err = protect_config(&paths, name, &dir.path().join(name)).unwrap_err();
            assert!(err.to_string().contains(&format!("app `{name}`")));
        }
    }

    #[test]
    fn restore_protects_backup_last_run_estimate_cache() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let paths = active_config_paths(&config).unwrap();
        let cache = dir.path().join("backup-last-run.toml");
        let err = protect_config(&paths, "cache-app", &cache).unwrap_err();
        assert!(err.to_string().contains("backup-last-run.toml"), "{err}");
    }

    #[test]
    fn failed_apps_are_skipped_in_bulk_and_refused_by_address() {
        let dir = tempfile::tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let mut manifest = Manifest::new(&config, "0.10.0", "20260301T000000Z".to_owned()).unwrap();
        for (name, status) in [
            ("zeta", Status::Complete),
            ("beta", Status::Failed),
            ("alpha", Status::Complete),
        ] {
            let mut archive =
                Archive::new(Kind::App, name.to_owned(), Some("media".to_owned()), "live");
            archive.status = status;
            manifest.archives.push(archive);
        }
        let (complete, skipped) = select(&manifest, &[]).unwrap();
        assert!(skipped);
        assert_eq!(
            complete
                .iter()
                .map(|app| app.name.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "zeta"]
        );
        let err = select(&manifest, &["media/beta".to_owned()]).unwrap_err();
        assert!(
            err.to_string()
                .contains("app beta: archive failed in run 20260301T000000Z")
        );
    }
}

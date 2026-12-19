use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use holo_config::{BackupLock, Config, Key};
use holo_log::{Total, detail, done, note, step};
use tracing::warn;

use crate::CreateArgs;
use crate::apps::{App, Plan, Resolved};
use crate::config_archive;
use crate::helper::{self, Helper};
use crate::manifest::{self, Archive, Kind, Manifest, Run, Status};
use crate::notify::{Notification, Summary};
use crate::overview::{is_partial, run_folders, size};
use crate::retention::{self, LocalPlan, LocalRun};
use crate::signals::{Aborted, Cancelled, Interrupt};
use crate::snapshot::{Host, Snapshot};
use crate::stops::{self, Containers, Stopped};
use crate::verify;
use crate::{rclone, remote};

pub(crate) fn create(config: &Config, version: &str, args: &CreateArgs) -> Result<ExitCode> {
    let request = Create {
        config,
        version,
        args,
    };
    if args.dry_run {
        if let Some(message) = request.missing_config_message()? {
            warn!("the run would fail: {message}");
            return Ok(ExitCode::SUCCESS);
        }
        let Prepared {
            _lock,
            base,
            host,
            plan,
        } = request.prepare()?;
        return preview(config, version, &base, plan, &host, args.live);
    }

    let interrupt = Interrupt::new(config);
    let mut notification = if args.scheduled {
        Notification::scheduled(config)
    } else {
        None
    };
    let outcome = match interrupt {
        Ok(ref interrupt) => request.run_backup(interrupt, notification.as_mut()),
        Err(err) => Err(err),
    };
    if let Some(notification) = notification {
        notification.finish(&outcome);
    }
    outcome
}

struct Create<'a> {
    config: &'a Config,
    version: &'a str,
    args: &'a CreateArgs,
}

struct Prepared {
    _lock: BackupLock,
    base: PathBuf,
    host: Host,
    plan: Plan,
}

impl Create<'_> {
    fn missing_config_message(&self) -> Result<Option<String>> {
        // Taking the backup lock can create the missing config folder.
        let path = self.config.path();
        if path
            .try_exists()
            .with_context(|| format!("check the config file {}", path.display()))?
        {
            return Ok(None);
        }
        let base = manifest::backup_dir(self.config)?;
        let host = manifest::host_name(self.config)?;
        let estimate = Estimate::read(&base, &host)?;
        let Some(time) = estimate.run.filter(|_| estimate.stacks) else {
            return Ok(None);
        };
        Ok(Some(format!(
            "the config file {} is missing, but run {time} recorded registered stacks; if its folder is on another filesystem, mount it; to put it back, run holo restore {time} --config; if you removed it on purpose, run holo config set or holo stack add first, which writes a new one",
            path.display()
        )))
    }

    fn prepare(&self) -> Result<Prepared> {
        let lock = BackupLock::take(self.config.path())?;
        self.prepare_with_lock(lock)
    }

    fn prepare_with_lock(&self, lock: BackupLock) -> Result<Prepared> {
        let host = prepare(self.config, self.args.dry_run)?;
        let base = manifest::backup_dir(self.config)?;
        let plan = Plan::load(
            self.config,
            host.data(),
            &self.args.addresses,
            &self.args.exclude,
        )?;
        Ok(Prepared {
            _lock: lock,
            base,
            host,
            plan,
        })
    }

    fn run_backup(
        &self,
        interrupt: &Interrupt,
        mut notification: Option<&mut Notification>,
    ) -> Result<ExitCode> {
        let lock = if stops::pending(self.config) {
            let lock = BackupLock::take(self.config.path())?;
            interrupt.finish("backup", stops::recover(self.config))?;
            Some(lock)
        } else {
            None
        };
        if let Some(message) = interrupt.finish("backup", self.missing_config_message())? {
            anyhow::bail!("{message}");
        }
        let lock = match lock {
            Some(lock) => lock,
            None => BackupLock::take(self.config.path())?,
        };
        let Prepared {
            _lock,
            base,
            host,
            plan,
        } = interrupt.finish("backup", self.prepare_with_lock(lock))?;
        let archive = ArchiveRun {
            config: self.config,
            base: &base,
            host: &host,
            live: self.args.live,
            interrupt,
        };
        let archived = archive.write(self.version, plan, notification.as_deref_mut());
        let summary = notification.map(|notification| &mut notification.summary);
        match archived {
            Ok((manifest, failed)) => self
                .maintain(&base, &manifest.host, interrupt, summary)
                .map(|maintenance_failed| ExitCode::from(u8::from(failed || maintenance_failed))),
            Err(err) => interrupt.finish("backup", Err(err)),
        }
    }

    fn maintain(
        &self,
        base: &Path,
        host: &str,
        interrupt: &Interrupt,
        mut summary: Option<&mut Summary>,
    ) -> Result<bool> {
        if self.config.get(Key::BackupRemote).is_some() {
            let maintenance =
                remote::maintain(self.config, base, host, interrupt, summary.as_deref_mut());
            record_free_space(base, summary);
            return interrupt.finish_upload(maintenance);
        }
        let retention = retain_local(self.config, base, host, interrupt, summary.as_deref_mut());
        record_free_space(base, summary);
        interrupt.finish("backup", retention)
    }
}

fn record_free_space(base: &Path, summary: Option<&mut Summary>) {
    if let Some(summary) = summary {
        summary.free = match verify::free_space(base) {
            Ok(free) => Some(free),
            Err(err) => {
                tracing::debug!("cannot read free space for the backup notification: {err:#}");
                None
            }
        };
    }
}

pub(crate) fn prepare(config: &Config, dry_run: bool) -> Result<Host> {
    if !dry_run {
        stops::recover(config)?;
        helper::sweep(config)?;
    }
    let host = Host::read(&config.data_dir())?;
    host.sweep(dry_run)?;
    Ok(host)
}

struct ArchiveRun<'a> {
    config: &'a Config,
    base: &'a Path,
    host: &'a Host,
    live: bool,
    interrupt: &'a Interrupt,
}

impl ArchiveRun<'_> {
    fn write(
        &self,
        version: &str,
        plan: Plan,
        mut notification: Option<&mut Notification>,
    ) -> Result<(Manifest, bool)> {
        let mut manifest = Manifest::new(self.config, version, manifest::now()?)?;
        let resolved = plan.resolve(self.config, &mut manifest)?;
        self.interrupt.check()?;
        if let Some(notification) = notification.as_deref_mut() {
            notification.start(&manifest.time, &resolved.apps);
        }
        let outcome = self.archive(&resolved, &mut manifest);
        if let Some(notification) = notification {
            let summary = &mut notification.summary;
            summary.record_archives(&manifest.archives);
            if outcome.is_ok() {
                summary.published();
            } else {
                record_free_space(self.base, Some(summary));
            }
        }
        Ok((manifest, outcome?))
    }

    fn archive(&self, resolved: &Resolved, manifest: &mut Manifest) -> Result<bool> {
        self.interrupt.check()?;
        let estimate = Estimate::read(self.base, &manifest.host)?;
        estimate.check_app_data(resolved, &manifest.data_dir)?;
        let apps = &resolved.apps;
        check_free_space(self.config, self.base, estimate.run_size(apps))?;
        self.interrupt.check()?;
        manifest::create_backup_dir(self.base)?;
        let run = Run::start(self.base, &manifest.time)?;
        step!("archiving the config and stacks");
        let archive = config_archive::write(self.config, &run.partial)?;
        let size = size(archive.size);
        manifest.archives.push(archive);
        done!("archived the config and stacks ({size})");
        self.interrupt.check()?;
        let mut snapshot = take_snapshot(self.host, self.live, apps.is_empty(), &manifest.time);
        let backup = Backup {
            config: self.config,
            interrupt: self.interrupt,
            host: self.host,
            run: &run,
            estimate: &estimate,
        };
        backup.write_apps(apps, self.live, snapshot.as_ref(), manifest)?;
        let delete_failed = clean_snapshot(snapshot.as_mut());
        self.interrupt.check()?;
        let failed = delete_failed || !manifest.healthy();
        run.finish(manifest)?;
        if failed {
            warn!("backup run {} finished with failures", manifest.time);
        } else {
            done!("backup run {}", manifest.time);
        }
        Ok(failed)
    }
}

fn clean_snapshot(snapshot: Option<&mut Snapshot>) -> bool {
    if let Some(snapshot) = snapshot
        && let Err(err) = snapshot.clean()
    {
        warn!("{err:#}");
        return true;
    }
    false
}

fn retain_local(
    config: &Config,
    base: &Path,
    host: &str,
    interrupt: &Interrupt,
    summary: Option<&mut Summary>,
) -> Result<bool> {
    let local = read_local_runs(base)?;
    let keep = keep_count(config, Key::BackupKeepLocal)?;
    let plan = retention::local_plan(&local, host, keep, None);
    delete_local_runs(base, &plan, interrupt, summary)
}

pub(crate) fn keep_count(config: &Config, key: Key) -> Result<usize> {
    config
        .get(key)
        .with_context(|| format!("{} is not set", key.name()))?
        .parse()
        .with_context(|| format!("read {}", key.name()))
}

pub(crate) fn read_local_runs(base: &Path) -> Result<Vec<LocalRun>> {
    run_folders(base)?
        .into_iter()
        .map(|(name, path)| read_local_run(name, &path))
        .collect()
}

fn read_local_run(name: String, path: &Path) -> Result<LocalRun> {
    match Manifest::read(path) {
        Ok(manifest) => Ok(LocalRun {
            healthy: manifest.healthy(),
            host: Some(manifest.host),
            name,
        }),
        Err(err) if incomplete_manifest(&name, &err) => Ok(LocalRun {
            name,
            host: None,
            healthy: false,
        }),
        Err(err) => Err(err).with_context(|| format!("read run {name} for retention")),
    }
}

fn incomplete_manifest(name: &str, error: &anyhow::Error) -> bool {
    match error
        .downcast_ref::<std::io::Error>()
        .map(std::io::Error::kind)
    {
        // A failed deletion can leave a run folder after removing its manifest.
        Some(ErrorKind::NotFound) => true,
        None | Some(ErrorKind::InvalidData) => name.ends_with(".partial"),
        _ => false,
    }
}

pub(crate) fn delete_local_runs(
    base: &Path,
    plan: &LocalPlan<'_>,
    interrupt: &Interrupt,
    mut summary: Option<&mut Summary>,
) -> Result<bool> {
    for (name, host) in &plan.other_hosts {
        note!("keeping run {name}: it belongs to the host {host}");
    }
    let mut failed = false;
    for name in &plan.delete {
        interrupt.check()?;
        match manifest::remove_run_dir(&base.join(name)) {
            Ok(()) => {
                if let Some(summary) = summary.as_deref_mut() {
                    summary.removed_local += 1;
                }
                note!("removed run {name}");
            }
            Err(err) => {
                warn!("cannot remove run {name}: {err:#}");
                failed = true;
            }
        }
    }
    Ok(failed)
}

fn take_snapshot(host: &Host, live: bool, no_apps: bool, time: &str) -> Option<Snapshot> {
    if live || no_apps {
        return None;
    }
    match host.eligible() {
        Ok(()) => Snapshot::take(host.data(), time),
        Err(reason) => {
            note!("no snapshot: {reason}; stopping per app instead");
            None
        }
    }
}

struct Backup<'a> {
    config: &'a Config,
    interrupt: &'a Interrupt,
    host: &'a Host,
    run: &'a Run,
    estimate: &'a Estimate,
}

impl Backup<'_> {
    fn write_apps(
        &self,
        apps: &[App],
        live: bool,
        snapshot: Option<&Snapshot>,
        manifest: &mut Manifest,
    ) -> Result<()> {
        if apps.is_empty() {
            return Ok(());
        }
        let helper = Helper::prepare(self.config, self.interrupt)?;
        let jobs: Vec<_> = apps
            .iter()
            .map(|app| {
                let mode = if live {
                    BackupMode::Live
                } else {
                    mode_for(self.host, &app.source, snapshot.is_some())?
                };
                let source = snapshot.filter(|_| mode.is_snapshot()).map_or_else(
                    || app.source.clone(),
                    |snapshot| snapshot.app_source(&app.name),
                );
                Ok::<_, anyhow::Error>(Job {
                    app,
                    mode,
                    source,
                    total: self
                        .estimate
                        .apps
                        .get(&app.name)
                        .map_or(Total::Unknown, |&bytes| Total::Estimate(bytes)),
                })
            })
            .collect::<Result<_>>()?;
        let width = archive_width();
        let mut warned = BTreeSet::new();
        for group in jobs.chunk_by(|a, b| a.stops() == b.stops()) {
            if group.first().is_some_and(Job::stops) {
                self.stopped(&helper, group, manifest, &mut warned)?;
            } else {
                self.parallel(&helper, group, width, manifest)?;
            }
        }
        Ok(())
    }

    fn stopped(
        &self,
        helper: &Helper<'_>,
        jobs: &[Job<'_>],
        manifest: &mut Manifest,
        warned: &mut BTreeSet<String>,
    ) -> Result<()> {
        for job in jobs {
            self.interrupt.check()?;
            // Announce the app first, so its container stops and starts show
            // as details of this step.
            job.announce();
            let stopped = self.stop(job, warned);
            let archive = match stopped {
                Ok(mut guard) => {
                    let result = self
                        .interrupt
                        .check()
                        .and_then(|()| job.archive(helper, &self.run.partial, workers(1)));
                    if let Err(err) = guard.start() {
                        manifest.archives.push(restart_failed(job, &err));
                        return Err(err);
                    }
                    let archive = result?;
                    job.report(&archive);
                    archive
                }
                // The guard restarted what it stopped. If that failed, its
                // journal remains, and the run must end as it does above.
                Err(err) if stops::pending(self.config) => {
                    manifest.archives.push(restart_failed(job, &err));
                    return Err(err)
                        .context("containers stopped for this app could not all be started again");
                }
                Err(err) if err.is::<Cancelled>() => return Err(err),
                Err(err) => {
                    let mut archive = job.record();
                    record_failure(&job.app.name, &mut archive, &err);
                    archive.failure_stage = Some("stop");
                    archive
                }
            };
            manifest.archives.push(archive);
        }
        Ok(())
    }

    fn stop(&self, job: &Job<'_>, warned: &mut BTreeSet<String>) -> Result<Stopped<'_>> {
        let selection =
            Containers::read(self.config)?.for_backup(&job.app.source, self.host.data(), warned)?;
        report_kept(&selection.kept);
        Stopped::stop(self.config, &job.app.name, selection.stop, self.interrupt)
    }

    fn parallel(
        &self,
        helper: &Helper<'_>,
        jobs: &[Job<'_>],
        width: usize,
        manifest: &mut Manifest,
    ) -> Result<()> {
        for batch in jobs.chunks(width) {
            self.interrupt.check()?;
            let workers = workers(batch.len());
            let results = std::thread::scope(|scope| {
                batch
                    .iter()
                    .map(|job| {
                        scope.spawn(move || {
                            job.announce();
                            let result = job.archive(helper, &self.run.partial, workers);
                            if let Ok(archive) = &result {
                                job.report(archive);
                            }
                            if result.as_ref().is_err_and(storage_full) {
                                self.interrupt.abort_helpers(self.config);
                            }
                            result
                        })
                    })
                    .collect::<Vec<_>>()
                    .into_iter()
                    .map(|job| {
                        job.join()
                            .map_err(|_| anyhow::anyhow!("archive worker failed"))?
                    })
                    .collect::<Vec<_>>()
            });
            // A worker cancelled or aborted by a full filesystem may finish
            // before the writer that reported it. Keep the original cause.
            let mut failure = None;
            let mut cancelled = None;
            let mut aborted = None;
            for result in results {
                match result {
                    Ok(archive) => manifest.archives.push(archive),
                    Err(err) if storage_full(&err) => return Err(err),
                    Err(err) if err.is::<Cancelled>() => {
                        cancelled.get_or_insert(err);
                    }
                    Err(err) if err.is::<Aborted>() => {
                        aborted.get_or_insert(err);
                    }
                    Err(err) => {
                        failure.get_or_insert(err);
                    }
                }
            }
            if let Some(err) = failure.or(cancelled).or(aborted) {
                return Err(err);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BackupMode {
    Snapshot,
    Stopped,
    Live,
}

impl BackupMode {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Stopped => "stopped",
            Self::Live => "live",
        }
    }

    const fn is_snapshot(self) -> bool {
        matches!(self, Self::Snapshot)
    }

    const fn stops(self) -> bool {
        matches!(self, Self::Stopped)
    }
}

struct Job<'a> {
    app: &'a App,
    mode: BackupMode,
    source: PathBuf,
    total: Total,
}

impl Job<'_> {
    fn stops(&self) -> bool {
        self.mode.stops()
    }

    fn announce(&self) {
        step!("archiving {} ({})", self.app.name, self.mode.as_str());
    }

    fn report(&self, archive: &Archive) {
        if archive.status == Status::Complete {
            done!("archived {} ({})", self.app.name, size(archive.size));
        }
    }

    fn archive(&self, helper: &Helper<'_>, dir: &Path, workers: u32) -> Result<Archive> {
        let app = self.app;
        let mut archive = self.record();
        let path = dir.join("apps").join(format!("{}.tar.zst", app.name));
        match helper.archive(
            app,
            &self.source,
            &path,
            workers,
            self.mode.is_snapshot(),
            self.total,
        ) {
            Ok(result) => {
                archive.sha256 = Some(result.sha256);
                archive.size = result.stats.bytes;
                archive.bytes_read = result.stats.bytes_read;
                archive.files = result.stats.files;
                archive.warnings = result.stats.warnings;
            }
            Err(err) => app_failed(&app.name, &path, &mut archive, err)?,
        }
        Ok(archive)
    }

    fn record(&self) -> Archive {
        let mut archive = Archive::new(
            Kind::App,
            self.app.name.clone(),
            Some(self.app.stack.clone()),
            self.mode.as_str(),
        );
        archive.rules.clone_from(&self.app.rules.exclude);
        archive
    }
}

fn mode_for(host: &Host, path: &Path, snapshot: bool) -> Result<BackupMode> {
    if snapshot {
        if !(host.has_app_root(path)? || host.has_mount_below(path)) {
            return Ok(BackupMode::Snapshot);
        }
        note!(
            "{} has its own subvolume or a mount in it; stopping the app",
            path.display()
        );
    }
    Ok(BackupMode::Stopped)
}

fn cpu_count() -> usize {
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}

fn archive_width() -> usize {
    let parallel = cpu_count() >= 4;
    #[cfg(debug_assertions)]
    let parallel = parallel
        || std::env::var_os("HOLO_TEST_PARALLEL_ARCHIVES").as_deref() == Some("1".as_ref());
    if parallel { 3 } else { 1 }
}

fn workers(helpers: usize) -> u32 {
    u32::try_from((cpu_count() / helpers).clamp(1, 64)).unwrap_or(64)
}

fn preview(
    config: &Config,
    version: &str,
    base: &Path,
    plan: Plan,
    host: &Host,
    live: bool,
) -> Result<ExitCode> {
    let mut manifest = Manifest::new(config, version, manifest::now()?)?;
    let resolved = plan.resolve(config, &mut manifest)?;
    let estimate = Estimate::read(base, &manifest.host)?;
    if let Err(err) = estimate.check_app_data(&resolved, &manifest.data_dir) {
        warn!("the run would fail: {err}");
        return Ok(preview_status(&manifest));
    }
    let apps = resolved.apps;
    if preview_space(config, base, estimate.run_size(&apps))? {
        return Ok(preview_status(&manifest));
    }
    let snapshot = !apps.is_empty() && preview_mode(host, live);
    let jobs = apps
        .iter()
        .map(|app| {
            let mode = if live {
                BackupMode::Live
            } else {
                mode_for(host, &app.source, snapshot)?
            };
            Ok::<_, anyhow::Error>((app, mode))
        })
        .collect::<Result<Vec<_>>>()?;
    let containers = jobs
        .iter()
        .any(|(_, mode)| mode.stops())
        .then(|| Containers::read(config))
        .transpose()?;
    let mut warned = BTreeSet::new();
    for (app, mode) in jobs {
        note!("{} ({}): {}", app.name, mode.as_str(), app.source.display());
        for rule in &app.rules.exclude {
            detail!(
                "exclude {} from {}",
                config.mask_stored_values(&rule.pattern),
                config.mask_stored_values(&rule.source)
            );
        }
        if let Some(containers) = containers.as_ref().filter(|_| mode.stops()) {
            let selection = containers.for_backup(&app.source, host.data(), &mut warned)?;
            for target in selection.stop.iter().rev() {
                detail!("stop container {}", target.name);
            }
            report_kept(&selection.kept);
        }
    }
    preview_retention(config, base, &manifest)?;
    Ok(preview_status(&manifest))
}

fn preview_retention(config: &Config, base: &Path, manifest: &Manifest) -> Result<()> {
    let removal_condition = if let Some(remote) = config.get(Key::BackupRemote) {
        let path = rclone::host_path(remote, &manifest.host)?;
        note!("would upload the run to {path}");
        " locally if the remote listing and uploads succeed"
    } else {
        ""
    };
    let mut local = read_local_runs(base)?;
    if !local.iter().any(|run| run.name == manifest.time) {
        local.push(LocalRun {
            name: manifest.time.clone(),
            host: Some(manifest.host.clone()),
            healthy: manifest.healthy(),
        });
    }
    let keep = keep_count(config, Key::BackupKeepLocal)?;
    let plan = retention::local_plan(&local, &manifest.host, keep, None);
    for name in plan.delete {
        note!("would remove run {name}{removal_condition}");
    }
    Ok(())
}

#[derive(Default)]
struct Estimate {
    run: Option<String>,
    stacks: bool,
    config: Option<u64>,
    apps: BTreeMap<String, u64>,
}

impl Estimate {
    fn read(base: &Path, host: &str) -> Result<Self> {
        for (name, dir) in run_folders(base)? {
            if is_partial(&dir) {
                continue;
            }
            if let Ok(manifest) = Manifest::read(&dir)
                && manifest.host == host
                && manifest.healthy()
            {
                return Ok(Self::from_manifest(name, manifest));
            }
        }
        Ok(Self::default())
    }

    fn from_manifest(name: String, manifest: Manifest) -> Self {
        let mut estimate = Self {
            run: Some(name),
            stacks: !manifest.stacks.is_empty(),
            ..Self::default()
        };
        for archive in manifest.archives {
            match archive.kind {
                Kind::Config => estimate.config = Some(archive.size),
                Kind::App => {
                    estimate.apps.insert(archive.name, archive.size);
                }
            }
        }
        estimate
    }

    fn check_app_data(&self, resolved: &Resolved, data: &Path) -> Result<()> {
        if let Some(time) = &self.run
            && resolved.apps.is_empty()
            && resolved
                .missing
                .iter()
                .any(|name| self.apps.contains_key(name))
        {
            anyhow::bail!(
                "no app has a data folder in data_dir {}, but run {time} holds app data; if data_dir is on another filesystem, mount it; if the data is gone for good, create the app folders again (holo docker up does it for enabled services)",
                data.display()
            );
        }
        Ok(())
    }

    fn run_size(&self, apps: &[App]) -> Option<u64> {
        self.config
            .into_iter()
            .chain(
                apps.iter()
                    .filter_map(|app| self.apps.get(&app.name).copied()),
            )
            .reduce(u64::saturating_add)
    }
}

/// A run that would leave less than the configured free-space minimum.
#[derive(Debug)]
pub struct Skipped {
    space: FreeSpace,
    minimum: u64,
}

impl std::fmt::Display for Skipped {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "skipped the backup: {}. Free space, or lower backup_min_free",
            self.space.shortfall(self.minimum)
        )
    }
}

impl std::error::Error for Skipped {}

#[derive(Debug, Clone, Copy)]
struct FreeSpace {
    free: u64,
    estimate: Option<u64>,
}

impl FreeSpace {
    fn read(base: &Path, estimate: Option<u64>) -> Result<Self> {
        Ok(Self {
            free: verify::free_space(base)?,
            estimate,
        })
    }

    fn after(self) -> Option<u64> {
        self.free.checked_sub(self.estimate.unwrap_or_default())
    }

    fn skipped(self, minimum: u64) -> Option<Skipped> {
        self.after().filter(|&after| after < minimum)?;
        Some(Skipped {
            space: self,
            minimum,
        })
    }

    fn shortfall(self, minimum: u64) -> String {
        let Some(estimate) = self.estimate else {
            return format!(
                "backup_dir has {} free, less than backup_min_free {}",
                size(self.free),
                size(minimum)
            );
        };
        format!(
            "backup_dir has {} free, the new run needs about {}, which would leave {}, less than backup_min_free {}",
            size(self.free),
            size(estimate),
            size(self.free.saturating_sub(estimate)),
            size(minimum)
        )
    }
}

fn check_free_space(config: &Config, base: &Path, estimate: Option<u64>) -> Result<()> {
    let minimum = config.backup_min_free();
    if estimate.is_none() {
        note!("no earlier run to estimate the size of this run");
        if minimum == 0 {
            return Ok(());
        }
    }
    let space = FreeSpace::read(base, estimate)?;
    ensure!(
        space.after().is_some(),
        "{}. Free space or set backup_dir to a larger disk",
        insufficient_space(space.free, estimate.unwrap_or_default())
    );
    if let Some(skip) = space.skipped(minimum) {
        return Err(skip.into());
    }
    Ok(())
}

fn preview_space(config: &Config, base: &Path, estimate: Option<u64>) -> Result<bool> {
    let space = FreeSpace::read(base, estimate)?;
    let minimum = config.backup_min_free();
    let after = space.after();
    let created = if base.exists() {
        ""
    } else {
        " (the run creates it)"
    };
    let estimated = estimate.map_or_else(String::new, |bytes| {
        format!(", estimated run size {}", size(bytes))
    });
    let remaining = after
        .filter(|_| estimate.is_some() && minimum > 0)
        .map_or_else(String::new, |bytes| {
            format!(", {} left after the run", size(bytes))
        });
    note!(
        "{} free at {}{created}{estimated}{remaining}",
        size(space.free),
        base.display()
    );
    match estimate {
        Some(estimate) if after.is_none() => {
            warn!(
                "the run would fail: {}",
                insufficient_space(space.free, estimate)
            );
            return Ok(true);
        }
        None => note!("no earlier run to estimate the size of this run"),
        Some(_) => {}
    }
    if space.skipped(minimum).is_some() {
        warn!("the run would be skipped: {}", space.shortfall(minimum));
        return Ok(true);
    }
    Ok(false)
}

fn insufficient_space(free: u64, estimate: u64) -> String {
    format!(
        "backup_dir has {} free, and the new run needs about {}",
        size(free),
        size(estimate)
    )
}

fn report_kept(names: &[String]) {
    for name in names {
        detail!("keeping {name} running (holo.backup.stop: \"false\")");
    }
}

fn preview_status(manifest: &Manifest) -> ExitCode {
    if manifest
        .archives
        .iter()
        .any(|archive| archive.status == Status::Failed)
    {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn preview_mode(host: &Host, live: bool) -> bool {
    if live {
        note!("would read live data because --live was given");
        return false;
    }
    match host.eligible() {
        Ok(()) => {
            note!("would take one read-only btrfs snapshot");
            true
        }
        Err(reason) => {
            note!("would stop containers per app: {reason}");
            false
        }
    }
}

fn app_failed(name: &str, path: &Path, archive: &mut Archive, err: anyhow::Error) -> Result<()> {
    if storage_full(&err) {
        return Err(err).context("the backup disk is full");
    }
    if path.try_exists()? {
        fs::remove_file(path)?;
    }
    if err.is::<Cancelled>() || err.is::<Aborted>() {
        return Err(err);
    }
    record_failure(name, archive, &err);
    Ok(())
}

/// The record of an app whose containers could not all be started again.
/// It lives only in memory, for the notification: the run ends unpublished.
fn restart_failed(job: &Job<'_>, err: &anyhow::Error) -> Archive {
    let mut archive = job.record();
    archive.status = Status::Failed;
    archive.error = Some(format!("{err:#}"));
    archive.failure_stage = Some("restart");
    archive
}

fn record_failure(name: &str, archive: &mut Archive, err: &anyhow::Error) {
    warn!("app {name} failed: {err:#}");
    archive.status = Status::Failed;
    archive.error = Some(format!("{err:#}"));
}

fn storage_full(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|err| err.kind() == ErrorKind::StorageFull)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FullDisk;

    impl std::io::Write for FullDisk {
        fn write(&mut self, _buffer: &[u8]) -> std::io::Result<usize> {
            Err(ErrorKind::StorageFull.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn storage_full_stops_the_run_with_its_partial_folder() {
        let dir = tempfile::tempdir().unwrap();
        let run = Run::start(dir.path(), "20260301T000000Z").unwrap();
        let path = run.partial.join("apps/alpha.tar.zst");
        fs::write(&path, "partial data").unwrap();
        let name = "alpha";
        let mut archive = Archive::new(
            Kind::App,
            name.to_owned(),
            Some("media".to_owned()),
            "stopped",
        );
        let err = helper::hash_copy(b"data".as_slice(), FullDisk, |_| {}).unwrap_err();
        let err = app_failed(name, &path, &mut archive, err).unwrap_err();
        assert!(err.to_string().contains("backup disk is full"));
        assert!(path.exists());
        assert!(!dir.path().join("20260301T000000Z").exists());
    }

    #[test]
    fn aborted_worker_is_not_recorded_as_a_failed_app() {
        let dir = tempfile::tempdir().unwrap();
        let run = Run::start(dir.path(), "20260301T000000Z").unwrap();
        let path = run.partial.join("apps/beta.tar.zst");
        fs::write(&path, "partial").unwrap();
        let mut archive = Archive::new(
            Kind::App,
            "beta".to_owned(),
            Some("media".to_owned()),
            "snapshot",
        );
        let err = app_failed("beta", &path, &mut archive, Aborted.into()).unwrap_err();
        assert!(err.is::<Aborted>());
        assert!(!path.exists());
        assert_eq!(archive.status, Status::Complete);
        assert!(archive.error.is_none());
    }
}

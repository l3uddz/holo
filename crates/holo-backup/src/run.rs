use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use holo_config::{BackupLock, Config, Key};
use holo_log::{Total, detail, done, note, step};
use tracing::warn;

use crate::apps::{App, Plan};
use crate::config_archive;
use crate::helper::{self, Helper};
use crate::manifest::{self, Archive, Kind, Manifest, Run, Status};
use crate::overview::{is_partial, run_folders, size};
use crate::retention::{self, LocalPlan, LocalRun};
use crate::signals::{Cancelled, Interrupt};
use crate::snapshot::{Host, Snapshot};
use crate::stops::{self, Containers, Stopped};
use crate::verify;
use crate::{rclone, remote};

pub(crate) fn create(
    config: &Config,
    version: &str,
    addresses: &[String],
    exclude: &[String],
    live: bool,
    dry_run: bool,
) -> Result<ExitCode> {
    let _lock = BackupLock::take(config.path())?;
    let host = prepare(config, dry_run)?;
    let base = manifest::backup_dir(config)?;
    let plan = Plan::load(config, host.data(), addresses, exclude)?;
    if dry_run {
        return preview(config, version, &base, plan, &host, live);
    }
    let interrupt = Interrupt::new(config)?;
    let (manifest, failed) = write_run(config, version, &base, plan, &host, live, &interrupt)
        .or_else(|err| interrupt.finish("backup", Err(err)))?;
    let status = |retention_failed| ExitCode::from(u8::from(failed || retention_failed));
    if config.get(Key::BackupRemote).is_some() {
        let maintenance = remote::maintain(config, &base, &manifest.host, &interrupt);
        return interrupt.finish_upload(maintenance.map(status));
    }
    let retention = retain_local(config, &base, &manifest.host, &interrupt);
    interrupt.finish("backup", retention.map(status))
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

fn write_run(
    config: &Config,
    version: &str,
    base: &Path,
    plan: Plan,
    host: &Host,
    live: bool,
    interrupt: &Interrupt,
) -> Result<(Manifest, bool)> {
    let mut manifest = Manifest::new(config, version, manifest::now()?)?;
    let apps = plan.resolve(config, &mut manifest)?;
    let estimate = Estimate::read(base)?;
    check_free_space(config, base, estimate.run_size(&apps))?;
    interrupt.check()?;
    manifest::create_backup_dir(base)?;
    let run = Run::start(base, &manifest.time)?;
    step!("archiving the config and stacks");
    manifest
        .archives
        .push(config_archive::write(config, &run.partial)?);
    interrupt.check()?;
    let mut snapshot = take_snapshot(host, live, apps.is_empty(), &manifest.time);
    let backup = Backup {
        config,
        interrupt,
        host,
        run: &run,
        estimate: &estimate,
    };
    backup.write_apps(&apps, live, snapshot.as_ref(), &mut manifest)?;
    let delete_failed = snapshot.as_mut().is_some_and(|snapshot| {
        if let Err(err) = snapshot.clean() {
            warn!("{err:#}");
            true
        } else {
            false
        }
    });
    interrupt.check()?;
    let failed = delete_failed || !manifest.healthy();
    run.finish(&manifest)?;
    if failed {
        warn!("backup run {} finished with failures", manifest.time);
    } else {
        done!("backup run {}", manifest.time);
    }
    Ok((manifest, failed))
}

fn retain_local(config: &Config, base: &Path, host: &str, interrupt: &Interrupt) -> Result<bool> {
    let local = read_local_runs(base)?;
    let keep = keep_count(config, Key::BackupKeepLocal)?;
    let plan = retention::local_plan(&local, host, keep, None);
    delete_local_runs(base, &plan, interrupt)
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
) -> Result<bool> {
    for (name, host) in &plan.other_hosts {
        note!("keeping run {name}: it belongs to the host {host}");
    }
    let mut failed = false;
    for name in &plan.delete {
        interrupt.check()?;
        match fs::remove_dir_all(base.join(name)) {
            Ok(()) => note!("removed run {name}"),
            Err(err) => {
                warn!("cannot remove run {name}: {err}");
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
                    "live"
                } else {
                    mode_for(self.host, &app.source, snapshot.is_some())?
                };
                let source = snapshot.filter(|_| mode == "snapshot").map_or_else(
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
                    guard.start()?;
                    let archive = result?;
                    job.report(&archive);
                    archive
                }
                // The guard restarted what it stopped. If that failed, its
                // journal remains, and the run must end as it does above.
                Err(err) if stops::pending(self.config) => {
                    return Err(err)
                        .context("containers stopped for this app could not all be started again");
                }
                Err(err) if err.is::<Cancelled>() => return Err(err),
                Err(err) => {
                    let mut archive = job.record();
                    record_failure(&job.app.name, &mut archive, &err);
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
            // A worker cancelled by a full filesystem may finish before the
            // writer that reported it. Keep the original cause.
            let mut failure = None;
            let mut cancelled = None;
            for result in results {
                match result {
                    Ok(archive) => manifest.archives.push(archive),
                    Err(err) if storage_full(&err) => return Err(err),
                    Err(err) if err.is::<Cancelled>() => {
                        cancelled.get_or_insert(err);
                    }
                    Err(err) => {
                        failure.get_or_insert(err);
                    }
                }
            }
            if let Some(err) = failure.or(cancelled) {
                return Err(err);
            }
        }
        Ok(())
    }
}

struct Job<'a> {
    app: &'a App,
    mode: &'static str,
    source: PathBuf,
    total: Total,
}

impl Job<'_> {
    fn stops(&self) -> bool {
        self.mode == "stopped"
    }

    fn announce(&self) {
        step!("archiving {} ({})", self.app.name, self.mode);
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
        match helper.archive(app, &self.source, &path, workers, self.total) {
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
            self.mode,
        );
        archive.rules.clone_from(&self.app.rules.exclude);
        archive
    }
}

fn mode_for(host: &Host, path: &Path, snapshot: bool) -> Result<&'static str> {
    if snapshot {
        if !host.has_app_root(path)? {
            return Ok("snapshot");
        }
        note!(
            "{} has its own subvolume or mount; stopping the app",
            path.display()
        );
    }
    Ok("stopped")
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
    let apps = plan.resolve(config, &mut manifest)?;
    let estimate = Estimate::read(base)?;
    if preview_space(config, base, estimate.run_size(&apps))? {
        return Ok(preview_status(&manifest));
    }
    let snapshot = preview_mode(host, live);
    let jobs = apps
        .iter()
        .map(|app| {
            let mode = if live {
                "live"
            } else {
                mode_for(host, &app.source, snapshot)?
            };
            Ok::<_, anyhow::Error>((app, mode))
        })
        .collect::<Result<Vec<_>>>()?;
    let containers = jobs
        .iter()
        .any(|(_, mode)| *mode == "stopped")
        .then(|| Containers::read(config))
        .transpose()?;
    let mut warned = BTreeSet::new();
    for (app, mode) in jobs {
        note!("{} ({mode}): {}", app.name, app.source.display());
        for rule in &app.rules.exclude {
            detail!("exclude {} from {}", rule.pattern, rule.source);
        }
        if let Some(containers) = containers.as_ref().filter(|_| mode == "stopped") {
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
            healthy: true,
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
    config: Option<u64>,
    apps: BTreeMap<String, u64>,
}

impl Estimate {
    fn read(base: &Path) -> Result<Self> {
        for (_, dir) in run_folders(base)? {
            if is_partial(&dir) {
                continue;
            }
            if let Ok(manifest) = Manifest::read(&dir)
                && manifest.healthy()
            {
                return Ok(Self::from_manifest(manifest));
            }
        }
        Ok(Self::default())
    }

    fn from_manifest(manifest: Manifest) -> Self {
        let mut estimate = Self::default();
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
        let estimate = self.estimate.unwrap_or_default();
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
    let created = if base.exists() {
        ""
    } else {
        " (the run creates it)"
    };
    let estimated = estimate
        .or(config.get(Key::BackupMinFree).map(|_| 0))
        .map_or_else(String::new, |bytes| {
            format!(", estimated run size {}", size(bytes))
        });
    let remaining = config
        .get(Key::BackupMinFree)
        .map_or_else(String::new, |_| {
            format!(
                ", {} left after the run",
                size(space.after().unwrap_or_default())
            )
        });
    note!(
        "{} free at {}{created}{estimated}{remaining}",
        size(space.free),
        base.display()
    );
    match estimate {
        Some(estimate) if space.after().is_none() => {
            warn!(
                "the run would fail: {}",
                insufficient_space(space.free, estimate)
            );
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
    if err.is::<Cancelled>() {
        return Err(err);
    }
    record_failure(name, archive, &err);
    Ok(())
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
}

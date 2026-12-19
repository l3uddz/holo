//! Snapshot management, parallel/stopped archive workers, and manifest writing
//! for one backup run.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use holo_config::Config;
use holo_log::{Total, done, note, step};
use tracing::warn;

use super::estimate::{self, Estimate};
use super::retention_run::record_free_space;
use super::{check_free_space, report_kept};
use crate::apps::{App, Plan, Resolved};
use crate::config_archive;
use crate::helper::Helper;
use crate::manifest::{self, Archive, Kind, Manifest, Run, Status};
use crate::notify::Notification;
use crate::overview::size;
use crate::signals::{Aborted, Cancelled, Interrupt};
use crate::snapshot::{Host, Snapshot};
use crate::stops::{self, Containers, Stopped};

pub(super) struct ArchiveRun<'a> {
    pub(super) config: &'a Config,
    pub(super) base: &'a Path,
    pub(super) host: &'a Host,
    pub(super) live: bool,
    pub(super) interrupt: &'a Interrupt,
}

impl ArchiveRun<'_> {
    pub(super) fn write(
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
        let estimate = Estimate::read(self.base, self.config, &manifest.host)?;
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
            estimate::save_for_manifest(self.config, manifest);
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
pub(super) enum BackupMode {
    Snapshot,
    Stopped,
    Live,
}

impl BackupMode {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Stopped => "stopped",
            Self::Live => "live",
        }
    }

    const fn is_snapshot(self) -> bool {
        matches!(self, Self::Snapshot)
    }

    pub(super) const fn stops(self) -> bool {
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

pub(super) fn mode_for(host: &Host, path: &Path, snapshot: bool) -> Result<BackupMode> {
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
    use crate::helper;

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

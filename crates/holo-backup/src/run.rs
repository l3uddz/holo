use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use holo_config::{BackupLock, Config};
use holo_log::{done, note, step};
use tracing::warn;

use crate::apps::{App, Plan};
use crate::config_archive;
use crate::helper::{self, Helper};
use crate::manifest::{self, Archive, Kind, Manifest, Run, Status};
use crate::signals::Interrupt;
use crate::snapshot::{Host, Snapshot};
use crate::stops::{self, Containers, Stopped};

pub(crate) fn create(
    config: &Config,
    version: &str,
    addresses: &[String],
    exclude: &[String],
    live: bool,
) -> Result<ExitCode> {
    let base = manifest::backup_dir(config)?;
    let plan = Plan::load(config, addresses, exclude)?;
    let _lock = BackupLock::take(config.path())?;
    let interrupt = Interrupt::new(config)?;
    let result = execute(config, version, &base, plan, live, &interrupt);
    if interrupt.cancelled() {
        note!("backup interrupted");
        Ok(ExitCode::from(130))
    } else {
        result
    }
}

fn execute(
    config: &Config,
    version: &str,
    base: &Path,
    plan: Plan,
    live: bool,
    interrupt: &Interrupt,
) -> Result<ExitCode> {
    let mut manifest = Manifest::new(config, version, manifest::now()?);
    let host = Host::read(&plan.data)?;
    let apps = plan.resolve(config, &mut manifest)?;
    interrupt.check()?;
    stops::recover(config)?;
    helper::sweep(config)?;
    host.sweep()?;
    manifest::create_backup_dir(base)?;
    let run = Run::start(base, &manifest.time)?;
    step!("archiving the config and stacks");
    manifest
        .archives
        .push(config_archive::write(config, &run.partial)?);
    interrupt.check()?;
    let mut snapshot = take_snapshot(&host, live, apps.is_empty(), &manifest.time);
    let backup = Backup {
        config,
        interrupt,
        host: &host,
        run: &run,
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
    let failed = delete_failed
        || manifest
            .archives
            .iter()
            .any(|archive| archive.status == Status::Failed);
    run.finish(&manifest)?;
    done!("backup run {}", manifest.time);
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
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
        for (index, app) in apps.iter().enumerate() {
            self.interrupt.check()?;
            manifest
                .archives
                .push(self.write_app(&helper, app, index, live, snapshot)?);
        }
        Ok(())
    }

    fn write_app(
        &self,
        helper: &Helper<'_>,
        app: &App,
        index: usize,
        live: bool,
        snapshot: Option<&Snapshot>,
    ) -> Result<Archive> {
        let (mode, source) = self.source(app, live, snapshot)?;
        let mut stopped = if mode == "stopped" {
            let ids =
                Containers::read(self.config)?.for_app(&app.source, self.host.data(), false)?;
            Some(Stopped::stop(self.config, &app.name, ids)?)
        } else {
            None
        };
        let result = archive(
            helper,
            &self.run.partial,
            app,
            &source,
            index,
            mode,
            workers(1),
        );
        if let Some(guard) = &mut stopped {
            guard.start()?;
        }
        self.interrupt.check()?;
        result
    }

    fn source(
        &self,
        app: &App,
        live: bool,
        snapshot: Option<&Snapshot>,
    ) -> Result<(&'static str, std::path::PathBuf)> {
        if live {
            return Ok(("live", app.source.clone()));
        }
        if let Some(snapshot) = snapshot {
            if !self.host.has_app_root(&app.source)? {
                return Ok(("snapshot", snapshot.app_source(&app.name)));
            }
            note!(
                "{} has its own subvolume or mount; stopping the app",
                app.name
            );
        }
        Ok(("stopped", app.source.clone()))
    }
}

fn workers(helpers: usize) -> u32 {
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    u32::try_from((cpus / helpers).clamp(1, 64)).unwrap_or(64)
}

fn archive(
    helper: &Helper<'_>,
    dir: &Path,
    app: &App,
    source: &Path,
    index: usize,
    mode: &str,
    workers: u32,
) -> Result<Archive> {
    step!("archiving {} ({mode})", app.name);
    let path = dir.join("apps").join(format!("{}.tar.zst", app.name));
    let mut archive = Archive::new(Kind::App, app.name.clone(), Some(app.stack.clone()), mode);
    archive.rules.clone_from(&app.rules.exclude);
    match helper.archive(source, &path, workers, index, &app.rules.exclude) {
        Ok(result) => {
            archive.sha256 = Some(result.sha256);
            archive.size = result.stats.bytes;
            archive.bytes_read = result.stats.bytes_read;
            archive.files = result.stats.files;
            done!("archived {} ({} bytes)", app.name, archive.size);
        }
        Err(err) => app_failed(&app.name, &path, &mut archive, err)?,
    }
    Ok(archive)
}

fn app_failed(name: &str, path: &Path, archive: &mut Archive, err: anyhow::Error) -> Result<()> {
    if err.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|err| err.kind() == ErrorKind::StorageFull)
    }) {
        return Err(err).context("the backup disk is full");
    }
    if path.try_exists()? {
        fs::remove_file(path)?;
    }
    warn!("app {name} failed: {err:#}");
    archive.status = Status::Failed;
    archive.error = Some(format!("{err:#}"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let err = std::io::Error::from(ErrorKind::StorageFull);
        let err = app_failed(name, &path, &mut archive, err.into()).unwrap_err();
        assert!(err.to_string().contains("backup disk is full"));
        assert!(path.exists());
        assert!(!dir.path().join("20260301T000000Z").exists());
    }
}

//! Entry point, dry-run preview, size estimation, and free-space checks for
//! `holo backup create`.

mod archive_run;
mod estimate;
mod retention_run;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use holo_config::{BackupLock, Config, Key};
use holo_log::{detail, note};
use tracing::warn;

use self::archive_run::{ArchiveRun, BackupMode, mode_for};
use self::estimate::Estimate;
use self::retention_run::{maintain, preview_retention};
use crate::CreateArgs;
use crate::apps::Plan;
use crate::helper;
use crate::manifest::{self, Manifest, Status};
use crate::notify::Notification;
use crate::overview::size;
use crate::signals::Interrupt;
use crate::snapshot::Host;
use crate::stops::{self, Containers};
use crate::verify;

pub(crate) use self::estimate::{
    cache_path as estimate_cache_path, check_cache_path as check_estimate_cache_path,
    refresh_from_local as refresh_estimate_cache,
};
pub(crate) use self::retention_run::{delete_local_runs, keep_count, read_local_runs};

pub(crate) fn create(config: &Config, version: &str, args: &CreateArgs) -> Result<ExitCode> {
    let request = Create {
        config,
        version,
        args,
    };
    if args.dry_run {
        request.check_zero_local_config()?;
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
        let estimate = Estimate::read_local(&base, &host)?.unwrap_or_default();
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

    fn check_zero_local_config(&self) -> Result<()> {
        if keep_count(self.config, Key::BackupKeepLocal)? == 0 {
            ensure!(
                self.config.get(Key::BackupRemote).is_some(),
                "backup_keep_local is 0, which requires backup_remote to be set. Set backup_remote, or raise backup_keep_local to at least 1"
            );
            check_estimate_cache_path(self.config)?;
        }
        Ok(())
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
        interrupt.finish("backup", self.check_zero_local_config())?;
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
            Ok((manifest, failed)) => {
                maintain(self.config, &base, &manifest.host, interrupt, summary).map(
                    |maintenance_failed| ExitCode::from(u8::from(failed || maintenance_failed)),
                )
            }
            Err(err) => interrupt.finish("backup", Err(err)),
        }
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
    let estimate = Estimate::read(base, config, &manifest.host)?;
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

pub(super) fn check_free_space(config: &Config, base: &Path, estimate: Option<u64>) -> Result<()> {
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

pub(super) fn report_kept(names: &[String]) {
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

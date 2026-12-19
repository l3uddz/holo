//! Post-backup retention, local run deletion, and remote maintenance handoff.

use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context as _, Result};
use holo_config::{Config, Key};
use holo_log::note;
use tracing::warn;

use crate::manifest::{self, Manifest};
use crate::notify::Summary;
use crate::overview::run_folders;
use crate::retention::{self, LocalPlan, LocalRun};
use crate::signals::Interrupt;
use crate::verify;
use crate::{rclone, remote};

pub(super) fn maintain(
    config: &Config,
    base: &Path,
    host: &str,
    interrupt: &Interrupt,
    mut summary: Option<&mut Summary>,
) -> Result<bool> {
    if config.get(Key::BackupRemote).is_some() {
        let maintenance = remote::maintain(config, base, host, interrupt, summary.as_deref_mut());
        record_free_space(base, summary);
        return interrupt.finish_upload(maintenance);
    }
    let retention = retain_local(config, base, host, interrupt, summary.as_deref_mut());
    record_free_space(base, summary);
    interrupt.finish("backup", retention)
}

pub(super) fn record_free_space(base: &Path, summary: Option<&mut Summary>) {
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
                    summary.record_local_removal(name);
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

pub(super) fn preview_retention(config: &Config, base: &Path, manifest: &Manifest) -> Result<()> {
    let keep = keep_count(config, Key::BackupKeepLocal)?;
    let remote = config.get(Key::BackupRemote);
    let removal_condition = preview_removal_condition(remote, &manifest.host, keep)?;
    let mut local = read_local_runs(base)?;
    if !local.iter().any(|run| run.name == manifest.time) {
        local.push(LocalRun {
            name: manifest.time.clone(),
            host: Some(manifest.host.clone()),
            healthy: manifest.healthy(),
        });
    }
    let plan = if keep == 0 && remote.is_some() {
        retention::preview_zero_plan(&local, &manifest.host, &manifest.time, manifest.healthy())
    } else {
        retention::local_plan(&local, &manifest.host, keep, None)
    };
    for (name, host) in &plan.other_hosts {
        note!("keeping run {name}: it belongs to the host {host}");
    }
    for name in plan.delete {
        note!("would remove run {name}{removal_condition}");
    }
    Ok(())
}

fn preview_removal_condition(
    remote: Option<&str>,
    host: &str,
    keep: usize,
) -> Result<&'static str> {
    let Some(remote) = remote else {
        return Ok("");
    };
    let path = rclone::host_path(remote, host)?;
    note!("would upload the run to {path}");
    if keep == 0 {
        Ok(" locally after the remote listing and verified upload succeed")
    } else {
        Ok(" locally if the remote listing and uploads succeed")
    }
}

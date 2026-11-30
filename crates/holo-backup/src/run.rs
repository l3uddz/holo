use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use holo_config::{BackupLock, Config};
use holo_log::{done, step};
use tracing::warn;

use crate::apps::{self, App};
use crate::config_archive;
use crate::helper::Helper;
use crate::manifest::{self, Archive, Kind, Manifest, Run, Status};

pub(crate) fn create(config: &Config, version: &str) -> Result<ExitCode> {
    let base = manifest::backup_dir(config)?;
    let _lock = BackupLock::take(config.path())?;
    let apps = apps::collect(config)?;
    manifest::create_backup_dir(&base)?;
    let (run, time) = Run::start(&base)?;
    let mut manifest = Manifest::new(config, version, time);
    step!("archiving the config and stacks");
    manifest
        .archives
        .push(config_archive::write(config, &run.partial)?);
    if !apps.is_empty() {
        let helper = Helper::prepare(config)?;
        for (index, app) in apps.iter().enumerate() {
            manifest
                .archives
                .push(archive(&helper, &run.partial, app, index)?);
        }
    }
    let failed = manifest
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

fn archive(helper: &Helper<'_>, dir: &Path, app: &App, index: usize) -> Result<Archive> {
    step!("archiving {} (live)", app.name);
    let path = dir.join("apps").join(format!("{}.tar.zst", app.name));
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .min(64);
    let mut archive = Archive::new(Kind::App, app.name.clone(), Some(app.stack.clone()), "live");
    match helper.archive(&app.source, &path, u32::try_from(workers)?, index) {
        Ok(result) => {
            archive.sha256 = Some(result.sha256);
            archive.size = result.stats.bytes;
            archive.bytes_read = result.stats.bytes_read;
            archive.files = result.stats.files;
            done!("archived {} ({} bytes)", app.name, archive.size);
        }
        Err(err) => {
            if err.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|err| err.kind() == ErrorKind::StorageFull)
            }) {
                return Err(err).context("the backup disk is full");
            }
            if path.try_exists()? {
                fs::remove_file(&path)?;
            }
            warn!("app {} failed: {err:#}", app.name);
            archive.status = Status::Failed;
            archive.error = Some(format!("{err:#}"));
        }
    }
    Ok(archive)
}

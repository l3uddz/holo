//! Opt-in btrfs `nodatacow` migration orchestration (`holo system btrfs nocow`).
//!
//! Coordinates `BackupLock`, `StackLock`, stop-journal recovery, Compose
//! resolution, read-only helper pre-flight scanning, per-filesystem free-space
//! verification, container stop/start, reflink-free copy/verify/swap, and
//! private `0700` old-copy retention or cleanup.

mod migrate;
mod scan;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{BackupLock, Config};
use holo_docker_core::address::{self, Address, Found};
use holo_docker_core::compose;
use holo_docker_core::lock::StackLock;
use holo_docker_core::nocow::{self, Target};
use holo_log::{detail, done, note, step};
use holo_sys::fs::{existing_prefix_or_dangling, hidden_sibling};
use serde_json::{Map, Value};
use tracing::warn;

use crate::apps::protect_stacks;
use crate::helper::Helper;
use crate::manifest;
use crate::overview::size;
use crate::restore::{active_config_paths, protect_config};
use crate::signals::{Cancelled, Interrupt};
use crate::snapshot::Host;
use crate::stops::{self, Containers, Stopped};

pub(crate) use self::migrate::{CopyStats, SwapResult, copy_target, swap_target};
pub(crate) use self::scan::{Boundary, ScanReport, ScanStatus, scan_target};

/// Options for `holo system btrfs nocow`.
#[derive(Debug, Clone)]
pub struct NocowRequest {
    /// Registered service address (`name` or `stack/name`).
    pub service: String,
    /// Preview targets, sizes, free space, and containers without stopping
    /// containers or changing files.
    pub dry_run: bool,
    /// Keep the old Copy-on-Write copies after containers restart cleanly.
    pub keep_old: bool,
}

struct PlannedTarget {
    target: Target,
    scan: ScanReport,
}

struct FsSummary {
    label: String,
    required: u64,
    available: u64,
    targets: usize,
}

struct Migrated {
    host_path: PathBuf,
    swap: SwapResult,
    stats: CopyStats,
}

struct RetainedCopy {
    path: PathBuf,
    inside_app: bool,
}

struct FailedStep {
    target: Option<PathBuf>,
    error: anyhow::Error,
}

struct LiveMigration<'a> {
    config: &'a Config,
    found: &'a Found,
    helper: &'a Helper<'a>,
    canon_data: &'a Path,
    keep_old: bool,
    interrupt: &'a Interrupt,
}

/// Inspects or migrates one registered service's `holo.btrfs.nocow`
/// directories under `data_dir` to btrfs `nodatacow` (`+C`).
///
/// # Errors
///
/// Returns an error if the service cannot be resolved, pre-flight safety
/// checks fail, copying or swapping fails, or stopped containers fail to
/// restart.
pub fn run_nocow(config: &Config, request: &NocowRequest) -> Result<ExitCode> {
    let addr = Address::parse(&request.service)?;
    let found = address::find(config, &addr)?;
    ensure!(
        found.service.is_enabled(),
        "service `{}` is disabled; enable it before checking or migrating",
        found.id()
    );
    let _backup_lock = BackupLock::take(config.path())?;
    let _stack_lock = StackLock::take(config, &found.stack_name)?;

    let interrupt = Interrupt::new(config)?;
    if !request.dry_run {
        interrupt.finish("nocow migration", prepare_live(config))?;
    }
    interrupt.finish(
        "nocow migration",
        run_plan(config, &found, request, &interrupt),
    )
}

fn prepare_live(config: &Config) -> Result<()> {
    stops::recover(config)?;
    crate::helper::sweep(config)
}

fn run_plan(
    config: &Config,
    found: &Found,
    request: &NocowRequest,
    interrupt: &Interrupt,
) -> Result<ExitCode> {
    let canon_data = manifest::existing_prefix(&config.data_dir())?;
    let targets = resolve_service_targets(config, found, &canon_data)?;
    if targets.is_empty() {
        note!(
            "service {} declares no btrfs nodatacow directories under {}",
            found.id(),
            canon_data.display()
        );
        return Ok(ExitCode::SUCCESS);
    }
    ensure!(
        canon_data.is_dir(),
        "data_dir {} does not exist; deploy the service first",
        canon_data.display()
    );
    let host = Host::read(&canon_data)?;
    check_overlaps(config, &host, found.service.name(), &targets)?;

    let helper = Helper::prepare(config, interrupt)?;
    let planned = scan_and_filter(&helper, &canon_data, targets)?;
    if planned.is_empty() {
        done!("nothing to migrate for {}", found.id());
        return Ok(ExitCode::SUCCESS);
    }
    let fs_summaries = check_free_space(&host, &planned)?;
    let target_paths: Vec<PathBuf> = planned
        .iter()
        .map(|item| item.target.host_path.clone())
        .collect();
    let containers = Containers::read(config)?.for_nocow(&target_paths, &canon_data)?;

    if request.dry_run {
        print_dry_run(
            found,
            &planned,
            &fs_summaries,
            &containers,
            request.keep_old,
        );
        return Ok(ExitCode::SUCCESS);
    }
    let migration = LiveMigration {
        config,
        found,
        helper: &helper,
        canon_data: &canon_data,
        keep_old: request.keep_old,
        interrupt,
    };
    migration.execute(&planned, containers)
}

fn resolve_service_targets(
    config: &Config,
    found: &Found,
    canon_data: &Path,
) -> Result<Vec<Target>> {
    let resolved = compose::resolved_for_backup(&found.stack_name, &found.stack, config, true)?;
    let all_dirs: BTreeSet<String> = found
        .stack
        .services_checked()?
        .into_iter()
        .map(|svc| svc.name().to_owned())
        .collect();
    let filtered =
        filter_compose_for_service(&resolved, found.service.name(), &all_dirs, canon_data);
    let res = nocow::resolve_compose(&filtered, canon_data)?;
    for skipped in &res.skipped {
        warn!(
            "{}",
            config.mask_stored_values(&skipped.warning(canon_data))
        );
    }
    Ok(res.targets)
}

fn filter_compose_for_service(
    resolved: &Value,
    target_dir: &str,
    all_dirs: &BTreeSet<String>,
    canon_data: &Path,
) -> Value {
    let target_root = canon_data.join(target_dir);
    let mut kept = Map::new();
    for (name, svc) in resolved
        .get("services")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let belongs = match nocow::owning_folder_by_name(name, all_dirs) {
            Some(owner) => owner == target_dir,
            None => binds_under_service_data(svc, &target_root),
        };
        if belongs {
            kept.insert(name.clone(), svc.clone());
        }
    }
    Value::Object(Map::from_iter([(
        "services".to_owned(),
        Value::Object(kept),
    )]))
}

fn binds_under_service_data(service: &Value, target_root: &Path) -> bool {
    nocow::mounts_from_resolved(service)
        .into_iter()
        .any(|mount| match mount.kind {
            nocow::MountKind::Bind {
                source,
                read_only: false,
            } => existing_prefix_or_dangling(&source)
                .is_ok_and(|canon| canon.starts_with(target_root)),
            _ => false,
        })
}

fn check_overlaps(
    config: &Config,
    host: &Host,
    service_name: &str,
    targets: &[Target],
) -> Result<()> {
    let config_paths = active_config_paths(config)?;
    let backup_dir = manifest::backup_dir(config)
        .ok()
        .and_then(|path| existing_prefix_or_dangling(&path).ok());
    for target in targets {
        let path = &target.host_path;
        protect_config(&config_paths, service_name, path)?;
        protect_stacks(config.stacks(), service_name, path)?;
        if let Some(backup) = &backup_dir {
            ensure!(
                !backup.starts_with(path) && !path.starts_with(backup),
                "migrating {} overlaps backup_dir {}; keep backups outside nodatacow targets",
                path.display(),
                backup.display()
            );
        }
        ensure!(
            !host.is_mount_point(path),
            "{} is a mount point; refusing to migrate",
            path.display()
        );
        ensure!(
            !host.has_mount_below(path),
            "{} contains a mount point; refusing to migrate",
            path.display()
        );
    }
    Ok(())
}

fn scan_and_filter(
    helper: &Helper<'_>,
    canon_data: &Path,
    targets: Vec<Target>,
) -> Result<Vec<PlannedTarget>> {
    let mut planned = Vec::new();
    for target in targets {
        let scan = helper.nocow_scan(canon_data, &target.bind_source, &target.host_path)?;
        if check_scan_result(&target.host_path, &scan)? {
            planned.push(PlannedTarget { target, scan });
        }
    }
    Ok(planned)
}

/// Validates a target's scan report and returns `Ok(true)` if the target needs
/// migration or `Ok(false)` if it should be skipped cleanly.
fn check_scan_result(path: &Path, scan: &ScanReport) -> Result<bool> {
    if matches!(scan.status, ScanStatus::Ok | ScanStatus::Missing) && !scan.on_btrfs {
        note!("{} is not on btrfs; skipping", path.display());
        return Ok(false);
    }
    match scan.status {
        ScanStatus::Missing => {
            bail!(
                "{} does not exist; deploy the service first",
                path.display()
            )
        }
        ScanStatus::Symlink => bail!(
            "{} traverses or is a symbolic link; refusing to migrate",
            path.display()
        ),
        ScanStatus::NotDir => bail!("{} is not a directory", path.display()),
        ScanStatus::Unreadable => bail!("cannot inspect {}", path.display()),
        ScanStatus::Ok => {}
    }
    ensure!(
        scan.boundary != Boundary::TargetRoot,
        "{} is a mount point or btrfs subvolume root; refusing to migrate",
        path.display()
    );
    ensure!(
        scan.boundary != Boundary::Nested,
        "{} contains a nested mount point or btrfs subvolume; refusing to migrate",
        path.display()
    );
    ensure!(
        scan.leftover_stages.is_empty(),
        "leftover staging folder {} exists next to {}; it may hold an unfinished copy or \
         previous live data from an interrupted migration — inspect and remove it before retrying",
        scan.leftover_stages[0],
        path.display()
    );
    ensure!(
        scan.immutable_or_append == 0,
        "{} contains {} immutable or append-only entries (+i/+a); remove those flags before migrating",
        path.display(),
        scan.immutable_or_append
    );
    if scan.is_already_nocow() {
        note!("{} is already nodatacow; skipping", path.display());
        return Ok(false);
    }
    ensure!(
        scan.special_files == 0,
        "{} contains {} unsupported special file(s) (socket, FIFO, or device); \
         remove or stop them before migrating",
        path.display(),
        scan.special_files
    );
    Ok(true)
}

fn check_free_space(host: &Host, planned: &[PlannedTarget]) -> Result<Vec<FsSummary>> {
    let mut by_fs: BTreeMap<String, FsSummary> = BTreeMap::new();
    for item in planned {
        let label = holo_sys::mountinfo::containing(host.mounts(), &item.target.host_path)
            .map_or_else(
                || format!("dev:{}", item.scan.dev),
                |mount| mount.source.display().to_string(),
            );
        let avail = item.scan.free_bytes.unwrap_or(0);
        let entry = by_fs.entry(label.clone()).or_insert(FsSummary {
            label,
            required: 0,
            available: avail,
            targets: 0,
        });
        entry.required = entry.required.saturating_add(item.scan.total_bytes);
        entry.available = entry.available.min(avail);
        entry.targets += 1;
    }
    let summaries: Vec<FsSummary> = by_fs.into_values().collect();
    for fs in &summaries {
        ensure!(
            fs.available >= fs.required,
            "not enough free space on {}: need {} uncompressed across {} target(s), {} free",
            fs.label,
            size(fs.required),
            fs.targets,
            size(fs.available)
        );
    }
    Ok(summaries)
}

fn print_dry_run(
    found: &Found,
    planned: &[PlannedTarget],
    fs_summaries: &[FsSummary],
    containers: &[stops::Target],
    keep_old: bool,
) {
    note!(
        "dry run for {} (no containers stopped, no files changed)",
        found.id()
    );
    for item in planned {
        detail!(
            "migrate {}: {} non-+C file(s), {} uncompressed total",
            item.target.host_path.display(),
            item.scan.cow_files,
            size(item.scan.total_bytes)
        );
    }
    print_dry_run_details(found.service.name(), fs_summaries, containers, keep_old);
}

fn print_dry_run_details(
    service_name: &str,
    fs_summaries: &[FsSummary],
    containers: &[stops::Target],
    keep_old: bool,
) {
    for fs in fs_summaries {
        detail!(
            "free space on {}: {} available, {} required",
            fs.label,
            size(fs.available),
            size(fs.required)
        );
    }
    for container in containers.iter().rev() {
        detail!("would stop and restart container {}", container.name);
    }
    if keep_old {
        detail!("would retain old copies under <data_dir>/.{service_name}.nocow-old-<time>/");
    }
}

impl LiveMigration<'_> {
    fn execute(
        &self,
        planned: &[PlannedTarget],
        containers: Vec<stops::Target>,
    ) -> Result<ExitCode> {
        let time = manifest::now()?;
        let old_root = self
            .canon_data
            .join(format!(".{}.nocow-old-{time}", self.found.service.name()));
        let mut stopped = Stopped::stop(self.config, &self.found.id(), containers, self.interrupt)?;

        let (succeeded, failed) = self.migrate_all(planned, &old_root, &time);
        let start_result = stopped.start();
        self.finish(&old_root, &succeeded, failed, start_result)
    }

    fn migrate_all(
        &self,
        planned: &[PlannedTarget],
        old_root: &Path,
        time: &str,
    ) -> (Vec<Migrated>, Option<FailedStep>) {
        let mut succeeded = Vec::new();
        for (idx, item) in planned.iter().enumerate() {
            if let Err(error) = self.interrupt.check() {
                return (
                    succeeded,
                    Some(FailedStep {
                        target: None,
                        error,
                    }),
                );
            }
            match self.migrate_one(item, idx, old_root, time) {
                Ok(migrated) => succeeded.push(migrated),
                Err(error) => {
                    return (
                        succeeded,
                        Some(FailedStep {
                            target: Some(item.target.host_path.clone()),
                            error,
                        }),
                    );
                }
            }
        }
        if let Err(error) = self.interrupt.check() {
            return (
                succeeded,
                Some(FailedStep {
                    target: None,
                    error,
                }),
            );
        }
        (succeeded, None)
    }

    fn migrate_one(
        &self,
        item: &PlannedTarget,
        idx: usize,
        old_root: &Path,
        time: &str,
    ) -> Result<Migrated> {
        let live = &item.target.host_path;
        let base = live
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("target");
        let stage = hidden_sibling(live, &format!(".nocow-stage-{time}"))?;
        let old_slot = old_root.join(format!("{idx}-{base}"));

        step!("migrating {} to nodatacow", live.display());
        let stats = match self.helper.nocow_copy(
            self.canon_data,
            &item.target.bind_source,
            live,
            &stage,
            item.scan.total_bytes,
        ) {
            Ok(stats) => stats,
            Err(err) => {
                cleanup_pre_swap_stage(self.helper, self.canon_data, &stage);
                return Err(err).with_context(|| format!("copy {}", live.display()));
            }
        };
        let swap = self
            .helper
            .nocow_swap(
                self.canon_data,
                &item.target.bind_source,
                live,
                &stage,
                &old_slot,
                time,
            )
            .with_context(|| format!("swap {}", live.display()))?;
        done!(
            "migrated {} ({} file(s), {})",
            live.display(),
            stats.files,
            size(stats.unique_bytes)
        );
        Ok(Migrated {
            host_path: live.clone(),
            swap,
            stats,
        })
    }

    fn finish(
        &self,
        old_root: &Path,
        succeeded: &[Migrated],
        failed: Option<FailedStep>,
        start_result: Result<()>,
    ) -> Result<ExitCode> {
        let retained = collect_old_paths(old_root, succeeded);
        if failed.is_none() && start_result.is_ok() {
            if self.keep_old {
                report_retained(&retained);
            } else {
                for copy in &retained {
                    self.helper.remove(self.canon_data, &copy.path)?;
                }
            }
            done!("migrated {} to btrfs nodatacow", self.found.id());
            return Ok(ExitCode::SUCCESS);
        }
        report_partial_outcome(succeeded, failed.as_ref(), &retained);
        match (failed, start_result) {
            (Some(step), Ok(())) => Err(step.error),
            (None, Err(start_err)) => Err(start_err),
            (Some(step), Err(start_err)) => {
                if !step.error.is::<Cancelled>() {
                    if let Some(path) = step.target {
                        warn!("migration of {} failed: {:#}", path.display(), step.error);
                    } else {
                        warn!("migration failed: {:#}", step.error);
                    }
                }
                Err(start_err)
            }
            (None, Ok(())) => Ok(ExitCode::SUCCESS),
        }
    }
}

fn cleanup_pre_swap_stage(helper: &Helper<'_>, canon_data: &Path, stage: &Path) {
    // Always invoke the privileged helper (do not gate on unprivileged `lstat`,
    // which returns EACCES when the target sits inside a foreign-owned 0700
    // parent directory). `extract::remove` is a no-op if `stage` does not exist.
    if let Err(cleanup) = helper.remove_cleanup(canon_data, stage) {
        warn!(
            "staging copy stays in {}; remove it ({cleanup:#})",
            stage.display()
        );
    }
}

fn collect_old_paths(old_root: &Path, succeeded: &[Migrated]) -> Vec<RetainedCopy> {
    let mut paths = Vec::new();
    if old_root.is_dir() {
        paths.push(RetainedCopy {
            path: old_root.to_path_buf(),
            inside_app: false,
        });
    }
    for item in succeeded.iter().filter(|m| m.swap.exdev_fallback) {
        paths.push(RetainedCopy {
            path: item.swap.old_path.clone(),
            inside_app: true,
        });
    }
    paths
}

fn report_retained(retained: &[RetainedCopy]) {
    for copy in retained {
        if copy.inside_app {
            warn!(
                "old Copy-on-Write copy kept in {} (inside the app tree due to cross-filesystem rename; remove with sudo when no longer needed)",
                copy.path.display()
            );
        } else {
            note!(
                "old Copy-on-Write copy kept in {} (remove with sudo when no longer needed)",
                copy.path.display()
            );
        }
    }
}

fn report_partial_outcome(
    succeeded: &[Migrated],
    failed: Option<&FailedStep>,
    retained: &[RetainedCopy],
) {
    for item in succeeded {
        note!(
            "already swapped and kept live: {} ({} file(s), {})",
            item.host_path.display(),
            item.stats.files,
            size(item.stats.unique_bytes)
        );
    }
    if let Some(path) = failed.and_then(|step| step.target.as_ref()) {
        warn!("failed target: {}", path.display());
    }
    for copy in retained {
        note!("old Copy-on-Write copy retained at {}", copy.path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn filter_compose_matches_helpers_and_unclaimed_services_under_service_data() {
        let tmp = tempfile::TempDir::new().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let all = BTreeSet::from(["app".to_owned(), "app-worker".to_owned(), "plex".to_owned()]);
        let resolved = json!({
            "services": {
                "app": {},
                "app-db": {},
                "app-worker": {},
                "app-worker-sidecar": {},
                "postgres": {
                    "volumes": [{"type": "bind", "source": data.join("app/pg"), "target": "/pg"}]
                },
                "other-db": {
                    "volumes": [{"type": "bind", "source": data.join("other/pg"), "target": "/pg"}]
                }
            }
        });
        let kept = filter_compose_for_service(&resolved, "app", &all, &data);
        let names: BTreeSet<&str> = kept["services"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(names, BTreeSet::from(["app", "app-db", "postgres"]));
    }

    #[test]
    fn collect_old_paths_includes_old_root_whenever_present_and_exdev_wrappers() {
        let tmp = tempfile::TempDir::new().unwrap();
        let old_root = tmp.path().join(".plex.nocow-old-1");
        fs::create_dir(&old_root).unwrap();
        let wrapper = tmp.path().join(".db.nocow-old-1");
        let succeeded = vec![Migrated {
            host_path: tmp.path().join("db"),
            swap: SwapResult {
                old_path: wrapper.clone(),
                exdev_fallback: true,
            },
            stats: CopyStats {
                files: 1,
                unique_bytes: 4,
            },
        }];
        let retained = collect_old_paths(&old_root, &succeeded);
        assert_eq!(retained.len(), 2);
        assert_eq!(retained[0].path, old_root);
        assert!(!retained[0].inside_app);
        assert_eq!(retained[1].path, wrapper);
        assert!(retained[1].inside_app);
    }
}

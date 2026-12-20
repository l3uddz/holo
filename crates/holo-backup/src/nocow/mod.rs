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
use std::time::Duration;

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

pub(crate) use self::migrate::{CopyStats, SwapError, SwapResult, copy_target, swap_target};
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
    // Kill any surviving helper from a prior crash before restarting stopped
    // containers from the stop journal so a stale swap helper cannot exchange
    // a target directory while a restarted container is already writing to it.
    crate::helper::sweep(config)?;
    stops::recover(config)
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
        mask_path(config, &canon_data)
    );
    let host = Host::read(&canon_data)?;
    let helper = Helper::prepare(config, interrupt)?;
    let planned = scan_and_filter(config, &host, &helper, &canon_data, targets)?;
    if planned.is_empty() {
        done!("nothing to migrate for {}", found.id());
        return Ok(ExitCode::SUCCESS);
    }
    check_overlaps(config, found.service.name(), &planned)?;
    let fs_summaries = check_free_space(&host, &planned)?;
    let target_paths: Vec<PathBuf> = planned
        .iter()
        .map(|item| item.target.host_path.clone())
        .collect();
    let containers = Containers::read(config)?.for_nocow(&target_paths, &canon_data)?;

    if request.dry_run {
        print_dry_run(
            config,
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

fn mask_path(config: &Config, path: &Path) -> String {
    config.mask_stored_values(&path.display().to_string())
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
    let target_dir = found.service.name();
    let (named, unclaimed) =
        partition_compose_for_service(&resolved, target_dir, &all_dirs, canon_data);

    let named_res = nocow::resolve_compose(&named, canon_data)?;
    let unclaimed_res = nocow::resolve_compose(&unclaimed, canon_data)?;
    for skipped in named_res.skipped.iter().chain(&unclaimed_res.skipped) {
        warn!(
            "{}",
            config.mask_stored_values(&skipped.warning(canon_data))
        );
    }
    let mut targets = named_res.targets;
    targets.extend(unclaimed_res.targets.into_iter().filter(|target| {
        nocow::target_service_folder(target, canon_data, &all_dirs) == Some(target_dir)
    }));
    Ok(nocow::prune_targets(targets))
}

fn partition_compose_for_service(
    resolved: &Value,
    target_dir: &str,
    all_dirs: &BTreeSet<String>,
    canon_data: &Path,
) -> (Value, Value) {
    let target_root = canon_data.join(target_dir);
    let mut named = Map::new();
    let mut unclaimed = Map::new();
    for (name, svc) in resolved
        .get("services")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        match nocow::owning_folder_by_name(name, all_dirs) {
            Some(owner) if owner == target_dir => {
                named.insert(name.clone(), svc.clone());
            }
            None if binds_under_service_data(svc, &target_root) => {
                unclaimed.insert(name.clone(), svc.clone());
            }
            Some(_) | None => {}
        }
    }
    let wrap = |map| {
        Value::Object(Map::from_iter([(
            "services".to_owned(),
            Value::Object(map),
        )]))
    };
    (wrap(named), wrap(unclaimed))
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

fn check_overlaps(config: &Config, service_name: &str, planned: &[PlannedTarget]) -> Result<()> {
    let config_paths = active_config_paths(config)?;
    let backup_dir = match config.backup_dir() {
        Some(raw) => Some(existing_prefix_or_dangling(&raw).with_context(|| {
            format!("resolve configured backup_dir {}", mask_path(config, &raw))
        })?),
        None => None,
    };
    for item in planned {
        let path = &item.target.host_path;
        let shown = mask_path(config, path);
        protect_config(&config_paths, service_name, path)?;
        protect_stacks(config.stacks(), service_name, path)?;
        if let Some(backup) = &backup_dir {
            ensure!(
                !backup.starts_with(path) && !path.starts_with(backup),
                "migrating {shown} overlaps backup_dir {}; keep backups outside nodatacow targets",
                mask_path(config, backup)
            );
        }
    }
    Ok(())
}

fn scan_and_filter(
    config: &Config,
    host: &Host,
    helper: &Helper<'_>,
    canon_data: &Path,
    targets: Vec<Target>,
) -> Result<Vec<PlannedTarget>> {
    let mut planned = Vec::new();
    for target in targets {
        let scan = helper
            .nocow_scan(canon_data, &target.bind_source, &target.host_path)
            .map_err(|err| anyhow::anyhow!("{}", config.mask_stored_values(&format!("{err:#}"))))?;
        if check_scan_result(config, host, &target.host_path, &scan)? {
            planned.push(PlannedTarget { target, scan });
        }
    }
    Ok(planned)
}

/// Validates a target's scan report and returns `Ok(true)` if the target needs
/// migration or `Ok(false)` if it should be skipped cleanly.
fn check_scan_result(config: &Config, host: &Host, path: &Path, scan: &ScanReport) -> Result<bool> {
    let shown = mask_path(config, path);
    if matches!(scan.status, ScanStatus::Ok | ScanStatus::Missing) && !scan.on_btrfs {
        note!("{shown} is not on btrfs; skipping");
        return Ok(false);
    }
    match scan.status {
        ScanStatus::Missing => bail!("{shown} does not exist; deploy the service first"),
        ScanStatus::Symlink => {
            bail!("{shown} traverses or is a symbolic link; refusing to migrate")
        }
        ScanStatus::NotDir => bail!("{shown} is not a directory"),
        ScanStatus::Unreadable => bail!("cannot inspect {shown}"),
        ScanStatus::Ok => {}
    }
    ensure!(
        scan.boundary != Boundary::TargetRoot && !host.is_mount_point(path),
        "{shown} is a mount point or btrfs subvolume root; refusing to migrate"
    );
    ensure!(
        scan.boundary != Boundary::Nested && !host.has_mount_below(path),
        "{shown} contains a nested mount point or btrfs subvolume; refusing to migrate"
    );
    ensure!(
        scan.leftover_stages.is_empty(),
        "leftover staging folder {} exists next to {shown}; it may hold an unfinished copy or \
         previous live data from an interrupted migration — inspect and remove it before retrying",
        config.mask_stored_values(&scan.leftover_stages[0])
    );
    ensure!(
        scan.immutable_or_append == 0,
        "{shown} contains {} immutable or append-only entries (+i/+a); remove those flags before migrating",
        scan.immutable_or_append
    );
    if scan.is_already_nocow() {
        note!("{shown} is already nodatacow; skipping");
        return Ok(false);
    }
    ensure!(
        scan.special_files == 0,
        "{shown} contains {} unsupported special file(s) (socket, FIFO, or device); \
         remove or stop them before migrating",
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
    config: &Config,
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
            mask_path(config, &item.target.host_path),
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
        let (run_id, old_root) = unique_run_id(self.canon_data, self.found.service.name())?;
        let mut stopped = Stopped::stop(self.config, &self.found.id(), containers, self.interrupt)?;

        let (succeeded, failed) = self.migrate_all(planned, &old_root, &run_id);
        let start_result = stopped.start_strict();
        self.finish(&old_root, &succeeded, failed, start_result)
    }

    fn migrate_all(
        &self,
        planned: &[PlannedTarget],
        old_root: &Path,
        run_id: &str,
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
            match self.migrate_one(item, idx, old_root, run_id) {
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
        run_id: &str,
    ) -> Result<Migrated> {
        let live = &item.target.host_path;
        let shown_live = mask_path(self.config, live);
        let base = live
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("target");
        let stage = hidden_sibling(live, &format!(".nocow-stage-{run_id}"))?;
        let old_slot = old_root.join(format!("{idx}-{base}"));

        step!("migrating {shown_live} to nodatacow");
        let stats = self.copy_stage(item, live, &stage, &shown_live)?;
        self.recheck_writers(live, &stage)?;
        let swap = self.swap_stage(
            item,
            live,
            &stage,
            &old_slot,
            run_id,
            &stats.fingerprint,
            &shown_live,
        )?;
        done!(
            "migrated {shown_live} ({} file(s), {})",
            stats.files,
            size(stats.unique_bytes)
        );
        Ok(Migrated {
            host_path: live.clone(),
            swap,
            stats,
        })
    }

    fn copy_stage(
        &self,
        item: &PlannedTarget,
        live: &Path,
        stage: &Path,
        shown_live: &str,
    ) -> Result<CopyStats> {
        match self.helper.nocow_copy(
            self.canon_data,
            &item.target.bind_source,
            live,
            stage,
            item.scan.total_bytes,
        ) {
            Ok(stats) => Ok(stats),
            Err(copy_err) => {
                if copy_err.may_clean_stage {
                    cleanup_pre_swap_stage(self.config, self.helper, self.canon_data, stage);
                }
                Err(mask_error(self.config, copy_err.error))
                    .with_context(|| format!("copy {shown_live}"))
            }
        }
    }

    fn recheck_writers(&self, live: &Path, stage: &Path) -> Result<()> {
        let live_targets = [live.to_path_buf()];
        let active =
            match Containers::read_cancellable(self.config, self.interrupt, recheck_timeout())
                .and_then(|all| all.for_nocow(&live_targets, self.canon_data))
            {
                Ok(active) => active,
                Err(err) => {
                    cleanup_pre_swap_stage(self.config, self.helper, self.canon_data, stage);
                    return Err(mask_error(self.config, err));
                }
            };
        if !active.is_empty() {
            cleanup_pre_swap_stage(self.config, self.helper, self.canon_data, stage);
            let names: Vec<&str> = active.iter().map(|c| c.name.as_str()).collect();
            bail!(
                "container(s) {} started accessing {} before swap; aborting migration",
                names.join(", "),
                mask_path(self.config, live)
            );
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn swap_stage(
        &self,
        item: &PlannedTarget,
        live: &Path,
        stage: &Path,
        old_slot: &Path,
        run_id: &str,
        fingerprint: &str,
        shown_live: &str,
    ) -> Result<SwapResult> {
        match self.helper.nocow_swap(
            self.canon_data,
            &item.target.bind_source,
            live,
            stage,
            old_slot,
            run_id,
            fingerprint,
        ) {
            Ok(swap) => Ok(swap),
            Err(swap_err) => {
                if swap_err.may_clean_stage {
                    cleanup_pre_swap_stage(self.config, self.helper, self.canon_data, stage);
                }
                Err(mask_error(self.config, swap_err.error))
                    .with_context(|| format!("swap {shown_live}"))
            }
        }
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
                report_retained(self.config, &retained);
            } else {
                for copy in &retained {
                    self.helper.remove(self.canon_data, &copy.path)?;
                }
            }
            done!("migrated {} to btrfs nodatacow", self.found.id());
            return Ok(ExitCode::SUCCESS);
        }
        report_partial_outcome(self.config, succeeded, failed.as_ref(), &retained);
        match (failed, start_result) {
            (Some(step), Ok(())) => Err(step.error),
            (None, Err(start_err)) => Err(start_err),
            (Some(step), Err(start_err)) => {
                if !step.error.is::<Cancelled>() {
                    let msg = self.config.mask_stored_values(&format!("{:#}", step.error));
                    if let Some(path) = step.target {
                        warn!(
                            "migration of {} failed: {msg}",
                            mask_path(self.config, &path)
                        );
                    } else {
                        warn!("migration failed: {msg}");
                    }
                }
                Err(start_err)
            }
            (None, Ok(())) => Ok(ExitCode::SUCCESS),
        }
    }
}

fn mask_error(config: &Config, err: anyhow::Error) -> anyhow::Error {
    if err.is::<Cancelled>() {
        return err;
    }
    anyhow::anyhow!("{}", config.mask_stored_values(&format!("{err:#}")))
}

fn recheck_timeout() -> Duration {
    #[cfg(debug_assertions)]
    if let Ok(ms) = std::env::var("HOLO_TEST_NOCOW_RECHECK_TIMEOUT_MS")
        && let Ok(parsed) = ms.parse::<u64>()
    {
        return Duration::from_millis(parsed);
    }
    Duration::from_secs(30)
}

fn unique_run_id(canon_data: &Path, service_name: &str) -> Result<(String, PathBuf)> {
    let base = manifest::now()?;
    for attempt in 0_u32..1000 {
        let run_id = if attempt == 0 {
            base.clone()
        } else {
            format!("{base}-{attempt}")
        };
        let old_root = canon_data.join(format!(".{service_name}.nocow-old-{run_id}"));
        if !old_root.try_exists()? {
            return Ok((run_id, old_root));
        }
    }
    bail!(
        "too many existing .{service_name}.nocow-old-{base}* folders in {}",
        canon_data.display()
    )
}

fn cleanup_pre_swap_stage(config: &Config, helper: &Helper<'_>, canon_data: &Path, stage: &Path) {
    // Always invoke the privileged helper (do not gate on unprivileged `lstat`,
    // which returns EACCES when the target sits inside a foreign-owned 0700
    // parent directory). `extract::remove` is a no-op if `stage` does not exist.
    if let Err(cleanup) = helper.remove_cleanup(canon_data, stage) {
        warn!(
            "{}",
            config.mask_stored_values(&format!(
                "staging copy stays in {}; remove it ({cleanup:#})",
                stage.display()
            ))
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

fn report_retained(config: &Config, retained: &[RetainedCopy]) {
    for copy in retained {
        let shown = mask_path(config, &copy.path);
        if copy.inside_app {
            warn!(
                "old Copy-on-Write copy kept in {shown} (inside the app tree due to cross-filesystem rename; remove with sudo when no longer needed)"
            );
        } else {
            note!(
                "old Copy-on-Write copy kept in {shown} (remove with sudo when no longer needed)"
            );
        }
    }
}

fn report_partial_outcome(
    config: &Config,
    succeeded: &[Migrated],
    failed: Option<&FailedStep>,
    retained: &[RetainedCopy],
) {
    for item in succeeded {
        note!(
            "already swapped and kept live: {} ({} file(s), {})",
            mask_path(config, &item.host_path),
            item.stats.files,
            size(item.stats.unique_bytes)
        );
    }
    if let Some(path) = failed.and_then(|step| step.target.as_ref()) {
        warn!("failed target: {}", mask_path(config, path));
    }
    for copy in retained {
        note!(
            "old Copy-on-Write copy retained at {}",
            mask_path(config, &copy.path)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn unclaimed_service_binding_two_apps_only_resolves_targets_for_requested_app() {
        let tmp = tempfile::TempDir::new().unwrap();
        let data = tmp.path().canonicalize().unwrap();
        let all = BTreeSet::from(["plex".to_owned(), "sonarr".to_owned()]);
        let resolved = json!({
            "services": {
                "shared-worker": {
                    "labels": {"holo.btrfs.nocow": "/sonarr/db"},
                    "volumes": [
                        {"type": "bind", "source": data.join("plex/data"), "target": "/plex"},
                        {"type": "bind", "source": data.join("sonarr/db"), "target": "/sonarr/db"}
                    ]
                }
            }
        });
        let (_, unclaimed) = partition_compose_for_service(&resolved, "plex", &all, &data);
        let res = nocow::resolve_compose(&unclaimed, &data).unwrap();
        let kept: Vec<_> = res
            .targets
            .into_iter()
            .filter(|t| nocow::target_service_folder(t, &data, &all) == Some("plex"))
            .collect();
        assert_eq!(kept, []);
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
                fingerprint: String::new(),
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

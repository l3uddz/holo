//! Host-side `holo.btrfs.nocow` validation (`config` and `up`) and btrfs
//! directory preparation (`up`).

use std::collections::BTreeSet;
use std::io;
use std::os::fd::AsFd as _;
use std::path::{Path, PathBuf};

use anyhow::Result;
use holo_config::Config;
use holo_docker_core::nocow::{self, Resolution, Target};
use holo_docker_core::stack::Stack;
use holo_log::{detail, done, step};
use holo_sys::btrfs::{
    Ancestor, CowScan, DEFAULT_SCAN_CAP, DIR_MODE, FlagReport, create_dirs_under,
    deepest_existing_ancestor, is_btrfs_fd, is_btrfs_path, scan_cow_tree, set_nocow_tree,
};
use holo_sys::fs::{existing_prefix_or_dangling, parent_dir};
use serde_json::Value;
use tracing::warn;

/// Validates `holo.btrfs.nocow` syntax across all services in `resolved`
/// (failing on invalid syntax without echoing raw values) and warns on valid
/// entries that do not map to a writable bind mount inside `data_dir` (masking
/// stored `holo env` values).
pub(crate) fn validate(config: &Config, resolved: &Value) -> Result<Resolution> {
    let data_dir = config.data_dir();
    let resolution = nocow::resolve_compose(resolved, &data_dir)?;
    for skipped in &resolution.skipped {
        warn!("{}", config.mask_stored_values(&skipped.warning(&data_dir)));
    }
    Ok(resolution)
}

#[derive(Default)]
struct PrepareStats {
    btrfs_targets: usize,
    created: usize,
    flagged: usize,
    already_set: usize,
}

struct PrepareContext<'a> {
    stack_name: &'a str,
    canon_data: PathBuf,
    folders: BTreeSet<String>,
}

impl PrepareContext<'_> {
    fn hint_addr(&self, target: &Target) -> String {
        nocow::target_service_folder(target, &self.canon_data, &self.folders).map_or_else(
            || "<service>".to_owned(),
            |folder| format!("{}/{folder}", self.stack_name),
        )
    }
}

/// Ensures resolved `holo.btrfs.nocow` targets on btrfs exist with `+C` set
/// and warns (without failing `up`) about existing non-`+C` files, unreadable
/// folders, capped scans, or per-target filesystem errors. Non-btrfs targets
/// are skipped silently.
pub(crate) fn prepare(stack_name: &str, stack: &Stack, data_dir: &Path, targets: &[Target]) {
    if targets.is_empty() {
        return;
    }
    let ctx = PrepareContext {
        stack_name,
        canon_data: existing_prefix_or_dangling(data_dir)
            .unwrap_or_else(|_| data_dir.to_path_buf()),
        folders: stack
            .services()
            .unwrap_or_default()
            .into_iter()
            .map(|svc| svc.name().to_owned())
            .collect(),
    };
    let mut stats = PrepareStats::default();
    for target in targets {
        prepare_one(&ctx, target, &mut stats);
    }
    if stats.btrfs_targets > 0 {
        done!(
            "btrfs nodatacow ready: {} created, {} flagged, {} already set",
            stats.created,
            stats.flagged,
            stats.already_set
        );
    }
}

fn prepare_one(ctx: &PrepareContext<'_>, target: &Target, stats: &mut PrepareStats) {
    let ancestor = match deepest_existing_ancestor(&target.bind_source, &target.host_path) {
        Ok(ancestor) => ancestor,
        Err(err) => {
            warn!(
                "service `{}`: skipping btrfs nodatacow for {}: {err:#}",
                target.service,
                target.host_path.display()
            );
            return;
        }
    };
    match ancestor {
        Ancestor::Missing { fd, path, missing } => {
            if !check_btrfs_or_warn(target, fd.as_fd(), &path) {
                return;
            }
            announce_step(stats);
            match create_dirs_under(fd, &missing, DIR_MODE) {
                Ok(dir_fd) => {
                    stats.created += 1;
                    detail!("created {}", target.host_path.display());
                    flag_and_scan(ctx, target, dir_fd.as_fd(), stats);
                }
                Err(err) => warn!(
                    "service `{}`: could not create btrfs nodatacow directory {}: {err}",
                    target.service,
                    target.host_path.display()
                ),
            }
        }
        Ancestor::Exists(dir_fd) => {
            if !check_btrfs_or_warn(target, dir_fd.as_fd(), &target.host_path) {
                return;
            }
            announce_step(stats);
            flag_and_scan(ctx, target, dir_fd.as_fd(), stats);
        }
        Ancestor::Symlink(path) => warn_if_btrfs_parent(
            &path,
            &format!(
                "service `{}`: skipping btrfs nodatacow for {}: {} is a symbolic link",
                target.service,
                target.host_path.display(),
                path.display()
            ),
        ),
        Ancestor::NotDir(path) => warn_if_btrfs_parent(
            &path,
            &format!(
                "service `{}`: skipping btrfs nodatacow for {}: {} is not a directory",
                target.service,
                target.host_path.display(),
                path.display()
            ),
        ),
        Ancestor::Unreadable { path, err } => warn_unreadable(ctx, target, &path, &err),
    }
}

fn announce_step(stats: &mut PrepareStats) {
    if stats.btrfs_targets == 0 {
        step!("preparing btrfs nodatacow directories");
    }
    stats.btrfs_targets += 1;
}

fn check_btrfs_or_warn(target: &Target, fd: std::os::fd::BorrowedFd<'_>, probe: &Path) -> bool {
    match is_btrfs_fd(fd, probe) {
        Ok(on_btrfs) => on_btrfs,
        Err(err) => {
            warn!(
                "service `{}`: could not inspect filesystem for {}: {err}",
                target.service,
                target.host_path.display()
            );
            false
        }
    }
}

fn warn_if_btrfs_parent(path: &Path, message: &str) {
    if is_btrfs_path(parent_dir(path)).unwrap_or(true) {
        warn!("{message}");
    }
}

fn warn_unreadable(ctx: &PrepareContext<'_>, target: &Target, path: &Path, err: &io::Error) {
    if is_btrfs_path(parent_dir(path)).is_ok_and(|on_btrfs| !on_btrfs) {
        return;
    }
    let addr = ctx.hint_addr(target);
    warn!(
        "service `{}`: {} could not be checked for btrfs nodatacow due to permissions ({err}); \
         run `holo system btrfs nocow {addr} --dry-run` to inspect it",
        target.service,
        target.host_path.display()
    );
}

fn flag_and_scan(
    ctx: &PrepareContext<'_>,
    target: &Target,
    dir_fd: std::os::fd::BorrowedFd<'_>,
    stats: &mut PrepareStats,
) {
    let flag_report = match set_nocow_tree(dir_fd) {
        Ok(report) => report,
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            let addr = ctx.hint_addr(target);
            warn!(
                "service `{}`: {} could not be checked or updated for btrfs nodatacow due to permissions; \
                 run `holo system btrfs nocow {addr} --dry-run` to inspect it",
                target.service,
                target.host_path.display()
            );
            return;
        }
        Err(err) => {
            warn!(
                "service `{}`: could not set btrfs nodatacow (+C) on {}: {err}",
                target.service,
                target.host_path.display()
            );
            return;
        }
    };
    stats.flagged += flag_report.updated;
    stats.already_set += flag_report.already_set;

    match scan_cow_tree(dir_fd, Some(DEFAULT_SCAN_CAP)) {
        Ok(scan) => warn_scan_findings(ctx, target, flag_report, &scan),
        Err(err) => warn!(
            "service `{}`: could not scan {} for existing Copy-on-Write files: {err}",
            target.service,
            target.host_path.display()
        ),
    }
}

fn warn_scan_findings(
    ctx: &PrepareContext<'_>,
    target: &Target,
    flag_report: FlagReport,
    scan: &CowScan,
) {
    let addr = ctx.hint_addr(target);
    if scan.cow_files > 0 {
        warn!(
            "service `{}`: {} has {} existing file(s) ({}) without btrfs nodatacow (+C); \
             run `holo system btrfs nocow {addr}` to convert them",
            target.service,
            target.host_path.display(),
            scan.cow_files,
            holo_log::size(scan.cow_bytes)
        );
    }
    let unreadable = scan.unreadable + flag_report.unreadable;
    if unreadable > 0 {
        warn!(
            "service `{}`: {} was not fully checked for btrfs nodatacow due to permissions \
             ({unreadable} unreadable entries); run `holo system btrfs nocow {addr} --dry-run` to inspect it",
            target.service,
            target.host_path.display()
        );
    }
    if scan.capped {
        warn!(
            "service `{}`: {} exceeded the {DEFAULT_SCAN_CAP}-entry check limit and was not fully \
             checked for btrfs nodatacow; run `holo system btrfs nocow {addr} --dry-run` to inspect it",
            target.service,
            target.host_path.display()
        );
    }
}

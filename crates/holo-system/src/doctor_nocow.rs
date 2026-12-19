//! Read-only `btrfs_nocow` check for `holo system doctor`.
//!
//! Inspects `holo.managed=true` containers with JSON `docker inspect` (names,
//! mounts, `HostConfig.Tmpfs`, and `holo.btrfs.nocow` only — never env vars or
//! secrets, and writing no files), then checks btrfs targets via `fstatfs` and
//! bounded recursive scanning.

use std::collections::BTreeSet;
use std::fs;
use std::os::fd::AsFd as _;
use std::path::Path;

use holo_config::Config;
use holo_docker_core::nocow::{self, Target};
use holo_sys::btrfs::{
    Ancestor, DEFAULT_SCAN_CAP, deepest_existing_ancestor, is_btrfs_fd, is_btrfs_path,
    scan_cow_tree,
};
use holo_sys::fs::{existing_prefix_or_dangling, parent_dir};
use holo_sys::mountinfo;

use crate::doctor::{Check, Probe, Status, run_probe};

const INSPECT_FORMAT: &str = concat!(
    r#"{{json .Name}} {{json .Mounts}} {{json .HostConfig.Tmpfs}} "#,
    r#"{{json (index .Config.Labels "holo.btrfs.nocow")}}"#,
);

#[derive(Default)]
struct Summary {
    btrfs_targets: usize,
    cow_files: usize,
    dirs_missing_nocow: usize,
    unreadable: usize,
    capped: usize,
    missing_or_invalid: usize,
    invalid_labels: usize,
    leftover_stages: usize,
    leftover_olds: usize,
    affected_services: BTreeSet<String>,
}

impl Summary {
    const fn has_warnings(&self) -> bool {
        self.cow_files > 0
            || self.dirs_missing_nocow > 0
            || self.unreadable > 0
            || self.capped > 0
            || self.missing_or_invalid > 0
            || self.invalid_labels > 0
            || self.leftover_stages > 0
            || self.leftover_olds > 0
    }
}

/// Runs the `btrfs_nocow` diagnostic check.
pub(crate) fn check(config: &Config, docker_reachable: bool) -> Check {
    if !docker_reachable {
        return Check::new(Status::Skip, "btrfs_nocow", "docker daemon not reachable");
    }
    let data_dir =
        existing_prefix_or_dangling(&config.data_dir()).unwrap_or_else(|_| config.data_dir());
    if !has_btrfs_mount(&data_dir) {
        return Check::new(
            Status::Skip,
            "btrfs_nocow",
            "no btrfs mount at or beneath data_dir",
        );
    }
    let mut summary = Summary {
        leftover_olds: count_old_leftovers(&data_dir),
        ..Summary::default()
    };
    let ids = match list_managed_containers() {
        Ok(ids) => ids,
        Err(check) => return check,
    };
    let targets = match inspect_targets(&ids, &data_dir, &mut summary) {
        Ok(targets) => targets,
        Err(check) => return check,
    };
    for target in &targets {
        inspect_target(target, &mut summary);
    }
    render_summary(&summary)
}

fn has_btrfs_mount(data_dir: &Path) -> bool {
    let Ok(raw) = mountinfo::read() else {
        return false;
    };
    let mounts = mountinfo::parse(&raw);
    let containing_is_btrfs =
        mountinfo::containing(&mounts, data_dir).is_some_and(|mount| mount.fstype == "btrfs");
    containing_is_btrfs
        || mounts
            .iter()
            .any(|mount| mount.fstype == "btrfs" && mount.path.starts_with(data_dir))
}

fn list_managed_containers() -> Result<Vec<String>, Check> {
    match run_probe(
        "docker",
        &["ps", "-a", "-q", "--filter", "label=holo.managed=true"],
    ) {
        Probe::Ok(out) => Ok(out.split_whitespace().map(str::to_owned).collect()),
        Probe::TimedOut => Err(Check::new(
            Status::Fail,
            "btrfs_nocow",
            "timed out listing managed containers",
        )),
        Probe::Failed | Probe::NotFound | Probe::Error(_) => Err(Check::new(
            Status::Warn,
            "btrfs_nocow",
            "could not list managed containers",
        )),
    }
}

fn inspect_targets(
    ids: &[String],
    data_dir: &Path,
    summary: &mut Summary,
) -> Result<Vec<Target>, Check> {
    let mut targets = Vec::new();
    for chunk in ids.chunks(128) {
        let mut args = vec!["inspect", "--format", INSPECT_FORMAT];
        args.extend(chunk.iter().map(String::as_str));
        let output = match run_probe("docker", &args) {
            Probe::Ok(out) => out,
            Probe::TimedOut => {
                return Err(Check::new(
                    Status::Fail,
                    "btrfs_nocow",
                    "timed out inspecting managed containers",
                ));
            }
            Probe::Failed | Probe::NotFound | Probe::Error(_) => {
                return Err(Check::new(
                    Status::Warn,
                    "btrfs_nocow",
                    "could not inspect managed containers",
                ));
            }
        };
        collect_inspected_lines(&output, data_dir, &mut targets, summary);
    }
    Ok(nocow::prune_targets(targets))
}

fn collect_inspected_lines(
    output: &str,
    data_dir: &Path,
    targets: &mut Vec<Target>,
    summary: &mut Summary,
) {
    for line in output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        let Ok(container) = nocow::parse_inspect_line(line) else {
            summary.invalid_labels += 1;
            continue;
        };
        if let Ok(res) = nocow::resolve_service(
            &container.name,
            container.label.as_deref(),
            &container.mounts,
            data_dir,
        ) {
            targets.extend(res.targets);
        } else {
            summary.invalid_labels += 1;
            summary.affected_services.insert(container.name);
        }
    }
}

fn inspect_target(target: &Target, summary: &mut Summary) {
    let Ok(ancestor) = deepest_existing_ancestor(&target.bind_source, &target.host_path) else {
        summary.unreadable += 1;
        summary.affected_services.insert(target.service.clone());
        return;
    };
    match ancestor {
        Ancestor::Exists(fd) => inspect_existing_target(target, fd.as_fd(), summary),
        Ancestor::Missing { fd, path, .. } => {
            if is_btrfs_fd(fd.as_fd(), &path).unwrap_or(false) {
                summary.btrfs_targets += 1;
                summary.missing_or_invalid += 1;
                summary.affected_services.insert(target.service.clone());
            }
        }
        Ancestor::Unreadable { path, .. } => {
            if is_btrfs_path(parent_dir(&path)).unwrap_or(true) {
                summary.btrfs_targets += 1;
                summary.unreadable += 1;
                summary.affected_services.insert(target.service.clone());
            }
        }
        Ancestor::Symlink(path) | Ancestor::NotDir(path) => {
            if is_btrfs_path(parent_dir(&path)).unwrap_or(true) {
                summary.btrfs_targets += 1;
                summary.missing_or_invalid += 1;
                summary.affected_services.insert(target.service.clone());
            }
        }
    }
}

fn inspect_existing_target(
    target: &Target,
    fd: std::os::fd::BorrowedFd<'_>,
    summary: &mut Summary,
) {
    match is_btrfs_fd(fd, &target.host_path) {
        Ok(false) => return,
        Ok(true) => {}
        Err(_) => {
            summary.btrfs_targets += 1;
            summary.unreadable += 1;
            summary.affected_services.insert(target.service.clone());
            return;
        }
    }
    summary.btrfs_targets += 1;
    summary.leftover_stages += count_stage_leftovers(&target.host_path);
    if let Ok(scan) = scan_cow_tree(fd, Some(DEFAULT_SCAN_CAP)) {
        summary.cow_files += scan.cow_files;
        summary.dirs_missing_nocow += scan.dirs_missing_nocow;
        summary.unreadable += scan.unreadable;
        summary.capped += usize::from(scan.capped);
        if !scan.is_clean() {
            summary.affected_services.insert(target.service.clone());
        }
    } else {
        summary.unreadable += 1;
        summary.affected_services.insert(target.service.clone());
    }
}

fn count_old_leftovers(data_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(data_dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            text.starts_with('.')
                && text.contains(".nocow-old-")
                && entry.file_type().is_ok_and(|ft| ft.is_dir())
        })
        .count()
}

fn count_stage_leftovers(target: &Path) -> usize {
    let Some(base) = target.file_name().and_then(|n| n.to_str()) else {
        return 0;
    };
    let prefix = format!(".{base}.nocow-stage-");
    let Ok(entries) = fs::read_dir(parent_dir(target)) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .count()
}

fn render_summary(summary: &Summary) -> Check {
    if summary.btrfs_targets == 0 && !summary.has_warnings() {
        return Check::new(
            Status::Skip,
            "btrfs_nocow",
            "no managed containers declare btrfs nodatacow directories",
        );
    }
    if !summary.has_warnings() {
        let noun = if summary.btrfs_targets == 1 {
            "target"
        } else {
            "targets"
        };
        return Check::new(
            Status::Ok,
            "btrfs_nocow",
            format!("{} {noun} clean (+C)", summary.btrfs_targets),
        );
    }
    let parts = warning_parts(summary);
    let hint = remediation_hint(summary);
    Check::new(
        Status::Warn,
        "btrfs_nocow",
        format!("{}{hint}", parts.join(", ")),
    )
}

fn warning_parts(summary: &Summary) -> Vec<String> {
    let mut parts = Vec::new();
    if summary.cow_files > 0 {
        parts.push(format!("{} non-+C file(s)", summary.cow_files));
    }
    if summary.dirs_missing_nocow > 0 {
        parts.push(format!("{} dir(s) missing +C", summary.dirs_missing_nocow));
    }
    if summary.unreadable > 0 {
        parts.push(format!(
            "{} unreadable path(s) not checked",
            summary.unreadable
        ));
    }
    if summary.capped > 0 {
        parts.push(format!(
            "{} target(s) hit {DEFAULT_SCAN_CAP}-entry cap (not fully checked)",
            summary.capped
        ));
    }
    push_extra_warning_parts(summary, &mut parts);
    parts
}

fn push_extra_warning_parts(summary: &Summary, parts: &mut Vec<String>) {
    if summary.missing_or_invalid > 0 {
        parts.push(format!(
            "{} missing or non-directory target(s)",
            summary.missing_or_invalid
        ));
    }
    if summary.invalid_labels > 0 {
        parts.push(format!(
            "{} invalid holo.btrfs.nocow label(s)",
            summary.invalid_labels
        ));
    }
    if summary.leftover_stages > 0 {
        parts.push(format!(
            "{} leftover .nocow-stage-* folder(s)",
            summary.leftover_stages
        ));
    }
    if summary.leftover_olds > 0 {
        parts.push(format!(
            "{} leftover .nocow-old-* folder(s)",
            summary.leftover_olds
        ));
    }
}

fn remediation_hint(summary: &Summary) -> String {
    if summary.cow_files > 0 || summary.dirs_missing_nocow > 0 {
        " (run `holo system btrfs nocow <service>`)".to_owned()
    } else if summary.unreadable > 0 || summary.capped > 0 {
        " (run `holo system btrfs nocow <service> --dry-run`)".to_owned()
    } else {
        String::new()
    }
}

/// Pure mountinfo check used by unit tests.
#[cfg(test)]
fn has_btrfs_in_mounts(mounts: &[mountinfo::Mount], data_dir: &Path) -> bool {
    mountinfo::containing(mounts, data_dir).is_some_and(|mount| mount.fstype == "btrfs")
        || mounts
            .iter()
            .any(|mount| mount.fstype == "btrfs" && mount.path.starts_with(data_dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_btrfs_at_or_beneath_data_dir() {
        let mounts = mountinfo::parse(
            b"1 0 0:1 / / rw - ext4 /dev/sda1 rw\n\
              2 1 0:2 / /opt/plex/config rw - btrfs /dev/sdb1 rw\n",
        );
        assert!(has_btrfs_in_mounts(&mounts, Path::new("/opt")));
        assert!(has_btrfs_in_mounts(&mounts, Path::new("/opt/plex/config")));
        assert!(!has_btrfs_in_mounts(&mounts, Path::new("/srv")));
    }

    #[test]
    fn renders_distinct_messages_for_clean_cow_unreadable_and_leftovers() {
        let skip = render_summary(&Summary::default());
        assert_eq!(skip.status, Status::Skip);

        let ok = render_summary(&Summary {
            btrfs_targets: 2,
            ..Summary::default()
        });
        assert_eq!(ok.status, Status::Ok);
        assert_eq!(ok.detail, "2 targets clean (+C)");

        let unreadable = render_summary(&Summary {
            btrfs_targets: 1,
            unreadable: 1,
            ..Summary::default()
        });
        assert_eq!(unreadable.status, Status::Warn);
        assert!(
            unreadable.detail.contains("not checked"),
            "{}",
            unreadable.detail
        );
        assert!(
            unreadable.detail.contains("--dry-run"),
            "{}",
            unreadable.detail
        );

        let leftover = render_summary(&Summary {
            leftover_olds: 1,
            ..Summary::default()
        });
        assert_eq!(leftover.status, Status::Warn);
        assert!(
            leftover.detail.contains(".nocow-old-*"),
            "{}",
            leftover.detail
        );
    }
}

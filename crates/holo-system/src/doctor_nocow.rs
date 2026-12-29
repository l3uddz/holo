//! Read-only `btrfs_nocow` check for `holo system doctor`.
//!
//! Inspects `holo.managed=true` containers with JSON `docker inspect` (names,
//! mounts, `HostConfig.Tmpfs`, and `holo.btrfs.nocow` only — never env vars or
//! secrets, and writing no files), then checks btrfs targets via `fstatfs` and
//! bounded recursive scanning.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::fd::AsFd as _;
use std::os::unix::ffi::OsStrExt as _;
use std::path::Path;

use holo_config::Config;
use holo_docker_core::nocow::{self, Target};
use holo_sys::btrfs::{
    Ancestor, CowScan, DEFAULT_SCAN_CAP, deepest_existing_ancestor, is_btrfs_fd, is_btrfs_path,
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
    let mut summary = Summary::default();
    scan_old_leftovers(&data_dir, &mut summary);
    let ids = match list_managed_containers() {
        Ok(ids) => ids,
        Err(check) => return check,
    };
    let targets = match inspect_targets(&ids, &data_dir, &mut summary) {
        Ok(targets) => targets,
        Err(check) => return check,
    };
    for target in &targets {
        inspect_target(target, &data_dir, &mut summary);
    }
    render_summary(&summary)
}

fn has_btrfs_mount(data_dir: &Path) -> bool {
    let Ok(raw) = mountinfo::read() else {
        return false;
    };
    has_btrfs_in_mounts(&mountinfo::parse(&raw), data_dir)
}

fn has_btrfs_in_mounts(mounts: &[mountinfo::Mount], data_dir: &Path) -> bool {
    mountinfo::containing(mounts, data_dir).is_some_and(|mount| mount.fstype == "btrfs")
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
        }
    }
}

fn inspect_target(target: &Target, data_dir: &Path, summary: &mut Summary) {
    let Ok(ancestor) = deepest_existing_ancestor(&target.bind_source, &target.host_path) else {
        summary.unreadable += 1;
        return;
    };
    match ancestor {
        Ancestor::Exists(fd) => inspect_existing_target(target, data_dir, fd.as_fd(), summary),
        Ancestor::Missing { fd, path, .. } => {
            if is_btrfs_fd(fd.as_fd(), &path).unwrap_or(false) {
                summary.btrfs_targets += 1;
                summary.missing_or_invalid += 1;
            }
        }
        Ancestor::Unreadable { path, .. } => {
            if is_btrfs_path(parent_dir(&path)).unwrap_or(true) {
                summary.btrfs_targets += 1;
                summary.unreadable += 1;
            }
        }
        Ancestor::Symlink(path) | Ancestor::NotDir(path) => {
            if is_btrfs_path(parent_dir(&path)).unwrap_or(true) {
                summary.btrfs_targets += 1;
                summary.missing_or_invalid += 1;
            }
        }
    }
}

fn inspect_existing_target(
    target: &Target,
    data_dir: &Path,
    fd: std::os::fd::BorrowedFd<'_>,
    summary: &mut Summary,
) {
    match is_btrfs_fd(fd, &target.host_path) {
        Ok(false) => return,
        Ok(true) => {}
        Err(_) => {
            summary.btrfs_targets += 1;
            summary.unreadable += 1;
            return;
        }
    }
    summary.btrfs_targets += 1;
    count_sibling_leftovers(&target.host_path, data_dir, summary);
    record_scan_result(scan_cow_tree(fd, Some(DEFAULT_SCAN_CAP)), summary);
}

fn record_scan_result(scan: io::Result<CowScan>, summary: &mut Summary) {
    if let Ok(scan) = scan {
        summary.cow_files += scan.cow_files;
        summary.dirs_missing_nocow += scan.dirs_missing_nocow;
        summary.unreadable += scan.unreadable;
        summary.capped += usize::from(scan.capped);
    } else {
        summary.unreadable += 1;
    }
}

fn take_entry<T>(entry: io::Result<T>, summary: &mut Summary) -> Option<T> {
    if let Ok(entry) = entry {
        Some(entry)
    } else {
        summary.unreadable += 1;
        None
    }
}

fn record_old_leftover(is_dir: &io::Result<bool>, summary: &mut Summary) {
    match is_dir {
        Ok(true) => summary.leftover_olds += 1,
        Ok(false) => {}
        Err(_) => summary.unreadable += 1,
    }
}

fn scan_old_leftovers(data_dir: &Path, summary: &mut Summary) {
    let entries = match fs::read_dir(data_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return,
        Err(_) => {
            summary.unreadable += 1;
            return;
        }
    };
    for entry in entries {
        let Some(entry) = take_entry(entry, summary) else {
            continue;
        };
        let name = entry.file_name();
        let bytes = name.as_bytes();
        if !bytes.starts_with(b".")
            || !bytes
                .windows(b".nocow-old-".len())
                .any(|w| w == b".nocow-old-")
        {
            continue;
        }
        record_old_leftover(&entry.file_type().map(|ft| ft.is_dir()), summary);
    }
}

fn count_sibling_leftovers(target: &Path, data_dir: &Path, summary: &mut Summary) {
    let Some(base) = target.file_name() else {
        return;
    };
    let parent = parent_dir(target);
    let Ok(entries) = fs::read_dir(parent) else {
        summary.unreadable += 1;
        return;
    };
    let stage_prefix = prefixed_bytes(base.as_bytes(), b".nocow-stage-");
    let old_prefix = prefixed_bytes(base.as_bytes(), b".nocow-old-");
    let count_sibling_olds = parent != data_dir;
    for entry in entries {
        let Some(entry) = take_entry(entry, summary) else {
            continue;
        };
        let name = entry.file_name();
        let bytes = name.as_bytes();
        if bytes.starts_with(&stage_prefix) {
            summary.leftover_stages += 1;
        } else if count_sibling_olds && bytes.starts_with(&old_prefix) {
            record_old_leftover(&entry.file_type().map(|ft| ft.is_dir()), summary);
        }
    }
}

fn prefixed_bytes(base: &[u8], suffix: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + base.len() + suffix.len());
    out.push(b'.');
    out.extend_from_slice(base);
    out.extend_from_slice(suffix);
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    proptest::proptest! {
        #[test]
        fn proptest_nested_mounts_can_hide_and_restore_btrfs_under_data_dir(
            name in "[a-z]{1,16}", child in "[a-z]{1,16}",
        ) {
            let data = format!("/srv/{name}");
            let table = format!(
                "1 0 0:1 / /srv rw - btrfs disk rw\n\
                 2 1 0:2 / {data} rw - ext4 disk rw\n\
                 3 1 0:3 / {data}-old rw - btrfs disk rw\n"
            );
            let mut mounts = mountinfo::parse(table.as_bytes());
            assert!(!has_btrfs_in_mounts(&mounts, Path::new(&data)));

            let nested = format!("4 2 0:4 / {data}/{child} rw - btrfs disk rw\n");
            mounts.extend(mountinfo::parse(nested.as_bytes()));
            assert!(has_btrfs_in_mounts(&mounts, Path::new(&data)));
        }
    }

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

    #[test]
    fn render_summary_reports_each_warning_field_and_remediation_hint() {
        let capped_msg = format!(
            "1 target(s) hit {DEFAULT_SCAN_CAP}-entry cap (not fully checked) \
             (run `holo system btrfs nocow <service> --dry-run`)"
        );
        let cases: [(Summary, &str); 8] = [
            (
                Summary {
                    cow_files: 1,
                    ..Summary::default()
                },
                "1 non-+C file(s) (run `holo system btrfs nocow <service>`)",
            ),
            (
                Summary {
                    dirs_missing_nocow: 1,
                    ..Summary::default()
                },
                "1 dir(s) missing +C (run `holo system btrfs nocow <service>`)",
            ),
            (
                Summary {
                    unreadable: 1,
                    ..Summary::default()
                },
                "1 unreadable path(s) not checked (run `holo system btrfs nocow <service> --dry-run`)",
            ),
            (
                Summary {
                    capped: 1,
                    ..Summary::default()
                },
                &capped_msg,
            ),
            (
                Summary {
                    missing_or_invalid: 1,
                    ..Summary::default()
                },
                "1 missing or non-directory target(s)",
            ),
            (
                Summary {
                    invalid_labels: 1,
                    ..Summary::default()
                },
                "1 invalid holo.btrfs.nocow label(s)",
            ),
            (
                Summary {
                    leftover_stages: 1,
                    ..Summary::default()
                },
                "1 leftover .nocow-stage-* folder(s)",
            ),
            (
                Summary {
                    leftover_olds: 1,
                    ..Summary::default()
                },
                "1 leftover .nocow-old-* folder(s)",
            ),
        ];
        for (summary, expected) in cases {
            assert!(summary.has_warnings());
            let check = render_summary(&summary);
            assert_eq!(check.status, Status::Warn);
            assert_eq!(check.detail, expected);
        }
    }

    #[test]
    fn collect_inspected_lines_counts_malformed_lines_and_invalid_labels() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let bind = data_dir.join("plex");
        let output = format!(
            "not json at all\n\
             still bad\n\
             \"/plex\" [{{\"Type\":\"bind\",\"Source\":\"{}\",\"Destination\":\"/config\",\"RW\":true}}] null \"relative/path\"\n\
             \"/plex2\" [{{\"Type\":\"bind\",\"Source\":\"{}\",\"Destination\":\"/config\",\"RW\":true}}] null \"also/relative\"\n",
            bind.display(),
            bind.display()
        );
        let mut targets = Vec::new();
        let mut summary = Summary::default();
        collect_inspected_lines(&output, data_dir, &mut targets, &mut summary);
        assert_eq!(targets, []);
        assert_eq!(summary.invalid_labels, 4);
    }

    #[test]
    fn scan_old_leftovers_counts_matching_dirs_and_records_read_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("opt");
        let mut summary = Summary::default();
        scan_old_leftovers(&data_dir, &mut summary);
        assert_eq!((summary.unreadable, summary.leftover_olds), (0, 0));

        let file_as_dir = tmp.path().join("file");
        fs::write(&file_as_dir, "").unwrap();
        scan_old_leftovers(&file_as_dir, &mut summary);
        assert_eq!(summary.unreadable, 1);

        for name in [
            ".a.nocow-old-1",
            ".b.nocow-old-2",
            "nodot.nocow-old-3",
            ".other",
            ".unrelated-dir",
        ] {
            fs::create_dir_all(data_dir.join(name)).unwrap();
        }
        fs::write(data_dir.join(".file.nocow-old-4"), "").unwrap();
        let mut scan_summary = Summary::default();
        scan_old_leftovers(&data_dir, &mut scan_summary);
        assert_eq!(
            (scan_summary.leftover_olds, scan_summary.unreadable),
            (2, 0)
        );
    }

    #[test]
    fn count_sibling_leftovers_scopes_old_dirs_below_data_dir() {
        assert_eq!(prefixed_bytes(b"db", b".nocow-stage-"), b".db.nocow-stage-");

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("opt");
        fs::create_dir_all(data_dir.join(".top.nocow-stage-1")).unwrap();
        fs::create_dir_all(data_dir.join(".top.nocow-old-1")).unwrap();
        let mut top_summary = Summary::default();
        count_sibling_leftovers(&data_dir.join("top"), &data_dir, &mut top_summary);
        assert_eq!(
            (top_summary.leftover_stages, top_summary.leftover_olds),
            (1, 0)
        );

        let nested = data_dir.join("app");
        for name in [
            ".db.nocow-stage-1",
            ".db.nocow-stage-2",
            ".db.nocow-old-1",
            ".db.nocow-old-2",
        ] {
            fs::create_dir_all(nested.join(name)).unwrap();
        }
        fs::write(nested.join(".db.nocow-old-file"), "").unwrap();
        let mut nested_summary = Summary::default();
        count_sibling_leftovers(&nested.join("db"), &data_dir, &mut nested_summary);
        assert_eq!(
            (nested_summary.leftover_stages, nested_summary.leftover_olds),
            (2, 2)
        );

        let mut missing_parent = Summary::default();
        count_sibling_leftovers(&tmp.path().join("nope/db"), &data_dir, &mut missing_parent);
        assert_eq!(missing_parent.unreadable, 1);
    }

    #[test]
    fn error_and_scan_recorders_accumulate_summary_counts() {
        let mut err_summary = Summary::default();
        assert_eq!(take_entry(Ok(7_u8), &mut err_summary), Some(7));
        assert_eq!(
            take_entry::<u8>(Err(io::Error::other("io")), &mut err_summary),
            None
        );
        record_old_leftover(&Ok(true), &mut err_summary);
        record_old_leftover(&Ok(false), &mut err_summary);
        record_old_leftover(&Err(io::Error::other("stat")), &mut err_summary);
        assert_eq!((err_summary.leftover_olds, err_summary.unreadable), (1, 2));

        let mut scan_rec = Summary::default();
        record_scan_result(
            Ok(CowScan {
                cow_files: 2,
                dirs_missing_nocow: 3,
                unreadable: 4,
                capped: true,
                ..CowScan::default()
            }),
            &mut scan_rec,
        );
        assert_eq!(
            (
                scan_rec.cow_files,
                scan_rec.dirs_missing_nocow,
                scan_rec.unreadable,
                scan_rec.capped,
            ),
            (2, 3, 4, 1)
        );
        record_scan_result(Err(io::Error::other("scan failed")), &mut scan_rec);
        assert_eq!(scan_rec.unreadable, 5);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn inspect_target_records_missing_symlink_unreadable_and_statfs_error_counts() {
        use std::os::unix::fs::PermissionsExt as _;

        struct RestoreMode(std::path::PathBuf);
        impl Drop for RestoreMode {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("opt");
        let bind = data_dir.join("plex");
        fs::create_dir_all(&bind).unwrap();
        let state = tmp.path().join("btrfs-state");
        fs::write(&state, format!("root {}\n", data_dir.display())).unwrap();

        let make_target = |host_path: std::path::PathBuf| Target {
            service: "plex".to_owned(),
            container_path: std::path::PathBuf::from("/config/db"),
            bind_source: bind.clone(),
            host_path,
        };

        holo_sys::btrfs::with_test_state(&state, || {
            // Outside bind_source -> deepest_existing_ancestor Err -> unreadable += 1.
            let mut outside = Summary::default();
            inspect_target(
                &make_target(tmp.path().join("other")),
                &data_dir,
                &mut outside,
            );
            assert_eq!(outside.unreadable, 1);

            // Missing target on btrfs -> btrfs_targets += 1, missing_or_invalid += 1.
            let mut missing = Summary::default();
            inspect_target(&make_target(bind.join("missing")), &data_dir, &mut missing);
            assert_eq!((missing.btrfs_targets, missing.missing_or_invalid), (1, 1));

            // Symlink and NotDir on btrfs -> btrfs_targets += 1, missing_or_invalid += 1.
            let sym = bind.join("sym");
            std::os::unix::fs::symlink("elsewhere", &sym).unwrap();
            let file = bind.join("regular");
            fs::write(&file, "x").unwrap();
            let mut bad_kind = Summary::default();
            inspect_target(&make_target(sym), &data_dir, &mut bad_kind);
            inspect_target(&make_target(file), &data_dir, &mut bad_kind);
            assert_eq!(
                (bad_kind.btrfs_targets, bad_kind.missing_or_invalid),
                (2, 2)
            );

            // Unreadable target on btrfs (when not root) -> btrfs_targets += 1, unreadable += 1.
            let locked = bind.join("locked");
            fs::create_dir(&locked).unwrap();
            let _restore = RestoreMode(locked.clone());
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
            let can_open = fs::read_dir(&locked).is_ok();
            let mut unreach = Summary::default();
            inspect_target(&make_target(locked), &data_dir, &mut unreach);
            if !can_open {
                assert_eq!((unreach.btrfs_targets, unreach.unreadable), (1, 1));
            }
        });

        // Passing a directory as the btrfs test state causes is_btrfs_fd to fail ->
        // inspect_existing_target records btrfs_targets += 1 and unreadable += 1.
        let existing = bind.join("real");
        fs::create_dir(&existing).unwrap();
        let bad_state_dir = tmp.path().join("dir-state");
        fs::create_dir(&bad_state_dir).unwrap();
        holo_sys::btrfs::with_test_state(&bad_state_dir, || {
            let mut failed = Summary::default();
            inspect_target(&make_target(existing), &data_dir, &mut failed);
            assert_eq!((failed.btrfs_targets, failed.unreadable), (1, 1));
        });
    }
}

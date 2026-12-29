//! Host-side `holo.btrfs.nocow` validation (`config` and `up`) and btrfs
//! directory preparation (`up`).

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::os::fd::AsFd as _;
use std::path::{Path, PathBuf};

use anyhow::Result;
use holo_config::Config;
use holo_docker_core::interrupt::Interrupt;
use holo_docker_core::nocow::{self, Resolution, Target};
use holo_docker_core::stack::Stack;
use holo_log::{detail, done, note, step};
use holo_sys::btrfs::{
    Ancestor, CowScan, DEFAULT_SCAN_CAP, DIR_MODE, FlagReport, create_dirs_under,
    deepest_existing_ancestor, is_btrfs_fd, is_btrfs_path, is_btrfs_statfs, scan_cow_tree_until,
    set_nocow_tree_until,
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
    incomplete: usize,
}

struct PrepareContext<'a> {
    config: &'a Config,
    stack_name: &'a str,
    canon_data: PathBuf,
    folders: BTreeSet<String>,
    interrupt: &'a Interrupt,
}

impl PrepareContext<'_> {
    fn hint_addr(&self, target: &Target) -> String {
        nocow::target_service_folder(target, &self.canon_data, &self.folders).map_or_else(
            || "<service>".to_owned(),
            |folder| format!("{}/{folder}", self.stack_name),
        )
    }

    fn mask(&self, message: &str) -> String {
        self.config.mask_stored_values(message)
    }
}

/// Ensures resolved `holo.btrfs.nocow` targets on btrfs exist with `+C` set
/// and warns (without failing `up`) about existing non-`+C` files, unreadable
/// folders, capped scans, or per-target filesystem errors. Non-btrfs targets
/// are skipped silently. Checks `interrupt` before each target.
pub(crate) fn prepare(
    config: &Config,
    stack_name: &str,
    stack: &Stack,
    targets: &[Target],
    interrupt: &Interrupt,
) -> Result<()> {
    if targets.is_empty() {
        return Ok(());
    }
    let data_dir = config.data_dir();
    let ctx = PrepareContext {
        config,
        stack_name,
        canon_data: existing_prefix_or_dangling(&data_dir).unwrap_or(data_dir),
        folders: stack
            .services()
            .unwrap_or_default()
            .into_iter()
            .map(|svc| svc.name().to_owned())
            .collect(),
        interrupt,
    };
    let mut stats = PrepareStats::default();
    for target in targets {
        interrupt.check()?;
        prepare_one(&ctx, target, &mut stats)?;
    }
    if stats.btrfs_targets > 0 {
        if stats.incomplete == 0 {
            done!(
                "btrfs nodatacow ready: {} created, {} flagged, {} already set",
                stats.created,
                stats.flagged,
                stats.already_set
            );
        } else {
            note!(
                "btrfs nodatacow finished with {} incomplete target(s): {} created, {} flagged, {} already set",
                stats.incomplete,
                stats.created,
                stats.flagged,
                stats.already_set
            );
        }
    }
    Ok(())
}

fn walk_base_for<'a>(ctx: &'a PrepareContext<'_>, target: &'a Target) -> &'a Path {
    if fs::symlink_metadata(&target.bind_source).is_ok_and(|meta| meta.is_dir()) {
        target.bind_source.as_path()
    } else if target.bind_source.starts_with(&ctx.canon_data) {
        ctx.canon_data.as_path()
    } else {
        target.bind_source.as_path()
    }
}

fn prepare_one(ctx: &PrepareContext<'_>, target: &Target, stats: &mut PrepareStats) -> Result<()> {
    let ancestor = match deepest_existing_ancestor(walk_base_for(ctx, target), &target.host_path) {
        Ok(ancestor) => ancestor,
        Err(err) => {
            warn!(
                "{}",
                ctx.mask(&format!(
                    "service `{}`: skipping btrfs nodatacow for {}: {err:#}",
                    target.service,
                    target.host_path.display()
                ))
            );
            return Ok(());
        }
    };
    match ancestor {
        Ancestor::Missing { fd, path, missing } => {
            if !check_btrfs_or_warn(ctx, target, fd.as_fd(), &path) {
                return Ok(());
            }
            ctx.interrupt.check()?;
            announce_step(stats);
            match create_dirs_under(fd, &missing, DIR_MODE) {
                Ok(dir_fd) => {
                    stats.created += 1;
                    detail!(
                        "{}",
                        ctx.mask(&format!("created {}", target.host_path.display()))
                    );
                    flag_and_scan(ctx, target, dir_fd.as_fd(), stats)?;
                }
                Err(err) => {
                    stats.incomplete += 1;
                    warn!(
                        "{}",
                        ctx.mask(&format!(
                            "service `{}`: could not create btrfs nodatacow directory {}: {err}",
                            target.service,
                            target.host_path.display()
                        ))
                    );
                }
            }
        }
        Ancestor::Exists(dir_fd) => {
            if !check_btrfs_or_warn(ctx, target, dir_fd.as_fd(), &target.host_path) {
                return Ok(());
            }
            ctx.interrupt.check()?;
            announce_step(stats);
            flag_and_scan(ctx, target, dir_fd.as_fd(), stats)?;
        }
        Ancestor::Symlink(path) => warn_if_btrfs_parent(
            ctx,
            &path,
            &format!(
                "service `{}`: skipping btrfs nodatacow for {}: {} is a symbolic link",
                target.service,
                target.host_path.display(),
                path.display()
            ),
            stats,
        ),
        Ancestor::NotDir(path) => warn_if_btrfs_parent(
            ctx,
            &path,
            &format!(
                "service `{}`: skipping btrfs nodatacow for {}: {} is not a directory",
                target.service,
                target.host_path.display(),
                path.display()
            ),
            stats,
        ),
        Ancestor::Unreadable { path, err } => warn_unreadable(ctx, target, &path, &err, stats),
    }
    Ok(())
}

fn announce_step(stats: &mut PrepareStats) {
    if stats.btrfs_targets == 0 {
        step!("preparing btrfs nodatacow directories");
    }
    stats.btrfs_targets += 1;
}

fn check_btrfs_or_warn(
    ctx: &PrepareContext<'_>,
    target: &Target,
    fd: std::os::fd::BorrowedFd<'_>,
    probe: &Path,
) -> bool {
    match is_btrfs_fd(fd, probe) {
        Ok(on_btrfs) => on_btrfs,
        Err(err) => {
            warn!(
                "{}",
                ctx.mask(&format!(
                    "service `{}`: could not inspect filesystem for {}: {err}",
                    target.service,
                    target.host_path.display()
                ))
            );
            false
        }
    }
}

fn warn_if_btrfs_parent(
    ctx: &PrepareContext<'_>,
    path: &Path,
    message: &str,
    stats: &mut PrepareStats,
) {
    if is_btrfs_path(parent_dir(path)).unwrap_or(true) {
        stats.incomplete += 1;
        warn!("{}", ctx.mask(message));
    }
}

fn warn_unreadable(
    ctx: &PrepareContext<'_>,
    target: &Target,
    path: &Path,
    err: &io::Error,
    stats: &mut PrepareStats,
) {
    // Check `statfs(path)` directly so an unreadable btrfs mount point beneath
    // an ext4 parent is not silenced; if `statfs` cannot confirm, still warn.
    if is_btrfs_statfs(path).is_ok_and(|on_btrfs| !on_btrfs) {
        return;
    }
    stats.incomplete += 1;
    let addr = ctx.hint_addr(target);
    warn!(
        "{}",
        ctx.mask(&format!(
            "service `{}`: {} could not be checked for btrfs nodatacow due to permissions ({err}); \
             run `holo system btrfs nocow {addr} --dry-run` to inspect it",
            target.service,
            target.host_path.display()
        ))
    );
}

fn flag_and_scan(
    ctx: &PrepareContext<'_>,
    target: &Target,
    dir_fd: std::os::fd::BorrowedFd<'_>,
    stats: &mut PrepareStats,
) -> Result<()> {
    ctx.interrupt.check()?;
    let Some(flag_report) = stats.record_flag(
        ctx,
        target,
        set_nocow_tree_until(dir_fd, || ctx.interrupt.stopping()),
    )?
    else {
        return Ok(());
    };
    ctx.interrupt.check()?;
    stats.record_scan(
        ctx,
        target,
        flag_report,
        scan_cow_tree_until(dir_fd, Some(DEFAULT_SCAN_CAP), || ctx.interrupt.stopping()),
    )
}

impl PrepareStats {
    fn record_flag(
        &mut self,
        ctx: &PrepareContext<'_>,
        target: &Target,
        result: io::Result<FlagReport>,
    ) -> Result<Option<FlagReport>> {
        let flag_report = match result {
            Ok(report) => report,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                ctx.interrupt.check()?;
                return Ok(None);
            }
            Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
                self.incomplete += 1;
                let addr = ctx.hint_addr(target);
                warn!(
                    "{}",
                    ctx.mask(&format!(
                        "service `{}`: {} could not be checked or updated for btrfs nodatacow due to permissions; \
                         run `holo system btrfs nocow {addr} --dry-run` to inspect it",
                        target.service,
                        target.host_path.display()
                    ))
                );
                return Ok(None);
            }
            Err(err) => {
                self.incomplete += 1;
                warn!(
                    "{}",
                    ctx.mask(&format!(
                        "service `{}`: could not set btrfs nodatacow (+C) on {}: {err}",
                        target.service,
                        target.host_path.display()
                    ))
                );
                return Ok(None);
            }
        };
        self.flagged += flag_report.updated;
        self.already_set += flag_report.already_set;
        Ok(Some(flag_report))
    }

    fn record_scan(
        &mut self,
        ctx: &PrepareContext<'_>,
        target: &Target,
        flag_report: FlagReport,
        result: io::Result<CowScan>,
    ) -> Result<()> {
        match result {
            Ok(scan) => {
                if flag_report.unreadable > 0 || scan.unreadable > 0 || scan.capped {
                    self.incomplete += 1;
                }
                warn_scan_findings(ctx, target, flag_report, &scan);
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {
                ctx.interrupt.check()?;
            }
            Err(err) => {
                self.incomplete += 1;
                warn!(
                    "{}",
                    ctx.mask(&format!(
                        "service `{}`: could not scan {} for existing Copy-on-Write files: {err}",
                        target.service,
                        target.host_path.display()
                    ))
                );
            }
        }
        Ok(())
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
            "{}",
            ctx.mask(&format!(
                "service `{}`: {} has {} existing file(s) ({}) without btrfs nodatacow (+C); \
                 run `holo system btrfs nocow {addr}` to convert them",
                target.service,
                target.host_path.display(),
                scan.cow_files,
                holo_log::size(scan.cow_bytes)
            ))
        );
    }
    let unreadable = scan.unreadable + flag_report.unreadable;
    if unreadable > 0 {
        warn!(
            "{}",
            ctx.mask(&format!(
                "service `{}`: {} was not fully checked for btrfs nodatacow due to permissions \
                 ({unreadable} unreadable entries); run `holo system btrfs nocow {addr} --dry-run` to inspect it",
                target.service,
                target.host_path.display()
            ))
        );
    }
    if scan.capped {
        warn!(
            "{}",
            ctx.mask(&format!(
                "service `{}`: {} exceeded the {DEFAULT_SCAN_CAP}-entry check limit and was not fully \
                 checked for btrfs nodatacow; run `holo system btrfs nocow {addr} --dry-run` to inspect it",
                target.service,
                target.host_path.display()
            ))
        );
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    use super::*;

    struct LogBuffer(Arc<Mutex<Vec<u8>>>);

    impl Write for LogBuffer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn capture_logs(f: impl FnOnce()) -> String {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::clone(&buf);
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_max_level(tracing::level_filters::LevelFilter::INFO)
            .with_writer(move || LogBuffer(Arc::clone(&writer)))
            .finish();
        tracing::subscriber::with_default(subscriber, f);
        String::from_utf8(buf.lock().unwrap().clone()).unwrap()
    }

    fn test_ctx<'a>(
        config: &'a Config,
        data: &Path,
        interrupt: &'a Interrupt,
    ) -> PrepareContext<'a> {
        PrepareContext {
            config,
            stack_name: "media",
            canon_data: data.to_path_buf(),
            folders: BTreeSet::from(["plex".to_owned()]),
            interrupt,
        }
    }

    fn target(bind_source: PathBuf, host_path: PathBuf) -> Target {
        Target {
            service: "plex".to_owned(),
            container_path: PathBuf::from("/config/db"),
            bind_source,
            host_path,
        }
    }

    #[test]
    fn record_flag_tracks_counts_and_classifies_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let noop = Interrupt::noop();
        let ctx = test_ctx(&config, tmp.path(), &noop);
        let tgt = target(tmp.path().to_path_buf(), tmp.path().join("db"));

        let mut stats = PrepareStats::default();
        let rep = stats
            .record_flag(
                &ctx,
                &tgt,
                Ok(FlagReport {
                    updated: 2,
                    already_set: 3,
                    unreadable: 0,
                }),
            )
            .unwrap()
            .unwrap();
        assert_eq!((rep.updated, stats.flagged, stats.already_set), (2, 2, 3));

        let intr_logs = capture_logs(|| {
            assert!(
                stats
                    .record_flag(&ctx, &tgt, Err(io::Error::from(io::ErrorKind::Interrupted)))
                    .unwrap()
                    .is_none()
            );
        });
        assert!(intr_logs.is_empty() && stats.incomplete == 0);

        let perm_logs = capture_logs(|| {
            stats
                .record_flag(
                    &ctx,
                    &tgt,
                    Err(io::Error::from(io::ErrorKind::PermissionDenied)),
                )
                .unwrap();
        });
        assert!(perm_logs.contains("due to permissions") && stats.incomplete == 1);

        let io_logs = capture_logs(|| {
            stats
                .record_flag(&ctx, &tgt, Err(io::Error::other("io")))
                .unwrap();
        });
        assert!(
            io_logs.contains("could not set btrfs nodatacow (+C)")
                && !io_logs.contains("due to permissions")
                && stats.incomplete == 2
        );
    }

    #[test]
    fn record_scan_tracks_incomplete_conditions_and_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let noop = Interrupt::noop();
        let ctx = test_ctx(&config, tmp.path(), &noop);
        let tgt = target(tmp.path().to_path_buf(), tmp.path().join("db"));
        let zero_flag = FlagReport::default();

        let cases = [
            (zero_flag, CowScan::default(), 0),
            (
                FlagReport {
                    unreadable: 1,
                    ..zero_flag
                },
                CowScan::default(),
                1,
            ),
            (
                zero_flag,
                CowScan {
                    unreadable: 1,
                    ..CowScan::default()
                },
                1,
            ),
            (
                zero_flag,
                CowScan {
                    capped: true,
                    ..CowScan::default()
                },
                1,
            ),
        ];
        for (flag, scan, expected) in cases {
            let mut stats = PrepareStats::default();
            capture_logs(|| {
                stats.record_scan(&ctx, &tgt, flag, Ok(scan)).unwrap();
            });
            assert_eq!(stats.incomplete, expected);
        }

        let mut stats = PrepareStats::default();
        let intr_logs = capture_logs(|| {
            stats
                .record_scan(
                    &ctx,
                    &tgt,
                    zero_flag,
                    Err(io::Error::from(io::ErrorKind::Interrupted)),
                )
                .unwrap();
        });
        assert!(intr_logs.is_empty() && stats.incomplete == 0);

        let err_logs = capture_logs(|| {
            stats
                .record_scan(&ctx, &tgt, zero_flag, Err(io::Error::other("io")))
                .unwrap();
        });
        assert!(err_logs.contains("could not scan") && stats.incomplete == 1);
    }

    #[test]
    fn warn_scan_findings_formats_cow_unreadable_and_capped_warnings() {
        let tmp = tempfile::tempdir().unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let noop = Interrupt::noop();
        let ctx = test_ctx(&config, tmp.path(), &noop);
        let tgt = target(tmp.path().to_path_buf(), tmp.path().join("db"));

        let silent = capture_logs(|| {
            warn_scan_findings(&ctx, &tgt, FlagReport::default(), &CowScan::default());
        });
        assert!(silent.is_empty(), "{silent}");

        let scan_only = capture_logs(|| {
            warn_scan_findings(
                &ctx,
                &tgt,
                FlagReport::default(),
                &CowScan {
                    cow_files: 1,
                    cow_bytes: 1024,
                    unreadable: 2,
                    capped: false,
                    ..CowScan::default()
                },
            );
        });
        assert!(scan_only.contains("1 existing file(s)") && scan_only.contains("2 unreadable"));

        let flag_only = capture_logs(|| {
            warn_scan_findings(
                &ctx,
                &tgt,
                FlagReport {
                    unreadable: 2,
                    ..FlagReport::default()
                },
                &CowScan::default(),
            );
        });
        assert!(flag_only.contains("2 unreadable") && !flag_only.contains("existing file(s)"));

        let combined = capture_logs(|| {
            warn_scan_findings(
                &ctx,
                &tgt,
                FlagReport {
                    unreadable: 1,
                    ..FlagReport::default()
                },
                &CowScan {
                    unreadable: 2,
                    capped: true,
                    ..CowScan::default()
                },
            );
        });
        assert!(combined.contains("3 unreadable") && combined.contains("check limit"));
    }

    #[cfg(debug_assertions)]
    fn whitespace_free_tempdir() -> tempfile::TempDir {
        let default_dir = std::env::temp_dir();
        if default_dir
            .to_string_lossy()
            .chars()
            .any(char::is_whitespace)
        {
            tempfile::tempdir_in("/tmp").unwrap()
        } else {
            tempfile::tempdir().unwrap()
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn prepare_tracks_btrfs_counts_and_incomplete_targets() {
        use holo_sys::btrfs::with_test_state;

        let tmp = whitespace_free_tempdir();
        let data = tmp.path().join("data");
        let stack_dir = tmp.path().join("media");
        fs::create_dir_all(data.join("plex/already")).unwrap();
        fs::create_dir_all(stack_dir.join("plex")).unwrap();
        fs::write(stack_dir.join("plex/compose.yml"), "services: {}\n").unwrap();
        let stack = Stack::open(&stack_dir).unwrap();
        let mut config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        config
            .set(holo_config::Key::DataDir, &data.display().to_string())
            .unwrap();
        let state = tmp.path().join("btrfs.state");
        fs::write(
            &state,
            format!(
                "root {}\nnonbtrfs {}\n",
                data.display(),
                stack_dir.display()
            ),
        )
        .unwrap();

        let noop = Interrupt::noop();
        let run_prepare = |targets: &[Target]| {
            capture_logs(|| {
                with_test_state(&state, || {
                    prepare(&config, "media", &stack, targets, &noop).unwrap();
                });
            })
        };

        let already = target(data.join("plex"), data.join("plex/already"));
        let first_logs = run_prepare(std::slice::from_ref(&already));
        assert_eq!(
            first_logs
                .matches("preparing btrfs nodatacow directories")
                .count(),
            1
        );

        let logs = run_prepare(&[target(data.join("plex"), data.join("plex/newdir")), already]);
        assert_eq!(
            logs.matches("preparing btrfs nodatacow directories")
                .count(),
            1
        );
        assert!(
            logs.contains("1 created, 1 flagged, 1 already set"),
            "{logs}"
        );

        let file_target = data.join("plex/regular");
        fs::write(&file_target, "x").unwrap();
        let incomplete_logs = run_prepare(&[
            target(data.join("plex"), data.join("plex/already")),
            target(data.join("plex"), file_target),
        ]);
        assert!(
            incomplete_logs.contains("1 incomplete target(s)"),
            "{incomplete_logs}"
        );

        let create_fail_logs = run_prepare(&[
            target(
                data.join("plex"),
                data.join("plex/sub1").join("x".repeat(256)),
            ),
            target(
                data.join("plex"),
                data.join("plex/sub2").join("y".repeat(256)),
            ),
        ]);
        assert!(
            create_fail_logs.contains("2 incomplete target(s)"),
            "{create_fail_logs}"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn warn_unreadable_marks_only_btrfs_paths_incomplete() {
        use holo_sys::btrfs::with_test_state;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let stack_dir = tmp.path().join("media");
        fs::create_dir_all(data.join("plex")).unwrap();
        fs::create_dir_all(&stack_dir).unwrap();
        let config = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let state = tmp.path().join("btrfs.state");
        fs::write(
            &state,
            format!(
                "root {}\nnonbtrfs {}\n",
                data.display(),
                stack_dir.display()
            ),
        )
        .unwrap();

        let noop = Interrupt::noop();
        let ctx = test_ctx(&config, &data, &noop);
        let tgt = target(data.join("plex"), data.join("plex/db"));
        let mut btrfs_stats = PrepareStats::default();
        let mut ext4_stats = PrepareStats::default();
        let unreadable_logs = capture_logs(|| {
            with_test_state(&state, || {
                warn_unreadable(
                    &ctx,
                    &tgt,
                    &data.join("plex"),
                    &io::Error::from(io::ErrorKind::PermissionDenied),
                    &mut btrfs_stats,
                );
                warn_unreadable(
                    &ctx,
                    &tgt,
                    &stack_dir,
                    &io::Error::from(io::ErrorKind::PermissionDenied),
                    &mut ext4_stats,
                );
            });
        });
        assert_eq!((btrfs_stats.incomplete, ext4_stats.incomplete), (1, 0));
        assert!(
            unreadable_logs.contains("due to permissions"),
            "{unreadable_logs}"
        );
    }
}

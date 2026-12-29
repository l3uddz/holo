//! `holo backup upload`, `holo backup ls`, `holo backup verify`, and
//! `holo backup prune` over Restic repositories.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::process::ExitCode;

use anyhow::{Context as _, Result};
use holo_config::{BackupLock, Config, Key};
use holo_log::{done, note, size, step};
use serde::Serialize;
use tracing::warn;

use crate::manifest;
use crate::rclone;
use crate::repo::{self, GroupedRun, RepoTarget, UploadPlace};
use crate::restic::Restic;
use crate::retention::{self, RemotePolicy};
use crate::run::maintenance::{
    apply_expiry_and_prune, inspect_remote_only_completeness, inspect_upload_status,
    sync_local_to_remote, verify_repo_runs,
};
use crate::run::{state, warn_leftover_local};
use crate::signals::Interrupt;
use crate::table;

/// `holo backup upload`: copies missing finished local runs in the remote
/// window to `backup_remote`, then applies remote and local retention + prune.
pub(crate) fn upload(config: &Config) -> Result<ExitCode> {
    let _lock = BackupLock::take(config.path())?;
    let interrupt = Interrupt::new(config)?;
    let (code, restic) = interrupt.finish_upload(run_upload(config, &interrupt))?;
    if code == ExitCode::SUCCESS {
        restic.cleanup_cache(config, &interrupt);
    }
    Ok(code)
}

fn run_upload(config: &Config, interrupt: &Interrupt) -> Result<(ExitCode, Restic)> {
    let host = manifest::host_name(config)?;
    let policy = RemotePolicy::from_config(config)?;
    let tz = retention::load_timezone(config.get(Key::Timezone))?;
    let remote_target = repo::remote_repo(config, &host)?;
    ensure_rclone_on_path()?;
    let chunk_size = rclone::drive_chunk_size(config, interrupt)?;
    let restic =
        Restic::prepare(config, repo::cache_dir(), chunk_size, None)?.with_prepared_temp_dir()?;

    let keep_local = repo::keep_local_count(config)?;
    if keep_local == 0 {
        note!("no local runs await upload (backup_keep_local is 0); applying remote retention");
        let code = apply_remote_only_retention(
            config,
            &restic,
            &remote_target,
            &host,
            policy,
            &tz,
            interrupt,
        )?;
        return Ok((code, restic));
    }

    let local_path = repo::local_repo_path(config)?;
    let local_target = RepoTarget::Local(local_path);
    if !repo::validate_existing(&restic, config, &local_target, interrupt)? {
        note!("no local runs of host {host} await upload; applying remote retention");
        let code = apply_remote_only_retention(
            config,
            &restic,
            &remote_target,
            &host,
            policy,
            &tz,
            interrupt,
        )?;
        return Ok((code, restic));
    }
    let sync = sync_local_to_remote(&restic, config, &host, &local_target, interrupt, None)?;
    let has_incomplete = !sync.unconfirmed_remote.is_empty() || !sync.damaged_local.is_empty();
    for time in &sync.unconfirmed_remote {
        warn!("remote run {time} is incomplete and could not be verified");
    }
    if !sync.uploaded_any && !sync.failed && !has_incomplete {
        note!("every run is on the remote");
    }
    let mut failed = sync.failed || has_incomplete;
    if let Some(protected) = sync.protected_local {
        failed |= apply_upload_local_expiry(
            config,
            &restic,
            &local_target,
            &host,
            keep_local,
            &protected,
            &sync.local_groups,
            &sync.verified_local,
            sync.remote_verification_error,
            interrupt,
        )?;
    }
    Ok((ExitCode::from(u8::from(failed)), restic))
}

fn apply_remote_only_retention(
    config: &Config,
    restic: &Restic,
    remote_target: &RepoTarget,
    host: &str,
    policy: RemotePolicy,
    tz: &jiff::tz::TimeZone,
    interrupt: &Interrupt,
) -> Result<ExitCode> {
    state::check_state_path(config)?;
    if !repo::validate_existing(restic, config, remote_target, interrupt)? {
        return Ok(ExitCode::SUCCESS);
    }
    let remote_arg = remote_target.restic_arg();
    let Some(snaps) = restic.snapshots(config, &remote_arg, Some(interrupt), None)? else {
        return Ok(ExitCode::SUCCESS);
    };
    restic.preflight_locks(config, &remote_arg, interrupt)?;
    let groups = repo::group_snapshots(snaps);
    let verified = verify_repo_runs(restic, config, &remote_arg, &groups, host, Some(interrupt))?;
    if verified.had_verification_error {
        warn!("skipping remote expiry because one or more runs could not be verified");
        return Ok(ExitCode::FAILURE);
    }
    let expired = retention::plan_remote_expiry(&verified.runs, host, policy, tz)?;
    let expired_set: BTreeSet<String> = expired.iter().cloned().collect();
    let needs_prune = state::is_prune_pending(config, true) || !expired.is_empty();
    let failed = apply_expiry_and_prune(
        restic,
        config,
        &remote_arg,
        &groups,
        &expired_set,
        host,
        needs_prune,
        true,
        interrupt,
        None,
    )?;
    if !failed {
        state::clear_prune_pending(config, true)?;
    }
    Ok(ExitCode::from(u8::from(failed)))
}

#[allow(clippy::too_many_arguments)]
fn apply_upload_local_expiry(
    config: &Config,
    restic: &Restic,
    local_target: &RepoTarget,
    host: &str,
    keep_local: usize,
    protected: &BTreeSet<String>,
    local_groups: &[GroupedRun],
    verified_local: &crate::run::maintenance::VerifiedRuns,
    remote_verification_error: bool,
    interrupt: &Interrupt,
) -> Result<bool> {
    if verified_local.had_verification_error || remote_verification_error {
        warn!("skipping local expiry because one or more runs could not be verified");
        return Ok(true);
    }
    let local_arg = local_target.restic_arg();
    let plan = retention::plan_local(&verified_local.runs, host, keep_local, protected);
    let expired_set: BTreeSet<String> = plan.expire.iter().cloned().collect();
    let needs_prune = state::is_prune_pending(config, false) || !plan.expire.is_empty();
    let local_failed = apply_expiry_and_prune(
        restic,
        config,
        &local_arg,
        local_groups,
        &expired_set,
        host,
        needs_prune,
        false,
        interrupt,
        None,
    )?;
    if !local_failed {
        state::clear_prune_pending(config, false)?;
    }
    Ok(local_failed)
}

/// `holo backup verify [--remote] [--host <host>] [--read-data | --read-data-subset <spec>]`.
pub(crate) fn verify_cmd(
    config: &Config,
    remote: bool,
    host_arg: Option<&str>,
    read_data: bool,
    read_data_subset: Option<&str>,
) -> Result<ExitCode> {
    let _lock = BackupLock::take(config.path())?;
    let interrupt = Interrupt::new(config)?;
    let target_host = match host_arg {
        Some(h) => {
            manifest::check_host_name(h)?;
            h.to_owned()
        }
        None => manifest::host_name(config)?,
    };
    let (target, leftover) = repo::select_active(config, &target_host, remote, host_arg.is_some())?;
    warn_leftover_local(config, leftover.as_deref());
    if target.is_remote() {
        ensure_rclone_on_path()?;
    }
    let restic =
        Restic::prepare(config, repo::cache_dir(), None, None)?.with_prepared_temp_dir()?;
    step!(
        "verifying backup repository {}",
        crate::restic::sanitize(config, None, restic.password(), &target.restic_arg())
    );
    let res = repo::validate_existing(&restic, config, &target, &interrupt).and_then(|_| {
        restic.check(
            config,
            &target.restic_arg(),
            read_data,
            read_data_subset,
            &interrupt,
        )
    });
    interrupt.finish("verify", res)?;
    restic.cleanup_cache(config, &interrupt);
    done!("backup repository passed verification");
    Ok(ExitCode::SUCCESS)
}

/// `holo backup prune [--remote] [--max-unused <spec>] [--dry-run]`.
pub(crate) fn prune_cmd(
    config: &Config,
    remote: bool,
    max_unused: &str,
    dry_run: bool,
) -> Result<ExitCode> {
    let _lock = BackupLock::take(config.path())?;
    let interrupt = Interrupt::new(config)?;
    let host = manifest::host_name(config)?;
    let (target, leftover) = repo::select_active(config, &host, remote, false)?;
    warn_leftover_local(config, leftover.as_deref());
    if target.is_remote() {
        ensure_rclone_on_path()?;
    }
    let chunk_size = if target.is_remote() {
        rclone::drive_chunk_size(config, &interrupt)?
    } else {
        None
    };
    let restic = Restic::prepare(config, repo::cache_dir(), chunk_size, None)?;
    let restic = if dry_run {
        restic.with_no_cache()
    } else {
        restic.with_prepared_temp_dir()?
    };
    let display_repo =
        crate::restic::sanitize(config, None, restic.password(), &target.restic_arg());
    if dry_run {
        step!("checking prune plan for backup repository {display_repo}");
    } else {
        step!("pruning backup repository {display_repo}");
    }
    let output = interrupt.finish(
        "prune",
        repo::validate_existing(&restic, config, &target, &interrupt).and_then(|exists| {
            if exists && !dry_run {
                state::mark_prune_pending(config, target.is_remote())?;
            }
            restic.prune(
                config,
                &target.restic_arg(),
                max_unused,
                dry_run,
                &interrupt,
            )
        }),
    )?;
    if !dry_run {
        state::clear_prune_pending(config, target.is_remote())?;
        restic.cleanup_cache(config, &interrupt);
    }
    report_prune_result(&output, dry_run);
    Ok(ExitCode::SUCCESS)
}

fn report_prune_result(output: &str, dry_run: bool) {
    match (dry_run, format_prune_summary(output, dry_run)) {
        (true, Some(summary)) => done!("prune dry run: {summary}"),
        (true, None) => done!("prune dry run finished"),
        (false, Some(summary)) => done!("pruned repository: {summary}"),
        (false, None) => done!("pruned repository"),
    }
}

fn format_prune_summary(output: &str, dry_run: bool) -> Option<String> {
    let freed = parse_prune_size(output, "total prune:")?;
    let remaining = parse_prune_size(output, "remaining:")?;
    let repack = parse_prune_size(output, "to repack:").filter(|s| !is_zero_size(s));
    if is_zero_size(&freed) && repack.is_none() {
        return Some(format!("nothing to free, {remaining} stored"));
    }
    let (verb, repack_verb) = if dry_run {
        ("would free", "repacks")
    } else {
        ("freed", "repacked")
    };
    Some(match repack {
        Some(repack) => format!("{verb} {freed}, leaving {remaining} ({repack_verb} {repack})"),
        None => format!("{verb} {freed}, leaving {remaining}"),
    })
}

fn parse_prune_size(output: &str, label: &str) -> Option<String> {
    let line = output
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(label))?;
    let (_, raw_size) = line.split_once('/')?;
    let collapsed = raw_size.split_whitespace().collect::<Vec<_>>().join(" ");
    (!collapsed.is_empty()).then_some(collapsed)
}

fn is_zero_size(size_text: &str) -> bool {
    size_text == "0 B"
}

/// `holo backup ls [--remote] [--host <host>] [--all] [--json]`.
pub(crate) fn ls_cmd(
    config: &Config,
    remote: bool,
    host_arg: Option<&str>,
    all: bool,
    json: bool,
) -> Result<ExitCode> {
    let host = match host_arg {
        Some(h) => {
            manifest::check_host_name(h)?;
            h.to_owned()
        }
        None => manifest::host_name(config)?,
    };
    if all {
        return ls_all(config, &host, json);
    }
    let (target, leftover) = repo::select_active(config, &host, remote, host_arg.is_some())?;
    warn_leftover_local(config, leftover.as_deref());
    if target.is_remote() {
        ensure_rclone_on_path()?;
    }
    let restic = Restic::prepare(config, repo::cache_dir(), None, None)?;
    let Some(snaps) = restic.snapshots(config, &target.restic_arg(), None, None)? else {
        return Ok(ExitCode::SUCCESS);
    };
    let raw_size = restic
        .raw_size(config, &target.restic_arg(), None, None)
        .ok()
        .flatten();
    let groups = filter_readable_host_runs(repo::group_snapshots(snaps), &host);
    let place = if target.is_remote() {
        "remote"
    } else {
        "local"
    };
    let rows: Vec<LsRow> = groups.iter().map(|g| LsRow::from_group(g, place)).collect();
    write_ls_output(&rows, false, raw_size, json)?;
    Ok(ExitCode::SUCCESS)
}

fn ls_all(config: &Config, host: &str, json: bool) -> Result<ExitCode> {
    ensure_rclone_on_path()?;
    let restic = Restic::prepare(config, repo::cache_dir(), None, None)?;
    let local_target = repo::local_repo_path(config).ok().map(RepoTarget::Local);
    let remote_target = repo::remote_repo(config, host)?;

    let local_snaps = match &local_target {
        Some(local) => restic
            .snapshots(config, &local.restic_arg(), None, None)?
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let remote_snaps = restic
        .snapshots(config, &remote_target.restic_arg(), None, None)?
        .unwrap_or_default();

    let local_groups = filter_readable_host_runs(repo::group_snapshots(local_snaps), host);
    let remote_groups = filter_readable_host_runs(repo::group_snapshots(remote_snaps), host);
    let local_by_time: BTreeMap<String, GroupedRun> = local_groups
        .into_iter()
        .map(|g| (g.time.clone(), g))
        .collect();
    let remote_by_time: BTreeMap<String, GroupedRun> = remote_groups
        .into_iter()
        .map(|g| (g.time.clone(), g))
        .collect();

    let mut times: Vec<String> = local_by_time
        .keys()
        .chain(remote_by_time.keys())
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    times.sort_by(|a, b| b.cmp(a));

    let local_arg = local_target.as_ref().map(RepoTarget::restic_arg);
    let remote_arg = remote_target.restic_arg();
    let mut rows = Vec::new();
    for time in times {
        match (local_by_time.get(&time), remote_by_time.get(&time)) {
            (Some(local), remote) => {
                let (upload_place, local_complete) = match local_arg.as_deref() {
                    Some(arg) => {
                        let check = inspect_upload_status(
                            &restic,
                            config,
                            arg,
                            Some(&remote_arg),
                            local,
                            remote,
                            None,
                        )?;
                        (check.place, check.local_complete)
                    }
                    None => (repo::classify_upload(local, remote), true),
                };
                let place = match upload_place {
                    UploadPlace::LocalOnly => "local",
                    UploadPlace::Synced => "local+remote",
                    UploadPlace::RemoteIncomplete => "local+remote(incomplete)",
                };
                let mut row = LsRow::from_group(local, place);
                if !local_complete {
                    "incomplete".clone_into(&mut row.state);
                }
                rows.push(row);
            }
            (None, Some(remote)) => {
                let mut row = LsRow::from_group(remote, "remote");
                if inspect_remote_only_completeness(
                    &restic,
                    config,
                    Some(&remote_arg),
                    remote,
                    None,
                )? != UploadPlace::Synced
                {
                    "incomplete".clone_into(&mut row.state);
                }
                rows.push(row);
            }
            (None, None) => {}
        }
    }
    write_ls_output(&rows, true, None, json)?;
    Ok(ExitCode::SUCCESS)
}

fn filter_readable_host_runs(groups: Vec<GroupedRun>, host: &str) -> Vec<GroupedRun> {
    let mut out = Vec::new();
    for group in groups {
        if group.host != host {
            continue;
        }
        if group.has_unreadable_config() {
            warn!(
                "run {} has invalid summary metadata; the list leaves it out",
                group.time
            );
            continue;
        }
        out.push(group);
    }
    out
}

#[derive(Serialize)]
struct LsJson<'a> {
    runs: &'a [LsRow],
    total_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo_bytes: Option<u64>,
}

#[derive(Serialize)]
struct LsRow {
    name: String,
    place: &'static str,
    state: String,
    apps: usize,
    bytes: u64,
    modes: Vec<String>,
}

impl LsRow {
    fn from_group(group: &GroupedRun, place: &'static str) -> Self {
        Self {
            name: group.time.clone(),
            place,
            state: group.state().display(),
            apps: group.app_count(),
            bytes: group.logical_bytes(),
            modes: group.modes(),
        }
    }
}

fn write_ls_output(
    rows: &[LsRow],
    show_place: bool,
    repo_bytes: Option<u64>,
    json: bool,
) -> Result<()> {
    let total_bytes: u64 = rows
        .iter()
        .map(|row| row.bytes)
        .fold(0, u64::saturating_add);
    let mut stdout = holo_log::stdout();
    if json {
        let payload = LsJson {
            runs: rows,
            total_bytes,
            repo_bytes,
        };
        serde_json::to_writer_pretty(&mut stdout, &payload)
            .context("failed to write JSON to stdout")?;
        writeln!(stdout)?;
        return Ok(());
    }
    if rows.is_empty() {
        return Ok(());
    }
    let now = table::now();
    let table_rows: Vec<Vec<String>> = rows
        .iter()
        .map(|row| {
            let noun = if row.apps == 1 { "app" } else { "apps" };
            let modes = if row.modes.is_empty() {
                "-".to_owned()
            } else {
                row.modes.join(",")
            };
            let mut cols = vec![table::name_and_age(&row.name, now)];
            if show_place {
                cols.push(row.place.to_owned());
            }
            cols.extend([
                row.state.clone(),
                format!("{} {noun}", row.apps),
                size(row.bytes),
                modes,
            ]);
            cols
        })
        .collect();
    holo_log::write_rows(&mut stdout, &table_rows)?;
    let noun = if rows.len() == 1 { "run" } else { "runs" };
    if let Some(stored) = repo_bytes {
        writeln!(
            stdout,
            "total  {} {noun}  {} ({} stored)",
            rows.len(),
            size(total_bytes),
            size(stored)
        )?;
    } else {
        writeln!(
            stdout,
            "total  {} {noun}  {}",
            rows.len(),
            size(total_bytes)
        )?;
    }
    Ok(())
}

pub(crate) fn ensure_rclone_on_path() -> Result<()> {
    let found = std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::metadata(dir.join("rclone"))
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    });
    anyhow::ensure!(
        found,
        "rclone is missing from PATH. Install rclone or unset backup_remote"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_prune_summary_parses_freed_remaining_and_repack() {
        let with_repack = "\
to repack:            16066 blobs / 183.756 MiB
this removes:          8000 blobs / 120.000 MiB
to delete:              500 blobs / 20.000 MiB
total prune:           8500 blobs / 140.000 MiB
remaining:           100000 blobs / 269.069 GiB
unused size after prune: 0 B (0.00% of remaining size)
";
        assert_eq!(
            format_prune_summary(with_repack, true).as_deref(),
            Some("would free 140.000 MiB, leaving 269.069 GiB (repacks 183.756 MiB)")
        );
        assert_eq!(
            format_prune_summary(with_repack, false).as_deref(),
            Some("freed 140.000 MiB, leaving 269.069 GiB (repacked 183.756 MiB)")
        );

        let delete_only = "\
to repack:             0 blobs / 0 B
total prune:           8 blobs / 5.002 MiB
remaining:            30 blobs / 5.034 MiB
";
        assert_eq!(
            format_prune_summary(delete_only, true).as_deref(),
            Some("would free 5.002 MiB, leaving 5.034 MiB")
        );
        assert_eq!(
            format_prune_summary(delete_only, false).as_deref(),
            Some("freed 5.002 MiB, leaving 5.034 MiB")
        );

        let repack_zero_freed = "\
to repack:            29 blobs / 5.035 MiB
total prune:           0 blobs / 0 B
remaining:            30 blobs / 5.034 MiB
";
        assert_eq!(
            format_prune_summary(repack_zero_freed, true).as_deref(),
            Some("would free 0 B, leaving 5.034 MiB (repacks 5.035 MiB)")
        );

        let clean = "\
to repack:             0 blobs / 0 B
total prune:           0 blobs / 0 B
remaining:            30 blobs / 40.1 MiB
";
        assert_eq!(
            format_prune_summary(clean, true).as_deref(),
            Some("nothing to free, 40.1 MiB stored")
        );
        assert_eq!(
            format_prune_summary(clean, false).as_deref(),
            Some("nothing to free, 40.1 MiB stored")
        );

        assert_eq!(format_prune_summary("done\n", true), None);
    }

    #[test]
    fn filter_readable_host_runs_drops_unreadable_and_other_hosts() {
        let good = serde_json::from_str::<crate::restic::Snapshot>(
            r#"{"id":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:1","complete_apps:1","bytes:100","modes:live"]}"#,
        )
        .unwrap();
        let app = serde_json::from_str::<crate::restic::Snapshot>(
            r#"{"id":"a1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:app","app:plex","stack:media","mode:live"]}"#,
        )
        .unwrap();
        let bad = serde_json::from_str::<crate::restic::Snapshot>(
            r#"{"id":"c2","hostname":"nuc","tags":["holo","run:20261219T030000Z","kind:config","state:failed:0"]}"#,
        )
        .unwrap();
        let other = serde_json::from_str::<crate::restic::Snapshot>(
            r#"{"id":"c3","hostname":"other","tags":["holo","run:20261218T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}"#,
        )
        .unwrap();
        let groups = repo::group_snapshots(vec![good, app, bad, other]);
        let filtered = filter_readable_host_runs(groups, "nuc");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].time, "20261220T030000Z");
    }

    #[test]
    fn ensure_rclone_on_path_requires_executable_regular_file() {
        const PROBE_ENV: &str = "HOLO_TEST_REMOTE_RCLONE_PATH";
        const EXPECT_ENV: &str = "HOLO_TEST_REMOTE_RCLONE_OK";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let expect_ok = std::env::var(EXPECT_ENV).unwrap() == "1";
            assert_eq!(ensure_rclone_on_path().is_ok(), expect_ok);
            return;
        }
        let exe = std::env::current_exe().unwrap();
        for (kind, expect_ok) in [
            ("missing", false),
            ("dir", false),
            ("nonexec", false),
            ("exec", true),
        ] {
            let bin_dir = crate::test_support::exec_tempdir();
            let rclone_path = bin_dir.path().join("rclone");
            match kind {
                "dir" => std::fs::create_dir(&rclone_path).unwrap(),
                "nonexec" => {
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::write(&rclone_path, "#!/bin/sh\n").unwrap();
                    std::fs::set_permissions(&rclone_path, std::fs::Permissions::from_mode(0o644))
                        .unwrap();
                }
                "exec" => {
                    crate::test_support::write_exec_script(&rclone_path, "#!/bin/sh\nexit 0\n");
                }
                _ => {}
            }
            let out = std::process::Command::new(&exe)
                .args([
                    "--exact",
                    "remote::tests::ensure_rclone_on_path_requires_executable_regular_file",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env("PATH", bin_dir.path())
                .env(EXPECT_ENV, if expect_ok { "1" } else { "0" })
                .env(PROBE_ENV, crate::test_support::probe_token())
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "{kind} failed:\nstdout:\n{stdout}\nstderr:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    #[test]
    fn upload_verify_prune_and_ls_work_end_to_end_with_fake_tools() {
        const PROBE_ENV: &str = "HOLO_TEST_REMOTE_CMD_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_remote_cmds_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let cache_tmp = crate::test_support::clean_tempdir();
        let cache_dir = cache_tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(cache_dir.join("holo/restic")).unwrap();
        crate::test_support::write_exec_script(&bin_root.join("restic"), FAKE_REMOTE_RESTIC);
        crate::test_support::write_exec_script(
            &bin_root.join("rclone"),
            "#!/bin/sh\nprintf '[a]\\ntype = drive\\n'\n",
        );

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "remote::tests::upload_verify_prune_and_ls_work_end_to_end_with_fake_tools",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", &cache_dir)
            .env("RESTIC_PASSWORD", "remote-pw")
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let ls_all_section = stdout
            .split("---LS-ALL-START---\n")
            .nth(1)
            .and_then(|s| s.split("---LS-ALL-END---\n").next())
            .unwrap();
        assert!(
            ls_all_section.lines().any(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                words.contains(&"20261220T030000Z")
                    && words.contains(&"local+remote")
                    && words.contains(&"complete")
            }),
            "expected synced local+remote run in ls --all:\n{ls_all_section}"
        );
        assert!(
            ls_all_section.lines().any(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                words.contains(&"20261219T030000Z")
                    && words.contains(&"remote")
                    && words.contains(&"complete")
            }),
            "expected complete remote-only run in ls --all:\n{ls_all_section}"
        );
        let fmt_section = stdout
            .split("---WRITE-LS-START---\n")
            .nth(1)
            .and_then(|s| s.split("---WRITE-LS-END---\n").next())
            .unwrap();
        assert!(
            fmt_section.contains(" 1 app ")
                && fmt_section.contains("total  1 run  100 B (50 B stored)"),
            "expected exact singular nouns in write_ls_output:\n{fmt_section}"
        );
        assert!(
            fmt_section.contains(" 2 apps ") && fmt_section.contains("total  2 runs  300 B"),
            "expected exact plural nouns in write_ls_output:\n{fmt_section}"
        );
        assert!(stdout.contains("\"total_bytes\""), "{stdout}");
    }

    const FAKE_REMOTE_RESTIC: &str = r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
cmd=""
repo=""
prev=""
forget_args=""
for a in "$@"; do
  if [ "$prev" = "-r" ]; then repo="$a"; fi
  if [ "$cmd" = "forget" ]; then
    forget_args="${forget_args:+$forget_args }$a"
  else
    case "$a" in
      cat|check|prune|snapshots|stats|forget|copy|unlock|cache|dump|list) cmd="$a" ;;
    esac
  fi
  prev="$a"
done
case "$repo" in
  /*)
    bak="${repo%/repo}"
    if [ -d "$bak" ]; then
      if [ "$cmd" = "forget" ]; then
        printf 'local:forget:%s\n' "$forget_args" >> "$bak/ops.log"
      else
        printf 'local:%s\n' "$cmd" >> "$bak/ops.log"
      fi
    fi
    ;;
  rclone:r2:bucket/*)
    case "$XDG_CACHE_HOME" in
      /*)
        if [ -d "$XDG_CACHE_HOME" ]; then
          if [ "$cmd" = "forget" ]; then
            printf 'remote:forget:%s\n' "$forget_args" >> "$XDG_CACHE_HOME/remote-ops.log"
          else
            printf 'remote:%s\n' "$cmd" >> "$XDG_CACHE_HOME/remote-ops.log"
          fi
        fi
        ;;
    esac
    ;;
esac
if [ "$cmd" = "cache" ] && [ -n "$XDG_CACHE_HOME" ] && [ -d "$XDG_CACHE_HOME" ]; then
  printf 'cache\n' >> "$XDG_CACHE_HOME/cache.log"
fi
scen=""
if [ -n "$XDG_CACHE_HOME" ] && [ -f "$XDG_CACHE_HOME/scenario" ]; then
  IFS= read -r scen < "$XDG_CACHE_HOME/scenario"
fi
case "$cmd" in
  cat) printf '{"version":2,"id":"id-rem"}\n'; exit 0 ;;
  check|unlock|cache|forget|list) exit 0 ;;
  copy)
    if [ "$scen" = "copy-fail" ]; then printf 'copy failed\n' >&2; exit 1; fi
    if [ -n "$XDG_CACHE_HOME" ] && [ -d "$XDG_CACHE_HOME" ]; then
      printf '1\n' > "$XDG_CACHE_HOME/copied"
    fi
    exit 0
    ;;
  prune)
    if [ "$scen" = "remote-prune-fail" ] && [ "${repo#rclone:}" != "$repo" ]; then
      printf 'remote prune boom\n' >&2; exit 1
    fi
    if [ "$scen" = "local-prune-fail" ] && [ "${repo#rclone:}" = "$repo" ]; then
      printf 'local prune boom\n' >&2; exit 1
    fi
    printf 'to repack: 0 blobs / 0 B\ntotal prune: 1 blobs / 4.000 KiB\nremaining: 10 blobs / 1.000 MiB\n'
    exit 0
    ;;
  stats) printf '{"total_size":2048}\n'; exit 0 ;;
  dump)
    t="20261220T030000Z"
    want_app=0
    is_manifest=0
    for a in "$@"; do
      if [ "$a" = "rc2" ] || [ "$a" = "c2" ]; then t="20261219T030000Z"; fi
      if [ "$a" = "rc_bad" ]; then t="20261221T030000Z"; want_app=1; fi
      if [ "$a" = "c_bad" ]; then t="20261218T030000Z"; want_app=1; fi
      if [ "$a" = "/manifest.toml" ]; then is_manifest=1; fi
    done
    if [ "$is_manifest" = "0" ]; then exit 1; fi
    printf 'format = 2\nversion = "0.32.0"\ntime = "%s"\nhost = "nuc"\ndata_dir = "/data"\ndefault_stacks_dir = true\nuid = 1000\ngid = 1000\nstacks = []\n\n[[archives]]\nkind = "config"\nname = "holo"\nmode = "live"\nsize = 0\nbytes_read = 0\nfiles = 0\nrules = []\nskipped = []\nstatus = "complete"\n' "$t"
    if [ "$want_app" = "1" ]; then
      printf '\n[[archives]]\nkind = "app"\nname = "plex"\nstack = "media"\nmode = "live"\nsize = 0\nbytes_read = 0\nfiles = 0\nrules = []\nskipped = []\nstatus = "complete"\n'
    fi
    exit 0
    ;;
  snapshots)
    case "$scen:$repo" in
      one-remote:rclone:*|remote-prune-fail:rclone:*)
        printf '[{"id":"rc1","original":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
        exit 0
        ;;
      need-copy:rclone:*)
        if [ -f "$XDG_CACHE_HOME/copied" ]; then
          printf '[{"id":"rc1","original":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
        else
          printf '[]\n'
        fi
        exit 0
        ;;
      copy-fail:rclone:*)
        printf '[]\n'
        exit 0
        ;;
      unconfirmed-remote:rclone:*)
        printf '[{"id":"rc1","original":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},{"id":"rc_bad","hostname":"nuc","tags":["holo","run:20261221T030000Z","kind:config","state:complete","apps:1","complete_apps:1","bytes:0","modes:live"]}]\n'
        exit 0
        ;;
      damaged-local:/*)
        printf '[{"id":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},{"id":"c_bad","hostname":"nuc","tags":["holo","run:20261218T030000Z","kind:config","state:complete","apps:1","complete_apps:1","bytes:0","modes:live"]}]\n'
        exit 0
        ;;
      damaged-local:rclone:*)
        printf '[{"id":"rc1","original":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
        exit 0
        ;;
      local-prune-fail:/*)
        printf '[{"id":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},{"id":"c2","hostname":"nuc","tags":["holo","run:20261219T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
        exit 0
        ;;
      local-prune-fail:rclone:*)
        printf '[{"id":"rc1","original":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},{"id":"rc2","original":"c2","hostname":"nuc","tags":["holo","run:20261219T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
        exit 0
        ;;
      *:rclone:*)
        printf '[{"id":"rc1","original":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},{"id":"rc2","hostname":"nuc","tags":["holo","run:20261219T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
        exit 0
        ;;
      *)
        printf '[{"id":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}]\n'
        exit 0
        ;;
    esac
    ;;
esac
exit 1
"#;

    fn run_remote_cmds_probe(root: &std::path::Path) {
        let bak = root.join("bak");
        let rem = std::path::PathBuf::from(std::env::var_os("XDG_CACHE_HOME").unwrap());
        std::fs::create_dir_all(bak.join("repo")).unwrap();
        std::fs::write(bak.join("repo/config"), "{}").unwrap();
        let cfg = Config::load_from(root.join("config.toml"), |k| match k {
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_KEEP_LOCAL" | "HOLO_BACKUP_KEEP_REMOTE" => Some("1".to_owned()),
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".to_owned()),
            "HOLO_HOSTNAME" => Some("nuc".to_owned()),
            _ => None,
        })
        .unwrap();
        let direct_cfg = Config::load_from(root.join("direct.toml"), |k| match k {
            "HOLO_BACKUP_KEEP_LOCAL" => Some("0".to_owned()),
            "HOLO_BACKUP_KEEP_REMOTE" => Some("1".to_owned()),
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".to_owned()),
            "HOLO_HOSTNAME" => Some("nuc".to_owned()),
            _ => None,
        })
        .unwrap();

        assert_eq!(
            verify_cmd(&cfg, false, None, false, None).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(
            verify_cmd(&cfg, true, Some("nuc"), true, None).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(
            prune_cmd(&cfg, false, "5%", true).unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!state::is_prune_pending(&cfg, false));
        assert_eq!(
            prune_cmd(&cfg, false, "5%", false).unwrap(),
            ExitCode::SUCCESS
        );
        assert!(!state::is_prune_pending(&cfg, false));

        verify_remote_ls_and_upload(&cfg, &direct_cfg, &rem);
    }

    fn verify_remote_ls_and_upload(cfg: &Config, direct_cfg: &Config, rem: &std::path::Path) {
        assert_eq!(
            ls_cmd(cfg, false, None, false, false).unwrap(),
            ExitCode::SUCCESS
        );
        println!("---LS-ALL-START---");
        assert_eq!(
            ls_cmd(cfg, false, None, true, false).unwrap(),
            ExitCode::SUCCESS
        );
        println!("---LS-ALL-END---");
        assert_eq!(
            ls_cmd(cfg, false, None, true, true).unwrap(),
            ExitCode::SUCCESS
        );

        println!("---WRITE-LS-START---");
        let one_row = vec![LsRow {
            name: "20261220T030000Z".into(),
            place: "local",
            state: "complete".into(),
            apps: 1,
            bytes: 100,
            modes: vec!["live".into()],
        }];
        write_ls_output(&one_row, false, Some(50), false).unwrap();
        let two_rows = vec![
            LsRow {
                name: "20261220T030000Z".into(),
                place: "local+remote",
                state: "complete".into(),
                apps: 2,
                bytes: 200,
                modes: Vec::new(),
            },
            LsRow {
                name: "20261219T030000Z".into(),
                place: "local",
                state: "complete".into(),
                apps: 1,
                bytes: 100,
                modes: vec!["live".into()],
            },
        ];
        write_ls_output(&two_rows, true, None, false).unwrap();
        write_ls_output(&[], false, None, false).unwrap();
        println!("---WRITE-LS-END---");

        let ((), prune_logs) = crate::test_support::capture_logs(|| {
            report_prune_result("done\n", true);
            report_prune_result("done\n", false);
        });
        assert!(
            prune_logs.contains("prune dry run finished"),
            "{prune_logs}"
        );
        assert!(prune_logs.contains("pruned repository"), "{prune_logs}");

        let before_direct = std::fs::read_to_string(rem.join("remote-ops.log")).unwrap_or_default();
        let before_cache = std::fs::read_to_string(rem.join("cache.log")).unwrap_or_default();
        assert_eq!(upload(direct_cfg).unwrap(), ExitCode::SUCCESS);
        let after_direct = std::fs::read_to_string(rem.join("remote-ops.log")).unwrap();
        let after_cache = std::fs::read_to_string(rem.join("cache.log")).unwrap_or_default();
        assert!(
            after_cache.len() > before_cache.len(),
            "upload must clean restic cache on success"
        );
        assert_remote_ops_log(cfg, &after_direct[before_direct.len()..]);

        verify_upload_matrix(cfg, rem);
        verify_remote_only_and_local_expiry(cfg, direct_cfg, rem);
    }

    fn verify_upload_matrix(cfg: &Config, rem: &std::path::Path) {
        let absent_cfg = Config::load_from(cfg.path().with_file_name("absent.toml"), |k| match k {
            "HOLO_BACKUP_DIR" => Some(
                cfg.path()
                    .parent()
                    .unwrap()
                    .join("no-local-repo")
                    .display()
                    .to_string(),
            ),
            "HOLO_BACKUP_KEEP_LOCAL" | "HOLO_BACKUP_KEEP_REMOTE" => Some("1".to_owned()),
            "HOLO_BACKUP_REMOTE" => Some("r2:bucket".to_owned()),
            "HOLO_HOSTNAME" => Some("nuc".to_owned()),
            _ => None,
        })
        .unwrap();
        let before_absent = std::fs::read_to_string(rem.join("remote-ops.log")).unwrap_or_default();
        let absent_code = upload(&absent_cfg).unwrap();
        let after_absent = std::fs::read_to_string(rem.join("remote-ops.log")).unwrap();
        let (synced_res, synced_logs) = crate::test_support::capture_logs(|| upload(cfg));

        std::fs::write(rem.join("scenario"), "need-copy").unwrap();
        let (copy_res, copy_logs) = crate::test_support::capture_logs(|| upload(cfg));
        let copied = rem.join("copied").exists();
        let _ = std::fs::remove_file(rem.join("copied"));

        assert_eq!(
            (
                absent_code,
                after_absent[before_absent.len()..]
                    .lines()
                    .any(|line| line == "remote:forget:--retry-lock 30s rc2"),
                synced_res.unwrap(),
                synced_logs.contains("every run is on the remote"),
                copy_res.unwrap(),
                !copy_logs.contains("every run is on the remote"),
                copied,
            ),
            (
                ExitCode::SUCCESS,
                true,
                ExitCode::SUCCESS,
                true,
                ExitCode::SUCCESS,
                true,
                true,
            )
        );
        verify_upload_failure_scenarios(cfg, rem);
    }

    fn verify_upload_failure_scenarios(cfg: &Config, rem: &std::path::Path) {
        std::fs::write(rem.join("scenario"), "copy-fail").unwrap();
        let cache_before_fail = std::fs::read_to_string(rem.join("cache.log")).unwrap_or_default();
        let (fail_res, fail_logs) = crate::test_support::capture_logs(|| upload(cfg));
        let cache_after_fail = std::fs::read_to_string(rem.join("cache.log")).unwrap_or_default();

        std::fs::write(rem.join("scenario"), "unconfirmed-remote").unwrap();
        let (unc_res, unc_logs) = crate::test_support::capture_logs(|| upload(cfg));

        std::fs::write(rem.join("scenario"), "damaged-local").unwrap();
        let (dmg_res, dmg_logs) = crate::test_support::capture_logs(|| upload(cfg));

        std::fs::write(rem.join("scenario"), "local-prune-fail").unwrap();
        let (lpf_res, _) = crate::test_support::capture_logs(|| upload(cfg));
        let _ = std::fs::remove_file(rem.join("scenario"));
        state::clear_prune_pending(cfg, false).unwrap();

        assert_eq!(
            [
                fail_res.unwrap() == ExitCode::FAILURE,
                !fail_logs.contains("every run is on the remote"),
                cache_after_fail == cache_before_fail,
                unc_res.unwrap() == ExitCode::FAILURE,
                unc_logs.contains("is incomplete and could not be verified"),
                !unc_logs.contains("every run is on the remote"),
                dmg_res.unwrap() == ExitCode::FAILURE,
                !dmg_logs.contains("every run is on the remote"),
                lpf_res.unwrap() == ExitCode::FAILURE,
            ],
            [true; 9]
        );
    }

    fn verify_remote_only_and_local_expiry(
        cfg: &Config,
        direct_cfg: &Config,
        rem: &std::path::Path,
    ) {
        let restic = Restic::prepare(cfg, repo::cache_dir(), None, None).unwrap();
        let interrupt = Interrupt::new(cfg).unwrap();
        let remote_target = repo::remote_repo(direct_cfg, "nuc").unwrap();
        let policy = RemotePolicy::from_config(direct_cfg).unwrap();
        let tz = retention::load_timezone(direct_cfg.get(Key::Timezone)).unwrap();

        std::fs::write(rem.join("scenario"), "one-remote").unwrap();
        let before = std::fs::read_to_string(rem.join("remote-ops.log")).unwrap_or_default();
        assert_eq!(
            apply_remote_only_retention(
                direct_cfg,
                &restic,
                &remote_target,
                "nuc",
                policy,
                &tz,
                &interrupt,
            )
            .unwrap(),
            ExitCode::SUCCESS
        );
        let after_noop = std::fs::read_to_string(rem.join("remote-ops.log")).unwrap();
        assert!(!after_noop[before.len()..].contains("remote:prune"));

        state::mark_prune_pending(direct_cfg, true).unwrap();
        assert_eq!(
            apply_remote_only_retention(
                direct_cfg,
                &restic,
                &remote_target,
                "nuc",
                policy,
                &tz,
                &interrupt,
            )
            .unwrap(),
            ExitCode::SUCCESS
        );
        let after_pend = std::fs::read_to_string(rem.join("remote-ops.log")).unwrap();
        assert!(after_pend[after_noop.len()..].contains("remote:prune"));
        assert!(!state::is_prune_pending(direct_cfg, true));

        std::fs::write(rem.join("scenario"), "remote-prune-fail").unwrap();
        state::mark_prune_pending(direct_cfg, true).unwrap();
        assert_eq!(
            apply_remote_only_retention(
                direct_cfg,
                &restic,
                &remote_target,
                "nuc",
                policy,
                &tz,
                &interrupt,
            )
            .unwrap(),
            ExitCode::FAILURE
        );
        assert!(state::is_prune_pending(direct_cfg, true));
        state::clear_prune_pending(direct_cfg, true).unwrap();
        let _ = std::fs::remove_file(rem.join("scenario"));

        verify_apply_upload_local_expiry_cases(cfg, &restic, rem, &interrupt);
    }

    fn verify_apply_upload_local_expiry_cases(
        cfg: &Config,
        restic: &Restic,
        rem: &std::path::Path,
        interrupt: &Interrupt,
    ) {
        let local_target = RepoTarget::Local(repo::local_repo_path(cfg).unwrap());
        let snaps: Vec<crate::restic::Snapshot> = serde_json::from_str(
            r#"[
              {"id":"c1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},
              {"id":"c2","hostname":"nuc","tags":["holo","run:20261219T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}
            ]"#,
        )
        .unwrap();
        let groups = repo::group_snapshots(snaps);
        let run1 = retention::RepoRun {
            time: "20261220T030000Z".into(),
            host: "nuc".into(),
            health: retention::RunHealth::Healthy,
        };
        let run2 = retention::RepoRun {
            time: "20261219T030000Z".into(),
            host: "nuc".into(),
            health: retention::RunHealth::Healthy,
        };
        let one_verified = crate::run::maintenance::VerifiedRuns {
            runs: vec![run1.clone()],
            ..Default::default()
        };
        let two_verified = crate::run::maintenance::VerifiedRuns {
            runs: vec![run1.clone(), run2],
            ..Default::default()
        };
        let err_verified = crate::run::maintenance::VerifiedRuns {
            runs: vec![run1],
            had_verification_error: true,
            ..Default::default()
        };
        let empty = BTreeSet::new();
        let ops_path = cfg.backup_dir().unwrap().join("ops.log");
        let run_case = |verified: &crate::run::maintenance::VerifiedRuns, remote_err: bool| {
            apply_upload_local_expiry(
                cfg,
                restic,
                &local_target,
                "nuc",
                1,
                &empty,
                &groups,
                verified,
                remote_err,
                interrupt,
            )
            .unwrap()
        };

        let before = std::fs::read_to_string(&ops_path).unwrap_or_default();
        let local_err_failed = run_case(&err_verified, false);
        let remote_err_failed = run_case(&one_verified, true);
        let noop_failed = run_case(&one_verified, false);
        let after_noop = std::fs::read_to_string(&ops_path).unwrap_or_default();

        let exp_failed = run_case(&two_verified, false);
        let after_exp = std::fs::read_to_string(&ops_path).unwrap();

        state::mark_prune_pending(cfg, false).unwrap();
        let pend_failed = run_case(&one_verified, false);
        let after_pend = std::fs::read_to_string(&ops_path).unwrap();
        let cleared_after_ok = !state::is_prune_pending(cfg, false);

        std::fs::write(rem.join("scenario"), "local-prune-fail").unwrap();
        state::mark_prune_pending(cfg, false).unwrap();
        let prune_err_failed = run_case(&one_verified, false);
        let kept_after_fail = state::is_prune_pending(cfg, false);
        state::clear_prune_pending(cfg, false).unwrap();
        let _ = std::fs::remove_file(rem.join("scenario"));

        let exp_ops: Vec<&str> = after_exp[after_noop.len()..].lines().collect();
        assert_eq!(
            [
                local_err_failed,
                remote_err_failed,
                !noop_failed,
                !after_noop[before.len()..].contains("local:prune"),
                !exp_failed,
                exp_ops == ["local:forget:--retry-lock 30s c2", "local:prune"],
                !pend_failed,
                after_pend[after_exp.len()..].contains("local:prune"),
                cleared_after_ok,
                prune_err_failed,
                kept_after_fail,
            ],
            [true; 11]
        );
    }

    fn assert_remote_ops_log(cfg: &Config, direct_remote_ops: &str) {
        let local_ops = std::fs::read_to_string(cfg.backup_dir().unwrap().join("ops.log")).unwrap();
        for expected in ["local:check", "local:prune"] {
            assert!(
                local_ops.lines().any(|line| line == expected),
                "missing {expected} in:\n{local_ops}"
            );
        }
        for expected in ["remote:forget:--retry-lock 30s rc2", "remote:prune"] {
            assert!(
                direct_remote_ops.lines().any(|line| line == expected),
                "missing {expected} in direct upload log:\n{direct_remote_ops}"
            );
        }
    }
}

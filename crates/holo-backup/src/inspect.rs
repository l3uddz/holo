//! Inspecting and removing Restic backup runs: `holo backup show` and `holo backup rm`.

use std::collections::BTreeSet;
use std::io;
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{BackupLock, Config};
use holo_log::done;
use serde::Serialize;

use crate::config_snapshot;
use crate::manifest::{self, Archive, Kind, Manifest, Status, is_timestamp};
use crate::rclone;
use crate::remote;
use crate::repo::{self, GroupedRun};
use crate::restic::{self, Restic, Snapshot};
use crate::run::{maintenance, state, warn_leftover_local};
use crate::signals::Interrupt;
use crate::table;

/// `holo backup show [RUN] [--remote] [--host <host>] [--json]`: print
/// manifest details of a finished run on stdout without taking `backup.lock`.
pub(crate) fn show(
    config: &Config,
    run: &str,
    remote_flag: bool,
    host_arg: Option<&str>,
    json: bool,
) -> Result<ExitCode> {
    let target_host = match host_arg {
        Some(h) => {
            manifest::check_host_name(h)?;
            h.to_owned()
        }
        None => manifest::host_name(config)?,
    };
    let (target, leftover) =
        repo::select_active(config, &target_host, remote_flag, host_arg.is_some())?;
    warn_leftover_local(config, leftover.as_deref());
    if target.is_remote() {
        remote::ensure_rclone_on_path()?;
    }
    let restic = Restic::prepare(config, repo::cache_dir(), None, None)?;
    let repo_arg = target.restic_arg();
    let snaps = restic
        .snapshots(config, &repo_arg, None, None)?
        .unwrap_or_default();
    let groups = repo::group_snapshots(snaps);
    let PublishedRun {
        group, manifest, ..
    } = load_published_run(&restic, config, &repo_arg, &groups, &target_host, run, None)?;
    let cfg_snap = group
        .config
        .as_ref()
        .context("run has no promoted config snapshot")?;
    let extra_secrets =
        config_snapshot::snapshot_env_secrets(&restic, config, &repo_arg, &cfg_snap.id, None)?;
    let _archived_mask = holo_log::mask_secrets(extra_secrets.clone());
    let mask = |text: &str| mask_with_secrets(config, restic.password(), &extra_secrets, text);

    let mut out = holo_log::stdout();
    let res = if json {
        write_run_json(&mut out, &group.time, &manifest, mask)
    } else {
        write_run(&mut out, &group.time, &manifest, table::now(), mask)
            .context("failed to write to stdout")
    };
    crate::mask_command_error(res)?;
    Ok(ExitCode::SUCCESS)
}

/// `holo backup rm <RUN> [--remote]`: unpublish, forget, and prune a run of
/// this host in the active repository.
pub(crate) fn rm(config: &Config, run: &str, remote_flag: bool) -> Result<ExitCode> {
    check_run_name(run)?;
    let _lock = BackupLock::take(config.path())?;
    let interrupt = Interrupt::new(config)?;
    let (code, restic) =
        interrupt.finish("remove", run_rm(config, run, remote_flag, &interrupt))?;
    if code == ExitCode::SUCCESS {
        restic.cleanup_cache(config, &interrupt);
    }
    Ok(code)
}

fn run_rm(
    config: &Config,
    run: &str,
    remote_flag: bool,
    interrupt: &Interrupt,
) -> Result<(ExitCode, Restic)> {
    let host = manifest::host_name(config)?;
    let (target, leftover) = repo::select_active(config, &host, remote_flag, false)?;
    warn_leftover_local(config, leftover.as_deref());
    if target.is_remote() {
        remote::ensure_rclone_on_path()?;
    }
    let chunk_size = if target.is_remote() {
        rclone::drive_chunk_size(config, interrupt)?
    } else {
        None
    };
    let restic =
        Restic::prepare(config, repo::cache_dir(), chunk_size, None)?.with_prepared_temp_dir()?;
    let repo_arg = target.restic_arg();
    repo::validate_existing(&restic, config, &target, interrupt)?;
    let snaps = restic
        .snapshots(config, &repo_arg, Some(interrupt), None)?
        .unwrap_or_default();
    let groups = repo::group_snapshots(snaps);
    ensure!(
        groups.iter().any(|g| g.host == host && g.time == run),
        "no backup run `{run}` for host {host} in {repo_arg}"
    );
    let failed = maintenance::remove_run_and_prune(&maintenance::RemoveRun {
        restic: &restic,
        config,
        target: &target,
        groups: &groups,
        run,
        host: &host,
        interrupt,
    })?;
    if failed {
        bail!("could not remove run {run} from {repo_arg}");
    }
    state::clear_prune_pending(config, target.is_remote())?;
    done!(
        "removed run {run} from {}",
        restic::sanitize(config, None, restic.password(), &repo_arg)
    );
    Ok((ExitCode::SUCCESS, restic))
}

/// Result of resolving a published run, including any candidates that failed
/// manifest verification while scanning for `"latest"`.
pub(crate) struct PublishedRun<'a> {
    pub group: &'a GroupedRun,
    pub manifest: Manifest,
    pub rejected_runs: BTreeSet<String>,
}

/// Resolves `run` (`"latest"` or a timestamp) for `host` and validates its
/// `/manifest.toml` completed apps against the snapshots actually present in
/// the repository so equal-count orphan replacements cannot pass as finished.
pub(crate) fn load_published_run<'a>(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    groups: &'a [GroupedRun],
    host: &str,
    run: &str,
    interrupt: Option<&Interrupt>,
) -> Result<PublishedRun<'a>> {
    if run == "latest" {
        let mut rejected_runs = BTreeSet::new();
        for candidate in groups.iter().filter(|g| g.host == host && g.is_published()) {
            if let Some(manifest) =
                verify_group_manifest(restic, config, repo_arg, candidate, interrupt)?
            {
                return Ok(PublishedRun {
                    group: candidate,
                    manifest,
                    rejected_runs,
                });
            }
            rejected_runs.insert(candidate.time.clone());
        }
        bail!("no finished backup runs for host {host}");
    }
    ensure!(
        is_timestamp(run.as_bytes()),
        "expected `latest` or a run timestamp (YYYYMMDDTHHMMSSZ), not `{run}`"
    );
    let group = groups
        .iter()
        .find(|g| g.host == host && g.time == run)
        .with_context(|| format!("backup run `{run}` not found for host {host}"))?;
    ensure!(
        group.is_published(),
        "backup run `{run}` is incomplete and cannot be inspected or restored"
    );
    let manifest = verify_group_manifest(restic, config, repo_arg, group, interrupt)?
        .with_context(|| {
            format!("backup run `{run}` is incomplete and cannot be inspected or restored")
        })?;
    Ok(PublishedRun {
        group,
        manifest,
        rejected_runs: BTreeSet::new(),
    })
}

pub(crate) fn verify_group_manifest(
    restic: &Restic,
    config: &Config,
    repo_arg: &str,
    group: &GroupedRun,
    interrupt: Option<&Interrupt>,
) -> Result<Option<Manifest>> {
    if !group.extra_configs.is_empty() {
        return Ok(None);
    }
    let Some(cfg_snap) = group.config.as_ref() else {
        return Ok(None);
    };
    let Some(tags) = group.config_tags.as_ref() else {
        return Ok(None);
    };
    let manifest_bytes =
        restic.dump(config, repo_arg, &cfg_snap.id, "/manifest.toml", interrupt)?;
    let manifest_text =
        std::str::from_utf8(&manifest_bytes).context("manifest.toml is not UTF-8")?;
    let mut manifest = Manifest::parse(manifest_text)?;
    if !maintenance::run_matches_manifest_apps(group, &manifest, tags) {
        return Ok(None);
    }
    enrich_config_archive(&mut manifest, cfg_snap);
    Ok(Some(manifest))
}

pub(crate) fn enrich_config_archive(manifest: &mut Manifest, cfg_snap: &Snapshot) {
    if let Some(cfg_entry) = manifest
        .archives
        .iter_mut()
        .find(|archive| archive.kind == Kind::Config)
    {
        cfg_entry.snapshot_id = Some(cfg_snap.id.clone());
        cfg_entry.canonical_id = Some(cfg_snap.canonical_id().to_owned());
        if let Some(summary) = &cfg_snap.summary {
            cfg_entry.size = summary.data_added_packed;
            if summary.total_bytes_processed > 0 {
                cfg_entry.bytes_read = summary.total_bytes_processed;
            }
        }
    }
}

fn mask_with_secrets(config: &Config, password: &str, extra: &[String], text: &str) -> String {
    let env_pass = std::env::var("RESTIC_PASSWORD").unwrap_or_default();
    let mut secrets = config.secret_values();
    if !password.is_empty() {
        secrets.push(password);
    }
    if !env_pass.is_empty() {
        secrets.push(&env_pass);
    }
    secrets.extend(
        extra
            .iter()
            .map(String::as_str)
            .filter(|secret| !secret.is_empty()),
    );
    holo_config::mask_in_text(text, &secrets)
}

fn check_run_name(run: &str) -> Result<()> {
    ensure!(
        is_timestamp(run.as_bytes()),
        "expected a run timestamp (YYYYMMDDTHHMMSSZ), not `{run}`"
    );
    Ok(())
}

#[derive(Serialize)]
struct ShowJson<'a> {
    run: &'a str,
    time: &'a str,
    state: String,
    host: String,
    version: &'a str,
    format: u32,
    data_dir: String,
    uid: u32,
    gid: u32,
    stacks: Vec<String>,
    total_bytes: u64,
    total_added_bytes: u64,
    archives: Vec<ArchiveJson<'a>>,
}

#[derive(Serialize)]
struct ArchiveJson<'a> {
    target: String,
    kind: Kind,
    name: String,
    stack: Option<String>,
    status: Status,
    mode: &'a str,
    snapshot_id: Option<&'a str>,
    canonical_id: Option<&'a str>,
    size: u64,
    bytes_read: u64,
    files: u64,
    warnings: u64,
    rules: Vec<RuleJson>,
    skipped: Vec<String>,
    error: Option<String>,
}

#[derive(Serialize)]
struct RuleJson {
    pattern: String,
    source: String,
}

fn write_run_json(
    out: &mut impl io::Write,
    name: &str,
    manifest: &Manifest,
    mask: impl Fn(&str) -> String,
) -> Result<()> {
    let total_bytes = manifest
        .archives
        .iter()
        .map(|archive| archive.bytes_read)
        .fold(0_u64, u64::saturating_add);
    let total_added_bytes = manifest
        .archives
        .iter()
        .map(|archive| archive.size)
        .fold(0_u64, u64::saturating_add);
    let archives = manifest
        .archives
        .iter()
        .map(|archive| ArchiveJson {
            target: mask(&archive_target(archive)),
            kind: archive.kind,
            name: mask(&archive.name),
            stack: archive.stack.as_deref().map(&mask),
            status: archive.status,
            mode: &archive.mode,
            snapshot_id: archive.snapshot_id.as_deref(),
            canonical_id: archive.canonical_id.as_deref(),
            size: archive.size,
            bytes_read: archive.bytes_read,
            files: archive.files,
            warnings: archive.warnings,
            rules: archive
                .rules
                .iter()
                .map(|rule| RuleJson {
                    pattern: mask(&rule.pattern),
                    source: mask(&rule.source),
                })
                .collect(),
            skipped: archive
                .skipped
                .iter()
                .map(|path| mask(&path.display().to_string()))
                .collect(),
            error: archive.error.as_deref().map(&mask),
        })
        .collect();
    let payload = ShowJson {
        run: name,
        time: &manifest.time,
        state: run_state(manifest),
        host: mask(&manifest.host),
        version: &manifest.version,
        format: manifest.format,
        data_dir: mask(&manifest.data_dir.display().to_string()),
        uid: manifest.uid,
        gid: manifest.gid,
        stacks: manifest.stacks.iter().map(|s| mask(&s.name)).collect(),
        total_bytes,
        total_added_bytes,
        archives,
    };
    serde_json::to_writer_pretty(&mut *out, &payload).context("failed to write JSON to stdout")?;
    writeln!(out)?;
    Ok(())
}

fn write_run(
    out: &mut impl io::Write,
    name: &str,
    manifest: &Manifest,
    now: u64,
    mask: impl Fn(&str) -> String,
) -> io::Result<()> {
    let total_logical = manifest
        .archives
        .iter()
        .map(|archive| archive.bytes_read)
        .fold(0_u64, u64::saturating_add);
    let total_added = manifest
        .archives
        .iter()
        .map(|archive| archive.size)
        .fold(0_u64, u64::saturating_add);
    let header = vec![
        row("run", name.to_owned()),
        row("time", table::name_and_age(&manifest.time, now)),
        row("state", run_state(manifest)),
        row("host", mask(&manifest.host)),
        row(
            "holo",
            format!("{} (format {})", manifest.version, manifest.format),
        ),
        row("data_dir", mask(&manifest.data_dir.display().to_string())),
        row("owner", format!("{}:{}", manifest.uid, manifest.gid)),
        row("stacks", stacks_list(manifest, &mask)),
        row(
            "total",
            format!(
                "{} added / {}",
                holo_log::size(total_added),
                holo_log::size(total_logical)
            ),
        ),
    ];
    holo_log::write_rows(out, &header)?;
    if manifest.archives.is_empty() {
        return Ok(());
    }
    writeln!(out)?;
    let archives: Vec<Vec<String>> = manifest
        .archives
        .iter()
        .map(|archive| archive_row(archive, &mask))
        .collect();
    holo_log::write_rows(out, &archives)?;
    write_details(out, &manifest.archives, &mask)
}

fn row(key: &str, value: String) -> Vec<String> {
    vec![key.to_owned(), value]
}

fn run_state(manifest: &Manifest) -> String {
    let failed = manifest
        .archives
        .iter()
        .filter(|archive| archive.status == Status::Failed)
        .count();
    if failed == 0 {
        "complete".to_owned()
    } else {
        format!("failed: {failed}")
    }
}

fn stacks_list(manifest: &Manifest, mask: &impl Fn(&str) -> String) -> String {
    if manifest.stacks.is_empty() {
        return "-".to_owned();
    }
    manifest
        .stacks
        .iter()
        .map(|stack| mask(&stack.name))
        .collect::<Vec<_>>()
        .join(", ")
}

fn archive_target(archive: &Archive) -> String {
    match archive.kind {
        Kind::Config => "config".to_owned(),
        Kind::App => archive.stack.as_deref().map_or_else(
            || archive.name.clone(),
            |stack| format!("{stack}/{}", archive.name),
        ),
    }
}

fn short_id(id: Option<&str>) -> String {
    match id {
        Some(full) => full.chars().take(8).collect(),
        None => "-".to_owned(),
    }
}

fn archive_row(archive: &Archive, mask: &impl Fn(&str) -> String) -> Vec<String> {
    let status = match archive.status {
        Status::Complete => "complete",
        Status::Failed => "failed",
    };
    let files = if archive.files == 1 {
        "1 file".to_owned()
    } else {
        format!("{} files", archive.files)
    };
    vec![
        mask(&archive_target(archive)),
        status.to_owned(),
        archive.mode.clone(),
        short_id(archive.snapshot_id.as_deref()),
        format!("+{}", holo_log::size(archive.size)),
        holo_log::size(archive.bytes_read),
        files,
    ]
}

fn write_details(
    out: &mut impl io::Write,
    archives: &[Archive],
    mask: &impl Fn(&str) -> String,
) -> io::Result<()> {
    let mut separated = false;
    for archive in archives {
        if !has_details(archive) {
            continue;
        }
        if !separated {
            writeln!(out)?;
            separated = true;
        }
        let target = mask(&archive_target(archive));
        if let Some(err) = &archive.error {
            writeln!(out, "{target} error: {}", mask(err))?;
        }
        if archive.warnings > 0 {
            writeln!(out, "{target} warnings: {}", archive.warnings)?;
        }
        for rule in &archive.rules {
            writeln!(
                out,
                "{target} exclude: {} ({})",
                mask(&rule.pattern),
                mask(&rule.source)
            )?;
        }
        for skipped in &archive.skipped {
            writeln!(
                out,
                "{target} skipped: {}",
                mask(&skipped.display().to_string())
            )?;
        }
    }
    Ok(())
}

fn has_details(archive: &Archive) -> bool {
    archive.error.is_some()
        || archive.warnings > 0
        || !archive.rules.is_empty()
        || !archive.skipped.is_empty()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::manifest::{Rule, Stack, run_seconds};

    fn sample_manifest() -> Manifest {
        Manifest {
            format: 2,
            version: "0.29.0".into(),
            time: "20261201T030000Z".into(),
            host: "example-host".into(),
            data_dir: PathBuf::from("/srv/data"),
            stacks_dir: Some(PathBuf::from("/srv/stacks")),
            default_stacks_dir: false,
            uid: 1000,
            gid: 1000,
            stacks: vec![
                Stack {
                    name: "infra".into(),
                    path: PathBuf::from("/srv/stacks/infra"),
                    relative: Some(PathBuf::from("infra")),
                    labels_unread: false,
                },
                Stack {
                    name: "apps".into(),
                    path: PathBuf::from("/srv/stacks/apps"),
                    relative: Some(PathBuf::from("apps")),
                    labels_unread: false,
                },
            ],
            archives: vec![
                Archive {
                    kind: Kind::Config,
                    name: "holo".into(),
                    stack: None,
                    mode: "live".into(),
                    snapshot_id: Some("11111111aaaa".into()),
                    canonical_id: Some("00000000aaaa".into()),
                    size: 2048,
                    bytes_read: 4096,
                    files: 5,
                    warnings: 0,
                    rules: Vec::new(),
                    skipped: vec![PathBuf::from("apps/secret.unreadable")],
                    status: Status::Complete,
                    error: None,
                    failure_stage: None,
                },
                Archive {
                    kind: Kind::App,
                    name: "plex".into(),
                    stack: Some("apps".into()),
                    mode: "snapshot".into(),
                    snapshot_id: Some("22222222bbbb".into()),
                    canonical_id: Some("22222222bbbb".into()),
                    size: 1024 * 1024,
                    bytes_read: 2 * 1024 * 1024,
                    files: 1,
                    warnings: 2,
                    rules: vec![Rule {
                        pattern: "/cache/".into(),
                        source: "backup.toml".into(),
                    }],
                    skipped: Vec::new(),
                    status: Status::Complete,
                    error: None,
                    failure_stage: None,
                },
                Archive {
                    kind: Kind::App,
                    name: "broken".into(),
                    stack: Some("apps".into()),
                    mode: "stopped".into(),
                    snapshot_id: None,
                    canonical_id: None,
                    size: 0,
                    bytes_read: 0,
                    files: 0,
                    warnings: 0,
                    rules: Vec::new(),
                    skipped: Vec::new(),
                    status: Status::Failed,
                    error: Some("container stop timed out".into()),
                    failure_stage: None,
                },
            ],
        }
    }

    #[test]
    fn formats_manifest_metadata_archives_and_details() {
        let manifest = sample_manifest();
        let now = run_seconds("20261201T030000Z").unwrap() + 7_200;
        let mut out = Vec::new();
        write_run(&mut out, "20261201T030000Z", &manifest, now, str::to_owned).unwrap();
        let text = String::from_utf8(out).unwrap();
        for expected in [
            "holo      0.29.0 (format 2)\n",
            "11111111",
            "22222222",
            "+1.0 MiB",
            "2.0 MiB",
            "config skipped: apps/secret.unreadable\n",
            "apps/plex warnings: 2\n",
            "apps/plex exclude: /cache/ (backup.toml)\n",
            "apps/broken error: container stop timed out\n",
        ] {
            assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
        }
    }

    #[test]
    fn write_run_json_masks_stored_values_including_rotated_secrets() {
        let mut manifest = sample_manifest();
        manifest.data_dir = PathBuf::from("/srv/s3cr3t-value/data");
        manifest.archives[0]
            .skipped
            .push(PathBuf::from("apps/s3cr3t-value/unreadable"));
        let mut out = Vec::new();
        write_run_json(&mut out, "20261201T030000Z", &manifest, |text| {
            text.replace("s3cr3t-value", "********")
        })
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("s3cr3t-value"), "{text}");
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["format"], 2);
        assert_eq!(value["archives"][1]["snapshot_id"], "22222222bbbb");
        assert_eq!(value["archives"][1]["canonical_id"], "22222222bbbb");
    }

    #[test]
    fn check_run_name_accepts_only_timestamps() {
        assert!(check_run_name("20261201T030000Z").is_ok());
        for bad in [
            "latest",
            "20261201T030000Z.partial",
            "",
            ".",
            "..",
            "../20261201T030000Z",
            "/tmp/20261201T030000Z",
            "other",
        ] {
            assert!(check_run_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn formatting_helpers_cover_run_state_stacks_and_rows() {
        let mut manifest = sample_manifest();
        assert_eq!(run_state(&manifest), "failed: 1");
        manifest.archives.pop();
        assert_eq!(run_state(&manifest), "complete");

        assert_eq!(stacks_list(&manifest, &str::to_owned), "infra, apps");
        manifest.stacks.clear();
        assert_eq!(stacks_list(&manifest, &str::to_owned), "-");

        assert_eq!(
            archive_row(&manifest.archives[0], &str::to_owned)[6],
            "5 files"
        );
        assert_eq!(
            archive_row(&manifest.archives[1], &str::to_owned)[6],
            "1 file"
        );
    }

    #[test]
    fn details_helpers_emit_warnings_and_skipped_entries() {
        let clean = Archive::new(Kind::App, "clean".into(), Some("apps".into()), "live");
        assert!(!has_details(&clean));
        let mut warn_only = clean.clone();
        warn_only.warnings = 1;
        assert!(has_details(&warn_only));
        let mut skip_only = clean.clone();
        skip_only.skipped.push(PathBuf::from("a/b"));
        assert!(has_details(&skip_only));
        let mut out = Vec::new();
        write_details(&mut out, &[clean, warn_only, skip_only], &str::to_owned).unwrap();
        let detail_text = String::from_utf8(out).unwrap();
        assert_eq!(
            detail_text,
            "\napps/clean warnings: 1\napps/clean skipped: a/b\n"
        );
    }

    #[test]
    fn enrich_config_archive_and_mask_with_secrets_handle_zero_and_empty_inputs() {
        let mut manifest = sample_manifest();
        let snap_zero: Snapshot = serde_json::from_str(
            r#"{"id":"new1","original":"orig1","hostname":"h","tags":[],"summary":{"data_added_packed":77,"total_bytes_processed":0}}"#,
        )
        .unwrap();
        enrich_config_archive(&mut manifest, &snap_zero);
        assert_eq!(manifest.archives[0].snapshot_id.as_deref(), Some("new1"));
        assert_eq!(manifest.archives[0].canonical_id.as_deref(), Some("orig1"));
        assert_eq!(
            (manifest.archives[0].size, manifest.archives[0].bytes_read),
            (77, 4096)
        );

        let snap_nonzero: Snapshot = serde_json::from_str(
            r#"{"id":"new2","hostname":"h","tags":[],"summary":{"data_added_packed":88,"total_bytes_processed":9999}}"#,
        )
        .unwrap();
        enrich_config_archive(&mut manifest, &snap_nonzero);
        assert_eq!(
            (manifest.archives[0].size, manifest.archives[0].bytes_read),
            (88, 9999)
        );

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("env.toml"), "K = \"cfgsec\"\n").unwrap();
        let cfg = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        assert_eq!(
            mask_with_secrets(
                &cfg,
                "pwsec",
                &[String::new(), "exsec".to_owned()],
                "cfgsec pwsec exsec ok",
            ),
            "******** ******** ******** ok"
        );
        assert_eq!(
            mask_with_secrets(&cfg, "", &[String::new()], "plain"),
            "plain"
        );
    }

    #[test]
    fn show_rm_and_load_published_run_work_with_fake_restic() {
        const PROBE_ENV: &str = "HOLO_TEST_INSPECT_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_inspect_probe(&tmp.path().canonicalize().unwrap());
            return;
        }

        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let fake_restic = bin_root.join("restic");
        crate::test_support::write_exec_script(
            &fake_restic,
            r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
repo=""
prev=""
for a in "$@"; do
  if [ "$prev" = "-r" ]; then repo="$a"; fi
  prev="$a"
done
bak="${repo%/repo}"
dump_file() {
  while IFS= read -r line || [ -n "$line" ]; do
    printf '%s\n' "$line"
  done < "$1"
}
for arg in "$@"; do
  case "$arg" in
    snapshots)
      dump_file "$bak/snaps.json"
      exit 0
      ;;
    dump)
      for a in "$@"; do
        case "$a" in
          /manifest.toml) dump_file "$bak/manifest.toml"; exit 0 ;;
          /env.toml) exit 1 ;;
        esac
      done
      exit 1
      ;;
    cat)
      printf '{"version":2,"id":"repo123"}\n'
      exit 0
      ;;
    forget)
      args=""
      seen=0
      for a in "$@"; do
        if [ "$seen" = "1" ]; then
          args="${args:+$args }$a"
        elif [ "$a" = "forget" ]; then
          seen=1
        fi
      done
      printf 'forget:%s\n' "$args" >> "$bak/ops.log"
      exit 0
      ;;
    prune)
      printf 'prune\n' >> "$bak/ops.log"
      exit 0
      ;;
    cache)
      if [ -n "$RESTIC_CACHE_DIR" ] && [ -d "$RESTIC_CACHE_DIR" ]; then
        printf 'cache:%s\n' "$*" >> "$RESTIC_CACHE_DIR/cache.log"
      fi
      exit 0
      ;;
    ls)
      exit 0
      ;;
  esac
done
exit 1
"#,
        );

        let cache_dir = crate::test_support::clean_tempdir();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "inspect::tests::show_rm_and_load_published_run_work_with_fake_restic",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", cache_dir.path())
            .env("RESTIC_PASSWORD", "test-pass")
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(stdout.contains("20261202T030000Z"), "{stdout}");
        assert!(stdout.contains("\"format\": 2"), "{stdout}");
    }

    fn run_inspect_probe(root: &std::path::Path) {
        let (cfg, repo_arg, groups) = prepare_inspect_probe_fixture(root);
        let cache_root = repo::cache_dir();
        std::fs::create_dir_all(&cache_root).unwrap();
        assert_eq!(
            mask_with_secrets(&cfg, "", &[], "env test-pass value"),
            "env ******** value"
        );
        let restic = Restic::prepare(&cfg, root.join("cache"), None, None).unwrap();

        let box_group = groups
            .iter()
            .find(|g| g.host == "box1" && g.time == "20261202T030000Z")
            .unwrap();
        let mut dup = box_group.clone();
        dup.extra_configs.push(dup.config.clone().unwrap());
        assert!(
            verify_group_manifest(&restic, &cfg, &repo_arg, &dup, None)
                .unwrap()
                .is_none()
        );
        assert!(
            verify_group_manifest(&restic, &cfg, &repo_arg, box_group, None)
                .unwrap()
                .is_some()
        );
        assert_load_published_run(&restic, &cfg, &repo_arg, &groups);
        assert_eq!(
            show(&cfg, "latest", false, None, false).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(
            show(&cfg, "latest", false, None, true).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(
            rm(&cfg, "20261202T030000Z", false).unwrap(),
            ExitCode::SUCCESS
        );
        let ops_text = std::fs::read_to_string(root.join("bak/ops.log")).unwrap();
        let ops: Vec<&str> = ops_text.lines().collect();
        assert_eq!(
            ops,
            ["forget:--retry-lock 30s c1", "prune"],
            "expected exact forget+prune sequence in ops.log"
        );
        let cache_log = std::fs::read_to_string(cache_root.join("cache.log")).unwrap();
        assert_eq!(
            cache_log.lines().collect::<Vec<_>>(),
            ["cache:cache --cleanup --no-size"]
        );
    }

    fn assert_load_published_run(
        restic: &Restic,
        cfg: &Config,
        repo_arg: &str,
        groups: &[GroupedRun],
    ) {
        for query in ["latest", "20261202T030000Z"] {
            let loaded =
                load_published_run(restic, cfg, repo_arg, groups, "box1", query, None).unwrap();
            assert_eq!(loaded.group.time, "20261202T030000Z");
            assert!(
                loaded.rejected_runs.is_empty(),
                "unexpected rejected runs for {query}: {:?}",
                loaded.rejected_runs
            );
        }
        assert!(load_published_run(restic, cfg, repo_arg, groups, "box1", "bad", None).is_err());
        let wrong_host_err = load_published_run(
            restic,
            cfg,
            repo_arg,
            groups,
            "box1",
            "20261203T030000Z",
            None,
        )
        .err()
        .unwrap()
        .to_string();
        assert_eq!(
            wrong_host_err,
            "backup run `20261203T030000Z` not found for host box1"
        );
    }

    fn prepare_inspect_probe_fixture(root: &std::path::Path) -> (Config, String, Vec<GroupedRun>) {
        let bak = root.join("bak");
        std::fs::create_dir_all(bak.join("repo")).unwrap();
        std::fs::write(bak.join("repo/config"), "{}").unwrap();
        let cfg = Config::load_from(root.join("config.toml"), |name| match name {
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_BACKUP_KEEP_LOCAL" => Some("1".to_owned()),
            "HOLO_HOSTNAME" => Some("box1".to_owned()),
            _ => None,
        })
        .unwrap();

        let manifest = Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261202T030000Z".into(),
            host: "box1".into(),
            data_dir: root.join("data"),
            stacks_dir: None,
            default_stacks_dir: true,
            uid: 1000,
            gid: 1000,
            stacks: Vec::new(),
            archives: vec![Archive::new(Kind::Config, "holo".into(), None, "live")],
        };
        std::fs::write(
            bak.join("manifest.toml"),
            toml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let snaps_json = r#"[
          {"id":"p0","hostname":"box1","tags":["holo","run:20261204T030000Z","kind:config","state:pending"]},
          {"id":"c1","hostname":"box1","tags":["holo","run:20261202T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]},
          {"id":"c2","hostname":"other","tags":["holo","run:20261203T030000Z","kind:config","state:complete","apps:0","complete_apps:0","bytes:0","modes:none"]}
        ]"#;
        std::fs::write(bak.join("snaps.json"), snaps_json).unwrap();
        let snaps: Vec<Snapshot> = serde_json::from_str(snaps_json).unwrap();
        (
            cfg,
            bak.join("repo").display().to_string(),
            repo::group_snapshots(snaps),
        )
    }
}

//! Inspecting and removing local backup runs: `holo backup show` and `holo backup rm`.

use std::fs;
use std::io::{self, ErrorKind};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{BackupLock, Config};
use holo_log::done;
use serde::Serialize;

use crate::manifest::{self, Archive, Kind, Manifest, Status, is_timestamp};
use crate::{table, verify};

/// `holo backup show [RUN]`: print manifest details of a finished run on stdout.
pub(crate) fn show(config: &Config, run: &str, json: bool) -> Result<ExitCode> {
    let dir = verify::run_dir(config, run)?;
    let manifest = Manifest::read(&dir)?;
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&manifest.time);
    let mut out = io::stdout().lock();
    if json {
        write_run_json(&mut out, name, &manifest, |text| {
            config.mask_stored_values(text)
        })?;
    } else {
        write_run(&mut out, name, &manifest, table::now(), |text| {
            config.mask_stored_values(text)
        })
        .context("failed to write to stdout")?;
    }
    Ok(ExitCode::SUCCESS)
}

/// `holo backup rm <RUN>`: remove a local run folder from `backup_dir`.
pub(crate) fn rm(config: &Config, run: &str) -> Result<ExitCode> {
    check_run_name(run)?;
    let _lock = BackupLock::take(config.path())?;
    let base = manifest::backup_dir(config)?;
    let target = base.join(run);
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            bail!("no local backup run `{run}` in {}", base.display());
        }
        Err(err) => return Err(err).with_context(|| format!("inspect {}", target.display())),
    };
    ensure!(
        !meta.file_type().is_symlink(),
        "refusing to remove `{run}`: {} is a symbolic link",
        target.display()
    );
    ensure!(
        meta.file_type().is_dir(),
        "refusing to remove `{run}`: {} is not a directory",
        target.display()
    );
    manifest::remove_run_dir(&target)
        .with_context(|| format!("remove backup run `{run}` at {}", target.display()))?;
    done!("removed local run {run} from {}", base.display());
    Ok(ExitCode::SUCCESS)
}

fn check_run_name(run: &str) -> Result<()> {
    let base = run.strip_suffix(".partial").unwrap_or(run);
    ensure!(
        is_timestamp(base.as_bytes()),
        "expected a run name in backup_dir (YYYYMMDDTHHMMSSZ or YYYYMMDDTHHMMSSZ.partial), not \
         `{run}`"
    );
    Ok(())
}

#[derive(Serialize)]
struct ShowJson<'a> {
    run: &'a str,
    time: &'a str,
    state: String,
    host: &'a str,
    version: &'a str,
    format: u32,
    data_dir: String,
    uid: u32,
    gid: u32,
    stacks: Vec<&'a str>,
    total_bytes: u64,
    archives: Vec<ArchiveJson<'a>>,
}

#[derive(Serialize)]
struct ArchiveJson<'a> {
    target: String,
    kind: Kind,
    name: &'a str,
    stack: Option<&'a str>,
    status: Status,
    mode: &'a str,
    sha256: Option<&'a str>,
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
        .map(|archive| archive.size)
        .fold(0_u64, u64::saturating_add);
    let archives = manifest
        .archives
        .iter()
        .map(|archive| ArchiveJson {
            target: archive_target(archive),
            kind: archive.kind,
            name: &archive.name,
            stack: archive.stack.as_deref(),
            status: archive.status,
            mode: &archive.mode,
            sha256: archive.sha256.as_deref(),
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
        host: &manifest.host,
        version: &manifest.version,
        format: manifest.format,
        data_dir: mask(&manifest.data_dir.display().to_string()),
        uid: manifest.uid,
        gid: manifest.gid,
        stacks: manifest.stacks.iter().map(|s| s.name.as_str()).collect(),
        total_bytes,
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
    let total = manifest
        .archives
        .iter()
        .map(|archive| archive.size)
        .fold(0_u64, u64::saturating_add);
    let header = vec![
        row("run", name.to_owned()),
        row("time", table::name_and_age(&manifest.time, now)),
        row("state", run_state(manifest)),
        row("host", manifest.host.clone()),
        row(
            "holo",
            format!("{} (format {})", manifest.version, manifest.format),
        ),
        row("data_dir", mask(&manifest.data_dir.display().to_string())),
        row("owner", format!("{}:{}", manifest.uid, manifest.gid)),
        row("stacks", stacks_list(manifest)),
        row("total", holo_log::size(total)),
    ];
    holo_log::write_rows(out, &header)?;
    if manifest.archives.is_empty() {
        return Ok(());
    }
    writeln!(out)?;
    let archives: Vec<Vec<String>> = manifest.archives.iter().map(archive_row).collect();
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

fn stacks_list(manifest: &Manifest) -> String {
    if manifest.stacks.is_empty() {
        return "-".to_owned();
    }
    manifest
        .stacks
        .iter()
        .map(|stack| stack.name.as_str())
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

fn archive_row(archive: &Archive) -> Vec<String> {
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
        archive_target(archive),
        status.to_owned(),
        archive.mode.clone(),
        holo_log::size(archive.size),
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
        let target = archive_target(archive);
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
            format: 1,
            version: "0.23.0".into(),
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
                    mode: "config".into(),
                    sha256: Some("abc".into()),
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
                    sha256: Some("def".into()),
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
                    sha256: None,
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
        assert_eq!(
            text,
            concat!(
                "run       20261201T030000Z\n",
                "time      20261201T030000Z (2h ago)\n",
                "state     failed: 1\n",
                "host      example-host\n",
                "holo      0.23.0 (format 1)\n",
                "data_dir  /srv/data\n",
                "owner     1000:1000\n",
                "stacks    infra, apps\n",
                "total     1.0 MiB\n",
                "\n",
                "config       complete  config    2.0 KiB  5 files\n",
                "apps/plex    complete  snapshot  1.0 MiB  1 file\n",
                "apps/broken  failed    stopped   0 B      0 files\n",
                "\n",
                "config skipped: apps/secret.unreadable\n",
                "apps/plex warnings: 2\n",
                "apps/plex exclude: /cache/ (backup.toml)\n",
                "apps/broken error: container stop timed out\n",
            )
        );
    }

    #[test]
    fn prints_manifest_time_for_renamed_folder_and_masks_stored_env_values() {
        let mut manifest = sample_manifest();
        manifest.data_dir = PathBuf::from("/srv/s3cr3t-value/data");
        manifest.archives[0]
            .skipped
            .push(PathBuf::from("apps/s3cr3t-value/unreadable"));
        manifest.archives[1].rules.push(Rule {
            pattern: "/tokens/s3cr3t-value/cache".into(),
            source: "/srv/stacks/s3cr3t-value/plex/.backupignore".into(),
        });
        manifest.archives[2].error = Some("failed at /srv/s3cr3t-value/db".into());
        let now = run_seconds("20261201T030000Z").unwrap() + 3_600;
        let mut out = Vec::new();
        write_run(&mut out, "saved-run", &manifest, now, |text| {
            text.replace("s3cr3t-value", "********")
        })
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("run       saved-run\n"), "{text}");
        assert!(
            text.contains("time      20261201T030000Z (1h ago)\n"),
            "{text}"
        );
        assert!(text.contains("data_dir  /srv/********/data\n"), "{text}");
        assert!(
            text.contains("config skipped: apps/********/unreadable\n"),
            "{text}"
        );
        assert!(
            text.contains(
                "apps/plex exclude: /tokens/********/cache (/srv/stacks/********/plex/.backupignore)"
            ),
            "{text}"
        );
        assert!(
            text.contains("apps/broken error: failed at /srv/********/db\n"),
            "{text}"
        );
        assert!(!text.contains("s3cr3t-value"), "{text}");
    }

    #[test]
    fn write_run_json_masks_stored_values_across_metadata_before_serializing() {
        let mut manifest = sample_manifest();
        manifest.data_dir = PathBuf::from("/srv/s3cr3t-value/data");
        manifest.archives[0]
            .skipped
            .push(PathBuf::from("apps/s3cr3t-value/unreadable"));
        manifest.archives[1].rules.push(Rule {
            pattern: "/tokens/s3cr3t-value/cache".into(),
            source: "/srv/stacks/s3cr3t-value/plex/.backupignore".into(),
        });
        manifest.archives[2].error = Some("failed at /srv/s3cr3t-value/db".into());
        let mut out = Vec::new();
        write_run_json(&mut out, "20261201T030000Z", &manifest, |text| {
            text.replace("s3cr3t-value", "********")
        })
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("s3cr3t-value"), "{text}");
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["data_dir"], "/srv/********/data");
        assert_eq!(
            value["archives"][0]["skipped"][1],
            "apps/********/unreadable"
        );
        assert_eq!(
            value["archives"][1]["rules"][1]["pattern"],
            "/tokens/********/cache"
        );
        assert_eq!(
            value["archives"][1]["rules"][1]["source"],
            "/srv/stacks/********/plex/.backupignore"
        );
        assert_eq!(value["archives"][2]["error"], "failed at /srv/********/db");
    }

    #[test]
    fn check_run_name_accepts_only_timestamps_and_partial_timestamps() {
        for ok in ["20261201T030000Z", "20261201T030000Z.partial"] {
            assert!(check_run_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "latest",
            "",
            ".",
            "..",
            "../20261201T030000Z",
            "/tmp/20261201T030000Z",
            "20261201T030000Z/sub",
            "20261201T030000Z.partial.partial",
            "20261201T030000Z.bak",
            "other",
        ] {
            assert!(check_run_name(bad).is_err(), "{bad}");
        }
    }
}

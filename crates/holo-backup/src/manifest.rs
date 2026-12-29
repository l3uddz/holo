//! Run manifest (format 2) stored inside the Restic `kind:config` snapshot,
//! plus timestamp formatting and backup-folder safety checks.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, ensure};
use holo_config::{Config, Key, Source};
use jiff::civil::{DateTime, date};
use serde::{Deserialize, Serialize};

use crate::extract::Owner;
use crate::repo::LOCAL_REPO_SUBDIR;
use crate::restic;

pub(crate) const MANIFEST_FORMAT: u32 = 2;
pub(crate) const MANIFEST_FILE: &str = "manifest.toml";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub format: u32,
    pub version: String,
    pub time: String,
    pub host: String,
    pub data_dir: PathBuf,
    pub stacks_dir: Option<PathBuf>,
    pub default_stacks_dir: bool,
    pub uid: u32,
    pub gid: u32,
    pub stacks: Vec<Stack>,
    pub archives: Vec<Archive>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Stack {
    pub name: String,
    pub path: PathBuf,
    pub relative: Option<PathBuf>,
    pub labels_unread: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Archive {
    pub kind: Kind,
    pub name: String,
    pub stack: Option<String>,
    pub mode: String,
    #[serde(default)]
    pub snapshot_id: Option<String>,
    #[serde(default)]
    pub canonical_id: Option<String>,
    /// Packed added bytes stored by Restic for this snapshot.
    pub size: u64,
    /// Logical total bytes scanned for this snapshot.
    pub bytes_read: u64,
    pub files: u64,
    #[serde(default)]
    pub warnings: u64,
    pub rules: Vec<Rule>,
    pub skipped: Vec<PathBuf>,
    pub status: Status,
    pub error: Option<String>,
    #[serde(skip)]
    pub failure_stage: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Rule {
    pub pattern: String,
    pub source: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Config,
    App,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Status {
    Complete,
    Failed,
}

impl Manifest {
    pub(crate) fn new(config: &Config, version: &str, time: String) -> Result<Self> {
        let stacks_dir = config.stacks_dir();
        let stacks = config
            .stacks()
            .iter()
            .map(|(name, path)| Stack {
                name: name.clone(),
                path: path.clone(),
                relative: stacks_dir
                    .as_ref()
                    .and_then(|dir| path.strip_prefix(dir).ok())
                    .map(Path::to_path_buf),
                labels_unread: false,
            })
            .collect();
        let Owner { uid, gid } = Owner::current(config);
        Ok(Self {
            format: MANIFEST_FORMAT,
            version: version.to_owned(),
            time,
            host: host_name(config)?,
            data_dir: config.data_dir(),
            stacks_dir,
            default_stacks_dir: config.source(Key::StacksDir) == Some(Source::Default),
            uid,
            gid,
            stacks,
            archives: Vec::new(),
        })
    }

    pub(crate) fn healthy(&self) -> bool {
        self.archives
            .iter()
            .all(|archive| archive.status == Status::Complete)
    }

    /// Returns a copy with stored secrets masked in `data_dir`, exclusion
    /// rules/sources, and errors while preserving raw `skipped` paths inside
    /// the encrypted snapshot so restore's identical-stack check stays exact.
    pub(crate) fn redact_for_storage(&self, config: &Config, password: &str) -> Self {
        let mask = |text: &str| restic::sanitize(config, None, password, text);
        let mut copy = self.clone();
        copy.data_dir = PathBuf::from(mask(&copy.data_dir.display().to_string()));
        for archive in &mut copy.archives {
            for rule in &mut archive.rules {
                rule.pattern = mask(&rule.pattern);
                rule.source = mask(&rule.source);
            }
            if let Some(err) = &archive.error {
                archive.error = Some(mask(err));
            }
        }
        copy
    }

    pub(crate) fn validate(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        for archive in &self.archives {
            if archive.kind == Kind::App {
                crate::apps::check_name(&archive.name).context("invalid archive name")?;
                ensure!(
                    names.insert(&archive.name),
                    "duplicate app archive {}",
                    archive.name
                );
            } else {
                ensure!(
                    holo_docker_core::is_dns_label(&archive.name),
                    "invalid archive name"
                );
            }
        }
        for stack in &self.stacks {
            ensure!(
                holo_config::is_stack_name(&stack.name),
                "invalid stack name"
            );
        }
        Ok(())
    }

    pub(crate) fn parse(input: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let format: Format =
            toml::from_str(input).map_err(|_| anyhow::anyhow!("invalid run manifest"))?;
        ensure!(
            format.format <= MANIFEST_FORMAT,
            "a newer holo wrote this run (format {})",
            format.format
        );
        ensure!(
            format.format == MANIFEST_FORMAT,
            "unsupported run format {}",
            format.format
        );
        let manifest: Self =
            toml::from_str(input).map_err(|_| anyhow::anyhow!("invalid run manifest"))?;
        manifest.validate()?;
        Ok(manifest)
    }
}

pub(crate) fn host_name(config: &Config) -> Result<String> {
    let host = match config.get(Key::Hostname) {
        Some(host) => host.to_owned(),
        None => fs::read_to_string("/proc/sys/kernel/hostname")
            .context("read the host name. Set the hostname preference")?
            .trim()
            .to_owned(),
    };
    check_host_name(&host)?;
    Ok(host)
}

pub(crate) fn check_host_name(host: &str) -> Result<()> {
    ensure!(
        !host.is_empty() && !matches!(host, "." | "..") && !host.contains(['/', '\0']),
        "the host name must be one path component. Set the hostname preference"
    );
    Ok(())
}

impl Archive {
    pub(crate) fn new(kind: Kind, name: String, stack: Option<String>, mode: &str) -> Self {
        Self {
            kind,
            name,
            stack,
            mode: mode.to_owned(),
            snapshot_id: None,
            canonical_id: None,
            size: 0,
            bytes_read: 0,
            files: 0,
            warnings: 0,
            rules: Vec::new(),
            skipped: Vec::new(),
            status: Status::Complete,
            error: None,
            failure_stage: None,
        }
    }

    pub(crate) fn expected_canonical_id(&self) -> Option<&str> {
        self.canonical_id.as_deref().or(self.snapshot_id.as_deref())
    }
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .with_context(|| format!("create {}", path.display()))
}

pub(crate) fn backup_dir(config: &Config) -> Result<PathBuf> {
    let path = config
        .backup_dir()
        .context("set backup_dir with `holo config set backup_dir <path>`")?;
    let dir = existing_prefix(&path)?;
    let repo_dir = dir.join(LOCAL_REPO_SUBDIR);
    let config_dir = holo_sys::fs::parent_dir(config.path());
    let protected = [
        ("data_dir", config.data_dir()),
        ("the config folder", config_dir.to_path_buf()),
    ]
    .into_iter()
    .chain(
        config
            .stacks()
            .values()
            .cloned()
            .map(|root| ("a registered stack", root)),
    );
    for (name, root) in protected {
        let resolved = existing_prefix(&root)?;
        ensure!(
            !dir.starts_with(&resolved),
            "backup_dir {} is inside {name} ({})",
            dir.display(),
            root.display()
        );
        ensure!(
            !resolved.starts_with(&repo_dir),
            "{name} ({}) is inside the backup repository {}; move it or change backup_dir",
            resolved.display(),
            repo_dir.display()
        );
    }
    Ok(dir)
}

pub(crate) use holo_sys::fs::{existing_prefix, existing_prefix_or_dangling};

pub(crate) fn create_backup_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("create backup_dir {}", path.display()))
}

/// Maximum safety reserve held back during deferred btrfs low-space checks.
pub(crate) const MAX_DELTA_RESERVE: u64 = 1024 * 1024 * 1024;

/// Available space and total capacity of the filesystem holding a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FilesystemSpace {
    pub free: u64,
    pub capacity: u64,
}

/// Computes the filesystem-scaled safety reserve (`min(1 GiB, capacity / 100)`)
/// for deferred single-app btrfs low-space checks.
pub(crate) fn delta_space_reserve(capacity: u64) -> u64 {
    (capacity / 100).min(MAX_DELTA_RESERVE)
}

pub(crate) fn filesystem_space(path: &Path) -> Result<FilesystemSpace> {
    #[cfg(debug_assertions)]
    if let Some(value) = std::env::var_os("HOLO_TEST_FREE_SPACE")
        && let Ok(free) = value.to_string_lossy().parse()
    {
        let capacity = std::env::var_os("HOLO_TEST_FS_CAPACITY")
            .and_then(|v| v.to_string_lossy().parse().ok())
            .unwrap_or(free);
        return Ok(FilesystemSpace { free, capacity });
    }
    let existing = existing_prefix(path)?;
    let mut probe = existing.as_path();
    while !probe.exists() {
        probe = probe
            .parent()
            .with_context(|| format!("check free space for {}", path.display()))?;
    }
    let stat = rustix::fs::statvfs(probe)
        .with_context(|| format!("check free space at {}", probe.display()))?;
    Ok(FilesystemSpace {
        free: stat.f_bavail.saturating_mul(stat.f_frsize),
        capacity: stat.f_blocks.saturating_mul(stat.f_frsize),
    })
}

pub(crate) fn free_space(path: &Path) -> Result<u64> {
    Ok(filesystem_space(path)?.free)
}

/// Whether these bytes match a holo run name, `YYYYMMDDTHHMMSSZ`.
pub(crate) fn is_timestamp(bytes: &[u8]) -> bool {
    bytes.len() == 16
        && bytes[8] == b'T'
        && bytes[15] == b'Z'
        && bytes[..8]
            .iter()
            .chain(&bytes[9..15])
            .all(u8::is_ascii_digit)
}

pub(crate) fn now() -> Result<String> {
    #[cfg(debug_assertions)]
    if let Ok(fixed) = std::env::var("HOLO_TEST_NOW")
        && is_timestamp(fixed.as_bytes())
    {
        return Ok(fixed);
    }
    Ok(timestamp(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    ))
}

pub(crate) fn timestamp(seconds: u64) -> String {
    let (year, month, day) = civil_date(seconds / 86_400);
    let hour = seconds / 3_600 % 24;
    let minute = seconds / 60 % 60;
    let second = seconds % 60;
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// Parse the UTC date and time in a run name before using it for age or retention.
pub(crate) fn run_datetime(time: &str) -> Result<DateTime> {
    ensure!(
        is_timestamp(time.as_bytes()),
        "invalid backup run timestamp `{time}`"
    );
    let year: i16 = time[0..4].parse()?;
    let month: i8 = time[4..6].parse()?;
    let day: i8 = time[6..8].parse()?;
    let hour: i8 = time[9..11].parse()?;
    let minute: i8 = time[11..13].parse()?;
    let second: i8 = time[13..15].parse()?;
    DateTime::new(year, month, day, hour, minute, second, 0)
        .with_context(|| format!("invalid calendar date in backup run `{time}`"))
}

/// Seconds since the Unix epoch, or `None` for invalid or pre-epoch run names.
pub(crate) fn run_seconds(name: &str) -> Option<u64> {
    let epoch = date(1970, 1, 1).at(0, 0, 0, 0);
    let elapsed = run_datetime(name).ok()?.duration_since(epoch);
    u64::try_from(elapsed.as_secs()).ok()
}

fn civil_date(days: u64) -> (u64, u64, u64) {
    let days = days + 719_468;
    let era = days / 146_097;
    let doe = days % 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        era * 400 + yoe + u64::from(month <= 2),
        month,
        doy - (153 * mp + 2) / 5 + 1,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_format_2_and_rejects_older_and_newer_formats() {
        let older = Manifest::parse("format = 1\n").unwrap_err().to_string();
        assert!(older.contains("unsupported run format 1"), "{older}");

        let newer = Manifest::parse("format = 3\n").unwrap_err().to_string();
        assert!(
            newer.contains("a newer holo wrote this run (format 3)"),
            "{newer}"
        );
    }

    proptest::proptest! {
        #[test]
        fn proptest_run_names_match_the_utc_calendar_and_recover_the_instant(
            seconds in 0u64..32_503_680_000, // Unix epoch through 2999
        ) {
            let instant = jiff::Timestamp::from_second(i64::try_from(seconds).unwrap()).unwrap();
            let expected = instant.strftime("%Y%m%dT%H%M%SZ").to_string();
            assert_eq!(timestamp(seconds), expected);
            assert_eq!(run_seconds(&expected), Some(seconds));
        }
    }

    #[test]
    fn run_seconds_reverse_the_run_name() {
        for seconds in [0, 951_782_400, 1_795_984_255, 4_107_542_399, 4_107_542_400] {
            assert_eq!(run_seconds(&timestamp(seconds)), Some(seconds));
        }
        assert_eq!(timestamp(4_107_542_400), "21000301T000000Z");
        assert_eq!(timestamp(1_777_593_600), "20260501T000000Z");
        assert_eq!(run_seconds("20260501T000000Z"), Some(1_777_593_600));
        assert_eq!(run_seconds("99991231T235959Z"), Some(253_402_300_799));
        assert_eq!(run_seconds("19691231T235959Z"), None);
        assert_eq!(run_seconds("20261301T000000Z"), None);
        assert_eq!(run_seconds("20260100T000000Z"), None);
        assert_eq!(run_seconds("latest"), None);
    }

    #[test]
    fn redact_for_storage_masks_rules_and_errors_but_keeps_raw_skipped_paths() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");
        fs::write(&cfg_path, "").unwrap();
        fs::write(dir.path().join("env.toml"), "TOKEN = \"s3cr3t\"\n").unwrap();
        let config = Config::load_from(cfg_path, |_| None).unwrap();
        let mut manifest = Manifest::new(&config, "0.29.0", "20261223T030000Z".into()).unwrap();
        manifest.data_dir = PathBuf::from("/opt/s3cr3t/data");
        let mut cfg_entry = Archive::new(Kind::Config, "holo".into(), None, "live");
        cfg_entry.skipped.push(PathBuf::from("/stacks/s3cr3t/sock"));
        cfg_entry.rules.push(Rule {
            pattern: "/s3cr3t/cache".into(),
            source: "holo.backup.exclude".into(),
        });
        cfg_entry.error = Some("failed on pass-xyz".into());
        manifest.archives.push(cfg_entry);

        let redacted = manifest.redact_for_storage(&config, "pass-xyz");
        assert_eq!(redacted.data_dir, PathBuf::from("/opt/********/data"));
        assert_eq!(redacted.archives[0].rules[0].pattern, "/********/cache");
        assert_eq!(
            redacted.archives[0].error.as_deref(),
            Some("failed on ********")
        );
        // Raw skipped path is retained in encrypted manifest for restore's identical-stack check.
        assert_eq!(
            redacted.archives[0].skipped[0],
            PathBuf::from("/stacks/s3cr3t/sock")
        );
    }

    #[test]
    fn delta_space_reserve_scales_with_capacity_and_caps_at_one_gib() {
        const MIB: u64 = 1024 * 1024;
        const GIB: u64 = 1024 * MIB;
        const PROBE_ENV: &str = "HOLO_TEST_MANIFEST_SPACE_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let dir = crate::test_support::clean_tempdir();
            let space = filesystem_space(dir.path()).unwrap();
            assert!(space.capacity > 0 && space.capacity >= space.free);
            assert!(free_space(dir.path()).unwrap() > 1);
            let file = dir.path().join("regular");
            fs::write(&file, "x").unwrap();
            assert!(free_space(&file.join("child")).is_err());
            return;
        }
        for (capacity, expected) in [
            (0, 0),
            (512 * MIB, 512 * MIB / 100),
            (50 * GIB, 50 * GIB / 100),
            (100 * GIB, GIB),
            (10 * 1024 * GIB, GIB),
            (u64::MAX, GIB),
        ] {
            assert_eq!(delta_space_reserve(capacity), expected);
        }

        let exe = std::env::current_exe().unwrap();
        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "manifest::tests::delta_space_reserve_scales_with_capacity_and_caps_at_one_gib",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn host_name_and_now_report_valid_values() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from(dir.path().join("config.toml"), |name| {
            (name == "HOLO_HOSTNAME").then(|| "box1".to_owned())
        })
        .unwrap();
        assert_eq!(host_name(&cfg).unwrap(), "box1");

        let default_cfg = Config::load_from(dir.path().join("c2.toml"), |_| None).unwrap();
        let kernel_host = fs::read_to_string("/proc/sys/kernel/hostname").unwrap();
        assert_eq!(host_name(&default_cfg).unwrap(), kernel_host.trim());

        let ts = now().unwrap();
        assert!(is_timestamp(ts.as_bytes()), "{ts}");
    }

    #[test]
    fn manifest_health_and_expected_canonical_id_work() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let mut manifest = Manifest::new(&cfg, "0.32.0", "20261220T030000Z".into()).unwrap();
        assert!(manifest.healthy());
        let mut cfg_arch = Archive::new(Kind::Config, "holo".into(), None, "live");
        assert_eq!(cfg_arch.expected_canonical_id(), None);
        cfg_arch.snapshot_id = Some("snap1".into());
        assert_eq!(cfg_arch.expected_canonical_id(), Some("snap1"));
        cfg_arch.canonical_id = Some("canon1".into());
        assert_eq!(cfg_arch.expected_canonical_id(), Some("canon1"));
        manifest.archives.push(cfg_arch);

        manifest.archives.push(Archive::new(
            Kind::App,
            "plex".into(),
            Some("media".into()),
            "live",
        ));
        let parsed = Manifest::parse(&toml::to_string(&manifest).unwrap()).unwrap();
        assert!(parsed.healthy());

        manifest.archives[1].status = Status::Failed;
        assert!(!manifest.healthy());
    }

    #[test]
    fn manifest_validate_rejects_duplicate_and_invalid_names() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let mut manifest = Manifest::new(&cfg, "0.32.0", "20261220T030000Z".into()).unwrap();
        manifest
            .archives
            .push(Archive::new(Kind::Config, "holo".into(), None, "live"));
        manifest.archives.push(Archive::new(
            Kind::App,
            "plex".into(),
            Some("media".into()),
            "live",
        ));

        let mut dup = manifest.clone();
        dup.archives.push(Archive::new(
            Kind::App,
            "plex".into(),
            Some("media".into()),
            "live",
        ));
        assert!(dup.validate().is_err());

        let mut bad_cfg = manifest.clone();
        bad_cfg.archives[0].name = "bad_name".into();
        assert!(bad_cfg.validate().is_err());

        let mut bad_app = manifest.clone();
        bad_app.archives[1].name = ".hidden".into();
        assert!(bad_app.validate().is_err());

        manifest.stacks.push(Stack {
            name: "bad/stack".into(),
            path: PathBuf::from("/tmp/s"),
            relative: None,
            labels_unread: false,
        });
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn backup_dir_and_private_dir_helpers_enforce_isolation_and_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        // Config rejects whitespace in data_dir/backup_dir, so use whitespace-free /tmp.
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let root = dir.path().canonicalize().unwrap();
        let priv_dir = root.join("priv");
        private_dir(&priv_dir).unwrap();
        assert_eq!(
            fs::metadata(&priv_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert!(private_dir(&priv_dir).is_err());

        let nested = root.join("backups/nested");
        create_backup_dir(&nested).unwrap();
        assert_eq!(
            fs::metadata(&nested).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let blocker = root.join("file");
        fs::write(&blocker, "x").unwrap();
        assert!(create_backup_dir(&blocker.join("child")).is_err());

        let data_dir = root.join("data");
        let cfg_dir = root.join("cfg");
        let bak_dir = root.join("bak");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&cfg_dir).unwrap();
        fs::create_dir_all(&bak_dir).unwrap();
        let cfg = Config::load_from(cfg_dir.join("config.toml"), |name| match name {
            "HOLO_DATA_DIR" => Some(data_dir.display().to_string()),
            "HOLO_BACKUP_DIR" => Some(bak_dir.display().to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(backup_dir(&cfg).unwrap(), bak_dir);

        // backup_dir inside data_dir is rejected.
        let inside = Config::load_from(cfg_dir.join("c2.toml"), |name| match name {
            "HOLO_DATA_DIR" => Some(data_dir.display().to_string()),
            "HOLO_BACKUP_DIR" => Some(data_dir.join("sub").display().to_string()),
            _ => None,
        })
        .unwrap();
        assert!(backup_dir(&inside).is_err());
    }
}

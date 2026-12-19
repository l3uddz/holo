use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result, ensure};
use holo_config::{Config, Key, Source};
use serde::{Deserialize, Serialize};

use crate::extract::Owner;

pub(crate) const CONFIG_ARCHIVE: &str = "holo.tar.zst";
pub(crate) const MANIFEST_FILE: &str = "manifest.toml";

#[derive(Debug, Serialize, Deserialize)]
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

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Stack {
    pub name: String,
    pub path: PathBuf,
    pub relative: Option<PathBuf>,
    pub labels_unread: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Archive {
    pub kind: Kind,
    pub name: String,
    pub stack: Option<String>,
    pub mode: String,
    pub sha256: Option<String>,
    pub size: u64,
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
            format: 1,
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

    fn validate(&self) -> Result<()> {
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

    pub(crate) fn read(dir: &Path) -> Result<Self> {
        let path = dir.join(MANIFEST_FILE);
        let input =
            fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        Self::parse(&input)
    }

    pub(crate) fn parse(input: &str) -> Result<Self> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        let format: Format =
            toml::from_str(input).map_err(|_| anyhow::anyhow!("invalid run manifest"))?;
        ensure!(
            format.format <= 1,
            "a newer holo wrote this run (format {})",
            format.format
        );
        ensure!(
            format.format == 1,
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
            sha256: None,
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
}

pub(crate) struct Run {
    pub partial: PathBuf,
    final_path: PathBuf,
}

impl Run {
    pub(crate) fn start(base: &Path, time: &str) -> Result<Self> {
        let run = Self::paths(base, time);
        ensure!(
            !run.final_path.try_exists()?,
            "backup run {time} already exists; try again in a second"
        );
        private_dir(&run.partial)?;
        private_dir(&run.partial.join("apps"))?;
        Ok(run)
    }

    pub(crate) fn start_download(base: &Path, time: &str) -> Result<Self> {
        let run = Self::paths(base, time);
        match fs::symlink_metadata(&run.final_path) {
            Ok(_) => anyhow::bail!("backup run {time} already exists in backup_dir"),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err).with_context(|| format!("check {}", run.final_path.display()));
            }
        }
        if let Err(err) = private_dir(&run.partial) {
            if err
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == ErrorKind::AlreadyExists)
            {
                anyhow::bail!(
                    "{} already exists. Remove it before downloading again",
                    run.partial.display()
                );
            }
            return Err(err);
        }
        Ok(run)
    }

    fn paths(base: &Path, time: &str) -> Self {
        Self {
            partial: base.join(format!("{time}.partial")),
            final_path: base.join(time),
        }
    }

    pub(crate) fn finish(self, manifest: &Manifest) -> Result<()> {
        let mut file = private_file(&self.partial.join(MANIFEST_FILE))?;
        manifest.validate()?;
        file.write_all(toml::to_string(manifest)?.as_bytes())?;
        file.sync_all()?;
        Manifest::read(&self.partial)?;
        holo_sys::fs::sync_dir(&self.partial.join("apps"))?;
        self.publish()
    }

    pub(crate) fn publish(self) -> Result<()> {
        holo_sys::fs::sync_dir(&self.partial)?;
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            &self.partial,
            rustix::fs::CWD,
            &self.final_path,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .context("publish the backup run")?;
        holo_sys::fs::sync_dir(holo_sys::fs::parent_dir(&self.final_path))?;
        Ok(())
    }
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .with_context(|| format!("create {}", path.display()))
}

pub(crate) fn private_file(path: &Path) -> Result<File> {
    OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("create {}", path.display()))
}

pub(crate) fn backup_dir(config: &Config) -> Result<PathBuf> {
    let path = config
        .backup_dir()
        .context("set backup_dir with `holo config set backup_dir <path>`")?;
    let dir = existing_prefix(&path)?;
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
        if let Ok(relative) = resolved.strip_prefix(&dir)
            && let Some(part) = relative.iter().next().and_then(std::ffi::OsStr::to_str)
        {
            ensure!(
                !is_timestamp(part.strip_suffix(".partial").unwrap_or(part).as_bytes()),
                "{name} ({}) is inside the run folder {part} of backup_dir {}; holo removes old run folders, so move it or change backup_dir",
                resolved.display(),
                dir.display()
            );
        }
    }
    Ok(dir)
}

/// Resolves existing ancestors too, so a folder that doesn't exist yet
/// cannot bypass the containment check through a symlink at its parent.
/// When a folder blocks traversal, keeps the names below it as written.
pub(crate) fn existing_prefix(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(real) => Ok(real),
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::NotFound | ErrorKind::PermissionDenied
            ) =>
        {
            let parent = holo_sys::fs::parent_dir(path);
            let name = path
                .file_name()
                .with_context(|| format!("resolve {}", path.display()))?;
            // `parent` and `name` drop a trailing `/` or `/.`, which would make
            // `lstat` follow the link.
            if fs::symlink_metadata(parent.join(name)).is_ok_and(|meta| meta.is_symlink()) {
                if err.kind() == ErrorKind::NotFound {
                    anyhow::bail!("{} is a dangling link", path.display());
                }
                anyhow::bail!("cannot resolve the link {}: {err}", path.display());
            }
            Ok(existing_prefix(parent)?.join(name))
        }
        Err(err) => Err(err).with_context(|| format!("resolve {}", path.display())),
    }
}

/// Like [`existing_prefix`], but a dangling link at `path` itself resolves
/// to its real parent folder joined with its name. The app or container
/// that uses the link fails on its own later; the link must not stop the
/// planning of every other app.
pub(crate) fn existing_prefix_or_dangling(path: &Path) -> Result<PathBuf> {
    existing_prefix(path).or_else(|err| {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(err);
        };
        let link = parent.join(name);
        let dangling = fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_symlink())
            && matches!(fs::metadata(&link), Err(err) if err.kind() == ErrorKind::NotFound);
        if !dangling {
            return Err(err);
        }
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        Ok(existing_prefix(parent)?.join(name))
    })
}

pub(crate) fn create_backup_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("create backup_dir {}", path.display()))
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

/// Seconds since the Unix epoch at the start of a run, from its name
/// `YYYYMMDDTHHMMSSZ`, or `None` for another name.
pub(crate) fn run_seconds(name: &str) -> Option<u64> {
    if !is_timestamp(name.as_bytes()) {
        return None;
    }
    let field = |from: usize, to: usize| name.get(from..to)?.parse::<u64>().ok();
    let (month, day) = (field(4, 6)?, field(6, 8)?);
    if !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let days = days_from_civil(field(0, 4)?, month, day)?;
    Some(days * 86_400 + field(9, 11)? * 3_600 + field(11, 13)? * 60 + field(13, 15)?)
}

fn days_from_civil(year: u64, month: u64, day: u64) -> Option<u64> {
    // The inverse of `civil_date`, with years starting in March.
    let year = year.checked_sub(u64::from(month <= 2))?;
    let (era, yoe) = (year / 400, year % 400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe).checked_sub(719_468)
}

fn civil_date(days: u64) -> (u64, u64, u64) {
    // Shift to a March-based Gregorian year, then work in 400-year eras.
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

/// Unlinks `manifest.toml` and syncs the run folder before removing archive
/// files so a failed or interrupted deletion cannot leave a damaged run
/// counted as healthy.
pub(crate) fn remove_run_dir(path: &Path) -> Result<()> {
    let manifest = path.join(MANIFEST_FILE);
    match fs::remove_file(&manifest) {
        Ok(()) => {}
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(|| format!("remove {}", manifest.display())),
    }
    holo_sys::fs::sync_dir(path)?;
    fs::remove_dir_all(path).with_context(|| format!("remove {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use tempfile::tempdir;

    #[test]
    fn run_seconds_reverse_the_run_name() {
        for seconds in [0, 951_782_400, 1_795_984_255, 4_107_542_399] {
            assert_eq!(run_seconds(&timestamp(seconds)), Some(seconds));
        }
        for name in [
            "20261302T000000Z",
            "20261200T000000Z",
            "19691231T235959Z",
            "latest",
        ] {
            assert_eq!(run_seconds(name), None, "{name}");
        }
    }

    #[test]
    fn resolves_a_link_before_a_closed_folder() {
        let dir = tempdir().unwrap();
        let data = dir.path().canonicalize().unwrap().join("data");
        let private = data.join("db/private");
        let writer = private.join("writer");
        fs::create_dir_all(&private).unwrap();
        fs::write(&writer, "").unwrap();
        symlink("db", data.join("alias")).unwrap();
        let mode = fs::metadata(&private).unwrap().permissions();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&private).is_ok() {
            fs::set_permissions(&private, mode).unwrap();
            return;
        }

        let resolved = existing_prefix(&data.join("alias/private/writer"));
        fs::set_permissions(&private, mode).unwrap();

        assert_eq!(resolved.unwrap(), writer);
    }

    #[test]
    fn refuses_a_dangling_link_written_with_a_trailing_slash() {
        let dir = tempdir().unwrap();
        let link = dir.path().join("link");
        symlink(dir.path().join("missing"), &link).unwrap();
        for written in ["link/", "link/."] {
            let err = existing_prefix(&dir.path().join(written)).unwrap_err();
            assert!(err.to_string().ends_with("is a dangling link"), "{err}");
        }
    }

    #[test]
    fn refuses_a_link_into_a_closed_folder() {
        let dir = tempdir().unwrap();
        let data = dir.path().join("data");
        let private = data.join("db/private");
        let link = data.join("out");
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join("writer"), "").unwrap();
        symlink("db/private/writer", &link).unwrap();
        let mode = fs::metadata(&private).unwrap().permissions();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&private).is_ok() {
            fs::set_permissions(&private, mode).unwrap();
            return;
        }

        let resolved = [existing_prefix(&link), existing_prefix_or_dangling(&link)];
        fs::set_permissions(&private, mode).unwrap();

        for resolved in resolved {
            assert!(
                resolved
                    .unwrap_err()
                    .to_string()
                    .contains(&format!("cannot resolve the link {}:", link.display()))
            );
        }
    }

    #[test]
    fn a_dangling_link_resolves_through_its_parent_only_when_asked() {
        let dir = tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap().join("real");
        fs::create_dir(&real).unwrap();
        symlink(&real, dir.path().join("alias")).unwrap();
        let link = dir.path().join("alias/app");
        symlink(dir.path().join("missing"), &link).unwrap();

        assert!(existing_prefix(&link).is_err());
        assert_eq!(
            existing_prefix_or_dangling(&link).unwrap(),
            real.join("app")
        );
    }

    #[test]
    fn remove_run_dir_unlinks_manifest_before_deleting_archives() {
        let dir = tempdir().unwrap();
        let run = dir.path().join("20261201T030000Z");
        let apps = run.join("apps");
        fs::create_dir_all(&apps).unwrap();
        let manifest = run.join(MANIFEST_FILE);
        let archive = apps.join("alpha.tar.zst");
        fs::write(&manifest, "format = 1\n").unwrap();
        fs::write(&archive, "payload").unwrap();

        // Make `apps` non-writable so removing the archive fails after manifest removal.
        fs::set_permissions(&apps, fs::Permissions::from_mode(0o500)).unwrap();
        let can_bypass = fs::remove_file(&archive).is_ok();
        if can_bypass {
            // Root can delete inside 0500 directories; verify normal removal still succeeds.
            fs::set_permissions(&apps, fs::Permissions::from_mode(0o700)).unwrap();
            remove_run_dir(&run).unwrap();
            assert!(!run.exists());
            return;
        }

        let err = remove_run_dir(&run).unwrap_err();
        assert!(
            !manifest.exists(),
            "manifest must be unlinked first: {err:#}"
        );
        assert!(archive.exists(), "archive should remain on failed remove");

        fs::set_permissions(&apps, fs::Permissions::from_mode(0o700)).unwrap();
        remove_run_dir(&run).unwrap();
        assert!(!run.exists());
    }

    #[test]
    fn only_run_timestamps_match() {
        assert!(is_timestamp(b"20261130T193000Z"));
        for name in [
            "old",
            "20261130T193000",
            "2026113T193000Z",
            "20261130T19300aZ",
            "",
        ] {
            assert!(!is_timestamp(name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn formats_utc_dates_and_leap_days() {
        assert_eq!(timestamp(0), "19700101T000000Z");
        assert_eq!(timestamp(1_709_210_576), "20240229T124256Z");
    }

    #[test]
    fn backup_dir_rejects_stacks_inside_run_folders() {
        let dir = tempdir().unwrap();
        let base = dir.path().join("backups");
        let config_dir = dir.path().join("config");
        fs::create_dir(&config_dir).unwrap();
        let config_path = config_dir.join("config.toml");
        for (relative, protected) in [
            ("20000101T000000Z", true),
            ("20000101T000000Z.partial", true),
            ("stacks/media", false),
        ] {
            let root = base.join(relative);
            fs::create_dir_all(&root).unwrap();
            fs::write(
                &config_path,
                format!(
                    "data_dir = {:?}\nbackup_dir = {:?}\n[stacks]\nmedia = {:?}\n",
                    dir.path().join("data"),
                    base,
                    root,
                ),
            )
            .unwrap();
            let config = Config::load_from(config_path.clone(), |_| None).unwrap();
            if protected {
                assert_eq!(
                    backup_dir(&config).unwrap_err().to_string(),
                    format!(
                        "a registered stack ({}) is inside the run folder {relative} of backup_dir {}; holo removes old run folders, so move it or change backup_dir",
                        root.display(),
                        base.display()
                    )
                );
            } else {
                assert_eq!(backup_dir(&config).unwrap(), base);
            }
        }
    }

    #[test]
    fn reads_its_own_manifest_and_refuses_future_and_unsafe_names() {
        let dir = tempdir().unwrap();
        let config = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let mut manifest = Manifest::new(&config, "1.0.0", timestamp(0)).unwrap();
        let path = dir.path().join("manifest.toml");
        fs::write(&path, toml::to_string(&manifest).unwrap()).unwrap();
        assert_eq!(Manifest::read(dir.path()).unwrap().time, manifest.time);
        fs::write(&path, "format = 2\n").unwrap();
        assert!(
            Manifest::read(dir.path())
                .unwrap_err()
                .to_string()
                .contains("newer holo")
        );
        manifest.archives.push(Archive::new(
            Kind::App,
            "../invalid".to_owned(),
            None,
            "live",
        ));
        fs::write(&path, toml::to_string(&manifest).unwrap()).unwrap();
        assert!(
            Manifest::read(dir.path())
                .unwrap_err()
                .to_string()
                .contains("invalid archive name")
        );
    }
}

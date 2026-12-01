use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use holo_config::{BackupLock, Config, Key};
use holo_log::{done, note, step};
use tracing::warn;

use crate::manifest::{self, MANIFEST_FILE, Manifest, Run, Status, is_timestamp};
use crate::overview::{RemoteRun as RunSummary, size};
use crate::retention::{self, LocalRun, RemotePlan};
use crate::signals::Interrupt;
use crate::{rclone, run, verify};

type Files = BTreeMap<String, u64>;
type Runs = BTreeMap<String, RemoteRun>;

#[derive(Default)]
struct RemoteRun {
    files: Files,
}

impl RemoteRun {
    fn uploaded(&self) -> bool {
        self.files.contains_key(MANIFEST_FILE)
    }

    fn size(&self) -> u64 {
        self.files.values().copied().fold(0, u64::saturating_add)
    }
}

struct Remote<'a> {
    root: String,
    host: &'a str,
    interrupt: &'a Interrupt,
}

impl<'a> Remote<'a> {
    fn new(config: &Config, host: &'a str, interrupt: &'a Interrupt) -> Result<Self> {
        let address = config
            .get(Key::BackupRemote)
            .context("set backup_remote with holo config set backup_remote <remote>")?;
        let root = rclone::host_path(address, host)?;
        Ok(Self {
            root,
            host,
            interrupt,
        })
    }

    fn run_path(&self, name: &str) -> String {
        format!("{}/{name}", self.root)
    }

    fn runs(&self) -> Result<Runs> {
        parse_runs(&list(self.interrupt, &self.root)?)
    }

    fn checked_listing<T>(&self, listing: Result<T>) -> Result<Option<T>> {
        match listing {
            Ok(runs) => Ok(Some(runs)),
            Err(err) => {
                self.interrupt.check()?;
                warn!("cannot list backup remote for {}: {err:#}", self.host);
                Ok(None)
            }
        }
    }

    fn print_runs(&self) -> Result<ExitCode> {
        let Some(runs) = self.checked_listing(self.runs())? else {
            return Ok(ExitCode::FAILURE);
        };
        let mut stdout = io::stdout().lock();
        let mut total = 0_u64;
        let count = runs.len();
        for run in summaries(runs) {
            writeln!(stdout, "{}  {}  {}", run.name, run.state(), size(run.bytes))?;
            total = total.saturating_add(run.bytes);
        }
        verify::write_total(&mut stdout, count, total)?;
        Ok(ExitCode::SUCCESS)
    }

    fn download(&self, base: &Path, requested: &str) -> Result<ExitCode> {
        let Some(runs) = self.checked_listing(self.runs())? else {
            return Ok(ExitCode::FAILURE);
        };
        let name = download_name(&runs, requested)?;
        self.interrupt.check()?;
        manifest::create_backup_dir(base)?;
        let run = Run::start_download(base, name)?;
        step!("downloading {name}");
        rclone::run(
            self.interrupt,
            "copy",
            [OsStr::new(&self.run_path(name)), run.partial.as_os_str()],
        )?;
        protect_download(&run.partial)?;
        check_download(&run.partial, name)?;
        self.interrupt.check()?;
        run.publish()?;
        done!("downloaded {name}");
        Ok(ExitCode::SUCCESS)
    }

    fn uploaded(
        &self,
        base: &Path,
        runs: &Runs,
        local: &[LocalRun],
    ) -> Result<BTreeMap<String, bool>> {
        let local_health: BTreeMap<_, _> = local
            .iter()
            .filter(|run| run.host.as_deref() == Some(self.host))
            .map(|run| (run.name.as_str(), run.healthy))
            .collect();
        let mut uploaded = BTreeMap::new();
        for (name, run) in runs.iter().filter(|(_, run)| run.uploaded()) {
            let healthy = match local_health.get(name.as_str()) {
                // A manifest cut short on the remote must not vouch for the run.
                Some(&healthy) => same_manifest(&base.join(name), &run.files)?.then_some(healthy),
                None => self.remote_health(name)?,
            };
            if let Some(healthy) = healthy {
                uploaded.insert(name.clone(), healthy);
            }
        }
        Ok(uploaded)
    }

    fn remote_health(&self, name: &str) -> Result<Option<bool>> {
        match self.read_health(name) {
            Ok(healthy) => Ok(Some(healthy)),
            Err(err) => {
                self.interrupt.check()?;
                warn!("cannot read remote run {name}, so holo counts it as incomplete: {err:#}");
                Ok(None)
            }
        }
    }

    fn read_health(&self, name: &str) -> Result<bool> {
        let path = format!("{}/{MANIFEST_FILE}", self.run_path(name));
        let input = rclone::run(self.interrupt, "cat", [path])?;
        let manifest = Manifest::parse(&input)?;
        ensure!(
            manifest.host == self.host,
            "manifest names another host ({})",
            manifest.host
        );
        Ok(manifest.healthy())
    }

    fn upload(&self, dir: &Path, name: &str, existing: Option<&RemoteRun>) -> Result<()> {
        let path = self.run_path(name);
        let local = files_for_upload(dir)?;
        if let Some(existing) = existing {
            check_remote_files(&local, &existing.files)?;
        }
        let args = [
            dir.as_os_str(),
            OsStr::new(&path),
            OsStr::new("--exclude"),
            OsStr::new("/manifest.toml"),
        ];
        rclone::run(self.interrupt, "copy", args)?;
        let remote = run_files(self.interrupt, &path)?;
        check_remote_files(&local, &remote)?;
        check_sizes(&local, &remote)?;
        rclone::run(
            self.interrupt,
            "check",
            [OsStr::new("--one-way")].into_iter().chain(args),
        )?;
        rclone::run(
            self.interrupt,
            "copyto",
            [
                dir.join(MANIFEST_FILE).as_os_str(),
                OsStr::new(&format!("{path}/{MANIFEST_FILE}")),
            ],
        )?;
        ensure!(
            same_manifest(dir, &run_files(self.interrupt, &path)?)?,
            "remote {MANIFEST_FILE} is missing or has the wrong size"
        );
        Ok(())
    }

    fn upload_missing(&self, base: &Path, runs: &Runs, plan: &mut RemotePlan<'_>) -> Result<bool> {
        if plan.uploads.is_empty() {
            note!("every run is on the remote");
        }
        let mut failed = false;
        for run in &plan.uploads {
            self.interrupt.check()?;
            let name = &run.name;
            step!("uploading {name}");
            match self.upload(&base.join(name), name, runs.get(name)) {
                Ok(()) => {
                    plan.uploaded.insert(name.clone(), run.healthy);
                    done!("uploaded {name}");
                }
                Err(err) => {
                    self.interrupt.check()?;
                    warn!("upload of {name} failed: {err:#}");
                    failed = true;
                }
            }
        }
        Ok(failed)
    }

    fn expire(&self, names: Vec<&str>) -> Result<bool> {
        let mut failed = false;
        for name in names {
            self.interrupt.check()?;
            let path = self.run_path(name);
            let removed = rclone::run(
                self.interrupt,
                "deletefile",
                [format!("{path}/{MANIFEST_FILE}")],
            )
            .and_then(|_| rclone::run(self.interrupt, "purge", [path]));
            match removed {
                Ok(_) => note!("removed run {name} from the remote"),
                Err(err) => {
                    self.interrupt.check()?;
                    warn!("cannot remove run {name} from the remote: {err:#}");
                    failed = true;
                }
            }
        }
        Ok(failed)
    }

    fn maintain(&self, config: &Config, base: &Path) -> Result<bool> {
        let local = run::read_local_runs(base)?;
        let keep = run::keep_count(config, Key::BackupKeepRemote)?;
        let listing = self.runs().and_then(|runs| {
            let uploaded = self.uploaded(base, &runs, &local)?;
            Ok((runs, uploaded))
        });
        let Some((runs, uploaded)) = self.checked_listing(listing)? else {
            return Ok(true);
        };
        let mut plan = RemotePlan::new(&local, uploaded, self.host, keep);
        let upload_failed = self.upload_missing(base, &runs, &mut plan)?;
        let expiry_failed = self.expire(plan.expiries(keep))?;
        let keep_local = run::keep_count(config, Key::BackupKeepLocal)?;
        let plan = retention::local_plan(&local, self.host, keep_local, Some(&plan));
        let local_failed = run::delete_local_runs(base, &plan, self.interrupt)?;
        Ok(upload_failed || expiry_failed || local_failed)
    }
}

pub(crate) fn upload(config: &Config) -> Result<ExitCode> {
    let host = manifest::host_name(config)?;
    let interrupt = Interrupt::new(config)?;
    let remote = Remote::new(config, &host, &interrupt)?;
    let _lock = BackupLock::take(config.path())?;
    let base = manifest::backup_dir(config)?;
    let uploaded = remote
        .maintain(config, &base)
        .map(|failed| ExitCode::from(u8::from(failed)));
    interrupt.finish("backup upload", uploaded)
}

pub(crate) fn ls(config: &Config, host: Option<&str>) -> Result<ExitCode> {
    let host = requested_host(config, host)?;
    let interrupt = Interrupt::new(config)?;
    let remote = Remote::new(config, &host, &interrupt)?;
    interrupt.finish("backup ls", remote.print_runs())
}

pub(crate) fn download(config: &Config, run: &str, host: Option<&str>) -> Result<ExitCode> {
    let host = requested_host(config, host)?;
    let interrupt = Interrupt::new(config)?;
    let remote = Remote::new(config, &host, &interrupt)?;
    let _lock = BackupLock::take(config.path())?;
    let base = manifest::backup_dir(config)?;
    interrupt.finish("backup download", remote.download(&base, run))
}

fn requested_host(config: &Config, host: Option<&str>) -> Result<String> {
    host.map_or_else(|| manifest::host_name(config), |name| Ok(name.to_owned()))
}

pub(crate) fn maintain(
    config: &Config,
    base: &Path,
    host: &str,
    interrupt: &Interrupt,
) -> Result<bool> {
    Remote::new(config, host, interrupt)?.maintain(config, base)
}

fn list(interrupt: &Interrupt, path: &str) -> Result<String> {
    rclone::run(interrupt, "lsf", list_args(path))
}

fn list_args(path: &str) -> [&str; 4] {
    [path, "-R", "--format", "ps"]
}

pub(crate) fn quiet_runs(path: &str) -> Result<Vec<RunSummary>> {
    let listing = rclone::quiet_list(list_args(path))?;
    Ok(summaries(parse_runs(&listing)?).collect())
}

fn parse_runs(listing: &str) -> Result<Runs> {
    let mut runs = Runs::new();
    for line in listing.lines() {
        let (path, size) = listing_entry(line)?;
        let (name, relative) = path.split_once('/').unwrap_or((path, ""));
        if !is_timestamp(name.as_bytes()) || (relative.is_empty() && size.is_some()) {
            continue;
        }
        let run = runs.entry(name.to_owned()).or_default();
        if let Some(size) = size {
            add_file(&mut run.files, relative, size)?;
        }
    }
    Ok(runs)
}

fn summaries(runs: Runs) -> impl Iterator<Item = RunSummary> {
    runs.into_iter().rev().map(|(name, run)| RunSummary {
        name,
        uploaded: run.uploaded(),
        bytes: run.size(),
    })
}

fn listing_entry(line: &str) -> Result<(&str, Option<u64>)> {
    let (path, size) = line
        .rsplit_once(';')
        .context("rclone listing is missing a size")?;
    if let Some(dir) = path.strip_suffix('/') {
        return Ok((dir, None));
    }
    // rclone prints -1 for files without a size, such as Google Docs. Such a
    // file never matches an archive, so it fails the size checks instead of
    // the whole listing.
    Ok((path, Some(size.parse().unwrap_or(u64::MAX))))
}

fn add_file(files: &mut Files, path: &str, size: u64) -> Result<()> {
    ensure!(
        files.insert(path.to_owned(), size).is_none(),
        "duplicate remote file {path}"
    );
    Ok(())
}

fn run_files(interrupt: &Interrupt, path: &str) -> Result<Files> {
    let listing = list(interrupt, path)?;
    let mut files = Files::new();
    for line in listing.lines() {
        let (path, size) = listing_entry(line)?;
        if let Some(size) = size {
            add_file(&mut files, path, size)?;
        }
    }
    Ok(files)
}

fn files_for_upload(dir: &Path) -> Result<Files> {
    let files = local_files(dir)?;
    let manifest = Manifest::read(dir)?;
    for archive in manifest
        .archives
        .iter()
        .filter(|archive| archive.status == Status::Complete)
    {
        let path = verify::archive_path(Path::new(""), archive);
        ensure!(
            path.to_str().and_then(|path| files.get(path)) == Some(&archive.size),
            "local archive {} is missing or has the wrong size",
            path.display()
        );
    }
    Ok(files)
}

fn local_files(dir: &Path) -> Result<Files> {
    let mut files = Files::new();
    for entry in ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .build()
        .skip(1)
    {
        let entry = entry.with_context(|| format!("read files in {}", dir.display()))?;
        let path = entry.path().strip_prefix(dir)?;
        let kind = entry.file_type().context("missing backup file type")?;
        if kind.is_dir() {
            continue;
        }
        ensure!(
            kind.is_file(),
            "backup file {} is not a regular file",
            path.display()
        );
        if path != Path::new(MANIFEST_FILE) {
            let name = path.to_str().context("backup file name is not UTF-8")?;
            files.insert(name.to_owned(), entry.metadata()?.len());
        }
    }
    Ok(files)
}

fn same_manifest(dir: &Path, remote: &Files) -> Result<bool> {
    let path = dir.join(MANIFEST_FILE);
    let size = fs::metadata(&path)
        .with_context(|| format!("read {}", path.display()))?
        .len();
    Ok(remote.get(MANIFEST_FILE) == Some(&size))
}

fn check_remote_files(local: &Files, remote: &Files) -> Result<()> {
    // An old or damaged manifest is replaced by the last copy of the upload.
    if let Some(foreign) = remote
        .keys()
        .find(|path| *path != MANIFEST_FILE && !local.contains_key(*path))
    {
        anyhow::bail!("remote run folder contains foreign file {foreign}");
    }
    Ok(())
}

fn check_sizes(local: &Files, remote: &Files) -> Result<()> {
    for (file, size) in local {
        ensure!(
            remote.get(file) == Some(size),
            "remote file {file} is missing or has the wrong size"
        );
    }
    Ok(())
}

fn download_name<'a>(runs: &'a Runs, requested: &str) -> Result<&'a str> {
    if requested == "latest" {
        return runs
            .iter()
            .rev()
            .find_map(|(name, run)| run.uploaded().then_some(name.as_str()))
            .context("there are no uploaded backup runs for this host");
    }
    runs.get_key_value(requested)
        .filter(|(_, run)| run.uploaded())
        .map(|(name, _)| name.as_str())
        .with_context(|| format!("backup run {requested} is not uploaded"))
}

fn protect_download(dir: &Path) -> Result<()> {
    for entry in ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .build()
        .skip(1)
    {
        let entry = entry.with_context(|| format!("read downloaded files in {}", dir.display()))?;
        let path = entry.path();
        let kind = entry.file_type().context("missing downloaded file type")?;
        ensure!(
            kind.is_file() || kind.is_dir(),
            "{} is not a regular file or folder",
            path.display()
        );
        let mode = if kind.is_dir() { 0o700 } else { 0o600 };
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .with_context(|| format!("set permissions on {}", path.display()))?;
        fs::File::open(path)?
            .sync_all()
            .with_context(|| format!("sync {}", path.display()))?;
    }
    Ok(())
}

fn check_download(dir: &Path, name: &str) -> Result<()> {
    let manifest = Manifest::read(dir)?;
    let completed = manifest
        .archives
        .iter()
        .filter(|archive| archive.status == Status::Complete);
    ensure!(
        verify::archives_valid(dir, &manifest, completed),
        "download of {name} failed verification"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_entries_without_a_size_do_not_fail() {
        assert_eq!(listing_entry("run/;-1").unwrap(), ("run", None));
        assert_eq!(
            listing_entry("run/holo.tar.zst;42").unwrap(),
            ("run/holo.tar.zst", Some(42))
        );
        assert_eq!(
            listing_entry("notes;x;-1").unwrap(),
            ("notes;x", Some(u64::MAX))
        );
        assert!(listing_entry("no size").is_err());
    }

    #[test]
    fn remote_summaries_count_run_files_and_mark_uploaded_runs() {
        let listing = "20261101T030000Z/;-1\n\
                       20261101T030000Z/holo.tar.zst;128\n\
                       20261201T030000Z/;-1\n\
                       20261201T030000Z/manifest.toml;64\n\
                       20261201T030000Z/apps/alpha.tar.zst;512\n\
                       20261202T030000Z;12\n\
                       other/manifest.toml;1024\n";
        let runs: Vec<_> = summaries(parse_runs(listing).unwrap())
            .map(|run| (run.state(), run.name, run.bytes))
            .collect();
        assert_eq!(
            runs,
            [
                ("uploaded", "20261201T030000Z".into(), 576),
                ("incomplete", "20261101T030000Z".into(), 128),
            ]
        );
    }
}

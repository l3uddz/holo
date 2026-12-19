use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::{BackupLock, Config, Key};
use holo_log::{Progress, Total, detail, done, note, step};
use holo_sys::process::CancelHandle;
use serde::Deserialize;
use tracing::{debug, warn};

use crate::manifest::{self, MANIFEST_FILE, Manifest, Run, Status, is_timestamp};
use crate::notify::Summary;
use crate::overview::{RemoteRun as RunSummary, configured_dir, local_listing, size};
use crate::retention::{self, LocalRun, RemotePlan};
use crate::signals::{Cancelled, Interrupt};
use crate::{combined, rclone, run, table, verify};

type Files = BTreeMap<String, u64>;
type Runs = BTreeMap<String, RemoteRun>;

/// The file that marks a run folder whose removal started: expiry moves
/// `manifest.toml` to it before the purge, so a later run can finish a
/// purge that failed, while other folders without a manifest stay.
const EXPIRING_FILE: &str = "holo-expiring";

#[derive(Default)]
struct RemoteRun {
    files: Files,
}

impl RemoteRun {
    fn uploaded(&self) -> bool {
        self.files.contains_key(MANIFEST_FILE)
    }

    /// Whether the removal of this run started and did not finish.
    fn expiring(&self) -> bool {
        !self.uploaded() && self.files.contains_key(EXPIRING_FILE)
    }

    fn size(&self) -> u64 {
        self.files.values().copied().fold(0, u64::saturating_add)
    }
}

struct Remote<'a> {
    address: &'a str,
    root: String,
    host: &'a str,
    interrupt: &'a Interrupt,
    /// The rclone command that compares an upload with the local run,
    /// chosen at the first upload.
    check: Cell<Option<&'static str>>,
    /// Whether holo already warned that an upload check compared sizes only.
    warned_sizes: Cell<bool>,
}

impl<'a> Remote<'a> {
    fn new(config: &'a Config, host: &'a str, interrupt: &'a Interrupt) -> Result<Self> {
        let address = config
            .get(Key::BackupRemote)
            .context("set backup_remote with holo config set backup_remote <remote>")?;
        let root = rclone::host_path(address, host)?;
        Ok(Self {
            address,
            root,
            host,
            interrupt,
            check: Cell::new(None),
            warned_sizes: Cell::new(false),
        })
    }

    fn run_path(&self, name: &str) -> String {
        format!("{}/{name}", self.root)
    }

    fn runs(&self) -> Result<Runs> {
        host_runs(Some(self.interrupt), self.address, &self.root)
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

    fn print_runs(&self, json: bool) -> Result<ExitCode> {
        let Some(runs) = self.checked_listing(self.runs())? else {
            return Ok(ExitCode::FAILURE);
        };
        let summaries: Vec<_> = summaries(runs).collect();
        let total = summaries
            .iter()
            .map(|run| run.bytes)
            .fold(0_u64, u64::saturating_add);
        let mut stdout = io::stdout().lock();
        if json {
            let entries = summaries
                .into_iter()
                .map(|run| verify::RunListEntry {
                    state: run.state().to_owned(),
                    name: run.name,
                    place: "remote",
                    apps: None,
                    bytes: run.bytes,
                    modes: Vec::new(),
                })
                .collect();
            verify::write_run_list_json(&mut stdout, entries, total)?;
            return Ok(ExitCode::SUCCESS);
        }
        let now = table::now();
        let rows: Vec<_> = summaries
            .into_iter()
            .map(|run| {
                vec![
                    table::name_and_age(&run.name, now),
                    run.state().to_owned(),
                    size(run.bytes),
                ]
            })
            .collect();
        holo_log::write_rows(&mut stdout, &rows)?;
        verify::write_total(&mut stdout, rows.len(), total)?;
        Ok(ExitCode::SUCCESS)
    }

    fn print_all(&self, base: &Path, json: bool) -> Result<ExitCode> {
        let Some(runs) = self.checked_listing(self.runs())? else {
            return Ok(ExitCode::FAILURE);
        };
        let local = local_listing(base)?.filter_map(verify::readable);
        let mut stdout = io::stdout().lock();
        if json {
            combined::write_json(&mut stdout, local, summaries(runs))?;
        } else {
            combined::write(&mut stdout, table::now(), local, summaries(runs))?;
        }
        Ok(ExitCode::SUCCESS)
    }

    fn download(&self, base: &Path, requested: &str) -> Result<ExitCode> {
        let Some(runs) = self.checked_listing(self.runs())? else {
            return Ok(ExitCode::FAILURE);
        };
        let name = self.download_name(&runs, requested)?;
        self.interrupt.check()?;
        manifest::create_backup_dir(base)?;
        let run = Run::start_download(base, name)?;
        step!("downloading {name}");
        self.copy(
            name,
            [OsStr::new(&self.run_path(name)), run.partial.as_os_str()],
        )?;
        protect_download(&run.partial)?;
        check_download(&run.partial, name, self.host, &|| {
            self.interrupt.cancelled()
        })?;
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

    /// The run to download: for `latest`, the newest uploaded run whose
    /// manifest holo can read, with a warning for each newer one it skips.
    /// A named run must have a readable manifest too.
    fn download_name<'r>(&self, runs: &'r Runs, requested: &str) -> Result<&'r str> {
        if requested == "latest" {
            for (name, _) in runs.iter().rev().filter(|(_, run)| run.uploaded()) {
                if self.remote_health(name)?.is_some() {
                    return Ok(name);
                }
            }
            bail!("there are no uploaded backup runs with a readable manifest for this host");
        }
        let name = runs
            .get_key_value(requested)
            .filter(|(_, run)| run.uploaded())
            .map(|(name, _)| name.as_str())
            .with_context(|| format!("backup run {requested} is not uploaded"))?;
        self.read_health(name)
            .with_context(|| format!("backup run {name} has no readable manifest on the remote"))?;
        Ok(name)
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

    fn upload(
        &self,
        dir: &Path,
        name: &str,
        local: &Files,
        existing: Option<&RemoteRun>,
    ) -> Result<()> {
        let path = self.run_path(name);
        if let Some(existing) = existing {
            check_remote_files(local, &existing.files)?;
        }
        let args = [
            dir.as_os_str(),
            OsStr::new(&path),
            OsStr::new("--exclude"),
            OsStr::new("/manifest.toml"),
        ];
        self.copy(name, args)?;
        detail!("checking {name} on the remote");
        let remote = run_files(self.interrupt, &path)?;
        check_remote_files(local, &remote)?;
        check_sizes(local, &remote)?;
        if rclone::check(
            self.interrupt,
            self.check_command(&path)?,
            [OsStr::new("--one-way")].into_iter().chain(args),
        )? {
            self.warn_sizes_only();
        }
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

    /// `check` when the remote has a hash, `cryptcheck` on a crypt remote
    /// whose base has one, and else `check` with a warning, because rclone
    /// then compares only sizes. `path` is a run folder on the remote.
    fn check_command(&self, path: &str) -> Result<&'static str> {
        if let Some(command) = self.check.get() {
            return Ok(command);
        }
        let command = if self.has_hashes(path)? {
            "check"
        } else if self.is_crypt(path)? {
            "cryptcheck"
        } else {
            self.warn_sizes_only();
            "check"
        };
        debug!("uploads are checked with rclone {command}");
        self.check.set(Some(command));
        Ok(command)
    }

    /// Warns once per command that an upload check compared only sizes.
    fn warn_sizes_only(&self) {
        if !self.warned_sizes.replace(true) {
            warn!(
                "rclone could not compare the hash of every uploaded file, so the upload check compares only the sizes of those files"
            );
        }
    }

    fn has_hashes(&self, path: &str) -> Result<bool> {
        match rclone::run(self.interrupt, "backend", ["features", path]) {
            Ok(features) => Ok(
                serde_json::from_str::<serde_json::Value>(&features).is_ok_and(|features| {
                    features["Hashes"]
                        .as_array()
                        .is_some_and(|hashes| !hashes.is_empty())
                }),
            ),
            Err(err) => {
                self.interrupt.check()?;
                debug!("cannot read the remote's features: {err:#}");
                Ok(false)
            }
        }
    }

    /// Whether `rclone cryptcheck` works on `path`: it fails on a remote
    /// that is not crypt and on a crypt remote whose base has no hash.
    fn is_crypt(&self, path: &str) -> Result<bool> {
        let empty = tempfile::tempdir().context("create an empty folder")?;
        let probe = [empty.path().as_os_str(), OsStr::new(path)];
        match rclone::run(
            self.interrupt,
            "cryptcheck",
            [OsStr::new("--one-way")].into_iter().chain(probe),
        ) {
            Ok(_) => Ok(true),
            Err(err) => {
                self.interrupt.check()?;
                debug!("rclone cryptcheck does not work on the remote: {err:#}");
                Ok(false)
            }
        }
    }

    fn copy(&self, name: &str, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<()> {
        let progress = Progress::start(name, Total::Unknown);
        rclone::copy(self.interrupt, args, &progress)
    }

    fn note_nothing_to_upload(&self, local: &[LocalRun]) {
        let own = local
            .iter()
            .any(|run| run.finished() && run.host.as_deref() == Some(self.host));
        if own {
            note!("every run is on the remote");
        } else {
            note!("no finished local run of host `{}` to upload", self.host);
        }
    }

    fn upload_missing(
        &self,
        base: &Path,
        runs: &Runs,
        plan: &mut RemotePlan<'_>,
        local: &[LocalRun],
    ) -> Result<bool> {
        if plan.uploads.is_empty() {
            self.note_nothing_to_upload(local);
        }
        let mut failed = false;
        for run in &plan.uploads {
            self.interrupt.check()?;
            let name = &run.name;
            step!("uploading {name}");
            match self.upload_run(&base.join(name), name, runs.get(name))? {
                Outcome::Uploaded => {
                    plan.uploaded.insert(name.clone(), run.healthy);
                    done!("uploaded {name}");
                }
                Outcome::CheckFailed => {
                    plan.failed_checks.insert(name.clone());
                    failed = true;
                }
                Outcome::Failed => failed = true,
            }
        }
        Ok(failed)
    }

    /// Checks and uploads the run in `dir`, and logs a failure. Only an
    /// interrupt is an error.
    fn upload_run(&self, dir: &Path, name: &str, existing: Option<&RemoteRun>) -> Result<Outcome> {
        detail!("checking {name} before the upload");
        let checked = files_for_upload(dir, &|| self.interrupt.cancelled());
        let (outcome, result) = match checked {
            Ok(local) => (
                Outcome::Failed,
                self.upload(dir, name, &local, existing)
                    .map(|()| Outcome::Uploaded),
            ),
            Err(err) => (Outcome::CheckFailed, Err(err)),
        };
        result.or_else(|err| {
            self.interrupt.check()?;
            warn!("upload of {name} failed: {err:#}");
            Ok(outcome)
        })
    }

    /// Removes the uploaded runs `names`: each manifest first becomes the
    /// expiry marker, then the folder goes.
    fn expire(&self, names: Vec<&str>, mut summary: Option<&mut Summary>) -> Result<bool> {
        let mut failed = false;
        for name in names {
            self.interrupt.check()?;
            let path = self.run_path(name);
            let removed = rclone::run(
                self.interrupt,
                "moveto",
                [
                    format!("{path}/{MANIFEST_FILE}"),
                    format!("{path}/{EXPIRING_FILE}"),
                ],
            )
            .and_then(|_| self.remove_run(&path));
            failed |= self.record_removal(name, removed, summary.as_deref_mut(), "removed")?;
        }
        Ok(failed)
    }

    /// Removes the run folder `path` whose manifest is already the expiry
    /// marker. The marker goes last, with the folder, so a removal that
    /// stops half way always leaves it for the next run to finish.
    fn remove_run(&self, path: &str) -> Result<()> {
        let marker = format!("/{EXPIRING_FILE}");
        rclone::run(self.interrupt, "delete", [path, "--exclude", &marker])?;
        rclone::run(self.interrupt, "purge", [path]).map(drop)
    }

    /// Removes the run folders whose removal started in an earlier run and
    /// failed, and drops them from `runs`.
    fn finish_expiries(&self, runs: &mut Runs, mut summary: Option<&mut Summary>) -> Result<bool> {
        let names: Vec<String> = runs
            .iter()
            .filter(|(_, run)| run.expiring())
            .map(|(name, _)| name.clone())
            .collect();
        let mut failed = false;
        for name in names {
            self.interrupt.check()?;
            let removed = self.remove_run(&self.run_path(&name));
            let ok = removed.is_ok();
            failed |=
                self.record_removal(&name, removed, summary.as_deref_mut(), "finished removing")?;
            if ok {
                runs.remove(&name);
            }
        }
        Ok(failed)
    }

    /// Logs and counts one removal. Returns whether it failed; an
    /// interrupt is an error.
    fn record_removal<T>(
        &self,
        name: &str,
        removed: Result<T>,
        summary: Option<&mut Summary>,
        verb: &str,
    ) -> Result<bool> {
        match removed {
            Ok(_) => {
                if let Some(summary) = summary {
                    summary.removed_remote += 1;
                }
                note!("{verb} run {name} from the remote");
                Ok(false)
            }
            Err(err) => {
                self.interrupt.check()?;
                warn!("cannot remove run {name} from the remote: {err:#}");
                Ok(true)
            }
        }
    }

    fn maintain(
        &self,
        config: &Config,
        base: &Path,
        mut summary: Option<&mut Summary>,
    ) -> Result<bool> {
        let local = run::read_local_runs(base)?;
        let keep = run::keep_count(config, Key::BackupKeepRemote)?;
        let listing = self.runs().and_then(|runs| {
            let uploaded = self.uploaded(base, &runs, &local)?;
            Ok((runs, uploaded))
        });
        let Some((mut runs, uploaded)) = self.checked_listing(listing)? else {
            return Ok(true);
        };
        let finish_failed = self.finish_expiries(&mut runs, summary.as_deref_mut())?;
        let mut plan = RemotePlan::new(&local, uploaded, self.host, keep);
        let upload = self.upload_missing(base, &runs, &mut plan, &local);
        if let Some(summary) = summary.as_deref_mut() {
            summary.record_uploads(&plan);
        }
        let upload_failed = upload?;
        let expiry_failed = self.expire(plan.expiries(keep), summary.as_deref_mut())?;
        let keep_local = run::keep_count(config, Key::BackupKeepLocal)?;
        if keep_local == 0 {
            run::refresh_estimate_cache(config, base, self.host);
        }
        let local_plan = retention::local_plan(&local, self.host, keep_local, Some(&plan));
        warn_pending(plan.pending_count(), local_plan.kept_not_uploaded);
        let local_failed = run::delete_local_runs(base, &local_plan, self.interrupt, summary)?;
        Ok(finish_failed || upload_failed || expiry_failed || local_failed)
    }
}

/// How the upload of one run ended.
enum Outcome {
    Uploaded,
    /// The local run failed its check before the upload.
    CheckFailed,
    Failed,
}

fn warn_pending(pending: usize, kept: usize) {
    if pending == 0 {
        return;
    }
    let noun = if pending == 1 { "run is" } else { "runs are" };
    let kept = if kept == 0 {
        String::new()
    } else {
        format!("; local retention kept {kept} of them")
    };
    warn!(
        "{pending} local {noun} not on the remote yet{kept}. Run `holo backup upload` when the remote works"
    );
}

pub(crate) fn upload(config: &Config) -> Result<ExitCode> {
    if run::keep_count(config, Key::BackupKeepLocal)? == 0 {
        run::check_estimate_cache_path(config)?;
    }
    let host = manifest::host_name(config)?;
    let interrupt = Interrupt::new(config)?;
    let remote = Remote::new(config, &host, &interrupt)?;
    let _lock = BackupLock::take(config.path())?;
    let base = manifest::backup_dir(config)?;
    let uploaded = remote
        .maintain(config, &base, None)
        .map(|failed| ExitCode::from(u8::from(failed)));
    interrupt.finish("backup upload", uploaded)
}

pub(crate) fn ls(config: &Config, host: Option<&str>, json: bool) -> Result<ExitCode> {
    let host = requested_host(config, host)?;
    let interrupt = Interrupt::new(config)?;
    let remote = Remote::new(config, &host, &interrupt)?;
    interrupt.finish("backup ls", remote.print_runs(json))
}

pub(crate) fn ls_all(config: &Config, json: bool) -> Result<ExitCode> {
    let base = configured_dir(config)?;
    let host = manifest::host_name(config)?;
    let interrupt = Interrupt::new(config)?;
    let remote = Remote::new(config, &host, &interrupt)?;
    interrupt.finish("backup ls", remote.print_all(&base, json))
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
    summary: Option<&mut Summary>,
) -> Result<bool> {
    Remote::new(config, host, interrupt)?.maintain(config, base, summary)
}

pub(crate) fn quiet_runs(
    address: &str,
    path: &str,
    cancel: Option<&CancelHandle>,
) -> Result<Vec<RunSummary>> {
    Ok(summaries(host_runs_with(None, cancel, address, path)?).collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct FolderStat {
    is_dir: bool,
}

fn host_runs(interrupt: Option<&Interrupt>, address: &str, path: &str) -> Result<Runs> {
    host_runs_with(interrupt, None, address, path)
}

fn host_runs_with(
    interrupt: Option<&Interrupt>,
    cancel: Option<&CancelHandle>,
    address: &str,
    path: &str,
) -> Result<Runs> {
    let ls = |args| match cancel {
        Some(handle) => rclone::lsjson_cancellable(Some(handle), args),
        None => rclone::lsjson(interrupt, args),
    };
    if let Some(listing) = ls(["-R", path])? {
        return parse_runs(&listing);
    }
    if let Some(stat) = ls(["--stat", address])? {
        let info: Option<FolderStat> = serde_json::from_str(&stat)
            .with_context(|| format!("read rclone stat for {address}"))?;
        ensure!(
            info.is_some_and(|info| info.is_dir),
            "{address} is not a folder"
        );
    }
    Ok(Runs::new())
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListingEntry {
    path: String,
    size: i64,
    is_dir: bool,
}

impl ListingEntry {
    fn file_size(&self) -> Option<u64> {
        // rclone reports a negative size for files such as Google Docs.
        // Such files must not match an archive in the size checks.
        (!self.is_dir).then(|| u64::try_from(self.size).unwrap_or(u64::MAX))
    }
}

fn listing_entries(listing: &str) -> Result<Vec<ListingEntry>> {
    serde_json::from_str(listing).context("read rclone listing")
}

fn parse_runs(listing: &str) -> Result<Runs> {
    let mut runs = Runs::new();
    for entry in listing_entries(listing)? {
        let path = entry.path.as_str();
        let size = entry.file_size();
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

fn add_file(files: &mut Files, path: &str, size: u64) -> Result<()> {
    ensure!(
        files.insert(path.to_owned(), size).is_none(),
        "duplicate remote file {path}"
    );
    Ok(())
}

fn run_files(interrupt: &Interrupt, path: &str) -> Result<Files> {
    let listing = rclone::lsjson(Some(interrupt), ["-R", path])?
        .with_context(|| format!("remote run folder {path} does not exist"))?;
    let mut files = Files::new();
    for entry in listing_entries(&listing)? {
        if let Some(size) = entry.file_size() {
            add_file(&mut files, &entry.path, size)?;
        }
    }
    Ok(files)
}

/// The files of the local run `dir`, after checking every complete archive
/// against the size and SHA-256 that its manifest records, so that a run
/// whose bytes changed after the backup never counts as uploaded. It stops
/// before each archive and between hash blocks once `cancelled` is true.
fn files_for_upload(dir: &Path, cancelled: &dyn Fn() -> bool) -> Result<Files> {
    let files = local_files(dir)?;
    let manifest = Manifest::read(dir)?;
    for archive in manifest
        .archives
        .iter()
        .filter(|archive| archive.status == Status::Complete)
    {
        if cancelled() {
            return Err(Cancelled.into());
        }
        let path = verify::archive_path(Path::new(""), archive);
        ensure!(
            path.to_str().and_then(|path| files.get(path)) == Some(&archive.size),
            "local archive {} is missing or has the wrong size",
            path.display()
        );
        verify::checked_file_until(archive, &dir.join(&path), cancelled)
            .with_context(|| format!("local archive {} failed its check", path.display()))?;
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

fn check_download(
    dir: &Path,
    name: &str,
    expected_host: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let manifest = Manifest::read(dir)?;
    ensure!(
        manifest.host == expected_host,
        "downloaded manifest names another host ({})",
        manifest.host
    );
    let completed = manifest
        .archives
        .iter()
        .filter(|archive| archive.status == Status::Complete);
    ensure!(
        verify::archives_valid_until(dir, &manifest, completed, Path::new(""), cancelled)?,
        "download of {name} failed verification"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_preserves_names_and_accepts_unknown_file_sizes() {
        let runs =
            parse_runs(r#"[{"Path":"20261201T030000Z/notes;\nexample","Size":-1,"IsDir":false}]"#)
                .unwrap();
        assert_eq!(runs["20261201T030000Z"].files["notes;\nexample"], u64::MAX);
    }

    #[test]
    fn remote_summaries_count_run_files_and_mark_uploaded_runs() {
        let listing = r#"[
            {"Path":"20261101T030000Z","Size":-1,"IsDir":true},
            {"Path":"20261101T030000Z/holo.tar.zst","Size":128,"IsDir":false},
            {"Path":"20261201T030000Z","Size":-1,"IsDir":true},
            {"Path":"20261201T030000Z/manifest.toml","Size":64,"IsDir":false},
            {"Path":"20261201T030000Z/apps/alpha.tar.zst","Size":512,"IsDir":false},
            {"Path":"20261202T030000Z","Size":12,"IsDir":false},
            {"Path":"other/manifest.toml","Size":1024,"IsDir":false}
        ]"#;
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

    #[test]
    fn check_download_verifies_manifest_host_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let config_file = dir.path().join("config.toml");
        fs::write(&config_file, "hostname = \"host-a\"\n").unwrap();
        let config = Config::load_from(config_file, |_| None).unwrap();
        let run = dir.path().join("run");
        fs::create_dir(&run).unwrap();
        let mut manifest = Manifest::new(&config, "0.10.0", "20261201T030000Z".to_owned()).unwrap();
        manifest
            .archives
            .push(crate::config_archive::write(&config, &run).unwrap());
        fs::write(run.join(MANIFEST_FILE), toml::to_string(&manifest).unwrap()).unwrap();

        let err = check_download(&run, "20261201T030000Z", "host-b", &|| false).unwrap_err();
        assert!(err.to_string().contains("another host (host-a)"), "{err:#}");

        let err = check_download(&run, "20261201T030000Z", "host-a", &|| true).unwrap_err();
        assert!(err.is::<Cancelled>(), "{err:#}");

        check_download(&run, "20261201T030000Z", "host-a", &|| false).unwrap();
    }
}

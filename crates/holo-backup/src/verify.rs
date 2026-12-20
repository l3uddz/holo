use std::fs::File;
use std::io::{self, Seek as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_log::done;
use md5::{Digest as _, Md5};
use serde::Serialize;
use tracing::warn;

use crate::extract::{self, Owner, Remap};
use crate::manifest::{Archive, CONFIG_ARCHIVE, Kind, Manifest, Status, is_timestamp};
use crate::overview::{
    LocalRun, LocalRunState, configured_dir, is_partial, local_listing, run_folders, size,
};
use crate::signals::Cancelled;
use crate::{config_archive, helper, table, walk};

#[derive(Serialize)]
struct RunListJson {
    runs: Vec<RunListEntry>,
    total_bytes: u64,
}

#[derive(Serialize)]
pub(crate) struct RunListEntry {
    pub(crate) name: String,
    pub(crate) place: &'static str,
    pub(crate) state: String,
    pub(crate) apps: Option<usize>,
    pub(crate) bytes: u64,
    pub(crate) modes: Vec<String>,
}

pub(crate) fn split_modes(modes: &str) -> Vec<String> {
    if modes.is_empty() {
        Vec::new()
    } else {
        modes.split(',').map(str::to_owned).collect()
    }
}

pub(crate) fn write_run_list_json(
    out: &mut impl io::Write,
    runs: Vec<RunListEntry>,
    total_bytes: u64,
) -> Result<()> {
    serde_json::to_writer_pretty(&mut *out, &RunListJson { runs, total_bytes })
        .context("failed to write JSON to stdout")?;
    writeln!(out)?;
    Ok(())
}

pub(crate) fn ls(config: &Config, json: bool) -> Result<ExitCode> {
    let base = configured_dir(config)?;
    let runs: Vec<_> = local_listing(&base)?.filter_map(readable).collect();
    let total = runs
        .iter()
        .map(|run| run.bytes)
        .fold(0_u64, u64::saturating_add);
    let mut stdout = io::stdout().lock();
    if json {
        let entries = runs
            .into_iter()
            .map(|run| RunListEntry {
                name: run.name,
                place: "local",
                state: run.state.to_string(),
                apps: Some(run.apps),
                bytes: run.bytes,
                modes: split_modes(&run.modes),
            })
            .collect();
        write_run_list_json(&mut stdout, entries, total)?;
        return Ok(ExitCode::SUCCESS);
    }
    let now = table::now();
    let rows: Vec<_> = runs
        .into_iter()
        .map(|run| {
            let mut row = vec![table::name_and_age(&run.name, now)];
            row.extend(local_fields(&run));
            row
        })
        .collect();
    holo_log::write_rows(&mut stdout, &rows)?;
    write_total(&mut stdout, rows.len(), total)?;
    Ok(ExitCode::SUCCESS)
}

/// Keeps a run whose manifest could be read, and warns about any other.
pub(crate) fn readable(run: LocalRun) -> Option<LocalRun> {
    if let LocalRunState::Unreadable(err) = &run.state {
        warn!("{err:#}; the list leaves it out");
        return None;
    }
    Some(run)
}

/// The fields after the name and age on a line of `holo backup ls`: state, app
/// count, size and modes.
pub(crate) fn local_fields(run: &LocalRun) -> [String; 4] {
    let modes = if run.modes.is_empty() {
        "-"
    } else {
        &run.modes
    };
    let noun = if run.apps == 1 { "app" } else { "apps" };
    [
        run.state.to_string(),
        format!("{} {noun}", run.apps),
        size(run.bytes),
        modes.to_owned(),
    ]
}

/// Writes the closing line of a run list: the number of runs and their
/// size. An empty list gets no line.
pub(crate) fn write_total(out: &mut impl io::Write, runs: usize, bytes: u64) -> io::Result<()> {
    if runs == 0 {
        return Ok(());
    }
    let noun = if runs == 1 { "run" } else { "runs" };
    writeln!(out, "total  {runs} {noun}  {}", size(bytes))
}

pub(crate) fn run_dir(config: &Config, run: &str) -> Result<PathBuf> {
    let path = if run == "latest" {
        run_folders(&configured_dir(config)?)?
            .into_iter()
            .find(|(_, dir)| !is_partial(dir))
            .map(|(_, path)| path)
            .context("there are no finished backup runs")?
    } else if is_timestamp(run.strip_suffix(".partial").unwrap_or(run).as_bytes()) {
        configured_dir(config)?.join(run)
    } else {
        PathBuf::from(run)
    };
    ensure!(
        !is_partial(&path),
        "backup run {} is incomplete",
        path.display()
    );
    let path = path
        .canonicalize()
        .with_context(|| format!("find backup run {}", path.display()))?;
    ensure!(
        !is_partial(&path),
        "backup run {} is incomplete",
        path.display()
    );
    Ok(path)
}

pub(crate) fn verify(config: &Config, run: &str) -> Result<ExitCode> {
    let dir = run_dir(config, run)?;
    let manifest = Manifest::read(&dir)?;
    let valid = archives_valid(&dir, &manifest, manifest.archives.iter(), &dir);
    Ok(ExitCode::from(u8::from(!valid)))
}

pub(crate) fn archives_valid<'a>(
    dir: &Path,
    manifest: &Manifest,
    archives: impl Iterator<Item = &'a Archive>,
    display_root: &Path,
) -> bool {
    archives_valid_until(dir, manifest, archives, display_root, &|| false).unwrap_or(false)
}

pub(crate) fn archives_valid_until<'a>(
    dir: &Path,
    manifest: &Manifest,
    archives: impl Iterator<Item = &'a Archive>,
    display_root: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<bool> {
    let mut valid = true;
    for archive in archives {
        if cancelled() {
            return Err(Cancelled.into());
        }
        let relative = archive_path(Path::new(""), archive);
        let label = display_root.join(&relative);
        match verify_archive(archive, &dir.join(relative), &label, manifest, cancelled) {
            Ok(()) => done!("verified {}", label.display()),
            Err(err) if is_cancelled(&err) || cancelled() => return Err(Cancelled.into()),
            Err(err) => {
                warn!("{}: {err:#}", label.display());
                valid = false;
            }
        }
    }
    Ok(valid)
}

fn is_cancelled(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause.is::<Cancelled>()
            || cause
                .downcast_ref::<io::Error>()
                .and_then(io::Error::get_ref)
                .is_some_and(<dyn std::error::Error + Send + Sync>::is::<Cancelled>)
    })
}

fn verify_archive(
    archive: &Archive,
    path: &Path,
    label: &Path,
    manifest: &Manifest,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let file = checked_file_as(archive, path, label, io::sink(), cancelled)?;
    let input = Cancellable {
        inner: file,
        cancelled,
    };
    if archive.kind == Kind::Config {
        return config_archive::verify(input, manifest.stacks.len());
    }
    let owner = Owner {
        uid: manifest.uid,
        gid: manifest.gid,
    };
    extract::verify(
        input,
        Remap {
            from: owner,
            to: owner,
        },
    )
}

pub(crate) fn archive_path(dir: &Path, archive: &Archive) -> PathBuf {
    match archive.kind {
        Kind::Config => dir.join(CONFIG_ARCHIVE),
        Kind::App => dir.join("apps").join(format!("{}.tar.zst", archive.name)),
    }
}

pub(crate) fn checked_file(archive: &Archive, path: &Path) -> Result<File> {
    checked_file_as(archive, path, path, io::sink(), &|| false)
}

/// Checks `archive` like [`checked_file`], and returns the MD5 of the same
/// bytes when `with_md5` is set. It stops reading with [`Cancelled`] as soon
/// as `cancelled` returns true.
pub(crate) fn check_archive_until(
    archive: &Archive,
    path: &Path,
    with_md5: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<String>> {
    let mut md5 = with_md5.then(Md5::new);
    checked_file_as(archive, path, path, Md5Writer(md5.as_mut()), cancelled)?;
    Ok(md5.map(|md5| helper::hex(&md5.finalize())))
}

struct Md5Writer<'a>(Option<&'a mut Md5>);

impl io::Write for Md5Writer<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(md5) = &mut self.0 {
            md5.update(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn checked_file_as(
    archive: &Archive,
    path: &Path,
    label: &Path,
    copy: impl io::Write,
    cancelled: &dyn Fn() -> bool,
) -> Result<File> {
    ensure!(
        archive.status == Status::Complete,
        "archive failed in this run"
    );
    let mut file = walk::open_file_as(path, label)?;
    ensure!(
        file.metadata()?.is_file(),
        "{} is not a regular archive file",
        label.display()
    );
    let input = Cancellable {
        inner: &mut file,
        cancelled,
    };
    let (hash, size) = helper::hash_copy(input, copy, |_| {})?;
    ensure!(
        Some(&hash) == archive.sha256.as_ref() && size == archive.size,
        "SHA-256 or size mismatch in {}",
        label.display()
    );
    file.rewind()?;
    Ok(file)
}

/// A reader that fails with [`Cancelled`] once `cancelled` returns true.
struct Cancellable<'a, R> {
    inner: R,
    cancelled: &'a dyn Fn() -> bool,
}

impl<R: io::Read> io::Read for Cancellable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.cancelled)() {
            return Err(io::Error::other(Cancelled));
        }
        self.inner.read(buf)
    }
}

pub(crate) fn free_space(path: &Path) -> Result<u64> {
    #[cfg(debug_assertions)]
    if let Ok(bytes) = std::env::var("HOLO_TEST_FREE_SPACE") {
        return bytes.parse().context("read HOLO_TEST_FREE_SPACE");
    }

    let mut dir = path;
    loop {
        match rustix::fs::statvfs(dir) {
            Ok(stat) => return Ok(stat.f_bavail.saturating_mul(stat.f_frsize)),
            Err(rustix::io::Errno::NOENT) => {
                dir = dir.parent().context("no existing destination directory")?;
            }
            Err(err) => {
                return Err(err).with_context(|| format!("read free space at {}", dir.display()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Read as _;

    use super::*;

    #[test]
    fn a_cancelled_hash_stops_between_blocks() {
        let checks = Cell::new(0);
        let cancelled = || {
            checks.set(checks.get() + 1);
            checks.get() > 2
        };
        let input = Cancellable {
            inner: io::repeat(0).take(1 << 20),
            cancelled: &cancelled,
        };
        let err = helper::hash_copy(input, io::sink(), |_| {}).unwrap_err();
        let inner = err.downcast_ref::<io::Error>().and_then(io::Error::get_ref);
        assert!(inner.is_some_and(<dyn std::error::Error + Send + Sync>::is::<Cancelled>));
        assert_eq!(checks.get(), 3);
    }

    #[test]
    fn archives_valid_until_stops_before_and_during_archive_verification() {
        let dir = tempfile::tempdir().unwrap();
        let config_file = dir.path().join("config.toml");
        std::fs::write(&config_file, "").unwrap();
        let config = Config::load_from(config_file, |_| None).unwrap();
        let run = dir.path().join("run");
        std::fs::create_dir(&run).unwrap();
        let mut manifest = Manifest::new(&config, "0.10.0", "20261201T030000Z".to_owned()).unwrap();
        manifest
            .archives
            .push(config_archive::write(&config, &run).unwrap());

        let err = archives_valid_until(
            &run,
            &manifest,
            manifest.archives.iter(),
            Path::new(""),
            &|| true,
        )
        .unwrap_err();
        assert!(err.is::<Cancelled>(), "{err:#}");

        // Let the SHA-256 pass finish and cancel during the zstd/tar verification pass.
        let checks = Cell::new(0);
        let cancel_on_decompress = || {
            let count = checks.get() + 1;
            checks.set(count);
            count > 3
        };
        let err = archives_valid_until(
            &run,
            &manifest,
            manifest.archives.iter(),
            Path::new(""),
            &cancel_on_decompress,
        )
        .unwrap_err();
        assert!(err.is::<Cancelled>(), "{err:#}");
    }
}

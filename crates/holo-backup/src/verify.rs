use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use holo_log::done;
use tracing::warn;

use crate::extract::{self, Owner, Remap};
use crate::manifest::{Archive, CONFIG_ARCHIVE, Kind, Manifest, Status, is_timestamp};
use crate::{config_archive, helper, walk};

pub(crate) fn ls(config: &Config) -> Result<ExitCode> {
    let base = configured_dir(config)?;
    let mut stdout = io::stdout().lock();
    let runs = runs(&base)?;
    let mut total = 0_u64;
    for (name, dir) in &runs {
        let (summary, bytes) = if is_partial(dir) {
            let bytes = folder_size(dir)?;
            (format!("incomplete  0 apps  {}  -", size(bytes)), bytes)
        } else {
            summarize(&Manifest::read(dir).with_context(|| format!("read run {name}"))?)
        };
        writeln!(stdout, "{name}  {summary}")?;
        total = total.saturating_add(bytes);
    }
    write_total(&mut stdout, runs.len(), total)?;
    Ok(ExitCode::SUCCESS)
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

/// Adds up the regular files in a folder, such as an interrupted run.
fn folder_size(dir: &Path) -> Result<u64> {
    let mut bytes = 0_u64;
    for entry in ignore::WalkBuilder::new(dir)
        .standard_filters(false)
        .build()
    {
        let entry = entry.with_context(|| format!("read files in {}", dir.display()))?;
        if entry.file_type().is_some_and(|kind| kind.is_file()) {
            bytes = bytes.saturating_add(entry.metadata()?.len());
        }
    }
    Ok(bytes)
}

fn summarize(manifest: &Manifest) -> (String, u64) {
    let apps: Vec<_> = manifest
        .archives
        .iter()
        .filter(|archive| archive.kind == Kind::App)
        .collect();
    let failed = apps
        .iter()
        .filter(|archive| archive.status == Status::Failed)
        .count();
    let state = if failed > 0 {
        format!("failed: {failed}")
    } else {
        "complete".to_owned()
    };
    let bytes = manifest
        .archives
        .iter()
        .map(|archive| archive.size)
        .fold(0_u64, u64::saturating_add);
    let modes: BTreeSet<_> = apps.iter().map(|archive| archive.mode.as_str()).collect();
    let modes = modes.into_iter().collect::<Vec<_>>().join(",");
    let modes = if modes.is_empty() { "-" } else { &modes };
    let summary = format!("{state}  {} apps  {}  {modes}", apps.len(), size(bytes));
    (summary, bytes)
}

fn configured_dir(config: &Config) -> Result<PathBuf> {
    config
        .backup_dir()
        .context("set backup_dir with `holo config set backup_dir <path>`")
}

pub(crate) fn runs(base: &Path) -> Result<Vec<(String, PathBuf)>> {
    let entries = match fs::read_dir(base) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("read {}", base.display())),
    };
    let mut runs = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if is_timestamp(name.strip_suffix(".partial").unwrap_or(&name).as_bytes())
            && entry.file_type()?.is_dir()
        {
            runs.push((name, entry.path()));
        }
    }
    runs.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    Ok(runs)
}

pub(crate) fn run_dir(config: &Config, run: &str) -> Result<PathBuf> {
    let path = if run == "latest" {
        runs(&configured_dir(config)?)?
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

fn is_partial(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "partial")
}

pub(crate) fn verify(config: &Config, run: &str) -> Result<ExitCode> {
    let dir = run_dir(config, run)?;
    let manifest = Manifest::read(&dir)?;
    let valid = archives_valid(&dir, &manifest, manifest.archives.iter());
    Ok(ExitCode::from(u8::from(!valid)))
}

pub(crate) fn archives_valid<'a>(
    dir: &Path,
    manifest: &Manifest,
    archives: impl Iterator<Item = &'a Archive>,
) -> bool {
    let mut valid = true;
    for archive in archives {
        let path = archive_path(dir, archive);
        if let Err(err) = verify_archive(archive, &path, manifest) {
            warn!("{}: {err:#}", path.display());
            valid = false;
        } else {
            done!("verified {}", path.display());
        }
    }
    valid
}

fn verify_archive(archive: &Archive, path: &Path, manifest: &Manifest) -> Result<()> {
    let file = checked_file(archive, path)?;
    if archive.kind == Kind::Config {
        return config_archive::verify(file, manifest.stacks.len());
    }
    let owner = Owner {
        uid: manifest.uid,
        gid: manifest.gid,
    };
    extract::verify(
        file,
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
    ensure!(
        archive.status == Status::Complete,
        "archive failed in this run"
    );
    let mut file = walk::open_file(path)?;
    ensure!(
        file.metadata()?.is_file(),
        "{} is not a regular archive file",
        path.display()
    );
    let (hash, size) = helper::hash_copy(&mut file, io::sink())?;
    ensure!(
        Some(&hash) == archive.sha256.as_ref() && size == archive.size,
        "SHA-256 or size mismatch in {}",
        path.display()
    );
    file.rewind()?;
    Ok(file)
}

pub(crate) fn free_space(path: &Path) -> Result<u64> {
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

/// Formats a byte count in binary units with one decimal, such as
/// `38.2 GiB`, or in bytes below 1 KiB.
pub(crate) fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let bytes = u128::from(bytes);
    let mut unit = 1024_u128;
    let mut names = UNITS.iter().peekable();
    loop {
        let tenths = (bytes * 10 + unit / 2) / unit;
        let name = names.next().copied().unwrap_or("TiB");
        // Rounding up to 1024.0 moves on to the next unit.
        if tenths < 10240 || names.peek().is_none() {
            return format!("{}.{} {name}", tenths / 10, tenths % 10);
        }
        unit *= 1024;
    }
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_use_binary_units_with_one_decimal() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1024), "1.0 KiB");
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(size(1024 * 1024 - 1), "1.0 MiB");
        assert_eq!(size(41_016_316_723), "38.2 GiB");
        assert_eq!(size(5 << 40), "5.0 TiB");
        assert_eq!(size(u64::MAX), "16777216.0 TiB");
    }
}

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, ensure};
use holo_config::Config;
use tar::{Builder, Header};
use tracing::warn;

use crate::manifest::{self, Archive, CONFIG_ARCHIVE, Kind};
use crate::{helper, walk};

use super::keep_stack_entry;

pub(crate) fn write(config: &Config, base: &Path) -> Result<Archive> {
    let file = manifest::private_file(&base.join(CONFIG_ARCHIVE))?;
    let mut encoder = zstd::Encoder::new(file, 3)?;
    encoder.include_checksum(true)?;
    let mut tar = Builder::new(encoder);
    let mut info = Archive::new(Kind::Config, "holo".to_owned(), None, "live");
    append_config(&mut tar, config.path(), "config/config.toml", &mut info)?;
    append_config(&mut tar, config.env_path(), "config/env.toml", &mut info)?;
    for (i, root) in config.stacks().values().enumerate() {
        write_stack(
            &mut tar,
            &root.canonicalize()?,
            Path::new("stacks").join(i.to_string()).as_path(),
            &mut info,
        )?;
    }
    let file = tar.into_inner()?.finish()?;
    file.sync_all()?;
    let (hash, size) =
        helper::hash_copy(File::open(base.join(CONFIG_ARCHIVE))?, io::sink(), |_| {})?;
    info.sha256 = Some(hash);
    info.size = size;
    Ok(info)
}

fn append_config(
    tar: &mut Builder<impl Write>,
    src: &Path,
    dst: &str,
    archive: &mut Archive,
) -> Result<()> {
    match File::open(src) {
        Ok(file) => append_file(tar, file, Path::new(dst), archive),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("read {}", src.display())),
    }
}

fn write_stack(
    tar: &mut Builder<impl Write>,
    root: &Path,
    prefix: &Path,
    info: &mut Archive,
) -> Result<()> {
    let walker = ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .filter_entry(keep_stack_entry)
        .sort_by_file_name(OsStr::cmp)
        .build();
    tar.follow_symlinks(false);
    for item in walker {
        match item {
            Ok(entry) => {
                let target = prefix.join(entry.path().strip_prefix(root)?);
                write_stack_entry(tar, &entry, &target, info)?;
            }
            Err(err) => skip_walk_entry(&err, info)?,
        }
    }
    Ok(())
}

fn skip_walk_entry(err: &ignore::Error, info: &mut Archive) -> Result<()> {
    if let ignore::Error::WithPath { path, err } = err
        && err.is_io()
    {
        skipped(path, info);
        return Ok(());
    }
    if let ignore::Error::WithDepth { err, .. } = err {
        return skip_walk_entry(err, info);
    }
    anyhow::bail!("could not walk a registered stack: {err}");
}

fn write_stack_entry(
    tar: &mut Builder<impl Write>,
    entry: &ignore::DirEntry,
    target: &Path,
    info: &mut Archive,
) -> Result<()> {
    let src = entry.path();
    let kind = entry.file_type().context("stack member type is missing")?;
    if kind.is_file() {
        match walk::open_file(src) {
            Ok(file) => append_file(tar, file, target, info)?,
            Err(_) => skipped(src, info),
        }
    } else if kind.is_dir() || kind.is_symlink() {
        tar.append_path_with_name(src, target)?;
        info.files += 1;
    } else {
        skipped(src, info);
    }
    Ok(())
}

fn skipped(path: &Path, info: &mut Archive) {
    warn!(
        "skip unreadable or unsupported stack member {}",
        path.display()
    );
    // The manifest is TOML, which holds only UTF-8: a name that is not
    // UTF-8 goes in with U+FFFD, as the warning shows it.
    info.skipped
        .push(PathBuf::from(path.to_string_lossy().into_owned()));
    info.warnings += 1;
}

fn append_file(
    tar: &mut Builder<impl Write>,
    file: File,
    target: &Path,
    info: &mut Archive,
) -> Result<()> {
    let mut header = Header::new_gnu();
    let meta = file.metadata()?;
    ensure!(
        meta.is_file(),
        "config archive member {} must be a regular file",
        target.display()
    );
    header.set_metadata(&meta);
    header.set_mtime(u64::try_from(meta.mtime()).unwrap_or(0));
    let mut padded = walk::Padded {
        reader: file,
        left: meta.len(),
        read: 0,
    };
    tar.append_data(&mut header, target, &mut padded)?;
    info.files += 1;
    info.bytes_read += padded.read;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::fs::{AtFlags, CWD, Timespec, Timestamps};

    #[test]
    fn append_file_rejects_directories_and_clamps_negative_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let mut tar = Builder::new(Vec::new());
        let mut info = Archive::new(Kind::Config, "holo".to_owned(), None, "live");

        // Directory is rejected as a non-regular file.
        let dir_fd = File::open(dir.path()).unwrap();
        let err = append_file(&mut tar, dir_fd, Path::new("config/config.toml"), &mut info)
            .unwrap_err()
            .to_string();
        assert!(err.contains("must be a regular file"), "{err}");

        // Pre-1970 mtime is clamped to 0 so GNU tar encoding succeeds.
        let file_path = dir.path().join("config.toml");
        std::fs::write(&file_path, "uid = 1000\n").unwrap();
        let pre_epoch = Timespec {
            tv_sec: -3600,
            tv_nsec: 0,
        };
        rustix::fs::utimensat(
            CWD,
            &file_path,
            &Timestamps {
                last_access: pre_epoch,
                last_modification: pre_epoch,
            },
            AtFlags::empty(),
        )
        .unwrap();
        append_file(
            &mut tar,
            File::open(&file_path).unwrap(),
            Path::new("config/config.toml"),
            &mut info,
        )
        .unwrap();
        let bytes = tar.into_inner().unwrap();
        let mut archive = tar::Archive::new(bytes.as_slice());
        let entry = archive.entries().unwrap().next().unwrap().unwrap();
        assert_eq!(entry.header().mtime().unwrap(), 0);
    }
}

//! Persistent record of stack folders for which holo already offered agent
//! guidance.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use holo_sys::dir::{Dir, Entry, cannot_read, read_rest};
use holo_sys::fs::{AtomicWrite, parent_dir, replace};

/// The record of offered folders, under the state folder.
pub(super) const RECORD: &str = "holo/agent-guidance-offered";

/// Where the record lives: `$XDG_STATE_HOME/holo/agent-guidance-offered`,
/// or `$HOME/.local/state/holo/agent-guidance-offered`. `None` when
/// neither is set to an absolute path.
pub(super) fn record_path(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    Some(holo_sys::xdg::state_home(env)?.join(RECORD))
}

/// The folders that holo already offered the guidance for, one absolute
/// path per line.
pub(super) struct Record {
    path: PathBuf,
    folders: BTreeSet<PathBuf>,
}

impl Record {
    #[cfg(test)]
    pub(super) fn empty(path: PathBuf) -> Self {
        Self {
            path,
            folders: BTreeSet::new(),
        }
    }

    pub(super) fn load(path: PathBuf) -> Result<Self> {
        let bytes = read_record_file(&path).with_context(|| {
            format!(
                "cannot read the record of offered agent guidance {}",
                path.display()
            )
        })?;
        let folders = bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| PathBuf::from(OsString::from_vec(line.to_vec())))
            .collect();
        Ok(Self { path, folders })
    }

    pub(super) fn contains(&self, folder: &Path) -> bool {
        self.folders.contains(folder)
    }

    /// Adds `folder` and saves the record.
    pub(super) fn add(&mut self, folder: &Path) -> Result<()> {
        self.folders.insert(folder.to_owned());
        let mut bytes = Vec::new();
        for folder in &self.folders {
            bytes.extend_from_slice(folder.as_os_str().as_bytes());
            bytes.push(b'\n');
        }
        self.save(&bytes).with_context(|| {
            format!(
                "cannot save the record of offered agent guidance {}",
                self.path.display()
            )
        })
    }

    /// Writes `bytes` durably through a new sibling temporary file, refusing
    /// a symbolic link at the record path.
    fn save(&self, bytes: &[u8]) -> Result<()> {
        match fs::symlink_metadata(&self.path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                bail!(
                    "{} is a link, which holo refuses to follow",
                    self.path.display()
                );
            }
            Ok(meta) if !meta.file_type().is_file() => {
                bail!("{} is not a regular file", self.path.display());
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to inspect {}", self.path.display()));
            }
        }
        replace(&self.path, bytes, AtomicWrite::durable())
    }
}

fn read_record_file(path: &Path) -> Result<Vec<u8>> {
    let dir_path = parent_dir(path);
    let Some(name) = path.file_name().and_then(OsStr::to_str) else {
        bail!("{} has no file name", path.display());
    };
    let dir = match Dir::open_following(dir_path) {
        Ok(dir) => dir,
        Err(err)
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|io_err| io_err.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(Vec::new());
        }
        Err(err) => return Err(err),
    };
    match dir.entry(name)? {
        Entry::Missing => Ok(Vec::new()),
        Entry::Link => bail!("{} is a link, which holo refuses to follow", path.display()),
        Entry::File(file) => {
            let meta = file.metadata().with_context(|| cannot_read(path))?;
            ensure!(meta.is_file(), "{} is not a regular file", path.display());
            let mut bytes = Vec::new();
            read_rest(&file, path, &mut bytes)?;
            Ok(bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_record_lives_in_the_state_folder() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            }
        };
        assert_eq!(
            record_path(env(&[("XDG_STATE_HOME", "/s"), ("HOME", "/h")])),
            Some(PathBuf::from("/s/holo/agent-guidance-offered"))
        );
        assert_eq!(
            record_path(env(&[("XDG_STATE_HOME", "s"), ("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/state/holo/agent-guidance-offered"))
        );
        assert_eq!(record_path(env(&[("XDG_STATE_HOME", "")])), None);
    }

    #[test]
    fn record_load_and_save_handle_existing_files_and_reject_invalid_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let rec_path = tmp.path().join("state/offered");

        // Creating and then updating an existing regular record file persists all entries.
        let mut record = Record::load(rec_path.clone()).unwrap();
        let first = tmp.path().join("stacks-a");
        let second = tmp.path().join("stacks-b");
        record.add(&first).unwrap();
        record.add(&second).unwrap();
        let reloaded = Record::load(rec_path).unwrap();
        assert!(reloaded.contains(&first));
        assert!(reloaded.contains(&second));

        // Saving refuses a symbolic link with a link-specific message.
        let victim = tmp.path().join("victim");
        fs::write(&victim, "keep\n").unwrap();
        let link = tmp.path().join("linked-record");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let err = Record::empty(link).add(&first).unwrap_err();
        assert!(format!("{err:#}").contains("is a link"), "{err:#}");

        // Saving refuses a directory as a non-regular file.
        let dir = tmp.path().join("dir-record");
        fs::create_dir(&dir).unwrap();
        let err = Record::empty(dir).add(&first).unwrap_err();
        assert!(
            format!("{err:#}").contains("is not a regular file"),
            "{err:#}"
        );

        // Non-NotFound parent errors (ENOTDIR) fail both save and load.
        let not_a_dir = tmp.path().join("not-a-dir");
        fs::write(&not_a_dir, "file").unwrap();
        let impossible = not_a_dir.join("offered");
        let save_err = Record::empty(impossible.clone()).add(&first).unwrap_err();
        assert!(
            format!("{save_err:#}").contains("failed to inspect"),
            "{save_err:#}"
        );
        assert!(Record::load(impossible).is_err());
    }
}

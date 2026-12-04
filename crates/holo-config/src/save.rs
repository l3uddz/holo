//! Safe saves of holo's own files: a new temporary file next to the target,
//! written and synced, then renamed over it.
//!
//! The temporary file is created with `create_new`, so it never opens an
//! existing file or follows a link, and the rename replaces a link at the
//! target instead of writing through it.

use std::ffi::OsString;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context as _, Result, bail};

/// Counter that keeps temporary file names unique within one process.
pub(crate) static TEMP_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Who may read a saved file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Mode 0600, whatever the umask.
    Private,
    /// The process umask applies.
    Default,
}

/// Replaces `path` with `text`, creating its directory when it is missing.
/// No temporary file remains, also when the save fails.
///
/// # Errors
///
/// Returns an error when the directory, the temporary file or the rename
/// fails, or when `path` has no file name.
pub(crate) fn replace(path: &Path, text: &str, mode: Mode) -> Result<()> {
    if let Some(dir) = parent(path) {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let (tmp, file) = create_temp(path, mode)?;
    let written = write_new(file, &tmp, text, mode).and_then(|()| {
        fs::rename(&tmp, path).with_context(|| format!("failed to replace {}", path.display()))
    });
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// The directory of `path`, or `None` for a bare file name, which lives in
/// the current directory.
pub(crate) fn parent(path: &Path) -> Option<&Path> {
    path.parent().filter(|dir| !dir.as_os_str().is_empty())
}

/// The directory of `path`, or `.` for a bare file name, which lives in the
/// current directory.
#[must_use]
pub fn parent_dir(path: &Path) -> &Path {
    parent(path).unwrap_or(Path::new("."))
}

/// Syncs `dir`, so a rename in it survives a power loss.
///
/// # Errors
///
/// Returns an error when `dir` cannot be opened or synced.
pub fn sync_dir(dir: &Path) -> Result<()> {
    fs::File::open(dir)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("failed to sync {}", dir.display()))
}

/// `path` with its file name changed to `.<file name><suffix>`.
///
/// # Errors
///
/// Returns an error when `path` has no file name.
pub(crate) fn hidden_sibling(path: &Path, suffix: &str) -> Result<PathBuf> {
    let name = path
        .file_name()
        .with_context(|| format!("{} has no file name", path.display()))?;
    let mut hidden = OsString::from(".");
    hidden.push(name);
    hidden.push(suffix);
    Ok(path.with_file_name(hidden))
}

/// Creates a new `.<file name>.<pid>.<n>.tmp` next to `path`, skipping
/// names that a stale file already holds.
fn create_temp(path: &Path, mode: Mode) -> Result<(PathBuf, fs::File)> {
    const ATTEMPTS: u32 = 100;
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    if mode == Mode::Private {
        private_mode(&mut options);
    }
    for _ in 0..ATTEMPTS {
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = hidden_sibling(path, &format!(".{}.{n}.tmp", std::process::id()))?;
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(err).with_context(|| format!("failed to create {}", tmp.display()));
            }
        }
    }
    bail!(
        "failed to create a temporary file next to {}",
        path.display()
    )
}

fn write_new(mut file: fs::File, tmp: &Path, text: &str, mode: Mode) -> Result<()> {
    if mode == Mode::Private {
        restrict(&file).with_context(|| format!("failed to restrict {}", tmp.display()))?;
    }
    file.write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .with_context(|| format!("failed to write {}", tmp.display()))
}

fn private_mode(options: &mut fs::OpenOptions) {
    options.mode(0o600);
}

/// Sets mode 0600 explicitly, so the umask cannot matter.
fn restrict(file: &fs::File) -> std::io::Result<()> {
    file.set_permissions(fs::Permissions::from_mode(0o600))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn replaces_the_file_and_leaves_no_temporary_file() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("nested/config.toml");
        replace(&path, "a = \"1\"\n", Mode::Default).unwrap();
        replace(&path, "a = \"2\"\n", Mode::Default).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "a = \"2\"\n");
        assert_eq!(names(&tmp.path().join("nested")), ["config.toml"]);
    }

    #[test]
    fn a_failed_rename_leaves_no_temporary_file() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), "").unwrap();
        let err = replace(&path, "a = \"1\"\n", Mode::Default).unwrap_err();
        assert!(format!("{err:#}").contains("failed to replace"), "{err:#}");
        assert_eq!(names(tmp.path()), ["config.toml"]);
    }

    #[cfg(unix)]
    #[test]
    fn never_writes_through_a_link() {
        use std::os::unix::fs::symlink;
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        let target = tmp.path().join("target.toml");
        let old_tmp = tmp.path().join("other.toml");
        fs::write(&target, "kept\n").unwrap();
        fs::write(&old_tmp, "kept\n").unwrap();
        // A link at the target, and one at the old fixed temporary path.
        symlink(&target, &path).unwrap();
        symlink(&old_tmp, tmp.path().join("config.toml.tmp")).unwrap();
        replace(&path, "a = \"1\"\n", Mode::Default).unwrap();
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(fs::read_to_string(&path).unwrap(), "a = \"1\"\n");
        assert_eq!(fs::read_to_string(&target).unwrap(), "kept\n");
        assert_eq!(fs::read_to_string(&old_tmp).unwrap(), "kept\n");
    }

    #[cfg(unix)]
    #[test]
    fn private_saves_get_mode_0600() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("env.toml");
        replace(&path, "A = \"1\"\n", Mode::Private).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn names_hidden_siblings_of_relative_paths() {
        assert_eq!(parent(Path::new("holo.toml")), None);
        assert_eq!(parent(Path::new("conf/holo.toml")), Some(Path::new("conf")));
        assert_eq!(parent_dir(Path::new("holo.toml")), Path::new("."));
        assert_eq!(parent_dir(Path::new("conf/holo.toml")), Path::new("conf"));
        assert_eq!(
            hidden_sibling(Path::new("holo.toml"), ".lock").unwrap(),
            Path::new(".holo.toml.lock")
        );
        assert_eq!(
            hidden_sibling(Path::new("/etc/holo/config.toml"), ".1.2.tmp").unwrap(),
            Path::new("/etc/holo/.config.toml.1.2.tmp")
        );
        assert!(hidden_sibling(Path::new("/"), ".lock").is_err());
    }

    #[test]
    fn syncs_an_existing_directory() {
        let tmp = TempDir::new().unwrap();
        sync_dir(tmp.path()).unwrap();
        assert!(sync_dir(&tmp.path().join("missing")).is_err());
    }
}

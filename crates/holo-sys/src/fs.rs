//! Safe atomic file writes, path helpers, and shell path quoting.
//!
//! Atomic writes create a new temporary file next to the target with
//! `create_new` (`O_CREAT | O_EXCL`), so they never open an existing file or
//! follow a symbolic link, and the rename replaces any link at the target
//! instead of writing through it.

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context as _, Result, bail};

/// Counter that keeps temporary file names unique within one process.
static TEMP_COUNTER: AtomicU32 = AtomicU32::new(0);

/// Returns the next counter value used for sibling temporary file names.
#[cfg(any(test, feature = "test-hooks"))]
#[doc(hidden)]
#[must_use]
pub fn next_temp_counter() -> u32 {
    TEMP_COUNTER.load(Ordering::Relaxed)
}

/// Permissions for a file written by [`replace`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Mode `0600`, regardless of umask.
    Private,
    /// The process umask applies.
    Default,
    /// An explicit permission bitmask such as `0o755` or `0o644`.
    Exact(u32),
}

/// Naming strategy for the temporary file written next to the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempName {
    /// Always use `.<file name>.<pid>.<n>.tmp`.
    Sibling,
    /// Use `.<file name>.<pid>.<n>.tmp`, falling back to `.holo.<pid>.<n>.tmp`
    /// if the sibling name would exceed the 255-byte basename limit.
    Bounded,
}

/// Options for [`replace`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtomicWrite {
    /// File permissions for the new file.
    pub mode: Mode,
    /// Create missing parent directories before writing.
    pub create_parent: bool,
    /// Sync the temporary file before renaming it into place.
    pub sync_file: bool,
    /// Sync the parent directory after the rename.
    pub sync_parent: bool,
    /// Naming strategy for the sibling temporary file.
    pub temp_name: TempName,
}

/// Returned by [`replace`] when the target file was renamed into place, but
/// syncing its parent directory afterwards failed so crash durability is
/// uncertain.
#[derive(Debug)]
pub struct ParentSyncError {
    dir: PathBuf,
    source: io::Error,
}

impl fmt::Display for ParentSyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "failed to sync {}", self.dir.display())
    }
}

impl std::error::Error for ParentSyncError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

impl AtomicWrite {
    /// Durable save with default permissions, creating parent directories and
    /// syncing both file and parent directory.
    #[must_use]
    pub const fn durable() -> Self {
        Self {
            mode: Mode::Default,
            create_parent: true,
            sync_file: true,
            sync_parent: true,
            temp_name: TempName::Sibling,
        }
    }

    /// Durable private (`0600`) save, creating parent directories and syncing
    /// both file and parent directory.
    #[must_use]
    pub const fn private() -> Self {
        Self {
            mode: Mode::Private,
            ..Self::durable()
        }
    }

    /// Atomic replacement of a generated file in an existing directory without
    /// fsyncing.
    #[must_use]
    pub const fn ephemeral() -> Self {
        Self {
            mode: Mode::Default,
            create_parent: false,
            sync_file: false,
            sync_parent: false,
            temp_name: TempName::Sibling,
        }
    }

    /// Durable save with an explicit permission mode in an existing directory,
    /// using a bounded temporary name fallback for long executable names.
    #[must_use]
    pub const fn exact(mode: u32) -> Self {
        Self {
            mode: Mode::Exact(mode),
            create_parent: false,
            sync_file: true,
            sync_parent: true,
            temp_name: TempName::Bounded,
        }
    }
}

/// Replaces `path` atomically with `contents`.
///
/// Attempts to remove the temporary file when writing or renaming fails; if
/// cleanup also fails (other than `NotFound`), the returned error names the
/// leftover temporary path. When `options.sync_parent` is set, the parent
/// directory is opened before writing so an unreadable directory fails before
/// modifying `path`. If `sync_all` fails after `path` is already renamed into
/// place, the returned error is a [`ParentSyncError`].
///
/// # Errors
///
/// Fails when the directory, temporary file, write, sync, or rename fails, or
/// when `path` has no file name.
pub fn replace(path: &Path, contents: &[u8], options: AtomicWrite) -> Result<()> {
    if options.create_parent
        && let Some(dir) = parent(path)
    {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let dir_to_sync = if options.sync_parent {
        let dir = parent_dir(path);
        Some((
            dir,
            File::open(dir).with_context(|| format!("failed to sync {}", dir.display()))?,
        ))
    } else {
        None
    };
    let (tmp, file) = create_temp(path, options)?;
    let written = write_new(file, &tmp, contents, options).and_then(|()| {
        fs::rename(&tmp, path).with_context(|| format!("failed to replace {}", path.display()))
    });
    if let Err(err) = written {
        return Err(cleanup_temp(&tmp, err));
    }
    if let Some((dir, handle)) = dir_to_sync {
        handle.sync_all().map_err(|source| ParentSyncError {
            dir: dir.to_path_buf(),
            source,
        })?;
    }
    Ok(())
}

fn cleanup_temp(tmp: &Path, err: anyhow::Error) -> anyhow::Error {
    match fs::remove_file(tmp) {
        Ok(()) => err,
        Err(rm_err) if rm_err.kind() == io::ErrorKind::NotFound => err,
        Err(rm_err) => err.context(format!(
            "temporary file {} could not be removed ({rm_err})",
            tmp.display()
        )),
    }
}

/// The directory of `path`, or `None` for a bare file name, which lives in
/// the current directory.
#[must_use]
pub fn parent(path: &Path) -> Option<&Path> {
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
/// Fails when `dir` cannot be opened or synced.
pub fn sync_dir(dir: &Path) -> Result<()> {
    File::open(dir)
        .and_then(|dir| dir.sync_all())
        .with_context(|| format!("failed to sync {}", dir.display()))
}

/// `path` with its file name changed to `.<file name><suffix>`.
///
/// # Errors
///
/// Fails when `path` has no file name.
pub fn hidden_sibling(path: &Path, suffix: &str) -> Result<PathBuf> {
    let name = path
        .file_name()
        .with_context(|| format!("{} has no file name", path.display()))?;
    let mut hidden = OsString::from(".");
    hidden.push(name);
    hidden.push(suffix);
    Ok(path.with_file_name(hidden))
}

/// Resolves existing ancestors too, so a folder that does not exist yet
/// cannot bypass a containment check through a symlink at its parent.
/// When a folder blocks traversal, keeps the names below it as written.
///
/// # Errors
///
/// Fails when `path` is a dangling or unreadable symlink, or when
/// canonicalization fails for another OS error.
pub fn existing_prefix(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(real) => Ok(real),
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            let parent = parent_dir(path);
            let name = path
                .file_name()
                .with_context(|| format!("resolve {}", path.display()))?;
            // `parent` and `name` drop a trailing `/` or `/.`, which would make
            // `lstat` follow the link.
            if fs::symlink_metadata(parent.join(name)).is_ok_and(|meta| meta.is_symlink()) {
                if err.kind() == io::ErrorKind::NotFound {
                    bail!("{} is a dangling link", path.display());
                }
                bail!("cannot resolve the link {}: {err}", path.display());
            }
            Ok(existing_prefix(parent)?.join(name))
        }
        Err(err) => Err(err).with_context(|| format!("resolve {}", path.display())),
    }
}

/// Like [`existing_prefix`], but a dangling link at `path` itself resolves
/// to its real parent folder joined with its name.
///
/// # Errors
///
/// Fails when an ancestor cannot be resolved or `path` fails for a reason
/// other than being a dangling symbolic link.
pub fn existing_prefix_or_dangling(path: &Path) -> Result<PathBuf> {
    existing_prefix(path).or_else(|err| {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(err);
        };
        let link = parent.join(name);
        let dangling = fs::symlink_metadata(&link).is_ok_and(|meta| meta.is_symlink())
            && matches!(fs::metadata(&link), Err(err) if err.kind() == io::ErrorKind::NotFound);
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

/// Whether `path` exists as a regular file without following a symbolic link.
///
/// # Errors
///
/// Fails when inspecting `path` fails for a reason other than `NotFound`.
pub fn is_regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_file()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

/// Removes the file at `path` if it exists.
///
/// # Errors
///
/// Fails when removing `path` fails for a reason other than `NotFound`.
pub fn remove_if_present(path: &Path) -> Result<()> {
    remove_existing(path).map(drop)
}

/// Removes the file at `path` and returns whether one existed.
///
/// # Errors
///
/// Fails when removing `path` fails for a reason other than `NotFound`.
pub fn remove_existing(path: &Path) -> Result<bool> {
    match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("failed to remove {}", path.display())),
    }
}

/// Formats `path` for copy-pasteable shell commands: leaves safe ASCII paths
/// unquoted and single-quotes everything else.
#[must_use]
pub fn shell_path(path: &Path) -> String {
    let path = path.to_string_lossy();
    if !path.is_empty()
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte))
    {
        path.into_owned()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

#[derive(Clone, Copy)]
struct TempSpec<'a> {
    bounded: bool,
    fallback_prefix: &'a str,
    label: &'a str,
}

/// Creates a uniquely named hidden sibling temporary entry next to `path`,
/// skipping names already occupied by an existing entry. When `bounded` is
/// true, falls back to `<fallback_prefix>.<pid>.<n>.tmp` if the sibling name
/// would exceed the 255-byte basename limit.
pub(crate) fn create_unique_temp<T>(
    path: &Path,
    bounded: bool,
    fallback_prefix: &str,
    label: &str,
    try_open: impl FnMut(&Path) -> Result<Option<T>>,
) -> Result<(PathBuf, T)> {
    create_unique_temp_with(
        path,
        TempSpec {
            bounded,
            fallback_prefix,
            label,
        },
        &TEMP_COUNTER,
        try_open,
    )
}

fn create_unique_temp_with<T>(
    path: &Path,
    spec: TempSpec<'_>,
    counter: &AtomicU32,
    mut try_open: impl FnMut(&Path) -> Result<Option<T>>,
) -> Result<(PathBuf, T)> {
    const ATTEMPTS: u32 = 100;
    const NAME_MAX: usize = 255;
    for _ in 0..ATTEMPTS {
        let n = counter.fetch_add(1, Ordering::Relaxed);
        let suffix = format!(".{}.{n}.tmp", std::process::id());
        let candidate = hidden_sibling(path, &suffix)?;
        let tmp = if spec.bounded
            && candidate
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().len() > NAME_MAX)
        {
            parent_dir(path).join(format!("{}{suffix}", spec.fallback_prefix))
        } else {
            candidate
        };
        if let Some(handle) = try_open(&tmp)? {
            return Ok((tmp, handle));
        }
    }
    bail!(
        "failed to create a {} next to {}",
        spec.label,
        path.display()
    )
}

/// Creates a new `.<file name>.<pid>.<n>.tmp` next to `path`, skipping
/// names that a stale file already holds. When `options.temp_name` is
/// [`TempName::Bounded`], falls back to a bounded `.holo.<pid>.<n>.tmp` name
/// if the sibling name would exceed the 255-byte basename limit.
fn create_temp(path: &Path, write_opts: AtomicWrite) -> Result<(PathBuf, File)> {
    create_temp_with_counter(path, write_opts, &TEMP_COUNTER)
}

fn create_temp_with_counter(
    path: &Path,
    write_opts: AtomicWrite,
    counter: &AtomicU32,
) -> Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    if write_opts.mode != Mode::Default {
        options.mode(0o600);
    }
    create_unique_temp_with(
        path,
        TempSpec {
            bounded: write_opts.temp_name == TempName::Bounded,
            fallback_prefix: ".holo",
            label: "temporary file",
        },
        counter,
        |tmp| match options.open(tmp) {
            Ok(file) => Ok(Some(file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(None),
            Err(err) => Err(err).with_context(|| format!("failed to create {}", tmp.display())),
        },
    )
}

fn write_new(mut file: File, tmp: &Path, contents: &[u8], options: AtomicWrite) -> Result<()> {
    file.write_all(contents)
        .with_context(|| format!("failed to write {}", tmp.display()))?;
    apply_mode(&file, tmp, options.mode)?;
    if options.sync_file {
        file.sync_all()
            .with_context(|| format!("failed to sync {}", tmp.display()))?;
    }
    Ok(())
}

fn apply_mode(file: &File, tmp: &Path, mode: Mode) -> Result<()> {
    let raw = match mode {
        Mode::Default => return Ok(()),
        Mode::Private => 0o600,
        Mode::Exact(raw) => raw,
    };
    file.set_permissions(Permissions::from_mode(raw))
        .with_context(|| format!("failed to restrict {}", tmp.display()))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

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
        replace(&path, b"a = \"1\"\n", AtomicWrite::durable()).unwrap();
        replace(&path, b"a = \"2\"\n", AtomicWrite::durable()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "a = \"2\"\n");
        assert_eq!(names(&tmp.path().join("nested")), ["config.toml"]);
    }

    #[test]
    fn a_failed_rename_leaves_no_temporary_file() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), "").unwrap();
        let err = replace(&path, b"a = \"1\"\n", AtomicWrite::ephemeral()).unwrap_err();
        assert!(format!("{err:#}").contains("failed to replace"), "{err:#}");
        assert_eq!(names(tmp.path()), ["config.toml"]);
    }

    #[test]
    fn never_writes_through_a_link() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("config.toml");
        let target = tmp.path().join("target.toml");
        let old_tmp = tmp.path().join("other.toml");
        fs::write(&target, "kept\n").unwrap();
        fs::write(&old_tmp, "kept\n").unwrap();
        symlink(&target, &path).unwrap();
        symlink(&old_tmp, tmp.path().join(".config.toml.tmp")).unwrap();
        symlink(&old_tmp, tmp.path().join("config.toml.tmp")).unwrap();

        replace(&path, b"a = \"1\"\n", AtomicWrite::durable()).unwrap();

        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_file());
        assert_eq!(fs::read_to_string(&path).unwrap(), "a = \"1\"\n");
        assert_eq!(fs::read_to_string(&target).unwrap(), "kept\n");
        assert_eq!(fs::read_to_string(&old_tmp).unwrap(), "kept\n");
    }

    #[test]
    fn private_and_exact_modes_are_applied() {
        let tmp = TempDir::new().unwrap();
        let private = tmp.path().join("env.toml");
        replace(&private, b"A = \"1\"\n", AtomicWrite::private()).unwrap();
        assert_eq!(
            fs::metadata(&private).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let bin = tmp.path().join("holo");
        replace(&bin, b"elf", AtomicWrite::exact(0o755)).unwrap();
        assert_eq!(
            fs::metadata(&bin).unwrap().permissions().mode() & 0o777,
            0o755
        );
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

    #[test]
    fn shell_path_quotes_only_when_needed() {
        assert_eq!(shell_path(Path::new("/opt/holo/apps")), "/opt/holo/apps");
        assert_eq!(
            shell_path(Path::new("/opt/my stacks/a'b")),
            "'/opt/my stacks/a'\\''b'"
        );
        assert_eq!(shell_path(Path::new("")), "''");
    }

    #[test]
    fn handles_long_filenames_only_when_bounded_temp_name_is_enabled() {
        let tmp = TempDir::new().unwrap();
        let long_name = "a".repeat(250);
        let bin = tmp.path().join(&long_name);
        replace(&bin, b"binary", AtomicWrite::exact(0o755)).unwrap();
        assert_eq!(fs::read(&bin).unwrap(), b"binary");

        let config = tmp.path().join(format!("b{}", "a".repeat(249)));
        assert!(replace(&config, b"cfg", AtomicWrite::durable()).is_err());
    }

    #[test]
    fn unreadable_dir_fails_durable_replace_without_modifying_target() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("conf");
        fs::create_dir(&dir).unwrap();
        let file = dir.join("config.toml");
        fs::write(&file, "old\n").unwrap();
        fs::set_permissions(&dir, Permissions::from_mode(0o300)).unwrap();

        let err = replace(&file, b"new\n", AtomicWrite::durable());
        fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();

        // Root can open 0300 directories; non-root fails before modifying `file`.
        if err.is_err() {
            assert_eq!(fs::read_to_string(&file).unwrap(), "old\n");
        }
    }

    #[test]
    fn next_temp_counter_advances_and_parent_sync_error_formats_source() {
        use std::error::Error as _;

        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("counter.toml");
        let before = next_temp_counter();
        replace(&path, b"one\n", AtomicWrite::ephemeral()).unwrap();
        replace(&path, b"two\n", AtomicWrite::ephemeral()).unwrap();
        let after = next_temp_counter();
        assert!(after >= before + 2 && after >= 2, "{before} -> {after}");

        let err = ParentSyncError {
            dir: PathBuf::from("/tmp/example"),
            source: io::Error::new(io::ErrorKind::PermissionDenied, "denied"),
        };
        assert_eq!(err.to_string(), "failed to sync /tmp/example");
        assert!(
            err.source()
                .is_some_and(|src| src.to_string().contains("denied"))
        );
    }

    #[test]
    fn cleanup_temp_ignores_not_found_and_reports_other_removal_errors() {
        let tmp = TempDir::new().unwrap();
        let missing = tmp.path().join("missing.tmp");
        let kept = cleanup_temp(&missing, anyhow::anyhow!("write failed"));
        assert_eq!(kept.to_string(), "write failed");

        let dir = tmp.path().join("stuck.tmp");
        fs::create_dir(&dir).unwrap();
        let wrapped = cleanup_temp(&dir, anyhow::anyhow!("write failed"));
        assert!(
            wrapped.to_string().contains("could not be removed"),
            "{wrapped:#}"
        );
    }

    #[test]
    fn is_regular_distinguishes_regular_missing_symlink_and_notdir() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let regular = root.join("file");
        fs::write(&regular, "data").unwrap();
        let dangling = root.join("dangling");
        symlink(root.join("missing"), &dangling).unwrap();

        assert!(is_regular(&regular).unwrap());
        assert!(!is_regular(&root.join("absent")).unwrap());
        assert!(!is_regular(&dangling).unwrap());
        assert!(is_regular(&regular.join("child")).is_err());
    }

    #[test]
    fn existing_prefix_distinguishes_dangling_loops_and_notdir() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let regular = root.join("file");
        fs::write(&regular, "data").unwrap();
        let dangling = root.join("dangling");
        symlink(root.join("missing"), &dangling).unwrap();
        let loop_link = root.join("loop");
        symlink(&loop_link, &loop_link).unwrap();

        assert!(existing_prefix(&regular.join("child")).is_err());
        let dangling_err = existing_prefix(&dangling).unwrap_err();
        assert!(
            dangling_err.to_string().contains("is a dangling link"),
            "{dangling_err:#}"
        );
        assert_eq!(
            existing_prefix_or_dangling(&dangling).unwrap(),
            root.join("dangling")
        );
        assert!(existing_prefix_or_dangling(&loop_link).is_err());
        assert!(existing_prefix_or_dangling(&regular.join("child")).is_err());
    }

    #[test]
    fn create_unique_temp_keeps_exact_255_byte_sibling_and_falls_back_at_256() {
        let tmp = TempDir::new().unwrap();
        let suffix = format!(".{}.0.tmp", std::process::id());
        let spec = TempSpec {
            bounded: true,
            fallback_prefix: ".holo",
            label: "test",
        };

        let exact_path = tmp.path().join("x".repeat(255 - 1 - suffix.len()));
        let (chosen, ()) =
            create_unique_temp_with(&exact_path, spec, &AtomicU32::new(0), |_| Ok(Some(())))
                .unwrap();
        let chosen_name = chosen.file_name().unwrap().to_str().unwrap();
        assert_eq!(chosen_name.len(), 255);
        assert!(chosen_name.starts_with(".xxx"), "{chosen_name}");

        let over_path = tmp.path().join("x".repeat(256 - 1 - suffix.len()));
        let (fallback, ()) = create_unique_temp_with(
            &over_path,
            TempSpec {
                bounded: true,
                fallback_prefix: ".holo",
                label: "test",
            },
            &AtomicU32::new(0),
            |_| Ok(Some(())),
        )
        .unwrap();
        let fallback_name = fallback.file_name().unwrap().to_str().unwrap();
        assert!(fallback_name.starts_with(".holo."), "{fallback_name}");
    }

    #[test]
    fn create_temp_skips_existing_sibling_names_deterministically() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("env.toml");
        let pid = std::process::id();
        let occupied = hidden_sibling(&path, &format!(".{pid}.0.tmp")).unwrap();
        fs::write(&occupied, "occupied").unwrap();

        let counter = AtomicU32::new(0);
        let (created, _file) =
            create_temp_with_counter(&path, AtomicWrite::durable(), &counter).unwrap();
        assert_ne!(created, occupied);
        assert_eq!(counter.load(Ordering::Relaxed), 2);
    }

    fn clear_default_acl(dir: &Path) {
        match rustix::fs::removexattr(dir, "system.posix_acl_default") {
            Ok(()) | Err(rustix::io::Errno::NODATA | rustix::io::Errno::NOTSUP) => {}
            Err(err) => panic!("unexpected removexattr error: {err}"),
        }
    }

    #[test]
    fn create_temp_applies_private_mode_under_permissive_umask() {
        const CHILD_ENV: &str = "HOLO_TEST_FS_UMASK_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "fs::tests::create_temp_applies_private_mode_under_permissive_umask",
                    "--test-threads=1",
                ])
                .env(CHILD_ENV, "1")
                .status()
                .unwrap();
            assert!(status.success(), "child umask probe failed: {status}");
            return;
        }

        // Single-threaded isolated child process: safe to set process umask.
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
        let tmp = TempDir::new().unwrap();
        // Clear any inherited default ACL so the new files strictly obey umask.
        clear_default_acl(tmp.path());
        let (private, _f1) = create_temp_with_counter(
            &tmp.path().join("env.toml"),
            AtomicWrite::private(),
            &AtomicU32::new(0),
        )
        .unwrap();
        assert_eq!(
            fs::metadata(&private).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let (default, _f2) = create_temp_with_counter(
            &tmp.path().join("config.toml"),
            AtomicWrite::durable(),
            &AtomicU32::new(0),
        )
        .unwrap();
        assert_eq!(
            fs::metadata(&default).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }
}

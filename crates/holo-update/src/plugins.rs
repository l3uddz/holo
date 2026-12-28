//! Managed plugins: each one is a directory `<name>` in the plugins
//! directory, holding the binary `holo-<name>` and `release.toml` with the
//! repository and version it came from. One rename creates or removes a
//! plugin, so the binary and its record never disagree for long:
//!
//! - entries whose name starts with `.` are staging or removal leftovers, and
//!   are ignored;
//! - a directory with a valid record and an executable binary is installed;
//! - anything else is broken, and `holo plugin rm` removes it.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use holo_release::Version;
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;

use crate::install::{self, FileId};

/// The record of an installed plugin.
pub(crate) const RECORD: &str = "release.toml";

pub(crate) const NO_PLUGINS: &str = "no plugins are installed";

/// The largest record holo reads.
const RECORD_LIMIT: u64 = 4096;

/// Open flags for `release.toml`: never follow symlinks and never block on FIFOs.
const RECORD_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NONBLOCK);

/// Where managed plugins live: `$XDG_DATA_HOME/holo/plugins`, or
/// `$HOME/.local/share/holo/plugins`. `None` when neither is set.
pub(crate) fn dir(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    Some(holo_sys::xdg::data_home(env)?.join("holo").join("plugins"))
}

/// The plugins directory of this process, or an error that says how to
/// set one.
pub(crate) fn require_dir() -> Result<PathBuf> {
    dir(|name| std::env::var_os(name))
        .context("cannot locate the plugins directory: set XDG_DATA_HOME or HOME")
}

/// Plugin names map to file names, so reject anything that could form a
/// path.
#[must_use]
pub fn is_plugin_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Where an installed plugin came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Installed {
    pub(crate) repo: String,
    pub(crate) version: Version,
}

impl Installed {
    /// The contents of `release.toml`.
    pub(crate) fn record(&self) -> String {
        let mut table = toml::Table::new();
        table.insert("repo".to_owned(), self.repo.clone().into());
        table.insert("version".to_owned(), self.version.to_string().into());
        table.to_string()
    }

    fn parse(text: &str) -> Result<Self> {
        // The parser's error quotes the input, which is not shown.
        let table: toml::Table = text.parse().map_err(|_| anyhow!("it is not valid TOML"))?;
        let field = |key: &str| {
            table
                .get(key)
                .and_then(toml::Value::as_str)
                .with_context(|| format!("`{key}` is missing or not a string"))
        };
        let repo = field("repo")?;
        holo_config::check_repository(repo)?;
        let version = field("version")?;
        let version =
            Version::parse(version).with_context(|| format!("invalid version `{version}`"))?;
        Ok(Self {
            repo: repo.to_owned(),
            version,
        })
    }
}

/// A managed plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum State {
    /// The release and the directory we found it in, before any downloads.
    Installed(Installed, FileId),
    /// Why it is broken.
    Broken(String),
}

/// The binary of plugin `name` in its directory.
pub(crate) fn binary(plugin_dir: &Path, name: &str) -> PathBuf {
    plugin_dir.join(format!("holo-{name}"))
}

/// The state of plugin `name` in `dir`, or `None` when it isn't there.
///
/// Only a missing entry is absent. Any other error, such as a plugins
/// directory that can't be searched, is returned, so that `holo <name>`
/// never falls back to another program on `PATH` by mistake.
pub(crate) fn read(dir: &Path, name: &str) -> Result<Option<State>> {
    let plugin_dir = dir.join(name);
    let meta = match fs::symlink_metadata(&plugin_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("cannot read {}", plugin_dir.display()));
        }
    };
    if !meta.is_dir() {
        let reason = format!("{} is not a directory", plugin_dir.display());
        return Ok(Some(State::Broken(reason)));
    }
    let id = install::identity(&meta);
    Ok(Some(match check(&plugin_dir, name) {
        Ok(installed) => State::Installed(installed, id),
        Err(err) => State::Broken(format!("{err:#}")),
    }))
}

/// Reads `release.toml`: a regular file, not a link, of at most
/// [`RECORD_LIMIT`] bytes. Opened with `O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK`
/// so symlinks are never followed and FIFOs cannot block.
fn read_record(path: &Path) -> Result<String> {
    let cannot = || format!("cannot read {}", path.display());
    let fd = match rustix::fs::open(path, RECORD_FLAGS, Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::LOOP) => bail!("{} is not a regular file", path.display()),
        Err(err) => return Err(io::Error::from(err)).with_context(cannot),
    };
    let file = File::from(fd);
    let meta = file.metadata().with_context(cannot)?;
    ensure!(meta.is_file(), "{} is not a regular file", path.display());
    let mut bytes = Vec::new();
    file.take(RECORD_LIMIT + 1)
        .read_to_end(&mut bytes)
        .with_context(cannot)?;
    ensure!(
        bytes.len() as u64 <= RECORD_LIMIT,
        "{} is larger than {RECORD_LIMIT} bytes",
        path.display()
    );
    String::from_utf8(bytes).with_context(cannot)
}

fn check(plugin_dir: &Path, name: &str) -> Result<Installed> {
    let record = plugin_dir.join(RECORD);
    let text = read_record(&record)?;
    let installed =
        Installed::parse(&text).with_context(|| format!("invalid {}", record.display()))?;
    let binary = binary(plugin_dir, name);
    let executable = fs::symlink_metadata(&binary)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
    ensure!(
        executable,
        "{} is missing or not executable",
        binary.display()
    );
    Ok(installed)
}

/// Every managed plugin in `dir`, in name order. A missing directory holds
/// none.
pub(crate) fn list(dir: &Path) -> Result<Vec<(String, State)>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err).with_context(|| format!("cannot read {}", dir.display())),
    };
    let mut plugins = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("cannot read {}", dir.display()))?;
        let Some(name) = entry
            .file_name()
            .to_str()
            .filter(|name| is_plugin_name(name))
            .map(str::to_owned)
        else {
            continue;
        };
        if let Some(state) = read(dir, &name)? {
            plugins.push((name, state));
        }
    }
    plugins.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(plugins)
}

/// The binary to run for `holo <name>`: the managed plugin when one is
/// installed, `None` when there is none.
///
/// # Errors
///
/// Returns an error when the plugin `name` is installed but broken.
pub fn plugin_path(name: &str) -> Result<Option<PathBuf>> {
    let Some(dir) = dir(|name| std::env::var_os(name)) else {
        return Ok(None);
    };
    match read(&dir, name)? {
        None => Ok(None),
        Some(State::Installed(..)) => Ok(Some(binary(&dir.join(name), name))),
        Some(State::Broken(reason)) => Err(broken(name, &reason)),
    }
}

/// The error for a broken plugin, with the way out.
pub(crate) fn broken(name: &str, reason: &str) -> anyhow::Error {
    anyhow!(
        "plugin `{name}` is broken ({reason}); run `holo plugin rm {name}` and then `holo plugin add` again"
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes plugin `name` into `dir` with `record` and an executable
    /// binary.
    pub(crate) fn install(dir: &Path, name: &str, record: Option<&str>) {
        let plugin_dir = dir.join(name);
        fs::create_dir_all(&plugin_dir).unwrap();
        let binary = binary(&plugin_dir, name);
        fs::write(&binary, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        if let Some(record) = record {
            fs::write(plugin_dir.join(RECORD), record).unwrap();
        }
    }

    const GOOD: &str = "repo = \"example/holo-backup\"\nversion = \"1.2.0\"\n";

    #[test]
    fn locates_the_plugins_directory() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| OsString::from(value))
            }
        };
        let both = env(&[("XDG_DATA_HOME", "/data"), ("HOME", "/home/u")]);
        assert_eq!(dir(both), Some(PathBuf::from("/data/holo/plugins")));
        let home = env(&[("XDG_DATA_HOME", ""), ("HOME", "/home/u")]);
        assert_eq!(
            dir(home),
            Some(PathBuf::from("/home/u/.local/share/holo/plugins"))
        );
        let relative = env(&[("XDG_DATA_HOME", "data"), ("HOME", "/home/u")]);
        assert_eq!(
            dir(relative),
            Some(PathBuf::from("/home/u/.local/share/holo/plugins"))
        );
        assert_eq!(dir(env(&[])), None);
    }

    #[test]
    fn accepts_simple_names_only() {
        for name in ["server", "docker2", "my-plugin", "my_plugin"] {
            assert!(is_plugin_name(name), "{name}");
        }
        for name in ["", "-x", "../x", "a/b", "a b", "a.b", "é", ".hidden"] {
            assert!(!is_plugin_name(name), "{name}");
        }
    }

    #[test]
    fn round_trips_the_record() {
        let installed = Installed::parse(GOOD).unwrap();
        assert_eq!(installed.repo, "example/holo-backup");
        assert_eq!(Installed::parse(&installed.record()).unwrap(), installed);
    }

    #[test]
    fn reads_each_state() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        install(dir, "good", Some(GOOD));
        install(dir, "norecord", None);
        install(
            dir,
            "badrecord",
            Some("repo = \"x\"\nversion = \"1.2.0\"\n"),
        );
        install(dir, "nobinary", Some(GOOD));
        fs::remove_file(binary(&dir.join("nobinary"), "nobinary")).unwrap();
        fs::write(dir.join("file"), "").unwrap();
        install(dir, ".good.add-x", Some(GOOD));

        assert!(matches!(
            read(dir, "good").unwrap(),
            Some(State::Installed(..))
        ));
        assert_eq!(read(dir, "absent").unwrap(), None);
        let listed = list(dir).unwrap();
        let names: Vec<_> = listed.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["badrecord", "file", "good", "nobinary", "norecord"]);
        for (name, state) in &listed {
            assert_eq!(
                matches!(state, State::Installed(..)),
                name == "good",
                "{name}: {state:?}"
            );
        }
        assert_eq!(list(&dir.join("missing")).unwrap(), Vec::new());
    }

    #[test]
    fn rejects_non_executable_or_directory_binaries_and_non_directory_list() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        install(dir, "noexec", Some(GOOD));
        fs::set_permissions(
            binary(&dir.join("noexec"), "noexec"),
            fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        install(dir, "dirbin", Some(GOOD));
        let dirbin = binary(&dir.join("dirbin"), "dirbin");
        fs::remove_file(&dirbin).unwrap();
        fs::create_dir(&dirbin).unwrap();
        fs::set_permissions(&dirbin, fs::Permissions::from_mode(0o755)).unwrap();

        for name in ["noexec", "dirbin"] {
            assert!(
                matches!(read(dir, name).unwrap(), Some(State::Broken(_))),
                "{name}"
            );
        }
        let not_a_dir = dir.join("file");
        fs::write(&not_a_dir, "").unwrap();
        let err = list(&not_a_dir).unwrap_err();
        assert!(err.to_string().contains("cannot read"), "{err:#}");
    }

    #[test]
    fn read_record_refuses_fifo_without_blocking() {
        use std::sync::mpsc;
        use std::time::Duration;

        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join(RECORD);
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());

        let (tx, rx) = mpsc::channel();
        let path = fifo.clone();
        let handle = std::thread::spawn(move || {
            let _ = tx.send(read_record(&path));
        });
        let Ok(result) = rx.recv_timeout(Duration::from_secs(1)) else {
            // Unblock the reader thread before failing.
            let _ = rustix::fs::open(&fifo, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty());
            let _ = handle.join();
            panic!("read_record blocked on FIFO");
        };
        handle.join().unwrap();
        let err = result.unwrap_err();
        assert!(err.to_string().contains("is not a regular file"), "{err:#}");
    }

    #[test]
    fn refuses_odd_records_without_quoting_them() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let secret = tmp.path().join("secret");
        fs::write(&secret, "token = ghp_example123 oops\n").unwrap();
        install(dir, "linked", None);
        std::os::unix::fs::symlink(&secret, dir.join("linked").join(RECORD)).unwrap();
        install(dir, "garbled", Some("token = ghp_example123 oops\n"));
        install(dir, "huge", Some(&"#".repeat(4097)));
        install(dir, "dirrec", None);
        fs::create_dir(dir.join("dirrec").join(RECORD)).unwrap();
        let mut exact = GOOD.to_owned();
        exact.push_str(&"#".repeat(4096 - exact.len()));
        install(dir, "exact", Some(&exact));
        assert!(matches!(
            read(dir, "exact").unwrap(),
            Some(State::Installed(..))
        ));
        for (name, message) in [
            ("linked", "is not a regular file"),
            ("dirrec", "is not a regular file"),
            ("garbled", "it is not valid TOML"),
            ("huge", "is larger than 4096 bytes"),
        ] {
            let Some(State::Broken(reason)) = read(dir, name).unwrap() else {
                panic!("{name} is not broken");
            };
            assert!(reason.contains(message), "{name}: {reason}");
            assert!(!reason.contains("ghp_example123"), "{name}: {reason}");
        }
    }

    #[test]
    fn an_unreadable_directory_is_an_error_not_an_absence() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plugins");
        install(&dir, "backup", Some(GOOD));
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o000)).unwrap();
        // Root reads anyway, so there is nothing to check.
        let readable = fs::read_dir(&dir).is_ok();
        let result = read(&dir, "backup");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        if !readable {
            let err = result.unwrap_err();
            assert!(err.to_string().contains("cannot read"), "{err}");
        }
    }
}

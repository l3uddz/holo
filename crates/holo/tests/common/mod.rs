//! Shared helpers for the integration tests in `crates/holo/tests/`.

// Each integration test binary compiles this module independently and uses only
// the helpers it needs.
#![allow(dead_code, clippy::unwrap_used)]

pub(crate) mod github;

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use assert_cmd::Command;
use holo_sys::signals::{ConditionalDefaults, SignalFilter, unignored};
use rustix::process::Signal;
use tempfile::TempDir;

/// Ensures spawned child processes start with default `SIGHUP`/`SIGINT`/
/// `SIGTERM`/`SIGQUIT` dispositions even when `cargo test` itself is launched
/// under a runner (such as `nohup` or a non-interactive daemon) that ignores
/// `SIGHUP`. Installing a caught-and-suppressed handler keeps the test runner
/// ignoring those signals while POSIX `execve(2)` resets caught handlers to
/// `SIG_DFL` in every child. Tests that verify inherited `SIG_IGN` explicitly
/// re-ignore via `trap '' <SIG>`.
fn ensure_default_child_signals() {
    static IGNORED_RESET: OnceLock<Option<ConditionalDefaults>> = OnceLock::new();
    IGNORED_RESET.get_or_init(|| {
        let all = [
            Signal::HUP.as_raw(),
            Signal::INT.as_raw(),
            Signal::TERM.as_raw(),
            Signal::QUIT.as_raw(),
        ];
        let SignalFilter::Known(allowed) = unignored(&all) else {
            return None;
        };
        let ignored: Vec<i32> = all
            .into_iter()
            .filter(|sig| !allowed.contains(sig))
            .collect();
        if ignored.is_empty() {
            return None;
        }
        let mut guard =
            ConditionalDefaults::register(&ignored, "reset ignored test signals").ok()?;
        guard.suppress();
        Some(guard)
    });
}

/// Temporary directory with path helpers and a clean base `holo` command.
pub(crate) struct Sandbox {
    tmp: TempDir,
}

impl Sandbox {
    pub(crate) fn new() -> Self {
        Self {
            tmp: TempDir::new().unwrap(),
        }
    }

    pub(crate) fn root(&self) -> &Path {
        self.tmp.path()
    }

    pub(crate) fn path(&self, relative: &str) -> PathBuf {
        self.tmp.path().join(relative)
    }

    pub(crate) fn canonical_path(&self, relative: &str) -> PathBuf {
        self.tmp.path().canonicalize().unwrap().join(relative)
    }

    pub(crate) fn write(&self, relative: &str, contents: &str) {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    pub(crate) fn read(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).unwrap()
    }

    pub(crate) fn read_or_empty(&self, relative: &str) -> String {
        fs::read_to_string(self.path(relative)).unwrap_or_default()
    }

    /// Builds `program` with `env_clear()`, and `HOLO_CONFIG`,
    /// `XDG_DATA_HOME` and `XDG_STATE_HOME` inside this sandbox, and `PATH`
    /// prefixed with `bin_dirs` before `/usr/bin:/bin` when `bin_dirs` is
    /// non-empty.
    pub(crate) fn std_command(
        &self,
        program: &Path,
        bin_dirs: &[&Path],
        config: &str,
        xdg_data: &str,
    ) -> std::process::Command {
        ensure_default_child_signals();
        let mut cmd = std::process::Command::new(program);
        cmd.env_clear()
            .env("HOLO_CONFIG", self.path(config))
            .env("XDG_DATA_HOME", self.path(xdg_data))
            .env("XDG_STATE_HOME", self.path("state"));
        if !bin_dirs.is_empty() {
            cmd.env("PATH", path_with_dirs(bin_dirs));
        }
        cmd
    }

    /// Standard `holo` command with `HOLO_CONFIG=<tmp>/config.toml` and
    /// `XDG_DATA_HOME=<tmp>/data`.
    pub(crate) fn std_holo(&self, bin_dirs: &[&Path]) -> std::process::Command {
        self.std_command(
            assert_cmd::cargo::cargo_bin!("holo"),
            bin_dirs,
            "config.toml",
            "data",
        )
    }

    /// [`Self::std_holo`] wrapped as an `assert_cmd::Command`.
    pub(crate) fn holo(&self, bin_dirs: &[&Path]) -> Command {
        Command::from_std(self.std_holo(bin_dirs))
    }

    /// [`Self::std_command`] for a specific `holo` binary path, with default
    /// `config.toml` and `data` paths.
    pub(crate) fn holo_at(&self, program: &Path, bin_dirs: &[&Path]) -> Command {
        Command::from_std(self.std_command(program, bin_dirs, "config.toml", "data"))
    }
}

/// Writes an executable file (mode 0o755) atomically via a temporary sibling
/// so callers never leave a partially written executable at `path`. Call from a
/// `OnceLock` for shared fake scripts so concurrent forks cannot hit `ETXTBSY`.
pub(crate) fn write_executable(path: &Path, contents: impl AsRef<[u8]>) {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir).unwrap();
    let mut tmp = tempfile::NamedTempFile::new_in(dir).unwrap();
    tmp.write_all(contents.as_ref()).unwrap();
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(0o755))
        .unwrap();
    tmp.persist(path).unwrap();
}

/// Returns a process-unique directory under `CARGO_TARGET_TMPDIR` for shared
/// fake executables initialized once per test binary.
pub(crate) fn process_bin_root(prefix: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{prefix}-{}", std::process::id()))
}

/// Creates a process-unique directory under `CARGO_TARGET_TMPDIR` and writes
/// each `(name, contents)` script as an executable.
pub(crate) fn bin_dir(prefix: &str, programs: &[(&str, &str)]) -> PathBuf {
    let dir = process_bin_root(prefix);
    fs::create_dir_all(&dir).unwrap();
    for (name, contents) in programs {
        write_executable(&dir.join(name), contents);
    }
    dir
}

/// Joins `dirs` before `/usr/bin:/bin` for `PATH`.
pub(crate) fn path_with_dirs(dirs: &[&Path]) -> String {
    let mut path = String::new();
    for dir in dirs {
        path.push_str(&dir.display().to_string());
        path.push(':');
    }
    path.push_str("/usr/bin:/bin");
    path
}

/// Prefixes `dir` before `/usr/bin:/bin` for `PATH`.
pub(crate) fn path_with(dir: &Path) -> String {
    path_with_dirs(&[dir])
}

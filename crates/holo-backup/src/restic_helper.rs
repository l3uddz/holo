//! Container-side entry points for `__helper restic-backup` and
//! `__helper restic-restore`.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result, ensure};
use rustix::fs::{Gid, Uid};
use rustix::process::{Pid, Signal, kill_process};
use rustix::thread::{
    CapabilitySet, CapabilitySets, configure_capability_in_ambient_set, set_capabilities,
    set_keep_capabilities, set_thread_groups, set_thread_res_gid, set_thread_res_uid,
};
use serde::{Deserialize, Serialize};
use signal_hook::consts::signal::{SIGINT, SIGTERM};
use signal_hook::flag;
use signal_hook::iterator::Signals;

use crate::exclude_walk::{self, write_exclude_file};
use crate::extract::{self, Owner, Remap};
use crate::restic::{COMPRESSION, HARDLINK_FEATURE, PACK_SIZE_MIB};
use crate::{bridge, manifest, restore_post, rules};

pub(crate) const CONTAINER_HOLO: &str = "/usr/local/bin/holo";
pub(crate) const CONTAINER_RESTIC: &str = "/usr/local/bin/restic";
pub(crate) const CONTAINER_PASS: &str = "/tmp/pass";
pub(crate) const CONTAINER_TMP: &str = "/var/tmp/holo";
pub(crate) const CONTAINER_EXCLUDES: &str = "/var/tmp/holo/excludes";
pub(crate) const CONTAINER_CACHE: &str = "/cache";
pub(crate) const CONTAINER_REPO: &str = "/repo";
pub(crate) const CONTAINER_BRIDGE_DIR: &str = "/run/holo";
pub(crate) const WALK_WARNINGS_PREFIX: &str = "holo-helper-walk-warnings ";

/// JSON payload sent over stdin to `__helper restic-backup`.
#[derive(Serialize, Deserialize)]
pub(crate) struct BackupPayload {
    pub password: String,
    pub excludes: Vec<String>,
    pub host_uid: u32,
    pub host_gid: u32,
    pub app_root: String,
    pub snapshot_mode: bool,
    pub repo_arg: String,
    pub use_bridge: bool,
    pub host: String,
    pub tags: Vec<String>,
    pub parent: Option<String>,
}

/// JSON payload sent over stdin to `__helper restic-restore`.
#[derive(Serialize, Deserialize)]
pub(crate) struct RestorePayload {
    pub password: String,
    pub repo_arg: String,
    pub use_bridge: bool,
    pub no_lock: bool,
    pub snap_id: String,
    pub wrap_dir: PathBuf,
    pub app_name: String,
    pub from_uid: u32,
    pub from_gid: u32,
    pub to_uid: u32,
    pub to_gid: u32,
    pub nocow_dirs: Vec<PathBuf>,
    pub exclude_btrfs_xattrs: bool,
}

/// Runtime paths inside `holo-helper` (always the fixed container paths in
/// release builds and real Docker; mapped by fake Docker in debug tests).
struct HelperPaths {
    holo: PathBuf,
    restic: PathBuf,
    pass: PathBuf,
    tmp: PathBuf,
    excludes: PathBuf,
    cache: PathBuf,
    repo: PathBuf,
    bridge_sock: PathBuf,
    backup_cwd: Option<PathBuf>,
    backup_target: String,
    walk_root: PathBuf,
    drop_privileges: bool,
}

impl HelperPaths {
    fn container(app_root: &str) -> Self {
        Self {
            holo: PathBuf::from(CONTAINER_HOLO),
            restic: PathBuf::from(CONTAINER_RESTIC),
            pass: PathBuf::from(CONTAINER_PASS),
            tmp: PathBuf::from(CONTAINER_TMP),
            excludes: PathBuf::from(CONTAINER_EXCLUDES),
            cache: PathBuf::from(CONTAINER_CACHE),
            repo: PathBuf::from(CONTAINER_REPO),
            bridge_sock: bridge::container_socket_path(),
            backup_cwd: None,
            backup_target: app_root.to_owned(),
            walk_root: PathBuf::from(app_root),
            drop_privileges: true,
        }
    }

    fn resolve(app_root: &str) -> Self {
        let paths = Self::container(app_root);
        #[cfg(debug_assertions)]
        if std::env::var_os("HOLO_TEST_FAKE_CONTAINER").is_some_and(|v| v == "1") {
            return Self::from_test_env(paths);
        }
        paths
    }

    #[cfg(debug_assertions)]
    fn from_test_env(mut paths: Self) -> Self {
        let env_path = |key: &str| std::env::var_os(key).map(PathBuf::from);
        if let Some(p) = env_path("HOLO_TEST_MOUNT_HOLO") {
            paths.holo = p;
        }
        if let Some(p) = env_path("HOLO_TEST_MOUNT_RESTIC") {
            paths.restic = p;
        }
        if let Some(p) = env_path("HOLO_TEST_MOUNT_PASS_DIR") {
            paths.pass = p.join("pass");
        }
        if let Some(p) = env_path("HOLO_TEST_MOUNT_TMP") {
            paths.excludes = p.join("excludes");
            paths.tmp = p;
        }
        if let Some(p) = env_path("HOLO_TEST_MOUNT_CACHE") {
            paths.cache = p;
        }
        if let Some(p) = env_path("HOLO_TEST_MOUNT_REPO") {
            paths.repo = p;
        }
        if let Some(p) = env_path("HOLO_TEST_MOUNT_BRIDGE") {
            paths.bridge_sock = p.join("rclone.sock");
        }
        if let (Some(cwd), Ok(rel)) = (
            env_path("HOLO_TEST_MOUNT_APP_CWD"),
            std::env::var("HOLO_TEST_MOUNT_APP_REL"),
        ) {
            paths.walk_root = cwd.join(&rel);
            paths.backup_cwd = Some(cwd);
            paths.backup_target = rel;
        }
        paths.drop_privileges = false;
        paths
    }
}

/// Runs inside `holo-helper` for app backup:
/// 1. Registers `SIGINT`/`SIGTERM` flags immediately so PID 1 catches signals
///    during stdin read and pre-walk instead of dropping them
/// 2. Reads JSON payload from stdin
/// 3. Drops UID/GID and supplementary groups to `(host_uid, host_gid)` keeping
///    only `CAP_DAC_READ_SEARCH` (effective, permitted, inheritable, ambient)
/// 4. Writes `/tmp/pass` (`0600`)
/// 5. Pre-walks `/apps/<app>` with `.gitignore` rules + `/proc/self/mountinfo`
///    and writes `/var/tmp/holo/excludes` (`0600`, host-owned)
/// 6. `exec`s `/usr/local/bin/restic` as PID 1 so `SIGINT` reaches Restic directly.
pub(crate) fn run_backup() -> Result<ExitCode> {
    let interrupted = Arc::new(AtomicBool::new(false));
    flag::register(SIGINT, Arc::clone(&interrupted))
        .context("register SIGINT handler in backup helper")?;
    flag::register(SIGTERM, Arc::clone(&interrupted))
        .context("register SIGTERM handler in backup helper")?;
    if interrupted.load(Ordering::Acquire) {
        return Ok(ExitCode::from(130));
    }

    let payload: BackupPayload = read_stdin_json()?;
    if interrupted.load(Ordering::Acquire) {
        return Ok(ExitCode::from(130));
    }
    let paths = HelperPaths::resolve(&payload.app_root);
    if paths.drop_privileges {
        drop_to_host_user(payload.host_uid, payload.host_gid)?;
    }
    write_private_file(&paths.pass, &payload.password)?;

    let matcher = rules::matcher(payload.excludes.iter().map(String::as_str))?;
    let mounts: HashSet<PathBuf> = holo_sys::mountinfo::parse(&holo_sys::mountinfo::read()?)
        .into_iter()
        .map(|m| m.path)
        .collect();
    let walk = exclude_walk::walk_excludes(
        &paths.walk_root,
        payload.snapshot_mode,
        &matcher,
        &mounts,
        Some(&interrupted),
    )?;
    if walk.interrupted || interrupted.load(Ordering::Acquire) {
        return Ok(ExitCode::from(130));
    }
    write_exclude_file(&paths.excludes, &walk.patterns)?;
    writeln!(
        io::stderr().lock(),
        "{WALK_WARNINGS_PREFIX}{}",
        walk.warnings
    )?;
    inject_test_race_entry(&paths.walk_root)?;
    if interrupted.load(Ordering::Acquire) {
        return Ok(ExitCode::from(130));
    }

    let mut cmd = build_backup_command_with(&payload, &paths);
    let err = cmd.exec();
    Err(anyhow::Error::new(err).context("exec restic inside backup helper"))
}

/// Debug-only hook to create a file or FIFO strictly between pre-walk and
/// `restic` scanning so mutable-source race tests are 100% deterministic.
#[cfg(debug_assertions)]
fn inject_test_race_entry(walk_root: &Path) -> Result<()> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    let Some(spec) = std::env::var_os("HOLO_TEST_RACE_FILE") else {
        return Ok(());
    };
    let raw = spec.as_bytes();
    if let Some(fifo_rel) = raw.strip_prefix(b"fifo:") {
        let target = walk_root.join(OsStr::from_bytes(fifo_rel));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        rustix::fs::mkfifoat(rustix::fs::CWD, &target, rustix::fs::Mode::RUSR)?;
    } else if let Some(sep) = raw.iter().position(|&b| b == b':') {
        let target = walk_root.join(OsStr::from_bytes(&raw[..sep]));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, &raw[sep + 1..])?;
    }
    Ok(())
}

#[cfg(not(debug_assertions))]
const fn inject_test_race_entry(_walk_root: &Path) -> Result<()> {
    Ok(())
}

/// Runs inside `holo-helper` for app restore:
/// stays PID 1, forwards `SIGINT`/`SIGTERM` to the spawned `restic` child,
/// pre-creates verified btrfs `+C` directories, restores the full snapshot
/// into `<wrap_dir>`, and remaps owners preserving `security.capability`.
pub(crate) fn run_restore() -> Result<ExitCode> {
    let payload: RestorePayload = read_stdin_json()?;
    let paths = HelperPaths::resolve("");
    write_private_file(&paths.pass, &payload.password)?;
    manifest::private_dir(&payload.wrap_dir)?;
    extract::clear_inherited_acl(&payload.wrap_dir)?;
    restore_post::prepare_nocow_dirs(&payload.wrap_dir, &payload.app_name, &payload.nocow_dirs)?;

    let status =
        spawn_restic_with_signal_forwarding(&mut build_restore_command_with(&payload, &paths))?;
    if !status.success() {
        return Ok(holo_sys::process::exit_code(status));
    }

    let app_root = payload.wrap_dir.join("apps").join(&payload.app_name);
    ensure!(
        extract::directory(&app_root)?,
        "restored snapshot did not contain {}",
        app_root.display()
    );
    restore_post::note_restored_nocow_children(&app_root, &payload.nocow_dirs)?;
    let remap = Remap {
        from: Owner {
            uid: payload.from_uid,
            gid: payload.from_gid,
        },
        to: Owner {
            uid: payload.to_uid,
            gid: payload.to_gid,
        },
    };
    restore_post::remap_owners(&app_root, remap)?;
    Ok(ExitCode::SUCCESS)
}

fn read_stdin_json<T: for<'de> Deserialize<'de>>() -> Result<T> {
    let mut raw = String::new();
    io::stdin()
        .lock()
        .read_to_string(&mut raw)
        .context("read helper payload from stdin")?;
    serde_json::from_str(&raw).context("parse helper payload JSON")
}

fn write_private_file(path: &Path, secret: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("create {}", path.display()))?;
    file.write_all(secret.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    file.write_all(b"\n")
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// Drops to `(host_uid, host_gid)` with empty supplementary groups while
/// retaining ONLY `CAP_DAC_READ_SEARCH` in effective, permitted, inheritable,
/// and ambient capability sets (zero `unsafe`).
fn drop_to_host_user(uid: u32, gid: u32) -> Result<()> {
    set_keep_capabilities(true).context("enable PR_SET_KEEPCAPS")?;
    set_thread_groups(&[]).context("clear supplementary groups")?;
    let group = Gid::from_raw(gid);
    set_thread_res_gid(group, group, group).context("drop helper GID")?;
    let user = Uid::from_raw(uid);
    set_thread_res_uid(user, user, user).context("drop helper UID")?;
    let only_read_search = CapabilitySets {
        effective: CapabilitySet::DAC_READ_SEARCH,
        permitted: CapabilitySet::DAC_READ_SEARCH,
        inheritable: CapabilitySet::DAC_READ_SEARCH,
    };
    set_capabilities(None, only_read_search).context("narrow helper capabilities")?;
    configure_capability_in_ambient_set(CapabilitySet::DAC_READ_SEARCH, true)
        .context("raise ambient CAP_DAC_READ_SEARCH")?;
    Ok(())
}

fn build_backup_command_with(payload: &BackupPayload, paths: &HelperPaths) -> Command {
    let mut cmd = Command::new(&paths.restic);
    if let Some(cwd) = &paths.backup_cwd {
        cmd.current_dir(cwd);
    }
    let repo_arg = if payload.use_bridge {
        payload.repo_arg.clone()
    } else {
        paths.repo.display().to_string()
    };
    cmd.env("TMPDIR", &paths.tmp)
        .env("RESTIC_CACHE_DIR", &paths.cache)
        .env("RESTIC_FEATURES", HARDLINK_FEATURE)
        .args(["-r", &repo_arg, "--password-file"])
        .arg(&paths.pass);
    if payload.use_bridge {
        add_bridge_options(&mut cmd, paths);
    }
    cmd.args([
        "backup",
        &paths.backup_target,
        "--host",
        &payload.host,
        "--exclude-file",
    ])
    .arg(&paths.excludes)
    .args([
        "--with-atime",
        "--compression",
        COMPRESSION,
        "--pack-size",
        PACK_SIZE_MIB,
        "--json",
    ]);
    for tag in &payload.tags {
        cmd.args(["--tag", tag]);
    }
    if let Some(parent) = &payload.parent {
        cmd.args(["--parent", parent]);
    } else {
        cmd.arg("--force");
    }
    cmd
}

fn build_restore_command_with(payload: &RestorePayload, paths: &HelperPaths) -> Command {
    let repo_arg = if payload.use_bridge {
        payload.repo_arg.clone()
    } else {
        paths.repo.display().to_string()
    };
    let mut cmd = Command::new(&paths.restic);
    cmd.args(["-r", &repo_arg, "--password-file"])
        .arg(&paths.pass)
        .arg("--no-cache");
    if payload.no_lock {
        cmd.arg("--no-lock");
    }
    if payload.use_bridge {
        add_bridge_options(&mut cmd, paths);
    }
    cmd.args(["restore", &payload.snap_id, "--target"])
        .arg(&payload.wrap_dir)
        .args([
            "--sparse",
            "--json",
            "--exclude-xattr",
            "security.*",
            "--exclude-xattr",
            "!security.capability",
        ]);
    if payload.exclude_btrfs_xattrs {
        cmd.args(["--exclude-xattr", "btrfs.*"]);
    }
    cmd.stdin(Stdio::null());
    cmd
}

fn add_bridge_options(cmd: &mut Command, paths: &HelperPaths) {
    cmd.args([
        "-o",
        &format!("rclone.program={}", paths.holo.display()),
        "-o",
        &format!(
            "rclone.args=__helper restic-bridge {}",
            paths.bridge_sock.display()
        ),
    ]);
}

fn spawn_restic_with_signal_forwarding(cmd: &mut Command) -> Result<std::process::ExitStatus> {
    let mut signals = Signals::new([SIGINT, SIGTERM]).context("register restore signal handler")?;
    let sig_handle = signals.handle();
    let mut child = cmd.spawn().context("spawn restic inside restore helper")?;
    let child_pid = Pid::from_child(&child);
    let forwarder = std::thread::spawn(move || {
        for _ in signals.forever() {
            let _ = kill_process(child_pid, Signal::INT);
        }
    });
    let status = child.wait().context("wait for restic restore")?;
    sig_handle.close();
    let _ = forwarder.join();
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_command_never_passes_exclude_flags_on_argv_and_uses_fixed_bridge_path() {
        let payload = BackupPayload {
            password: "super-secret-password".to_owned(),
            excludes: vec!["/secret-token-dir".to_owned()],
            host_uid: 1000,
            host_gid: 1000,
            app_root: "/apps/plex".to_owned(),
            snapshot_mode: false,
            repo_arg: "rclone:bridge".to_owned(),
            use_bridge: true,
            host: "nuc".to_owned(),
            tags: vec!["holo".to_owned(), "kind:app".to_owned()],
            parent: Some("abc123".to_owned()),
        };
        let cmd = build_backup_command_with(&payload, &HelperPaths::container(&payload.app_root));
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let joined = args.join(" ");
        assert!(!joined.contains("super-secret-password"), "{joined}");
        assert!(!joined.contains("secret-token-dir"), "{joined}");
        assert!(
            !args
                .iter()
                .any(|a| a == "--exclude" || a.starts_with("--exclude="))
        );
        assert!(
            joined.contains("--exclude-file /var/tmp/holo/excludes"),
            "{joined}"
        );
        assert!(
            joined.contains("rclone.program=/usr/local/bin/holo"),
            "{joined}"
        );
        assert!(joined.contains("--parent abc123"), "{joined}");
    }

    #[test]
    fn restore_command_uses_ordered_xattr_negation_and_optional_btrfs_exclusion() {
        let payload = RestorePayload {
            password: "pw".to_owned(),
            repo_arg: "/repo".to_owned(),
            use_bridge: false,
            no_lock: true,
            snap_id: "deadbeef".to_owned(),
            wrap_dir: PathBuf::from("/opt/.plex.restore-1"),
            app_name: "plex".to_owned(),
            from_uid: 1000,
            from_gid: 1000,
            to_uid: 1001,
            to_gid: 1001,
            nocow_dirs: vec![PathBuf::from("db")],
            exclude_btrfs_xattrs: true,
        };
        let cmd = build_restore_command_with(&payload, &HelperPaths::container(""));
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"--no-lock".to_owned()));
        assert!(args.contains(&"--no-cache".to_owned()));
        assert!(args.contains(&"--sparse".to_owned()));
        let joined = args.join(" ");
        assert!(
            joined.contains("--exclude-xattr security.* --exclude-xattr !security.capability --exclude-xattr btrfs.*"),
            "{joined}"
        );
    }
}

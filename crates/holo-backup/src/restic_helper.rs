//! Container-side entry points for `__helper restic-backup` and
//! `__helper restic-restore`.

use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{self, BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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
use signal_hook::iterator::{Handle, Signals};

use crate::exclude_walk::{self, write_exclude_file};
use crate::extract::{self, Owner, Remap};
use crate::restic::{self, COMPRESSION, HARDLINK_FEATURE, PACK_SIZE_MIB, RestoreSummary};
use crate::{bridge, manifest, restore_post, restore_seed, rules};

pub(crate) const CONTAINER_HOLO: &str = "/usr/local/bin/holo";
pub(crate) const CONTAINER_RESTIC: &str = "/usr/local/bin/restic";
pub(crate) const CONTAINER_PASS: &str = "/tmp/pass";
pub(crate) const CONTAINER_TMP: &str = "/var/tmp/holo";
pub(crate) const CONTAINER_EXCLUDES: &str = "/var/tmp/holo/excludes";
pub(crate) const CONTAINER_SEED_DIR: &str = "/var/tmp/holo-seed";
pub(crate) const CONTAINER_CACHE: &str = "/cache";
pub(crate) const CONTAINER_REPO: &str = "/repo";
pub(crate) const CONTAINER_BRIDGE_DIR: &str = "/run/holo";
pub(crate) const WALK_WARNINGS_PREFIX: &str = "holo-helper-walk-warnings ";
pub(crate) const EXIT_SPACE_SHORTFALL: u8 = 42;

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
    #[serde(default)]
    pub no_cache: bool,
}

/// Reflink-seeding options embedded in [`RestorePayload`].
#[derive(Serialize, Deserialize)]
pub(crate) struct SeedConfig {
    pub live_dir: PathBuf,
    pub check_delta_space: bool,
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
    pub seed: Option<SeedConfig>,
}

/// Runtime paths inside `holo-helper` (always the fixed container paths in
/// release builds and real Docker; mapped by fake Docker in debug tests).
struct HelperPaths {
    holo: PathBuf,
    restic: PathBuf,
    pass: PathBuf,
    tmp: PathBuf,
    excludes: PathBuf,
    seed_list: PathBuf,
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
            seed_list: PathBuf::from(CONTAINER_SEED_DIR).join(restore_seed::SEED_LIST_FILE),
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
        for (slot, key) in [
            (&mut paths.holo, "HOLO_TEST_MOUNT_HOLO"),
            (&mut paths.restic, "HOLO_TEST_MOUNT_RESTIC"),
            (&mut paths.cache, "HOLO_TEST_MOUNT_CACHE"),
            (&mut paths.repo, "HOLO_TEST_MOUNT_REPO"),
        ] {
            if let Some(p) = env_path(key) {
                *slot = p;
            }
        }
        for (slot, key, child) in [
            (&mut paths.pass, "HOLO_TEST_MOUNT_PASS_DIR", "pass"),
            (
                &mut paths.seed_list,
                "HOLO_TEST_MOUNT_SEED_DIR",
                restore_seed::SEED_LIST_FILE,
            ),
            (
                &mut paths.bridge_sock,
                "HOLO_TEST_MOUNT_BRIDGE",
                "rclone.sock",
            ),
        ] {
            if let Some(p) = env_path(key) {
                *slot = p.join(child);
            }
        }
        if let Some(p) = env_path("HOLO_TEST_MOUNT_TMP") {
            paths.excludes = p.join("excludes");
            paths.tmp = p;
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
    if interrupted.load(Ordering::Acquire) {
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
fn inject_test_race_entry(walk_root: &Path) -> Result<()> {
    #[cfg(debug_assertions)]
    {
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
    }
    #[cfg(not(debug_assertions))]
    let _ = walk_root;
    Ok(())
}

/// Runs inside `holo-helper` for app restore:
/// installs PID-1 `SIGINT`/`SIGTERM` handling immediately, prepares verified
/// `+C` directories, optionally seeds unchanged regular files via btrfs
/// reflinks, optionally runs a deferred low-space dry run with a safety
/// reserve, restores the snapshot, and remaps owners preserving capabilities.
pub(crate) fn run_restore() -> Result<ExitCode> {
    let signals = RestoreSignals::install()?;
    if signals.is_interrupted() {
        return Ok(ExitCode::from(130));
    }
    let payload: RestorePayload = read_stdin_json()?;
    if signals.is_interrupted() {
        return Ok(ExitCode::from(130));
    }
    let paths = HelperPaths::resolve("");
    write_private_file(&paths.pass, &payload.password)?;
    manifest::private_dir(&payload.wrap_dir)?;
    extract::clear_inherited_acl(&payload.wrap_dir)?;
    restore_post::prepare_nocow_dirs(&payload.wrap_dir, &payload.app_name, &payload.nocow_dirs)?;

    if let Some(code) = maybe_seed_stage(&payload, &paths, &signals)? {
        return Ok(code);
    }
    if let Some(code) = maybe_check_delta_space(&payload, &paths, &signals)? {
        return Ok(code);
    }
    run_restore_extract_and_remap(&payload, &paths, &signals)
}

fn maybe_seed_stage(
    payload: &RestorePayload,
    paths: &HelperPaths,
    signals: &RestoreSignals,
) -> Result<Option<ExitCode>> {
    let Some(seed) = &payload.seed else {
        return Ok(None);
    };
    emit_stdout_json(r#"{"holo_event":"phase","phase":"seed"}"#)?;
    test_pause_if_requested("seed", signals.flag())?;
    let _ = restore_seed::seed_from_live(
        &restore_seed::SeedRequest {
            live_root: &seed.live_dir,
            wrap_dir: &payload.wrap_dir,
            app_name: &payload.app_name,
            list_path: &paths.seed_list,
            nocow_dirs: &payload.nocow_dirs,
        },
        signals.flag(),
        |bytes, files| {
            let _ = emit_stdout_json(&format!(
                r#"{{"holo_event":"seed_progress","seeded_bytes":{bytes},"seeded_files":{files}}}"#
            ));
        },
    )?;
    if signals.is_interrupted() {
        return Ok(Some(ExitCode::from(130)));
    }
    test_chmod_seeded_file(&payload.wrap_dir, &payload.app_name)?;
    Ok(None)
}

fn maybe_check_delta_space(
    payload: &RestorePayload,
    paths: &HelperPaths,
    signals: &RestoreSignals,
) -> Result<Option<ExitCode>> {
    if !payload.seed.as_ref().is_some_and(|s| s.check_delta_space) {
        return Ok(None);
    }
    emit_stdout_json(r#"{"holo_event":"phase","phase":"check"}"#)?;
    test_pause_if_requested("check", signals.flag())?;
    if signals.is_interrupted() {
        return Ok(Some(ExitCode::from(130)));
    }
    let mut cmd = build_restore_command_with(payload, paths, true);
    let (status, summary) = signals.spawn_dry_run_restic(&mut cmd)?;
    if signals.is_interrupted() {
        return Ok(Some(ExitCode::from(130)));
    }
    if !status.success() {
        return Ok(Some(holo_sys::process::exit_code(status)));
    }
    let summary = summary.context("restic restore dry run did not emit a JSON summary")?;
    let space = manifest::filesystem_space(&payload.wrap_dir)?;
    let check = check_delta_space_budget(summary.total_bytes, space);
    if !check.fits {
        emit_stdout_json(&format!(
            r#"{{"holo_event":"space_shortfall","estimated_bytes":{},"reserve_bytes":{},"free_bytes":{}}}"#,
            check.estimated_bytes, check.reserve_bytes, check.free_bytes
        ))?;
        return Ok(Some(ExitCode::from(EXIT_SPACE_SHORTFALL)));
    }
    emit_stdout_json(&format!(
        r#"{{"holo_event":"space_ok","estimated_bytes":{},"reserve_bytes":{},"free_bytes":{}}}"#,
        check.estimated_bytes, check.reserve_bytes, check.free_bytes
    ))?;
    Ok(None)
}

struct DeltaSpaceDecision {
    estimated_bytes: u64,
    reserve_bytes: u64,
    free_bytes: u64,
    fits: bool,
}

fn check_delta_space_budget(
    estimated_bytes: u64,
    space: manifest::FilesystemSpace,
) -> DeltaSpaceDecision {
    let reserve_bytes = manifest::delta_space_reserve(space.capacity);
    let fits = estimated_bytes.saturating_add(reserve_bytes) <= space.free;
    DeltaSpaceDecision {
        estimated_bytes,
        reserve_bytes,
        free_bytes: space.free,
        fits,
    }
}

fn run_restore_extract_and_remap(
    payload: &RestorePayload,
    paths: &HelperPaths,
    signals: &RestoreSignals,
) -> Result<ExitCode> {
    if payload.seed.is_some() {
        emit_stdout_json(r#"{"holo_event":"phase","phase":"restore"}"#)?;
    }
    test_pause_if_requested("restore", signals.flag())?;
    if signals.is_interrupted() {
        return Ok(ExitCode::from(130));
    }
    let status = signals.spawn_restic(&mut build_restore_command_with(payload, paths, false))?;
    if signals.is_interrupted() {
        return Ok(ExitCode::from(130));
    }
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
    test_pause_if_requested("remap", signals.flag())?;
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
    let _ = restore_post::remap_owners(&app_root, remap, signals.flag())?;
    if signals.is_interrupted() {
        return Ok(ExitCode::from(130));
    }
    Ok(ExitCode::SUCCESS)
}

fn emit_stdout_json(line: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{line}").context("write restore helper event")?;
    out.flush().context("flush restore helper event")
}

fn test_chmod_seeded_file(wrap_dir: &Path, app_name: &str) -> Result<()> {
    #[cfg(debug_assertions)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let Some(rel) = std::env::var_os("HOLO_TEST_CHMOD_SEEDED_FILE") else {
            return Ok(());
        };
        let target = wrap_dir.join("apps").join(app_name).join(rel);
        ensure!(
            target.is_file(),
            "expected seeded file {} to exist before chmod test hook",
            target.display()
        );
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o200))
            .with_context(|| format!("chmod 0200 on seeded test file {}", target.display()))?;
    }
    #[cfg(not(debug_assertions))]
    let _ = (wrap_dir, app_name);
    Ok(())
}

fn test_pause_if_requested(phase: &str, interrupted: &AtomicBool) -> Result<()> {
    #[cfg(debug_assertions)]
    {
        let Some(target) = std::env::var_os("HOLO_TEST_RESTORE_PAUSE") else {
            return Ok(());
        };
        if target != phase {
            return Ok(());
        }
        if let Some(ready) = std::env::var_os("HOLO_TEST_RESTORE_PAUSE_READY") {
            std::fs::write(ready, phase)?;
        }
        while !interrupted.load(Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
    #[cfg(not(debug_assertions))]
    let _ = (phase, interrupted);
    Ok(())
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
    if payload.no_cache {
        cmd.arg("--no-cache");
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

fn build_restore_command_with(
    payload: &RestorePayload,
    paths: &HelperPaths,
    dry_run: bool,
) -> Command {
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
        .arg(&payload.wrap_dir);
    if dry_run {
        cmd.arg("--dry-run");
    }
    if payload.seed.is_some() {
        cmd.args(["--overwrite", "always"]);
    } else {
        cmd.arg("--sparse");
    }
    cmd.args([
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

struct RestoreSignals {
    interrupted: Arc<AtomicBool>,
    active_child: Arc<Mutex<Option<Pid>>>,
    handle: Handle,
    forwarder: Option<std::thread::JoinHandle<()>>,
}

impl RestoreSignals {
    fn install() -> Result<Self> {
        let mut signals =
            Signals::new([SIGINT, SIGTERM]).context("register restore signal handler")?;
        let handle = signals.handle();
        let interrupted = Arc::new(AtomicBool::new(false));
        let active_child: Arc<Mutex<Option<Pid>>> = Arc::new(Mutex::new(None));
        let flag = Arc::clone(&interrupted);
        let slot = Arc::clone(&active_child);
        let forwarder = std::thread::spawn(move || {
            for _ in signals.forever() {
                flag.store(true, Ordering::Release);
                if let Ok(guard) = slot.lock()
                    && let Some(pid) = *guard
                {
                    let _ = kill_process(pid, Signal::INT);
                }
            }
        });
        Ok(Self {
            interrupted,
            active_child,
            handle,
            forwarder: Some(forwarder),
        })
    }

    fn flag(&self) -> &AtomicBool {
        &self.interrupted
    }

    fn is_interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Acquire)
    }

    fn register_child(&self, pid: Pid) {
        if let Ok(mut guard) = self.active_child.lock() {
            *guard = Some(pid);
        }
        if self.is_interrupted() {
            let _ = kill_process(pid, Signal::INT);
        }
    }

    fn clear_child(&self) {
        if let Ok(mut guard) = self.active_child.lock() {
            *guard = None;
        }
    }

    fn spawn_restic(&self, cmd: &mut Command) -> Result<ExitStatus> {
        let mut child = cmd.spawn().context("spawn restic inside restore helper")?;
        self.register_child(Pid::from_child(&child));
        let status = child.wait().context("wait for restic restore");
        self.clear_child();
        status
    }

    fn spawn_dry_run_restic(
        &self,
        cmd: &mut Command,
    ) -> Result<(ExitStatus, Option<RestoreSummary>)> {
        cmd.stdout(Stdio::piped());
        let mut child = cmd
            .spawn()
            .context("spawn restic restore dry run inside helper")?;
        self.register_child(Pid::from_child(&child));
        let stdout = child
            .stdout
            .take()
            .context("restic dry run stdout missing")?;
        let summary = read_dry_run_stdout(stdout)?;
        let status = child.wait().context("wait for restic restore dry run");
        self.clear_child();
        Ok((status?, summary))
    }
}

impl Drop for RestoreSignals {
    fn drop(&mut self) {
        self.handle.close();
        if let Some(forwarder) = self.forwarder.take() {
            let _ = forwarder.join();
        }
    }
}

fn read_dry_run_stdout(stdout: impl io::Read) -> Result<Option<RestoreSummary>> {
    let mut summary = None;
    for line in BufReader::new(stdout).lines() {
        let line = line.context("read restic restore dry run JSON")?;
        if let Some(parsed) = restic::parse_restore_summary(&line) {
            summary = Some(parsed);
            continue;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line)
            && val["message_type"].as_str() == Some("status")
        {
            emit_stdout_json(&line)?;
        }
    }
    Ok(summary)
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
            no_cache: false,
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
        assert!(!args.iter().any(|a| a == "--no-cache"), "{args:?}");

        let mut no_cache_payload = payload;
        no_cache_payload.no_cache = true;
        let nc_cmd = build_backup_command_with(
            &no_cache_payload,
            &HelperPaths::container(&no_cache_payload.app_root),
        );
        let nc_args: Vec<String> = nc_cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(nc_args.iter().any(|a| a == "--no-cache"), "{nc_args:?}");
    }

    fn restore_cmd_args(payload: &RestorePayload, dry_run: bool) -> Vec<String> {
        build_restore_command_with(payload, &HelperPaths::container(""), dry_run)
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn sample_restore_payload(seed: Option<SeedConfig>) -> RestorePayload {
        RestorePayload {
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
            seed,
        }
    }

    #[test]
    fn restore_command_uses_ordered_xattr_negation_when_unseeded() {
        let payload = sample_restore_payload(None);
        let unseeded = restore_cmd_args(&payload, false);
        assert!(unseeded.contains(&"--no-lock".to_owned()));
        assert!(unseeded.contains(&"--no-cache".to_owned()));
        assert!(unseeded.contains(&"--sparse".to_owned()));
        assert!(!unseeded.contains(&"--overwrite".to_owned()));
        let joined = unseeded.join(" ");
        assert!(
            joined.contains("--exclude-xattr security.* --exclude-xattr !security.capability --exclude-xattr btrfs.*"),
            "{joined}"
        );
    }

    #[test]
    fn restore_command_omits_sparse_and_uses_overwrite_always_when_seeded() {
        let payload = sample_restore_payload(Some(SeedConfig {
            live_dir: PathBuf::from("/opt/plex"),
            check_delta_space: true,
        }));
        for (dry_run, expect_dry) in [(true, true), (false, false)] {
            let args = restore_cmd_args(&payload, dry_run);
            assert!(!args.contains(&"--sparse".to_owned()), "{args:?}");
            assert_eq!(args.contains(&"--dry-run".to_owned()), expect_dry);
            assert!(args.join(" ").contains("--overwrite always"), "{args:?}");
        }
    }

    #[test]
    fn delta_space_budget_enforces_scaled_reserve() {
        const MIB: u64 = 1024 * 1024;
        // 512 MiB disk -> reserve is 512 MiB / 100 = 5_368_709 bytes.
        let space = manifest::FilesystemSpace {
            free: 20 * MIB,
            capacity: 512 * MIB,
        };
        let reserve = manifest::delta_space_reserve(space.capacity);
        let ok = check_delta_space_budget(20 * MIB - reserve, space);
        assert!(ok.fits);
        assert_eq!(ok.reserve_bytes, reserve);

        let tight = check_delta_space_budget(20 * MIB - reserve + 1, space);
        assert!(!tight.fits);
    }

    #[test]
    fn write_private_file_read_dry_run_stdout_and_restore_signals_work() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::test_support::clean_tempdir();
        let pass = dir.path().join("pass");
        write_private_file(&pass, "s3cr3t").unwrap();
        assert_eq!(std::fs::read_to_string(&pass).unwrap(), "s3cr3t\n");
        assert_eq!(
            std::fs::metadata(&pass).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // read_dry_run_stdout parses summary and forwards status lines.
        let sample = concat!(
            "{\"message_type\":\"status\",\"percent_done\":0.5}\n",
            "{\"message_type\":\"summary\",\"total_files\":2,\"files_restored\":2,\"total_bytes\":512,\"bytes_restored\":512}\n",
        );
        let summary = read_dry_run_stdout(sample.as_bytes()).unwrap().unwrap();
        assert_eq!((summary.files_restored, summary.total_bytes), (2, 512));
        assert!(read_dry_run_stdout(&b"not-json\n"[..]).unwrap().is_none());

        // RestoreSignals spawns restic + dry-run restic and cleans up on Drop.
        let signals = RestoreSignals::install().unwrap();
        assert!(!signals.is_interrupted() && !signals.flag().load(Ordering::Acquire));

        let mut ok_cmd = Command::new("/bin/sh");
        ok_cmd.args(["-c", "exit 0"]);
        assert!(signals.spawn_restic(&mut ok_cmd).unwrap().success());

        let mut dry_cmd = Command::new("/bin/sh");
        dry_cmd.args([
            "-c",
            "printf '%s\\n' '{\"message_type\":\"summary\",\"total_files\":1,\"files_restored\":1,\"total_bytes\":64,\"bytes_restored\":64}'",
        ]);
        let (dry_status, dry_summary) = signals.spawn_dry_run_restic(&mut dry_cmd).unwrap();
        assert!(dry_status.success());
        assert_eq!(dry_summary.unwrap().total_bytes, 64);
        drop(signals);
    }

    #[test]
    fn read_dry_run_stdout_forwards_only_status_messages() {
        const PROBE_ENV: &str = "HOLO_TEST_RH_DRY_STDOUT_PROBE";
        const BEGIN: &str = "HOLO_DRY_STDOUT_BEGIN";
        const END: &str = "HOLO_DRY_STDOUT_END";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let sample = concat!(
                "{\"message_type\":\"status\",\"percent_done\":0.5}\n",
                "{\"message_type\":\"verbose_status\",\"action\":\"restored\"}\n",
                "{\"message_type\":\"summary\",\"total_files\":2,\"files_restored\":2,\"total_bytes\":512,\"bytes_restored\":512}\n",
            );
            emit_stdout_json(&format!("\n{BEGIN}")).unwrap();
            let summary = read_dry_run_stdout(sample.as_bytes()).unwrap().unwrap();
            emit_stdout_json(END).unwrap();
            assert_eq!((summary.files_restored, summary.total_bytes), (2, 512));
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = Command::new(&exe)
            .args([
                "--exact",
                "restic_helper::tests::read_dry_run_stdout_forwards_only_status_messages",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let lines: Vec<&str> = stdout.lines().collect();
        let start = lines
            .iter()
            .position(|&l| l == BEGIN)
            .expect("missing begin marker");
        let end = lines
            .iter()
            .position(|&l| l == END)
            .expect("missing end marker");
        assert_eq!(
            &lines[start + 1..end],
            [r#"{"message_type":"status","percent_done":0.5}"#]
        );
    }

    #[test]
    fn restore_signals_forwards_sigterm_to_registered_child_and_closes_on_drop() {
        const PROBE_ENV: &str = "HOLO_TEST_RH_SIGNALS_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_restore_signals_probe();
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = Command::new("/usr/bin/env")
            .args([
                "--default-signal=INT",
                "--default-signal=TERM",
                "--",
            ])
            .arg(&exe)
            .args([
                "--exact",
                "restic_helper::tests::restore_signals_forwards_sigterm_to_registered_child_and_closes_on_drop",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    struct ChildGuard(std::process::Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn spawn_ready_sigint_child() -> ChildGuard {
        let mut child = Command::new("/bin/sh")
            .args([
                "-c",
                "trap 'exit 42' INT; printf 'ready\\n'; while :; do /bin/sleep 0.05; done",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut ready_line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready_line)
            .unwrap();
        assert_eq!(ready_line.trim(), "ready");
        ChildGuard(child)
    }

    fn wait_child_exit_code(child: &mut std::process::Child) -> Option<i32> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                return status.code();
            }
            assert!(
                std::time::Instant::now() < deadline,
                "registered child was not signalled with SIGINT"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    fn run_restore_signals_probe() {
        let signals = RestoreSignals::install().unwrap();
        assert!(!signals.is_interrupted() && !signals.flag().load(Ordering::Acquire));

        let mut child = spawn_ready_sigint_child();
        let child_pid = Pid::from_child(&child.0);
        signals.register_child(child_pid);
        assert_eq!(*signals.active_child.lock().unwrap(), Some(child_pid));
        signals.clear_child();
        assert_eq!(*signals.active_child.lock().unwrap(), None);

        signals.register_child(child_pid);
        kill_process(rustix::process::getpid(), Signal::TERM).unwrap();
        assert_eq!(wait_child_exit_code(&mut child.0), Some(42));
        assert!(signals.is_interrupted() && signals.flag().load(Ordering::Acquire));

        let handle = signals.handle.clone();
        drop(signals);
        assert!(handle.is_closed());
    }

    #[cfg(debug_assertions)]
    #[test]
    fn run_backup_and_run_restore_execute_end_to_end_with_fake_container() {
        const BACKUP_ENV: &str = "HOLO_TEST_RH_BACKUP_PROBE";
        const RESTORE_ENV: &str = "HOLO_TEST_RH_RESTORE_PROBE";
        const SHORTFALL_ENV: &str = "HOLO_TEST_RH_SHORTFALL_PROBE";
        const FAIL_ENV: &str = "HOLO_TEST_RH_FAIL_PROBE";
        if crate::test_support::is_probe_child(BACKUP_ENV) {
            assert_eq!(run_backup().unwrap(), ExitCode::SUCCESS);
            return;
        }
        if crate::test_support::is_probe_child(RESTORE_ENV) {
            assert_eq!(run_restore().unwrap(), ExitCode::SUCCESS);
            return;
        }
        if crate::test_support::is_probe_child(SHORTFALL_ENV) {
            assert_eq!(run_restore().unwrap(), ExitCode::from(EXIT_SPACE_SHORTFALL));
            return;
        }
        if crate::test_support::is_probe_child(FAIL_ENV) {
            assert_eq!(run_restore().unwrap(), ExitCode::from(7));
            return;
        }

        let bin_dir = crate::test_support::exec_tempdir();
        let fake_restic = bin_dir.path().join("restic");
        crate::test_support::write_exec_script(&fake_restic, FAKE_HELPER_RESTIC);
        verify_run_backup_probe(&fake_restic, BACKUP_ENV);
        verify_run_restore_probes(&fake_restic, RESTORE_ENV, SHORTFALL_ENV, FAIL_ENV);
    }

    #[cfg(debug_assertions)]
    const FAKE_HELPER_RESTIC: &str = r#"#!/bin/sh
cmd=""
target=""
dry=0
prev=""
for a in "$@"; do
  if [ "$prev" = "--target" ]; then target="$a"; fi
  case "$a" in
    backup|restore) cmd="$a" ;;
    --dry-run) dry=1 ;;
  esac
  prev="$a"
done
if [ "$cmd" = "backup" ]; then
  printf '{"message_type":"summary","snapshot_id":"snap1","total_bytes_processed":10}\n'
  exit 0
fi
if [ "$cmd" = "restore" ] && [ "$dry" = "1" ]; then
  printf '{"message_type":"status","percent_done":0.5}\n'
  printf '{"message_type":"summary","total_files":1,"files_restored":1,"total_bytes":4096,"bytes_restored":4096}\n'
  exit 0
fi
if [ "$cmd" = "restore" ]; then
  if [ "${HOLO_TEST_FAIL_RESTORE:-0}" = "1" ]; then
    exit 7
  fi
  /bin/mkdir -p "$target/apps/plex"
  printf 'restored' > "$target/apps/plex/data.bin"
  printf '{"message_type":"summary","total_files":1,"files_restored":1,"total_bytes":8,"bytes_restored":8}\n'
  exit 0
fi
exit 1
"#;

    #[cfg(debug_assertions)]
    fn verify_run_backup_probe(fake_restic: &Path, probe_env: &str) {
        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let app_dir = root.join("apps/plex");
        let tmp_dir = root.join("tmp");
        let pass_dir = root.join("pass");
        let cache_dir = root.join("cache");
        let repo_dir = root.join("repo");
        for d in [&app_dir, &tmp_dir, &pass_dir, &cache_dir, &repo_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(app_dir.join("keep.txt"), b"ok").unwrap();
        std::fs::write(app_dir.join("drop.tmp"), b"skip").unwrap();

        let payload = BackupPayload {
            password: "pw".into(),
            excludes: vec!["*.tmp".into()],
            host_uid: 1000,
            host_gid: 1000,
            app_root: "/apps/plex".into(),
            snapshot_mode: false,
            repo_arg: "/repo".into(),
            use_bridge: false,
            host: "nuc".into(),
            tags: vec!["holo".into()],
            parent: None,
            no_cache: true,
        };
        let exe = std::env::current_exe().unwrap();
        let mut child = Command::new(&exe)
            .args([
                "--exact",
                "restic_helper::tests::run_backup_and_run_restore_execute_end_to_end_with_fake_container",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("HOLO_TEST_FAKE_CONTAINER", "1")
            .env("HOLO_TEST_MOUNT_RESTIC", fake_restic)
            .env("HOLO_TEST_MOUNT_PASS_DIR", &pass_dir)
            .env("HOLO_TEST_MOUNT_TMP", &tmp_dir)
            .env("HOLO_TEST_MOUNT_CACHE", &cache_dir)
            .env("HOLO_TEST_MOUNT_REPO", &repo_dir)
            .env("HOLO_TEST_MOUNT_APP_CWD", &root)
            .env("HOLO_TEST_MOUNT_APP_REL", "apps/plex")
            .env("HOLO_TEST_RACE_FILE", "raced/new.txt:hello")
            .env(probe_env, crate::test_support::probe_token())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&payload).unwrap())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "stderr:\n{stderr}");
        assert!(stderr.contains(WALK_WARNINGS_PREFIX), "{stderr}");
        assert!(
            std::fs::read_to_string(tmp_dir.join("excludes"))
                .unwrap()
                .contains("drop.tmp")
        );
        assert_eq!(
            std::fs::read_to_string(app_dir.join("raced/new.txt")).unwrap(),
            "hello"
        );
    }

    #[cfg(debug_assertions)]
    fn verify_run_restore_probes(
        fake_restic: &Path,
        ok_env: &str,
        shortfall_env: &str,
        fail_env: &str,
    ) {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        let live = root.join("live");
        let pass_dir = root.join("pass");
        let seed_dir = root.join("seed");
        let repo_dir = root.join("repo");
        for d in [&live, &pass_dir, &seed_dir, &repo_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(live.join("seed.bin"), b"seeddata").unwrap();
        std::fs::write(seed_dir.join(restore_seed::SEED_LIST_FILE), b"seed.bin\0").unwrap();
        let state = root.join("btrfs-state");
        std::fs::write(&state, format!("root {}\n", root.display())).unwrap();

        let uid = rustix::process::geteuid().as_raw();
        let gid = rustix::process::getegid().as_raw();
        let wrap_ok = root.join("wrap-ok");
        let ok_payload = RestorePayload {
            password: "pw".into(),
            repo_arg: "/repo".into(),
            use_bridge: false,
            no_lock: true,
            snap_id: "snap1".into(),
            wrap_dir: wrap_ok.clone(),
            app_name: "plex".into(),
            from_uid: uid,
            from_gid: gid,
            to_uid: uid,
            to_gid: gid,
            nocow_dirs: Vec::new(),
            exclude_btrfs_xattrs: false,
            seed: Some(SeedConfig {
                live_dir: live.clone(),
                check_delta_space: true,
            }),
        };
        let out_ok = spawn_restore_helper_probe(
            fake_restic,
            &pass_dir,
            &seed_dir,
            &repo_dir,
            &state,
            Some("104857600"),
            false,
            ok_env,
            &ok_payload,
        );
        let ok_stdout = String::from_utf8_lossy(&out_ok.stdout);
        assert!(
            out_ok.status.success()
                && ok_stdout.contains(r#"{"holo_event":"phase","phase":"seed"}"#)
                && ok_stdout.contains("\"space_ok\""),
            "stdout:\n{ok_stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out_ok.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(wrap_ok.join("apps/plex/data.bin")).unwrap(),
            "restored"
        );
        let seeded_path = wrap_ok.join("apps/plex/seed.bin");
        assert_eq!(
            std::fs::metadata(&seeded_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o200
        );
        std::fs::set_permissions(&seeded_path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(std::fs::read(&seeded_path).unwrap(), b"seeddata");

        verify_restore_shortfall_and_fail_probes(
            fake_restic,
            &root,
            &pass_dir,
            &seed_dir,
            &repo_dir,
            &state,
            shortfall_env,
            fail_env,
            ok_payload,
        );
    }

    #[cfg(debug_assertions)]
    #[allow(clippy::too_many_arguments)]
    fn verify_restore_shortfall_and_fail_probes(
        fake_restic: &Path,
        root: &Path,
        pass_dir: &Path,
        seed_dir: &Path,
        repo_dir: &Path,
        state: &Path,
        shortfall_env: &str,
        fail_env: &str,
        base_payload: RestorePayload,
    ) {
        let short_payload = RestorePayload {
            wrap_dir: root.join("wrap-short"),
            ..base_payload
        };
        let out_short = spawn_restore_helper_probe(
            fake_restic,
            pass_dir,
            seed_dir,
            repo_dir,
            state,
            Some("100"),
            false,
            shortfall_env,
            &short_payload,
        );
        let short_stdout = String::from_utf8_lossy(&out_short.stdout);
        assert!(
            out_short.status.success() && short_stdout.contains("\"space_shortfall\""),
            "stdout:\n{short_stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out_short.stderr)
        );

        let fail_payload = RestorePayload {
            wrap_dir: root.join("wrap-fail"),
            seed: None,
            ..short_payload
        };
        let out_fail = spawn_restore_helper_probe(
            fake_restic,
            pass_dir,
            seed_dir,
            repo_dir,
            state,
            None,
            true,
            fail_env,
            &fail_payload,
        );
        assert!(
            out_fail.status.success(),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out_fail.stdout),
            String::from_utf8_lossy(&out_fail.stderr)
        );
    }

    #[cfg(debug_assertions)]
    #[allow(clippy::too_many_arguments)]
    fn spawn_restore_helper_probe(
        fake_restic: &Path,
        pass_dir: &Path,
        seed_dir: &Path,
        repo_dir: &Path,
        btrfs_state: &Path,
        free_space: Option<&str>,
        fail_restore: bool,
        probe_env: &str,
        payload: &RestorePayload,
    ) -> std::process::Output {
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(&exe);
        cmd.args([
            "--exact",
            "restic_helper::tests::run_backup_and_run_restore_execute_end_to_end_with_fake_container",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("HOLO_TEST_FAKE_CONTAINER", "1")
        .env("HOLO_TEST_BTRFS_NOCOW", btrfs_state)
        .env("HOLO_TEST_MOUNT_RESTIC", fake_restic)
        .env("HOLO_TEST_MOUNT_PASS_DIR", pass_dir)
        .env("HOLO_TEST_MOUNT_SEED_DIR", seed_dir)
        .env("HOLO_TEST_MOUNT_REPO", repo_dir)
        .env("HOLO_TEST_CHMOD_SEEDED_FILE", "seed.bin")
        .env(probe_env, crate::test_support::probe_token())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        if let Some(bytes) = free_space {
            cmd.env("HOLO_TEST_FREE_SPACE", bytes);
        }
        if fail_restore {
            cmd.env("HOLO_TEST_FAIL_RESTORE", "1");
        }
        let mut child = cmd.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(payload).unwrap())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    #[cfg(debug_assertions)]
    #[test]
    fn test_hooks_pause_and_fifo_race_injection_work() {
        const PROBE_ENV: &str = "HOLO_TEST_RH_HOOKS_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_hooks_and_privilege_probe();
            return;
        }
        let dir = crate::test_support::clean_tempdir();
        let ready_path = dir.path().join("pause-ready");
        let exe = std::env::current_exe().unwrap();
        let out = Command::new(&exe)
            .args([
                "--exact",
                "restic_helper::tests::test_hooks_pause_and_fifo_race_injection_work",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("HOLO_TEST_RACE_FILE", "fifo:sub/p")
            .env("HOLO_TEST_RESTORE_PAUSE", "seed")
            .env("HOLO_TEST_RESTORE_PAUSE_READY", &ready_path)
            .env("HOLO_TEST_CHMOD_SEEDED_FILE", "missing.bin")
            .env(PROBE_ENV, crate::test_support::probe_token())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && stdout.contains("1 passed"),
            "stdout:\n{stdout}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[cfg(debug_assertions)]
    fn run_hooks_and_privilege_probe() {
        let dir = crate::test_support::clean_tempdir();
        let root = dir.path().canonicalize().unwrap();
        inject_test_race_entry(&root).unwrap();
        {
            use std::os::unix::fs::FileTypeExt as _;
            assert!(
                std::fs::symlink_metadata(root.join("sub/p"))
                    .unwrap()
                    .file_type()
                    .is_fifo()
            );
        }

        let ready_path = PathBuf::from(std::env::var_os("HOLO_TEST_RESTORE_PAUSE_READY").unwrap());
        // Non-matching phase returns immediately without creating the ready file.
        let other_flag = Arc::new(AtomicBool::new(false));
        let other_done = Arc::new(AtomicBool::new(false));
        let guard_flag = Arc::clone(&other_flag);
        let guard_done = Arc::clone(&other_done);
        let guard = std::thread::spawn(move || {
            for _ in 0..200 {
                if guard_done.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            guard_flag.store(true, Ordering::Release);
        });
        test_pause_if_requested("other", &other_flag).unwrap();
        other_done.store(true, Ordering::Release);
        guard.join().unwrap();
        assert!(!ready_path.exists());
        assert!(!other_flag.load(Ordering::Acquire));

        // Matching phase writes the ready file and waits until interrupted becomes true.
        // Always release `seed_flag` on timeout so a missing ready write fails cleanly instead of hanging.
        let seed_flag = Arc::new(AtomicBool::new(false));
        let saw_ready = Arc::new(AtomicBool::new(false));
        let watcher_flag = Arc::clone(&seed_flag);
        let watcher_saw = Arc::clone(&saw_ready);
        let watcher_ready = ready_path.clone();
        let watcher = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !watcher_ready.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if watcher_ready.exists() {
                watcher_saw.store(true, Ordering::Release);
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            watcher_flag.store(true, Ordering::Release);
        });
        test_pause_if_requested("seed", &seed_flag).unwrap();
        let flag_on_return = seed_flag.load(Ordering::Acquire);
        watcher.join().unwrap();
        assert!(
            saw_ready.load(Ordering::Acquire),
            "pause hook never wrote ready file"
        );
        assert!(flag_on_return, "pause hook returned before flag was set");
        assert_eq!(std::fs::read_to_string(&ready_path).unwrap(), "seed");

        assert!(test_chmod_seeded_file(&root, "plex").is_err());
        assert_non_root_privilege_drop_fails();
    }

    #[cfg(debug_assertions)]
    fn assert_non_root_privilege_drop_fails() {
        if rustix::process::geteuid().as_raw() != 0 {
            let uid = rustix::process::geteuid().as_raw();
            let gid = rustix::process::getegid().as_raw();
            let err = drop_to_host_user(uid, gid).unwrap_err();
            assert!(
                err.to_string().contains("clear supplementary groups"),
                "{err:#}"
            );
        }
    }
}

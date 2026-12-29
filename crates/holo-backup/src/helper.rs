use std::ffi::OsString;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::Config;
use holo_log::{Progress, Total};
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};
use tracing::{debug, warn};

use crate::apps::App;
use crate::extract::Remap;
use crate::nocow::{CopyStats, ScanReport, SwapResult};
use crate::proc;
use crate::restic::{
    self, BackupResult, EXIT_INCOMPLETE_BACKUP, Restic, RestoreSpaceCheck, RestoreSummary,
};
use crate::restic_helper::{
    BackupPayload, CONTAINER_BRIDGE_DIR, CONTAINER_CACHE, CONTAINER_HOLO, CONTAINER_REPO,
    CONTAINER_RESTIC, CONTAINER_SEED_DIR, CONTAINER_TMP, EXIT_SPACE_SHORTFALL, RestorePayload,
    SeedConfig, WALK_WARNINGS_PREFIX,
};
use crate::restore::Paths;
use crate::signals::{Interrupt, Ticket};

const IMAGE: &str = "holo-helper:empty";
pub(crate) const RESULT_PREFIX: &str = "holo-helper-result ";
pub(crate) const PRE_EXCHANGE_PREFIX: &str = "holo-helper-pre-exchange ";

pub(crate) struct Helper<'a> {
    config: &'a Config,
    extra_mask: Option<&'a Config>,
    exe: PathBuf,
    interrupt: &'a Interrupt,
    next_id: AtomicUsize,
}

/// Options for backing up one app through `__helper restic-backup`.
pub(crate) struct ResticBackupRequest<'a> {
    pub app: &'a App,
    pub source: &'a Path,
    pub snapshot_mode: bool,
    pub host: &'a str,
    pub tags: Vec<String>,
    pub parent: Option<String>,
    pub local_repo: Option<&'a Path>,
    pub bridge_dir: Option<&'a Path>,
    pub temp_dir: &'a Path,
    pub restic: &'a Restic,
}

/// Output of one `__helper restic-backup` container run.
pub(crate) struct ResticBackupOutput {
    pub result: BackupResult,
    pub walk_warnings: u64,
}

/// Options for restoring one app through `__helper restic-restore`.
pub(crate) struct ResticRestoreRequest<'a> {
    pub data_dir: &'a Path,
    pub app_name: &'a str,
    pub snap_id: &'a str,
    pub wrap_dir: &'a Path,
    pub live_dir: Option<&'a Path>,
    pub remap: Remap,
    pub nocow_dirs: &'a [PathBuf],
    pub exclude_btrfs_xattrs: bool,
    pub seed_list_dir: Option<&'a Path>,
    pub check_delta_space: bool,
    pub local_repo: Option<&'a Path>,
    pub bridge_dir: Option<&'a Path>,
    pub restic: &'a Restic,
}

/// Outcome of one `__helper restic-restore` container run.
pub(crate) enum ResticRestoreOutcome {
    Restored(RestoreSummary),
    SpaceShortfall(RestoreSpaceCheck),
}

impl<'a> Helper<'a> {
    pub(crate) fn prepare(config: &'a Config, interrupt: &'a Interrupt) -> Result<Self> {
        let exe = std::env::current_exe()?
            .canonicalize()
            .context("find the holo executable")?;
        let helper = Self {
            config,
            extra_mask: None,
            exe,
            interrupt,
            next_id: AtomicUsize::new(0),
        };
        helper.ensure_image()?;
        Ok(helper)
    }

    /// Also masks stored values from a second config snapshot (such as the
    /// newly restored configuration during `holo restore`).
    pub(crate) const fn with_extra_mask(mut self, extra_mask: Option<&'a Config>) -> Self {
        self.extra_mask = extra_mask;
        self
    }

    fn mask(&self, text: &str) -> String {
        restic::sanitize(self.config, self.extra_mask, "", text)
    }

    fn next_name(&self) -> String {
        // Docker can remove a previous --rm container after its client exits.
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("holo-helper-{}-{id}", std::process::id())
    }

    fn ensure_image(&self) -> Result<()> {
        if proc::docker(self.config)
            .args(["image", "inspect", IMAGE])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("inspect the backup helper image")?
            .success()
        {
            return Ok(());
        }
        let mut child = proc::docker(self.config)
            .args(["import", "--change", "LABEL holo.managed=true", "-", IMAGE])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("start docker import for the backup helper")?;
        let written = child
            .stdin
            .take()
            .context("docker import stdin is missing")?
            .write_all(&[0; 10_240]);
        let output = child.wait_with_output()?;
        require_success(&output, "make the backup helper image")?;
        written.context("send the empty tar to docker import")?;
        Ok(())
    }

    /// Exclusions can contain stored values from Compose labels. Mask
    /// the log line while passing the original arguments to the helper.
    fn spawn<'s>(&'s self, name: &'s str, command: &mut Command) -> Result<(Child, Ticket<'s>)> {
        debug!("run {}", self.mask(&shown(command)));
        self.interrupt.spawn(name, command)
    }

    fn spawn_restic_helper<'s>(
        &'s self,
        name: &'s str,
        command: &mut Command,
    ) -> Result<(Child, Ticket<'s>)> {
        debug!("run {}", self.mask(&shown(command)));
        self.interrupt.spawn_restic_helper(name, command)
    }

    fn command(
        &self,
        source: &Path,
        name: &str,
        caps: &[&str],
        read_only: bool,
    ) -> Result<Command> {
        let mut command = proc::docker(self.config);
        command
            .args([
                "run",
                "--rm",
                "-i",
                "--pull",
                "never",
                "--log-driver",
                "none",
                "--network",
                "none",
                "--read-only",
                "--user",
                "0:0",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges",
                "--label",
                "holo.managed=true",
                "--label",
                "holo.helper=1",
                "--name",
            ])
            .arg(name);
        for cap in caps {
            command.args(["--cap-add", cap]);
        }
        command
            .arg("--mount")
            .arg(mount(source, read_only)?)
            .arg("--mount")
            .arg(mount(&self.exe, true)?)
            .arg("--entrypoint")
            .arg(&self.exe)
            .args([IMAGE, "__helper"]);
        Ok(command)
    }

    pub(crate) fn nocow_scan(
        &self,
        data: &Path,
        bind_source: &Path,
        target: &Path,
    ) -> Result<ScanReport> {
        let name = self.next_name();
        let mut command = self.command(data, &name, &["DAC_READ_SEARCH"], true)?;
        command
            .arg("nocow-scan")
            .arg(bind_source)
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let (child, ticket) = self.spawn(&name, &mut command)?;
        let output = ticket.wait_with_output(child)?;
        self.interrupt.check()?;
        parse_helper_json(&output, "scan btrfs nodatacow target")
    }

    pub(crate) fn nocow_copy(
        &self,
        data: &Path,
        bind_source: &Path,
        live: &Path,
        stage: &Path,
        total_bytes: u64,
    ) -> std::result::Result<CopyStats, NocowCopyError> {
        let name = self.next_name();
        let mut command = self
            .command(
                data,
                &name,
                &["CHOWN", "DAC_OVERRIDE", "FOWNER", "FSETID", "SETFCAP"],
                false,
            )
            .map_err(|error| NocowCopyError {
                error,
                may_clean_stage: false,
            })?;
        command
            .arg("nocow-copy")
            .arg(bind_source)
            .arg(live)
            .arg(stage)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (mut child, ticket) =
            self.spawn(&name, &mut command)
                .map_err(|error| NocowCopyError {
                    error,
                    may_clean_stage: false,
                })?;
        let stdout = child
            .stdout
            .take()
            .context("the backup helper stdout is missing")
            .map_err(|error| NocowCopyError {
                error,
                may_clean_stage: true,
            })?;
        let raw_label = live.file_name().map_or_else(
            || "nodatacow".to_owned(),
            |n| n.to_string_lossy().into_owned(),
        );
        let label = self.mask(&raw_label);
        let progress = Progress::start(&label, Total::Exact(total_bytes));
        let output = std::thread::scope(|scope| {
            let reader = scope.spawn(|| read_progress(stdout, |bytes| progress.set(bytes)));
            let output = ticket.wait_with_output(child);
            let _ = reader.join();
            output
        })
        .map_err(|error| NocowCopyError {
            error,
            may_clean_stage: true,
        })?;
        drop(progress);
        if let Err(error) = self.interrupt.check() {
            return Err(NocowCopyError {
                error,
                may_clean_stage: true,
            });
        }
        parse_helper_json(&output, "copy btrfs nodatacow target").map_err(|error| {
            let preexisting = helper_message(&output.stderr).contains("already exists");
            NocowCopyError {
                error,
                may_clean_stage: !preexisting,
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn nocow_swap(
        &self,
        data: &Path,
        bind_source: &Path,
        live: &Path,
        stage: &Path,
        old_slot: &Path,
        time: &str,
        fingerprint: &str,
    ) -> std::result::Result<SwapResult, NocowSwapError> {
        let name = self.next_name();
        let mut command = self
            .command(data, &name, &["DAC_OVERRIDE", "FOWNER"], false)
            .map_err(|error| NocowSwapError {
                error,
                may_clean_stage: true,
            })?;
        command
            .arg("nocow-swap")
            .arg(bind_source)
            .arg(live)
            .arg(stage)
            .arg(old_slot)
            .arg(time)
            .arg(fingerprint)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let (child, ticket) = self
            .spawn(&name, &mut command)
            .map_err(|error| NocowSwapError {
                error,
                may_clean_stage: true,
            })?;
        let output = ticket
            .wait_with_output(child)
            .map_err(|error| NocowSwapError {
                error,
                may_clean_stage: false,
            })?;
        if output.status.success() {
            return parse_helper_json(&output, "swap btrfs nodatacow target").map_err(|error| {
                NocowSwapError {
                    error,
                    may_clean_stage: false,
                }
            });
        }
        if let Err(error) = self.interrupt.check() {
            return Err(NocowSwapError {
                error,
                may_clean_stage: false,
            });
        }
        let confirmed_pre_exchange = helper_confirmed_pre_exchange(&output.stderr);
        parse_helper_json(&output, "swap btrfs nodatacow target").map_err(|error| NocowSwapError {
            error,
            may_clean_stage: confirmed_pre_exchange,
        })
    }

    pub(crate) fn exchange(&self, data: &Path, paths: &Paths) -> Result<()> {
        let name = self.next_name();
        let mut command = self.command(data, &name, &["DAC_OVERRIDE", "FOWNER"], false)?;
        command
            .arg("exchange")
            .args([&paths.stage, &paths.live, &paths.old])
            .stdin(Stdio::null());
        self.run_restore_helper(&name, &mut command, "exchange app folders")
    }

    pub(crate) fn remove(&self, data: &Path, path: &Path) -> Result<()> {
        let name = self.next_name();
        let mut command = self.command(data, &name, &["DAC_OVERRIDE", "FOWNER"], false)?;
        command.arg("remove").arg(path).stdin(Stdio::null());
        self.run_restore_helper(&name, &mut command, "remove the old app folder")
    }

    /// Removes an empty post-exchange restore wrapper via non-recursive `rmdir`.
    pub(crate) fn remove_empty_wrapper(&self, data: &Path, wrap_dir: &Path) -> Result<()> {
        let name = self.next_name();
        let mut command = self.command(data, &name, &["DAC_OVERRIDE", "FOWNER"], false)?;
        command
            .arg("remove-empty")
            .arg(wrap_dir)
            .stdin(Stdio::null());
        self.run_restore_helper(&name, &mut command, "remove empty restore wrapper")
    }

    /// Runs `restic backup` inside a `--network none` helper container with
    /// dropped host UID/GID and ambient `CAP_DAC_READ_SEARCH`.
    pub(crate) fn restic_backup(
        &self,
        req: &ResticBackupRequest<'_>,
    ) -> Result<ResticBackupOutput> {
        let name = self.next_name();
        let app_root = format!("/apps/{}", req.app.name);
        let cache_guard = req.restic.acquire_cache_guard();
        let no_cache = cache_guard.uses_no_cache();
        let mut command = self.restic_backup_command(&name, &app_root, req, no_cache)?;
        let payload = BackupPayload {
            password: req.restic.password().to_owned(),
            excludes: req
                .app
                .rules
                .exclude
                .iter()
                .map(|r| r.pattern.clone())
                .collect(),
            host_uid: rustix::process::geteuid().as_raw(),
            host_gid: rustix::process::getegid().as_raw(),
            app_root: app_root.clone(),
            snapshot_mode: req.snapshot_mode,
            repo_arg: if req.bridge_dir.is_some() {
                "rclone:bridge".to_owned()
            } else {
                CONTAINER_REPO.to_owned()
            },
            use_bridge: req.bridge_dir.is_some(),
            host: req.host.to_owned(),
            tags: req.tags.clone(),
            parent: req.parent.clone(),
            no_cache,
        };
        let (mut child, ticket) = self.spawn_restic_helper(&name, &mut command)?;
        let stdin = child.stdin.take().context("backup helper stdin missing")?;
        let stdout = child
            .stdout
            .take()
            .context("backup helper stdout missing")?;
        let progress = Progress::start(&req.app.name, Total::Unknown);
        let (output, sent, mut parsed) = std::thread::scope(|scope| {
            let writer = scope.spawn(move || send_json_stdin(stdin, &payload));
            let reader = scope.spawn(|| restic::stream_backup_json(stdout, Some(&progress)));
            let output = ticket.wait_with_output(child);
            let sent = writer
                .join()
                .map_err(|_| anyhow::anyhow!("backup payload writer failed"))?;
            let parsed = reader
                .join()
                .map_err(|_| anyhow::anyhow!("backup progress reader failed"))?;
            Ok::<_, anyhow::Error>((output?, sent, parsed))
        })?;
        drop(progress);
        drop(cache_guard);
        self.interrupt.check()?;
        let code = output.status.code().unwrap_or(1);
        let stderr_info = parse_backup_helper_stderr(
            self.config,
            self.extra_mask,
            req.restic.password(),
            &output.stderr,
            &app_root,
            &req.app.source,
        );
        parsed.errors.extend(stderr_info.json_errors);
        if code != 0 && code != EXIT_INCOMPLETE_BACKUP {
            let err = check_restic_helper_failure(
                &output,
                &stderr_info.diagnostics,
                self.config,
                self.extra_mask,
                req.restic.password(),
                &app_root,
                &req.app.source,
            );
            return Err(err);
        }
        sent?;
        parsed.exit_code = code;
        Ok(ResticBackupOutput {
            result: parsed,
            walk_warnings: stderr_info.walk_warnings,
        })
    }

    fn restic_backup_command(
        &self,
        name: &str,
        app_root: &str,
        req: &ResticBackupRequest<'_>,
        no_cache: bool,
    ) -> Result<Command> {
        let mut cmd = proc::docker(self.config);
        cmd.args([
            "run",
            "--rm",
            "-i",
            "--pull",
            "never",
            "--log-driver",
            "none",
            "--network",
            "none",
            "--read-only",
            "--user",
            "0:0",
            "--cap-drop",
            "ALL",
            "--cap-add",
            "DAC_READ_SEARCH",
            "--cap-add",
            "SETUID",
            "--cap-add",
            "SETGID",
            "--security-opt",
            "no-new-privileges",
            "--tmpfs",
            "/tmp:rw,nosuid,nodev,noexec,size=16m,mode=1777",
            "--label",
            "holo.managed=true",
            "--label",
            "holo.helper=1",
            "--name",
            name,
        ])
        .arg("--mount")
        .arg(mount_mapped(req.source, Path::new(app_root), true)?)
        .arg("--mount")
        .arg(mount_mapped(&self.exe, Path::new(CONTAINER_HOLO), true)?)
        .arg("--mount")
        .arg(mount_mapped(
            req.restic.bin(),
            Path::new(CONTAINER_RESTIC),
            true,
        )?)
        .arg("--mount")
        .arg(mount_mapped(req.temp_dir, Path::new(CONTAINER_TMP), false)?);
        if !no_cache {
            cmd.arg("--mount").arg(mount_mapped(
                req.restic.cache_dir(),
                Path::new(CONTAINER_CACHE),
                false,
            )?);
        }
        if let Some(repo) = req.local_repo {
            cmd.arg("--mount")
                .arg(mount_mapped(repo, Path::new(CONTAINER_REPO), false)?);
        }
        if let Some(bridge_dir) = req.bridge_dir {
            cmd.arg("--mount").arg(mount_mapped(
                bridge_dir,
                Path::new(CONTAINER_BRIDGE_DIR),
                false,
            )?);
        }
        cmd.args([
            "--entrypoint",
            CONTAINER_HOLO,
            IMAGE,
            "__helper",
            "restic-backup",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        Ok(cmd)
    }

    /// Runs `restic restore` inside a `--network none` helper container,
    /// optionally seeding unchanged files via btrfs reflinks and checking
    /// deferred low-space budgets, restoring into `<wrap_dir>`, and remapping
    /// owners/capabilities.
    pub(crate) fn restic_restore(
        &self,
        req: &ResticRestoreRequest<'_>,
    ) -> Result<ResticRestoreOutcome> {
        let name = self.next_name();
        let mut command = self.restic_restore_command(&name, req)?;
        let seeded = req.seed_list_dir.is_some();
        let seed = req.live_dir.filter(|_| seeded).map(|live| SeedConfig {
            live_dir: live.to_path_buf(),
            check_delta_space: req.check_delta_space,
        });
        let payload = RestorePayload {
            password: req.restic.password().to_owned(),
            repo_arg: if req.bridge_dir.is_some() {
                "rclone:bridge".to_owned()
            } else {
                CONTAINER_REPO.to_owned()
            },
            use_bridge: req.bridge_dir.is_some(),
            no_lock: req.local_repo.is_some(),
            snap_id: req.snap_id.to_owned(),
            wrap_dir: req.wrap_dir.to_path_buf(),
            app_name: req.app_name.to_owned(),
            from_uid: req.remap.from.uid,
            from_gid: req.remap.from.gid,
            to_uid: req.remap.to.uid,
            to_gid: req.remap.to.gid,
            nocow_dirs: req.nocow_dirs.to_vec(),
            exclude_btrfs_xattrs: req.exclude_btrfs_xattrs,
            seed,
        };
        let (mut child, ticket) = self.spawn_restic_helper(&name, &mut command)?;
        let stdin = child.stdin.take().context("restore helper stdin missing")?;
        let stdout = child
            .stdout
            .take()
            .context("restore helper stdout missing")?;
        let (output, sent, stream) = std::thread::scope(|scope| {
            let writer = scope.spawn(move || send_json_stdin(stdin, &payload));
            let reader = scope.spawn(|| restic::stream_restore_json(stdout, req.app_name, seeded));
            let output = ticket.wait_with_output(child);
            let sent = writer
                .join()
                .map_err(|_| anyhow::anyhow!("restore payload writer failed"))?;
            let stream = reader
                .join()
                .map_err(|_| anyhow::anyhow!("restore progress reader failed"))?;
            Ok::<_, anyhow::Error>((output?, sent, stream))
        })?;
        self.interrupt.check()?;
        sent?;
        if output.status.code() == Some(i32::from(EXIT_SPACE_SHORTFALL))
            && let Some(shortfall) = stream.space_shortfall
        {
            return Ok(ResticRestoreOutcome::SpaceShortfall(shortfall));
        }
        if !output.status.success() {
            let msg = restic::sanitize(
                self.config,
                self.extra_mask,
                req.restic.password(),
                &restic_helper_error_text(&output.stderr),
            );
            bail!(
                "restore app {} failed ({}): {msg}",
                req.app_name,
                output.status
            );
        }
        Ok(ResticRestoreOutcome::Restored(
            stream.summary.unwrap_or_default(),
        ))
    }

    fn restic_restore_command(
        &self,
        name: &str,
        req: &ResticRestoreRequest<'_>,
    ) -> Result<Command> {
        let mut cmd = proc::docker(self.config);
        cmd.args([
            "run",
            "--rm",
            "-i",
            "--pull",
            "never",
            "--log-driver",
            "none",
            "--network",
            "none",
            "--read-only",
            "--user",
            "0:0",
            "--cap-drop",
            "ALL",
            "--cap-add",
            "CHOWN",
            "--cap-add",
            "DAC_OVERRIDE",
            "--cap-add",
            "FOWNER",
            "--cap-add",
            "FSETID",
            "--cap-add",
            "SETFCAP",
            "--security-opt",
            "no-new-privileges",
            "--tmpfs",
            "/tmp:rw,nosuid,nodev,noexec,size=16m,mode=1777",
            "--label",
            "holo.managed=true",
            "--label",
            "holo.helper=1",
            "--name",
            name,
        ])
        .arg("--mount")
        .arg(mount(req.data_dir, false)?)
        .arg("--mount")
        .arg(mount_mapped(&self.exe, Path::new(CONTAINER_HOLO), true)?)
        .arg("--mount")
        .arg(mount_mapped(
            req.restic.bin(),
            Path::new(CONTAINER_RESTIC),
            true,
        )?);
        if let Some(seed_dir) = req.seed_list_dir {
            cmd.arg("--mount")
                .arg(mount_mapped(seed_dir, Path::new(CONTAINER_SEED_DIR), true)?);
        }
        if let Some(repo) = req.local_repo {
            cmd.arg("--mount")
                .arg(mount_mapped(repo, Path::new(CONTAINER_REPO), true)?);
        }
        if let Some(bridge_dir) = req.bridge_dir {
            cmd.arg("--mount").arg(mount_mapped(
                bridge_dir,
                Path::new(CONTAINER_BRIDGE_DIR),
                false,
            )?);
        }
        cmd.args([
            "--entrypoint",
            CONTAINER_HOLO,
            IMAGE,
            "__helper",
            "restic-restore",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        Ok(cmd)
    }

    /// Removes a staging directory during error or interrupt cleanup,
    /// bypassing `self.interrupt.cancelled()` so root-owned `.restore-*`
    /// folders are cleaned up even after Ctrl-C or SIGTERM.
    pub(crate) fn remove_cleanup(&self, data: &Path, path: &Path) -> Result<()> {
        let name = self.next_name();
        let mut command = self.command(data, &name, &["DAC_OVERRIDE", "FOWNER"], false)?;
        command
            .arg("remove")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        debug!("run {}", self.mask(&shown(&command)));
        let output = command
            .output()
            .context("run the backup helper to clean up staging")?;
        require_success(&output, "remove the staged app folder")
    }

    fn run_restore_helper(&self, name: &str, command: &mut Command, operation: &str) -> Result<()> {
        command.stdout(Stdio::null()).stderr(Stdio::piped());
        let (child, ticket) = self.spawn(name, command)?;
        let output = ticket.wait_with_output(child)?;
        self.interrupt.check()?;
        require_success(&output, operation)
    }
}

pub(crate) struct NocowCopyError {
    pub(crate) error: anyhow::Error,
    pub(crate) may_clean_stage: bool,
}

pub(crate) struct NocowSwapError {
    pub(crate) error: anyhow::Error,
    pub(crate) may_clean_stage: bool,
}

fn mount(path: &Path, readonly: bool) -> Result<OsString> {
    mount_mapped(path, path, readonly)
}

fn mount_mapped(source: &Path, target: &Path, readonly: bool) -> Result<OsString> {
    let escape = |path: &Path| -> Result<OsString> {
        let bytes = path.as_os_str().as_bytes();
        ensure!(!bytes.contains(&b':'), "cannot bind a path containing ':'");
        let mut escaped = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            escaped.push(byte);
            if byte == b'"' {
                escaped.push(byte);
            }
        }
        Ok(OsString::from_vec(escaped))
    };
    let mut mount = OsString::from("type=bind,\"source=");
    mount.push(escape(source)?);
    mount.push("\",\"target=");
    mount.push(escape(target)?);
    mount.push("\"");
    if readonly {
        mount.push(",readonly");
    }
    Ok(mount)
}

fn send_json_stdin<T: serde::Serialize>(mut stdin: impl io::Write, payload: &T) -> Result<()> {
    let encoded = serde_json::to_vec(payload).context("encode helper payload")?;
    match stdin.write_all(&encoded) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err).context("write helper payload to stdin"),
    }
}

struct BackupHelperStderr {
    walk_warnings: u64,
    json_errors: Vec<restic::BackupErrorRecord>,
    diagnostics: Vec<String>,
}

fn parse_backup_helper_stderr(
    config: &Config,
    extra_mask: Option<&Config>,
    password: &str,
    stderr: &[u8],
    app_root: &str,
    live_source: &Path,
) -> BackupHelperStderr {
    let mut out = BackupHelperStderr {
        walk_warnings: 0,
        json_errors: Vec::new(),
        diagnostics: Vec::new(),
    };
    let live = live_source.display().to_string();
    for line in String::from_utf8_lossy(stderr).lines() {
        if let Some(count) = line.strip_prefix(WALK_WARNINGS_PREFIX) {
            out.walk_warnings = count.trim().parse().unwrap_or(0);
            continue;
        }
        if let Some(parsed) = restic::parse_json_stderr_line(line) {
            match parsed {
                restic::JsonStderrLine::Error(rec) => {
                    out.diagnostics.push(rec.message.clone());
                    out.json_errors.push(rec);
                }
                restic::JsonStderrLine::ExitError { message } => {
                    if !message.trim().is_empty() {
                        out.diagnostics.push(message);
                    }
                }
                restic::JsonStderrLine::Other => {}
            }
            continue;
        }
        let cleaned = holo_log::strip_icon(line);
        if cleaned.is_empty() {
            continue;
        }
        out.diagnostics.push(cleaned.to_owned());
        let rewritten = cleaned.replace(app_root, &live);
        let masked = restic::sanitize(config, extra_mask, password, &rewritten);
        warn!("{masked}");
    }
    out
}

fn restic_helper_error_text(stderr: &[u8]) -> String {
    let mut lines = Vec::new();
    for line in String::from_utf8_lossy(stderr).lines() {
        if line.starts_with(WALK_WARNINGS_PREFIX) {
            continue;
        }
        match restic::parse_json_stderr_line(line) {
            Some(restic::JsonStderrLine::ExitError { message }) if !message.trim().is_empty() => {
                lines.push(message);
            }
            Some(restic::JsonStderrLine::Error(rec)) => lines.push(rec.message),
            Some(restic::JsonStderrLine::Other | restic::JsonStderrLine::ExitError { .. }) => {}
            None => {
                let cleaned = holo_log::strip_icon(line).trim();
                if !cleaned.is_empty() {
                    lines.push(cleaned.to_owned());
                }
            }
        }
    }
    lines.join("\n")
}

fn check_restic_helper_failure(
    output: &Output,
    diagnostics: &[String],
    config: &Config,
    extra_mask: Option<&Config>,
    password: &str,
    app_root: &str,
    live_source: &Path,
) -> anyhow::Error {
    let raw = if diagnostics.is_empty() {
        restic_helper_error_text(&output.stderr)
    } else {
        diagnostics.join("\n")
    };
    let rewritten = raw.replace(app_root, &live_source.display().to_string());
    let masked = restic::sanitize(config, extra_mask, password, &rewritten);
    if output.status.code() == Some(255)
        && masked.contains("exec ")
        && masked.contains("no such file or directory")
    {
        return anyhow::anyhow!(
            "the backup helper could not run holo or restic; use the static release binaries"
        );
    }
    anyhow::anyhow!("the backup helper failed ({}): {masked}", output.status)
}

pub(crate) fn hash_copy(
    input: impl io::Read,
    output: impl io::Write,
    mut copied: impl FnMut(u64),
) -> Result<(String, u64)> {
    let mut sha = Sha256::new();
    let bytes = copy_blocks(input, output, |block, bytes| {
        sha.update(block);
        copied(bytes);
    })?;
    Ok((hex(&sha.finalize()), bytes))
}

pub(crate) fn copy_blocks(
    mut input: impl io::Read,
    mut output: impl io::Write,
    mut copied: impl FnMut(&[u8], u64),
) -> io::Result<u64> {
    let mut buffer = vec![0; 128 * 1024];
    let mut bytes = 0;
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            return Ok(bytes);
        }
        let block = &buffer[..read];
        output.write_all(block)?;
        bytes += read as u64;
        copied(block, bytes);
    }
}

fn parse_helper_json<T: DeserializeOwned>(output: &Output, operation: &str) -> Result<T> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    require_success(output, operation)?;
    let mut lines = stderr.lines();
    let result = lines
        .next_back()
        .and_then(|line| line.strip_prefix(RESULT_PREFIX))
        .context("the backup helper did not report a result")?;
    for line in lines {
        warn!("{}", holo_log::strip_icon(line));
    }
    serde_json::from_str(result).context("invalid backup helper result")
}

fn read_progress(stdout: impl io::Read, mut on_bytes: impl FnMut(u64)) {
    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(std::result::Result::ok) {
        if let Ok(bytes) = line.trim().parse::<u64>() {
            on_bytes(bytes);
        }
    }
}

/// The helper's stderr without the icons that holo adds to each line.
fn helper_message(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .trim()
        .lines()
        .map(holo_log::strip_icon)
        .collect::<Vec<_>>()
        .join("\n")
}

fn require_success(output: &Output, operation: &str) -> Result<()> {
    let stderr = helper_message(&output.stderr);
    if output.status.code() == Some(255)
        && stderr.contains("exec ")
        && stderr.contains("no such file or directory")
    {
        bail!("the backup helper could not run holo; use the static release binary");
    }
    ensure!(
        output.status.success(),
        "{operation} failed ({}): {}",
        output.status,
        stderr
    );
    Ok(())
}

fn helper_confirmed_pre_exchange(stderr: &[u8]) -> bool {
    String::from_utf8_lossy(stderr)
        .lines()
        .any(|line| line.starts_with(PRE_EXCHANGE_PREFIX))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

pub(crate) fn sweep(config: &Config) -> Result<()> {
    let ids = proc::docker_output(config, ["ps", "-q", "--filter", "label=holo.helper=1"])?;
    for id in ids.split_whitespace() {
        ensure!(
            id.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid stale helper ID"
        );
        holo_log::note!("removing stale backup helper {id}");
        proc::docker_output(config, ["kill", id])?;
    }
    Ok(())
}

/// `command` as one line: the program and each argument, separated by spaces.
fn shown(command: &Command) -> String {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_mounts_quote_paths_and_reject_colons() {
        let path = Path::new("/data/app files");
        assert_eq!(
            mount(path, true).unwrap(),
            r#"type=bind,"source=/data/app files","target=/data/app files",readonly"#
        );
        assert_eq!(
            mount(path, false).unwrap(),
            r#"type=bind,"source=/data/app files","target=/data/app files""#
        );
        assert_eq!(
            mount(Path::new("/data/a,b"), true).unwrap(),
            r#"type=bind,"source=/data/a,b","target=/data/a,b",readonly"#
        );
        assert_eq!(
            mount(Path::new("/data/a\"b"), false).unwrap(),
            r#"type=bind,"source=/data/a""b","target=/data/a""b""#
        );
        assert_eq!(
            mount(Path::new("/data/bad:name"), false)
                .unwrap_err()
                .to_string(),
            "cannot bind a path containing ':'"
        );
    }

    #[test]
    fn the_helper_message_has_no_icons() {
        assert_eq!(
            helper_message("✗ first\n! second\nplain\n".as_bytes()),
            "first\nsecond\nplain"
        );
    }

    #[test]
    fn hash_copy_copy_blocks_shown_and_pre_exchange_helpers_work() {
        let payload = vec![0x5au8; 200 * 1024];
        let mut out = Vec::new();
        let mut ticks = Vec::new();
        let (digest, bytes) = hash_copy(payload.as_slice(), &mut out, |n| ticks.push(n)).unwrap();
        assert_eq!(bytes, 200 * 1024);
        assert_eq!(out, payload);
        assert_eq!(ticks, [128 * 1024, 200 * 1024]);
        let expected_digest = hex(&Sha256::digest(&payload));
        assert_eq!(digest, expected_digest);

        let mut cmd = Command::new("docker");
        cmd.args(["ps", "-q"]);
        assert_eq!(shown(&cmd), "docker ps -q");

        assert!(helper_confirmed_pre_exchange(
            format!("warn\n{PRE_EXCHANGE_PREFIX}before swap\n").as_bytes()
        ));
        assert!(!helper_confirmed_pre_exchange(b"plain error\n"));

        let mut seen = Vec::new();
        read_progress(b"not-a-num\n 42 \n100\n".as_slice(), |bytes| {
            seen.push(bytes);
        });
        assert_eq!(seen, [42, 100]);
    }

    #[test]
    fn require_success_parse_json_and_stderr_parsers_cover_all_branches() {
        const PROBE_ENV: &str = "HOLO_TEST_HELPER_ERR_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_stderr_parser_probe();
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let out = Command::new(&exe)
            .args([
                "--exact",
                "helper::tests::require_success_parse_json_and_stderr_parsers_cover_all_branches",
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

    fn run_stderr_parser_probe() {
        use std::os::unix::process::ExitStatusExt as _;
        use std::process::ExitStatus;

        let make_out = |code: i32, stderr: &str| Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        };
        require_success(&make_out(0, ""), "op").unwrap();
        assert!(
            require_success(
                &make_out(255, "exec /bin/holo: no such file or directory"),
                "op"
            )
            .unwrap_err()
            .to_string()
            .contains("static release binary")
        );
        assert!(
            !require_success(
                &make_out(1, "exec /bin/holo: no such file or directory"),
                "op"
            )
            .unwrap_err()
            .to_string()
            .contains("static release binary")
        );
        assert!(
            !require_success(&make_out(255, "other failure"), "op")
                .unwrap_err()
                .to_string()
                .contains("static release binary")
        );

        let parsed: serde_json::Value = parse_helper_json(
            &make_out(0, &format!("! note\n{RESULT_PREFIX}{{\"k\":7}}\n")),
            "op",
        )
        .unwrap();
        assert_eq!(parsed["k"], 7);
        assert!(parse_helper_json::<serde_json::Value>(&make_out(0, "no prefix\n"), "op").is_err());

        verify_backup_helper_stderr_parsing(&make_out);
    }

    fn verify_backup_helper_stderr_parsing(make_out: &impl Fn(i32, &str) -> Output) {
        let dir = crate::test_support::clean_tempdir();
        let cfg = Config::load_from(dir.path().join("config.toml"), |_| None).unwrap();
        let stderr = concat!(
            "holo-helper-walk-warnings 3\n",
            "{\"message_type\":\"error\",\"error\":{\"message\":\"read fail\"},\"during\":\"archival\",\"item\":\"/apps/plex/a\"}\n",
            "{\"message_type\":\"exit_error\",\"message\":\"fatal exit\"}\n",
            "{\"message_type\":\"exit_error\",\"message\":\"   \"}\n",
            "{\"message_type\":\"status\"}\n",
            "! /apps/plex/pw-hide\n",
        );
        let parsed = parse_backup_helper_stderr(
            &cfg,
            None,
            "pw-hide",
            stderr.as_bytes(),
            "/apps/plex",
            Path::new("/data/plex"),
        );
        assert_eq!(
            (
                parsed.walk_warnings,
                parsed.json_errors.len(),
                parsed.diagnostics.iter().any(|d| d == "fatal exit"),
                !parsed.diagnostics.iter().any(|d| d.trim().is_empty()),
                restic_helper_error_text(stderr.as_bytes()).as_str(),
            ),
            (
                3,
                1,
                true,
                true,
                "read fail\nfatal exit\n/apps/plex/pw-hide"
            )
        );

        let err_255 = check_restic_helper_failure(
            &make_out(255, "exec /usr/local/bin/restic: no such file or directory"),
            &[],
            &cfg,
            None,
            "pw-hide",
            "/apps/plex",
            Path::new("/data/plex"),
        )
        .to_string();
        assert!(err_255.contains("static release binaries"), "{err_255}");
        for (code, msg) in [
            (1, "exec /usr/local/bin/restic: no such file or directory"),
            (255, "exec /usr/local/bin/restic: permission denied"),
            (255, "no such file or directory"),
        ] {
            let err = check_restic_helper_failure(
                &make_out(code, msg),
                &[],
                &cfg,
                None,
                "pw-hide",
                "/apps/plex",
                Path::new("/data/plex"),
            )
            .to_string();
            assert!(
                !err.contains("static release binaries"),
                "unexpected static binary hint for ({code}, {msg}): {err}"
            );
        }

        let err_diag = check_restic_helper_failure(
            &make_out(1, ""),
            &["/apps/plex/pw-hide boom".into()],
            &cfg,
            None,
            "pw-hide",
            "/apps/plex",
            Path::new("/data/plex"),
        )
        .to_string();
        assert!(err_diag.contains("/data/plex/******** boom"), "{err_diag}");
    }

    struct FailWriter;

    impl io::Write for FailWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("disk full"))
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn send_json_stdin_handles_normal_write_and_broken_pipe() {
        let mut cat = Command::new("/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        send_json_stdin(cat.stdin.take().unwrap(), &serde_json::json!({"ok": 1})).unwrap();
        let out = cat.wait_with_output().unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, br#"{"ok":1}"#);

        // Child exits immediately before reading stdin -> BrokenPipe is tolerated.
        let mut closed = Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = closed.stdin.take().unwrap();
        assert!(closed.wait().unwrap().success());
        let big = "x".repeat(256 * 1024);
        send_json_stdin(stdin, &big).unwrap();
        assert!(send_json_stdin(FailWriter, &serde_json::json!({"ok": 1})).is_err());
    }

    #[test]
    fn helper_operations_and_sweep_work_with_fake_docker() {
        const PROBE_ENV: &str = "HOLO_TEST_HELPER_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_helper_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        crate::test_support::write_exec_script(&bin_root.join("docker"), FAKE_HELPER_DOCKER);
        crate::test_support::write_exec_script(
            &bin_root.join("restic"),
            "#!/bin/sh\nif [ \"$1\" = \"version\" ]; then printf 'restic 0.18.0\\n'; exit 0; fi\nexit 0\n",
        );

        let out = Command::new(&exe)
            .args([
                "--exact",
                "helper::tests::helper_operations_and_sweep_work_with_fake_docker",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("RESTIC_PASSWORD", "helper-pw")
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

    const FAKE_HELPER_DOCKER: &str = r#"#!/bin/sh
if [ "$1" = "image" ] && [ "$2" = "inspect" ]; then
  if [ -f "$HOLO_BACKUP_DIR/has-image" ]; then exit 0; fi
  exit 1
fi
if [ "$1" = "import" ]; then
  /bin/cat > "$HOLO_BACKUP_DIR/import.tar"
  printf '1' > "$HOLO_BACKUP_DIR/has-image"
  exit 0
fi
if [ "$1" = "ps" ]; then
  if [ -f "$HOLO_BACKUP_DIR/stale-bad" ]; then printf 'not-hex!\n'; exit 0; fi
  printf 'abcdef01\n'
  exit 0
fi
if [ "$1" = "kill" ]; then
  printf 'kill:%s\n' "$2" >> "$HOLO_BACKUP_DIR/ops.log"
  exit 0
fi
if [ "$1" = "run" ]; then
  sub=""
  for a in "$@"; do
    case "$a" in
      nocow-scan|nocow-copy|nocow-swap|exchange|remove|remove-empty|restic-backup|restic-restore) sub="$a" ;;
    esac
  done
  printf '%s\n' "$sub" >> "$HOLO_BACKUP_DIR/ops.log"
  case "$sub" in
    nocow-scan)
      printf 'holo-helper-result {"status":"Ok","on_btrfs":true,"dev":1,"boundary":"None","leftover_stages":[],"dirs_missing_nocow":0,"cow_files":0,"cow_bytes":0,"total_files":0,"total_bytes":0,"immutable_or_append":0,"special_files":0,"unreadable":0,"free_bytes":10}\n' >&2
      exit 0
      ;;
    nocow-copy)
      if [ -f "$HOLO_BACKUP_DIR/copy-exists" ]; then printf 'staging folder already exists\n' >&2; exit 1; fi
      printf '10\n20\n'
      printf 'holo-helper-result {"files":1,"unique_bytes":20,"fingerprint":"fp"}\n' >&2
      exit 0
      ;;
    nocow-swap)
      if [ -f "$HOLO_BACKUP_DIR/swap-pre" ]; then printf 'holo-helper-pre-exchange bad\n' >&2; exit 1; fi
      printf 'holo-helper-result {"old_path":"/tmp/old","exdev_fallback":false}\n' >&2
      exit 0
      ;;
    exchange|remove|remove-empty)
      exit 0
      ;;
    restic-backup)
      printf 'holo-helper-walk-warnings 2\n' >&2
      printf '{"message_type":"summary","snapshot_id":"snap9","total_bytes_processed":99}\n'
      if [ -f "$HOLO_BACKUP_DIR/backup-incomplete" ]; then exit 3; fi
      exit 0
      ;;
    restic-restore)
      if [ -f "$HOLO_BACKUP_DIR/restore-shortfall" ]; then
        printf '{"holo_event":"space_shortfall","estimated_bytes":500,"reserve_bytes":100,"free_bytes":200}\n'
        exit 42
      fi
      printf '{"message_type":"summary","total_files":1,"files_restored":1,"total_bytes":50,"bytes_restored":50}\n'
      exit 0
      ;;
  esac
fi
exit 1
"#;

    fn run_helper_probe(root: &Path) {
        let bak = root.join("bak");
        let data = root.join("data");
        std::fs::create_dir_all(&bak).unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(root.join("env.toml"), "SEC = \"tok-one\"\n").unwrap();
        let extra_dir = root.join("extra");
        std::fs::create_dir(&extra_dir).unwrap();
        std::fs::write(extra_dir.join("env.toml"), "SEC2 = \"tok-two\"\n").unwrap();

        let cfg = Config::load_from(root.join("config.toml"), |k| match k {
            "HOLO_BACKUP_DIR" => Some(bak.display().to_string()),
            "HOLO_DATA_DIR" => Some(data.display().to_string()),
            _ => None,
        })
        .unwrap();
        let extra_cfg = Config::load_from(extra_dir.join("config.toml"), |_| None).unwrap();
        let interrupt = Interrupt::new(&cfg).unwrap();

        let helper = Helper::prepare(&cfg, &interrupt)
            .unwrap()
            .with_extra_mask(Some(&extra_cfg));
        assert!(bak.join("has-image").exists());
        assert_eq!(
            std::fs::metadata(bak.join("import.tar")).unwrap().len(),
            10_240
        );
        assert_eq!(helper.mask("a tok-one b tok-two"), "a ******** b ********");
        assert_ne!(helper.next_name(), helper.next_name());

        verify_helper_fs_and_nocow(&helper, &data, &bak);
        verify_helper_restic_and_sweep(&helper, &cfg, &data, &bak);
    }

    fn verify_helper_fs_and_nocow(helper: &Helper<'_>, data: &Path, bak: &Path) {
        let report = helper.nocow_scan(data, data, data).unwrap();
        assert!(report.on_btrfs);
        let stats = helper
            .nocow_copy(data, data, data, &data.join("stage"), 20)
            .ok()
            .unwrap();
        assert_eq!(stats.unique_bytes, 20);
        std::fs::write(bak.join("copy-exists"), "").unwrap();
        let copy_err = helper
            .nocow_copy(data, data, data, &data.join("stage"), 20)
            .err()
            .unwrap();
        assert!(!copy_err.may_clean_stage);
        std::fs::remove_file(bak.join("copy-exists")).unwrap();

        let swap = helper
            .nocow_swap(
                data,
                data,
                data,
                &data.join("s"),
                &data.join("o"),
                "t",
                "fp",
            )
            .ok()
            .unwrap();
        assert!(!swap.exdev_fallback);
        std::fs::write(bak.join("swap-pre"), "").unwrap();
        let swap_err = helper
            .nocow_swap(
                data,
                data,
                data,
                &data.join("s"),
                &data.join("o"),
                "t",
                "fp",
            )
            .err()
            .unwrap();
        assert!(swap_err.may_clean_stage);

        let paths = Paths {
            wrap: data.join("wrap"),
            stage: data.join("stage"),
            live: data.join("live"),
            old: data.join("old"),
        };
        helper.exchange(data, &paths).unwrap();
        helper.remove(data, &data.join("old")).unwrap();
        helper
            .remove_empty_wrapper(data, &data.join("wrap"))
            .unwrap();
        helper.remove_cleanup(data, &data.join("stage")).unwrap();
    }

    fn verify_helper_restic_and_sweep(helper: &Helper<'_>, cfg: &Config, data: &Path, bak: &Path) {
        let restic = Restic::prepare(cfg, bak.join("cache"), None, None).unwrap();
        let app = App::stub("plex", "media", data.join("plex"));
        let req = ResticBackupRequest {
            app: &app,
            source: &app.source,
            snapshot_mode: false,
            host: "nuc",
            tags: vec!["holo".into()],
            parent: None,
            local_repo: Some(bak),
            bridge_dir: None,
            temp_dir: bak,
            restic: &restic,
        };
        let cmd_cached = helper
            .restic_backup_command("h-cache", "/apps/plex", &req, false)
            .unwrap();
        let cmd_nocache = helper
            .restic_backup_command("h-nocache", "/apps/plex", &req, true)
            .unwrap();
        let has_cache_mount = |cmd: &Command| {
            cmd.get_args().any(|arg| {
                arg.to_string_lossy()
                    .contains(&format!("\",\"target={CONTAINER_CACHE}\""))
            })
        };
        let out = helper.restic_backup(&req).unwrap();
        std::fs::write(bak.join("backup-incomplete"), "").unwrap();
        let inc = helper.restic_backup(&req).unwrap();
        assert_eq!(
            (
                has_cache_mount(&cmd_cached),
                has_cache_mount(&cmd_nocache),
                out.result.exit_code,
                out.walk_warnings,
                inc.result.exit_code,
            ),
            (true, false, 0, 2, EXIT_INCOMPLETE_BACKUP)
        );

        let restore_req = ResticRestoreRequest {
            data_dir: data,
            app_name: "plex",
            snap_id: "snap9",
            wrap_dir: &data.join("wrap"),
            live_dir: Some(&app.source),
            remap: Remap {
                from: crate::extract::Owner {
                    uid: 1000,
                    gid: 1000,
                },
                to: crate::extract::Owner {
                    uid: 1000,
                    gid: 1000,
                },
            },
            nocow_dirs: &[],
            exclude_btrfs_xattrs: false,
            seed_list_dir: Some(bak),
            check_delta_space: true,
            local_repo: Some(bak),
            bridge_dir: None,
            restic: &restic,
        };
        assert!(matches!(
            helper.restic_restore(&restore_req).unwrap(),
            ResticRestoreOutcome::Restored(_)
        ));
        std::fs::write(bak.join("restore-shortfall"), "").unwrap();
        assert!(matches!(
            helper.restic_restore(&restore_req).unwrap(),
            ResticRestoreOutcome::SpaceShortfall(_)
        ));

        sweep(cfg).unwrap();
        std::fs::write(bak.join("stale-bad"), "").unwrap();
        assert!(sweep(cfg).is_err());
        assert_helper_ops_log(bak);
    }

    fn assert_helper_ops_log(bak: &Path) {
        let ops: Vec<String> = std::fs::read_to_string(bak.join("ops.log"))
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        for expected in ["exchange", "remove", "remove-empty", "kill:abcdef01"] {
            assert!(
                ops.iter().any(|line| line == expected),
                "missing {expected} in {ops:?}"
            );
        }
        assert_eq!(
            ops.iter().filter(|line| line.as_str() == "remove").count(),
            2
        );
    }
}

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context as _, Result, bail, ensure};
use holo_config::Config;
use holo_log::{Progress, Total};
use serde::de::DeserializeOwned;
use sha2::{Digest as _, Sha256};
use tracing::{debug, warn};

use crate::apps::App;
use crate::archive::Stats;
use crate::extract::Remap;
use crate::nocow::{CopyStats, ScanReport, SwapResult};
use crate::restic::{self, BackupResult, EXIT_INCOMPLETE_BACKUP, Restic};
use crate::restic_helper::{
    BackupPayload, CONTAINER_BRIDGE_DIR, CONTAINER_CACHE, CONTAINER_HOLO, CONTAINER_REPO,
    CONTAINER_RESTIC, CONTAINER_TMP, RestorePayload, WALK_WARNINGS_PREFIX,
};
use crate::restore::Paths;
use crate::signals::{Interrupt, Ticket};
use crate::{manifest, proc};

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

pub(crate) struct Archived {
    pub sha256: String,
    pub stats: Stats,
}

pub(crate) struct ExtractInput {
    pub file: File,
    pub size: u64,
}

/// Options for backing up one app through `__helper restic-backup`.
#[allow(dead_code)]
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
#[allow(dead_code)]
pub(crate) struct ResticBackupOutput {
    pub result: BackupResult,
    pub walk_warnings: u64,
}

/// Options for restoring one app through `__helper restic-restore`.
#[allow(dead_code)]
pub(crate) struct ResticRestoreRequest<'a> {
    pub data_dir: &'a Path,
    pub app_name: &'a str,
    pub snap_id: &'a str,
    pub wrap_dir: &'a Path,
    pub remap: Remap,
    pub nocow_dirs: &'a [PathBuf],
    pub exclude_btrfs_xattrs: bool,
    pub local_repo: Option<&'a Path>,
    pub bridge_dir: Option<&'a Path>,
    pub restic: &'a Restic,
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
        let masked = self.config.mask_stored_values(text);
        match self.extra_mask {
            Some(extra) => extra.mask_stored_values(&masked),
            None => masked,
        }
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

    /// Archives `source` into `path`. Errors name the app's live folder
    /// in place of `source`, which may be inside a temporary snapshot.
    pub(crate) fn archive(
        &self,
        app: &App,
        source: &Path,
        path: &Path,
        workers: u32,
        snapshot: bool,
        total: Total,
    ) -> Result<Archived> {
        let file = manifest::private_file(path)?;
        let name = self.next_name();
        let mut command = self.command(source, &name, &["DAC_READ_SEARCH"], true)?;
        command.arg("archive").arg(source).arg(workers.to_string());
        if snapshot {
            command.arg("--snapshot");
        }
        command
            .args(
                app.rules
                    .exclude
                    .iter()
                    .map(|rule| format!("--exclude={}", rule.pattern)),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (mut child, ticket) = self.spawn(&name, &mut command)?;
        let stdout = child
            .stdout
            .take()
            .context("the backup helper stdout is missing")?;
        let progress = Progress::start(&app.name, total);
        let (output, (sha256, bytes)) = std::thread::scope(|scope| {
            let writer = scope.spawn(|| {
                let result =
                    save_stream(stdout, &file, |bytes| progress.set(bytes)).and_then(|result| {
                        file.sync_all()?;
                        Ok(result)
                    });
                if result.is_err() {
                    let _ = proc::docker_output(self.config, ["kill", &name]);
                }
                result
            });
            let output = ticket.wait_with_output(child);
            let received = writer
                .join()
                .map_err(|_| anyhow::anyhow!("archive writer failed"))??;
            Ok::<_, anyhow::Error>((output?, received))
        })?;
        drop(progress);
        self.interrupt.check()?;
        let stats = result(&output, bytes).map_err(|err| shown_at(&err, source, &app.source))?;
        Ok(Archived { sha256, stats })
    }

    pub(crate) fn extract(
        &self,
        data: &Path,
        dest: &Path,
        app: &str,
        input: ExtractInput,
        remap: Remap,
        nocow_dirs: &[PathBuf],
    ) -> Result<()> {
        let name = self.next_name();
        let mut command = self.command(
            data,
            &name,
            &["CHOWN", "DAC_OVERRIDE", "FOWNER", "FSETID", "SETFCAP"],
            false,
        )?;
        command.arg("extract").arg(dest).args([
            remap.from.uid.to_string(),
            remap.from.gid.to_string(),
            remap.to.uid.to_string(),
            remap.to.gid.to_string(),
        ]);
        for dir in nocow_dirs {
            let mut flag = OsString::from("--nocow-dir=");
            flag.push(dir);
            command.arg(flag);
        }
        command.stdin(Stdio::piped());
        self.run_restore_helper(
            &name,
            &mut command,
            "extract app archive",
            Some((app, input)),
        )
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
            let reader = scope.spawn(|| read_progress(stdout, &progress));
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
        self.run_restore_helper(&name, &mut command, "exchange app folders", None)
    }

    pub(crate) fn remove(&self, data: &Path, path: &Path) -> Result<()> {
        let name = self.next_name();
        let mut command = self.command(data, &name, &["DAC_OVERRIDE", "FOWNER"], false)?;
        command.arg("remove").arg(path).stdin(Stdio::null());
        self.run_restore_helper(&name, &mut command, "remove the old app folder", None)
    }

    /// Removes an empty post-exchange restore wrapper via non-recursive `rmdir`.
    #[allow(dead_code)]
    pub(crate) fn remove_empty_wrapper(&self, data: &Path, wrap_dir: &Path) -> Result<()> {
        let name = self.next_name();
        let mut command = self.command(data, &name, &["DAC_OVERRIDE", "FOWNER"], false)?;
        command
            .arg("remove-empty")
            .arg(wrap_dir)
            .stdin(Stdio::null());
        self.run_restore_helper(&name, &mut command, "remove empty restore wrapper", None)
    }

    /// Runs `restic backup` inside a `--network none` helper container with
    /// dropped host UID/GID and ambient `CAP_DAC_READ_SEARCH`.
    #[allow(dead_code)]
    pub(crate) fn restic_backup(
        &self,
        req: &ResticBackupRequest<'_>,
    ) -> Result<ResticBackupOutput> {
        let name = self.next_name();
        let app_root = format!("/apps/{}", req.app.name);
        let mut command = self.restic_backup_command(&name, &app_root, req)?;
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
        };
        let (mut child, ticket) = self.spawn(&name, &mut command)?;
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
        self.interrupt.check()?;
        let code = output.status.code().unwrap_or(1);
        let walk_warnings = emit_backup_helper_stderr(
            self.config,
            self.extra_mask,
            req.restic.password(),
            &output.stderr,
            &app_root,
            &req.app.source,
        );
        if code != 0 && code != EXIT_INCOMPLETE_BACKUP {
            let err = check_restic_helper_failure(
                &output,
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
            walk_warnings,
        })
    }

    fn restic_backup_command(
        &self,
        name: &str,
        app_root: &str,
        req: &ResticBackupRequest<'_>,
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
        .arg(mount_mapped(
            req.restic.cache_dir(),
            Path::new(CONTAINER_CACHE),
            false,
        )?)
        .arg("--mount")
        .arg(mount_mapped(req.temp_dir, Path::new(CONTAINER_TMP), false)?);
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
    /// restoring into `<wrap_dir>` and remapping owners/capabilities.
    #[allow(dead_code)]
    pub(crate) fn restic_restore(&self, req: &ResticRestoreRequest<'_>) -> Result<()> {
        let name = self.next_name();
        let mut command = self.restic_restore_command(&name, req)?;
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
        };
        let (mut child, ticket) = self.spawn(&name, &mut command)?;
        let stdin = child.stdin.take().context("restore helper stdin missing")?;
        let stdout = child
            .stdout
            .take()
            .context("restore helper stdout missing")?;
        let progress = Progress::start(req.app_name, Total::Unknown);
        let (output, sent) = std::thread::scope(|scope| {
            let writer = scope.spawn(move || send_json_stdin(stdin, &payload));
            let reader = scope.spawn(|| restic::stream_restore_json(stdout, Some(&progress)));
            let output = ticket.wait_with_output(child);
            let sent = writer
                .join()
                .map_err(|_| anyhow::anyhow!("restore payload writer failed"))?;
            let _ = reader.join();
            Ok::<_, anyhow::Error>((output?, sent))
        })?;
        drop(progress);
        self.interrupt.check()?;
        sent?;
        if !output.status.success() {
            let msg = restic::sanitize(
                self.config,
                self.extra_mask,
                req.restic.password(),
                &helper_message(&output.stderr),
            );
            bail!(
                "restore app {} failed ({}): {msg}",
                req.app_name,
                output.status
            );
        }
        Ok(())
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

    fn run_restore_helper(
        &self,
        name: &str,
        command: &mut Command,
        operation: &str,
        input: Option<(&str, ExtractInput)>,
    ) -> Result<()> {
        command.stdout(Stdio::null()).stderr(Stdio::piped());
        let (child, ticket) = self.spawn(name, command)?;
        let (output, sent) = match input {
            Some((app, input)) => wait_extract(child, ticket, app, input),
            None => (ticket.wait_with_output(child), Ok(())),
        };
        let output = output?;
        self.interrupt.check()?;
        sent?;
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

fn wait_extract(
    mut child: Child,
    ticket: Ticket<'_>,
    app: &str,
    input: ExtractInput,
) -> (Result<Output>, Result<()>) {
    let stdin = child.stdin.take();
    let progress = Progress::start(app, Total::Exact(input.size));
    std::thread::scope(|scope| {
        let writer = std::thread::Builder::new().spawn_scoped(scope, || {
            let stdin = stdin.context("the backup helper stdin is missing")?;
            send_archive(input.file, stdin, &progress)
        });
        let output = ticket.wait_with_output(child);
        let sent = writer
            .context("start the restore writer")
            .and_then(|writer| {
                writer
                    .join()
                    .map_err(|_| anyhow::anyhow!("restore writer failed"))?
            });
        (output, sent)
    })
}

fn send_archive(file: File, stdin: ChildStdin, progress: &Progress) -> Result<()> {
    match copy_blocks(file, stdin, |_, bytes| progress.set(bytes)) {
        // The helper can exit before consuming the archive. Its exit status
        // and stderr report what happened.
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err).context("send the archive to the backup helper"),
    }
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

fn send_json_stdin<T: serde::Serialize>(mut stdin: ChildStdin, payload: &T) -> Result<()> {
    let encoded = serde_json::to_vec(payload).context("encode helper payload")?;
    match stdin.write_all(&encoded) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(err).context("write helper payload to stdin"),
    }
}

fn emit_backup_helper_stderr(
    config: &Config,
    extra_mask: Option<&Config>,
    password: &str,
    stderr: &[u8],
    app_root: &str,
    live_source: &Path,
) -> u64 {
    let mut walk_warnings = 0u64;
    let live = live_source.display().to_string();
    for line in String::from_utf8_lossy(stderr).lines() {
        if let Some(count) = line.strip_prefix(WALK_WARNINGS_PREFIX) {
            walk_warnings = count.trim().parse().unwrap_or(0);
            continue;
        }
        let cleaned = holo_log::strip_icon(line);
        if cleaned.is_empty() {
            continue;
        }
        let rewritten = cleaned.replace(app_root, &live);
        let masked = restic::sanitize(config, extra_mask, password, &rewritten);
        warn!("{masked}");
    }
    walk_warnings
}

fn check_restic_helper_failure(
    output: &Output,
    config: &Config,
    extra_mask: Option<&Config>,
    password: &str,
    app_root: &str,
    live_source: &Path,
) -> anyhow::Error {
    let raw = helper_message(&output.stderr);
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

fn save_stream(
    input: impl io::Read,
    file: &File,
    copied: impl FnMut(u64),
) -> Result<(String, u64)> {
    #[cfg(debug_assertions)]
    if std::env::var_os("HOLO_TEST_ARCHIVE_ENOSPC").is_some_and(|value| value == "1") {
        return hash_copy(
            input,
            File::options().write(true).open("/dev/full")?,
            copied,
        );
    }
    hash_copy(input, file, copied)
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

fn result(output: &Output, bytes: u64) -> Result<Stats> {
    let stats: Stats = parse_helper_json(output, "the backup helper")?;
    ensure!(
        stats.bytes == bytes,
        "the backup helper reported {} bytes but sent {bytes}",
        stats.bytes
    );
    Ok(stats)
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

fn read_progress(stdout: impl io::Read, progress: &Progress) {
    let reader = BufReader::new(stdout);
    for line in reader.lines().map_while(std::result::Result::ok) {
        if let Ok(bytes) = line.trim().parse::<u64>() {
            progress.set(bytes);
        }
    }
}

/// The helper's error with `source` replaced by the app folder `shown`.
fn shown_at(err: &anyhow::Error, source: &Path, shown: &Path) -> anyhow::Error {
    let message = format!("{err:#}");
    match (source.to_str(), shown.to_str()) {
        (Some(source), Some(shown)) if source != shown => {
            anyhow::anyhow!(message.replace(source, shown))
        }
        _ => anyhow::anyhow!(message),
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
    fn errors_name_the_app_folder() {
        let err = anyhow::anyhow!("failed: /opt/.holo-snapshot-1/plex/cache is bad");
        let shown = shown_at(
            &err,
            Path::new("/opt/.holo-snapshot-1/plex"),
            Path::new("/opt/plex"),
        );
        assert_eq!(shown.to_string(), "failed: /opt/plex/cache is bad");
    }
}

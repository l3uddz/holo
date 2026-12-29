//! Executes one Restic backup run: takes an optional btrfs snapshot, backs up
//! each app sequentially via `__helper restic-backup`, runs post-backup
//! mutable-source race checks (`restic ls` + `restic rewrite --forget`), and
//! commits + promotes the `kind:config` snapshot.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use holo_config::Config;
use holo_log::{detail, done, note, size, step};
use tracing::warn;

use super::report_kept;
use crate::apps::{App, Resolved};
use crate::exclude_walk::{self, write_exclude_file};
use crate::helper::{Helper, ResticBackupRequest};
use crate::manifest::{Archive, Kind, Manifest, Status};
use crate::notify::Notification;
use crate::repo::{self, GroupedRun, RepoTarget};
use crate::restic::{self, EXIT_INCOMPLETE_BACKUP, Restic};
use crate::signals::Interrupt;
use crate::snapshot::{Host, Snapshot};
use crate::stops::{Containers, Stopped};
use crate::{bridge, config_snapshot, rules};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BackupMode {
    Snapshot,
    Stopped,
    Live,
}

impl BackupMode {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Stopped => "stopped",
            Self::Live => "live",
        }
    }

    pub(super) const fn stops(self) -> bool {
        matches!(self, Self::Stopped)
    }
}

pub(super) fn mode_for(
    config: &Config,
    password: &str,
    host: &Host,
    source: &Path,
    snapshot: bool,
) -> Result<BackupMode> {
    if !snapshot {
        return Ok(BackupMode::Stopped);
    }
    if host.has_app_root(source)? || host.has_mount_below(source) {
        note!(
            "{} has its own subvolume or a mount in it; stopping the app",
            restic::sanitize(config, None, password, &source.display().to_string())
        );
        return Ok(BackupMode::Stopped);
    }
    Ok(BackupMode::Snapshot)
}

pub(super) struct RunOutcome {
    pub manifest: Manifest,
    pub app_failed: bool,
    pub had_failed_or_rewritten: bool,
}

pub(super) struct BackupRun<'a> {
    pub config: &'a Config,
    pub host: &'a Host,
    pub target: &'a RepoTarget,
    pub restic: &'a Restic,
    pub existing_runs: &'a [GroupedRun],
    pub temp_dir: &'a Path,
    pub live: bool,
    pub interrupt: &'a Interrupt,
}

impl BackupRun<'_> {
    pub(super) fn execute(
        &self,
        staged: &config_snapshot::StagedConfig,
        mut manifest: Manifest,
        resolved: &Resolved,
        mut notification: Option<&mut Notification>,
    ) -> Result<RunOutcome> {
        if let Some(notification) = notification.as_deref_mut() {
            notification.start(&manifest.time, &resolved.apps);
        }
        manifest.archives.push(staged.archive.clone());

        let (run_apps_failed, had_failed_or_rewritten) =
            match self.run_apps(&resolved.apps, &mut manifest) {
                Ok(res) => res,
                Err(err) => {
                    if let Some(notification) = notification {
                        notification.summary.record_archives(&manifest.archives);
                    }
                    return Err(err);
                }
            };
        let app_failed = run_apps_failed || !manifest.healthy();
        self.interrupt.check()?;

        step!("backing up the config and stacks");
        let committed = config_snapshot::commit(
            self.restic,
            self.config,
            &self.target.restic_arg(),
            staged,
            &manifest,
            self.interrupt,
        )?;
        if let Some(cfg_entry) = manifest
            .archives
            .iter_mut()
            .find(|a| a.kind == Kind::Config)
        {
            cfg_entry.snapshot_id = Some(committed.snapshot_id);
            cfg_entry.size = committed.data_added_packed;
            cfg_entry.bytes_read = committed.total_bytes;
        }
        done!(
            "backed up the config and stacks (added {}, {} total)",
            size(committed.data_added_packed),
            size(committed.total_bytes)
        );
        if let Some(notification) = notification {
            notification.summary.record_archives(&manifest.archives);
            notification.summary.published();
        }
        Ok(RunOutcome {
            manifest,
            app_failed,
            had_failed_or_rewritten,
        })
    }

    fn run_apps(&self, apps: &[App], manifest: &mut Manifest) -> Result<(bool, bool)> {
        if apps.is_empty() {
            return Ok((false, false));
        }
        let helper = Helper::prepare(self.config, self.interrupt)?;
        let mut snap = self.take_snapshot(&manifest.time);
        let jobs = self.plan_modes(apps, snap.is_some())?;
        let mut warned_broad = BTreeSet::new();
        let mut any_failed = false;
        let mut had_failed_or_rewritten = false;

        for (app, mode) in jobs {
            self.interrupt.check()?;
            let mut archive = Archive::new(
                Kind::App,
                app.name.clone(),
                Some(app.stack.clone()),
                mode.as_str(),
            );
            archive.rules.clone_from(&app.rules.exclude);
            match self.backup_one_app(
                &helper,
                app,
                mode,
                snap.as_ref(),
                &manifest.time,
                &manifest.host,
                &mut warned_broad,
                &mut archive,
            ) {
                Ok(rewrote) => {
                    if rewrote {
                        had_failed_or_rewritten = true;
                    }
                    if archive.status == Status::Failed {
                        any_failed = true;
                        had_failed_or_rewritten = true;
                    }
                    manifest.archives.push(archive);
                }
                Err(err) => {
                    if archive.status == Status::Failed {
                        manifest.archives.push(archive);
                    }
                    drop(snap);
                    return Err(err);
                }
            }
        }
        if let Some(mut snap) = snap.take()
            && let Err(err) = snap.clean()
        {
            warn!(
                "could not remove btrfs snapshot: {}",
                restic::sanitize(
                    self.config,
                    None,
                    self.restic.password(),
                    &format!("{err:#}")
                )
            );
            any_failed = true;
        }
        Ok((any_failed, had_failed_or_rewritten))
    }

    fn take_snapshot(&self, time: &str) -> Option<Snapshot> {
        if self.live {
            note!("reading live data because --live was given");
            return None;
        }
        match self.host.eligible() {
            Ok(()) => Snapshot::take(self.config, self.restic.password(), self.host.data(), time),
            Err(reason) => {
                note!(
                    "stopping containers per app: {}",
                    restic::sanitize(self.config, None, self.restic.password(), reason)
                );
                None
            }
        }
    }

    fn plan_modes<'a>(
        &self,
        apps: &'a [App],
        has_snapshot: bool,
    ) -> Result<Vec<(&'a App, BackupMode)>> {
        apps.iter()
            .map(|app| {
                let mode = if self.live {
                    BackupMode::Live
                } else {
                    mode_for(
                        self.config,
                        self.restic.password(),
                        self.host,
                        &app.source,
                        has_snapshot,
                    )?
                };
                Ok((app, mode))
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn backup_one_app(
        &self,
        helper: &Helper<'_>,
        app: &App,
        mode: BackupMode,
        snap: Option<&Snapshot>,
        run_time: &str,
        host_name: &str,
        warned_broad: &mut BTreeSet<String>,
        archive: &mut Archive,
    ) -> Result<bool> {
        let shown_app = restic::sanitize(self.config, None, self.restic.password(), &app.name);
        step!("backing up {shown_app} ({})", mode.as_str());
        let stopped = if mode.stops() {
            match self.stop_app_containers(app, warned_broad) {
                Ok(stopped) => Some(stopped),
                Err(err) => {
                    record_app_failure(self.config, self.restic.password(), archive, "stop", &err);
                    if crate::stops::pending(self.config) {
                        return Err(err).context(
                            "containers stopped for this app could not all be started again",
                        );
                    }
                    return Ok(false);
                }
            }
        } else {
            None
        };
        let source = match (mode, snap) {
            (BackupMode::Snapshot, Some(snap)) => snap.app_source(&app.name),
            _ => app.source.clone(),
        };
        let parent = repo::latest_app_parent(self.existing_runs, host_name, &app.name, &app.stack);
        let tags = repo::build_app_tags(run_time, &app.name, &app.stack, mode.as_str());
        let outcome = self.run_app_helper(
            helper,
            app,
            &source,
            mode,
            host_name,
            &tags,
            parent.as_deref(),
        );
        let restart_res = stopped.map_or(Ok(()), |mut s| s.start());
        let helper_out = match (outcome, restart_res) {
            (Ok(out), Ok(())) => out,
            (Err(err), Ok(())) => {
                if self.interrupt.cancelled() {
                    if !err.is::<crate::signals::Cancelled>() {
                        record_app_failure(
                            self.config,
                            self.restic.password(),
                            archive,
                            "backup",
                            &err,
                        );
                    }
                    self.cleanup_uncommitted_app(host_name, run_time, app, None);
                    return Err(err);
                }
                let res = handle_helper_error(
                    self.config,
                    self.restic.password(),
                    self.target,
                    archive,
                    &err,
                )?;
                self.forget_stray_app_snapshots(host_name, run_time, app)?;
                self.interrupt.check()?;
                return Ok(res);
            }
            (Ok(out), Err(start_err)) => {
                self.cleanup_uncommitted_app(
                    host_name,
                    run_time,
                    app,
                    out.result.snapshot_id.as_deref(),
                );
                record_app_failure(
                    self.config,
                    self.restic.password(),
                    archive,
                    "restart",
                    &start_err,
                );
                return Err(start_err);
            }
            (Err(err), Err(start_err)) => {
                warn!(
                    "app {} failed: {}",
                    restic::sanitize(self.config, None, self.restic.password(), &app.name),
                    restic::sanitize(
                        self.config,
                        None,
                        self.restic.password(),
                        &format!("{err:#}")
                    )
                );
                self.cleanup_uncommitted_app(host_name, run_time, app, None);
                record_app_failure(
                    self.config,
                    self.restic.password(),
                    archive,
                    "restart",
                    &start_err,
                );
                return Err(start_err);
            }
        };
        self.finalize_app_snapshot(app, mode, host_name, run_time, helper_out, archive)
    }

    fn stop_app_containers<'a>(
        &'a self,
        app: &App,
        warned_broad: &mut BTreeSet<String>,
    ) -> Result<Stopped<'a>> {
        let containers = Containers::read(self.config)?;
        let selection = containers.for_backup(&app.source, self.host.data(), warned_broad)?;
        report_kept(&selection.kept);
        Stopped::stop(self.config, &app.name, selection.stop, self.interrupt)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_app_helper(
        &self,
        helper: &Helper<'_>,
        app: &App,
        source: &Path,
        mode: BackupMode,
        host_name: &str,
        tags: &[String],
        parent: Option<&str>,
    ) -> Result<crate::helper::ResticBackupOutput> {
        let app_temp = tempfile::Builder::new()
            .prefix("app-")
            .tempdir_in(self.temp_dir)
            .context("create per-app restic temp dir")?;
        let run_with = |local_repo: Option<&Path>, bridge_dir: Option<&Path>| {
            helper.restic_backup(&ResticBackupRequest {
                app,
                source,
                snapshot_mode: mode == BackupMode::Snapshot,
                host: host_name,
                tags: tags.to_vec(),
                parent: parent.map(str::to_owned),
                local_repo,
                bridge_dir,
                temp_dir: app_temp.path(),
                restic: self.restic,
            })
        };
        match self.target {
            RepoTarget::Local(repo_path) => run_with(Some(repo_path), None),
            RepoTarget::Remote { rclone_path, .. } => bridge::with_bridge(
                rclone_path,
                self.restic.drive_chunk_size(),
                self.interrupt,
                |text| restic::sanitize(self.config, None, self.restic.password(), text),
                |bridge_dir| run_with(None, Some(bridge_dir)),
            ),
        }
    }

    fn finalize_app_snapshot(
        &self,
        app: &App,
        mode: BackupMode,
        host_name: &str,
        run_time: &str,
        out: crate::helper::ResticBackupOutput,
        archive: &mut Archive,
    ) -> Result<bool> {
        let app_root = format!("/apps/{}", app.name);
        if out.result.exit_code == EXIT_INCOMPLETE_BACKUP {
            if !restic::only_vanished_below_root(&out.result.errors, &app_root) {
                let detail_err = describe_exit3_error(
                    self.config,
                    self.restic,
                    &app_root,
                    &app.source,
                    &out.result.errors,
                );
                if self.interrupt.cancelled() {
                    self.cleanup_uncommitted_app(
                        host_name,
                        run_time,
                        app,
                        out.result.snapshot_id.as_deref(),
                    );
                    self.interrupt.check()?;
                }
                let forget_res = if let Some(id) = out.result.snapshot_id.as_deref() {
                    self.forget_partial_app(Some(id))
                } else {
                    self.forget_stray_app_snapshots(host_name, run_time, app)
                };
                if let Err(forget_err) = forget_res {
                    return Err(anyhow::anyhow!(
                        "app {} failed ({detail_err}) and partial snapshot could not be \
                         removed ({forget_err:#}); aborting run without publishing",
                        app.name
                    ));
                }
                self.interrupt.check()?;
                record_app_failure(
                    self.config,
                    self.restic.password(),
                    archive,
                    "backup",
                    &anyhow::anyhow!("{detail_err}"),
                );
                return Ok(false);
            }
            for rec in &out.result.errors {
                let item = restic::sanitize(
                    self.config,
                    None,
                    self.restic.password(),
                    &rewrite_app_path(&rec.item, &app_root, &app.source),
                );
                let msg = restic::sanitize(
                    self.config,
                    None,
                    self.restic.password(),
                    &rewrite_app_path(&rec.message, &app_root, &app.source),
                );
                detail!("vanished while reading {item}: {msg}");
            }
        }
        let Some(snap_id) = out.result.snapshot_id else {
            self.cleanup_uncommitted_app(host_name, run_time, app, None);
            self.interrupt.check()?;
            bail!("restic backup succeeded without reporting a snapshot ID");
        };
        archive.snapshot_id = Some(snap_id.clone());
        archive.canonical_id = Some(snap_id.clone());
        archive.size = out.result.summary.data_added_packed;
        archive.bytes_read = out.result.summary.total_bytes_processed;
        archive.files = out.result.summary.total_files_processed;
        archive.warnings = out.walk_warnings + out.result.errors.len() as u64;

        let rewrote = if mode == BackupMode::Snapshot {
            false
        } else {
            match self
                .enforce_mutable_exclusions(app, host_name, run_time, &app_root, &snap_id, archive)
            {
                Ok(rewrote) => rewrote,
                Err(failure) => {
                    return self.handle_rewrite_failure(
                        app, host_name, run_time, &snap_id, archive, failure,
                    );
                }
            }
        };
        done!(
            "backed up {} (added {}, {} total)",
            restic::sanitize(self.config, None, self.restic.password(), &app.name),
            size(archive.size),
            size(archive.bytes_read)
        );
        Ok(rewrote)
    }

    fn handle_rewrite_failure(
        &self,
        app: &App,
        host_name: &str,
        run_time: &str,
        orig_snap_id: &str,
        archive: &mut Archive,
        failure: RewriteFailure,
    ) -> Result<bool> {
        if self.interrupt.cancelled() {
            let target_id = match &failure {
                RewriteFailure::BeforeRewrite(_) => Some(orig_snap_id),
                RewriteFailure::RemainingExcludes { snap_id, .. } => Some(snap_id.as_str()),
                RewriteFailure::AfterRewrite(_) => None,
            };
            self.cleanup_uncommitted_app(host_name, run_time, app, target_id);
            self.interrupt.check()?;
        }
        let mask = |err: &anyhow::Error| {
            restic::sanitize(
                self.config,
                None,
                self.restic.password(),
                &format!("{err:#}"),
            )
        };
        let (bad_id, masked_err, label) = match failure {
            RewriteFailure::BeforeRewrite(err) => (orig_snap_id.to_owned(), mask(&err), "cleanup"),
            RewriteFailure::RemainingExcludes { snap_id, err } => {
                (snap_id, mask(&err), "verification")
            }
            RewriteFailure::AfterRewrite(err) => {
                return Err(anyhow::anyhow!(
                    "app {} exclusion rewrite could not confirm the updated snapshot \
                     ({}); aborting run without publishing",
                    app.name,
                    mask(&err)
                ));
            }
        };
        if let Err(forget_err) = self.forget_partial_app(Some(&bad_id)) {
            return Err(anyhow::anyhow!(
                "app {} exclusion {label} failed ({masked_err}) and tainted snapshot \
                 {bad_id} could not be removed ({}); aborting run \
                 without publishing",
                app.name,
                mask(&forget_err)
            ));
        }
        self.interrupt.check()?;
        archive.snapshot_id = None;
        archive.canonical_id = None;
        record_app_failure(
            self.config,
            self.restic.password(),
            archive,
            "exclude rewrite",
            &anyhow::anyhow!("{masked_err}"),
        );
        Ok(true)
    }

    fn enforce_mutable_exclusions(
        &self,
        app: &App,
        host_name: &str,
        run_time: &str,
        app_root: &str,
        snap_id: &str,
        archive: &mut Archive,
    ) -> std::result::Result<bool, RewriteFailure> {
        let nodes = self
            .restic
            .ls_exact_app_nodes(
                self.config,
                &self.target.restic_arg(),
                snap_id,
                app_root,
                Some(self.interrupt),
            )
            .map_err(RewriteFailure::BeforeRewrite)?;
        let matcher = rules::matcher(app.rules.exclude.iter().map(|r| r.pattern.as_str()))
            .map_err(RewriteFailure::BeforeRewrite)?;
        let raced = exclude_walk::find_raced_excludes(app_root, &nodes, &matcher)
            .map_err(RewriteFailure::BeforeRewrite)?;
        for special_path in &raced.special_warnings {
            let rewritten = rewrite_app_path(special_path, app_root, &app.source);
            let masked = restic::sanitize(self.config, None, self.restic.password(), &rewritten);
            warn!("skip special file {masked}");
        }
        archive.warnings += raced.warnings;
        if raced.patterns.is_empty() {
            return Ok(false);
        }
        let temp =
            restic::runtime_temp_dir("holo-rewrite-").map_err(RewriteFailure::BeforeRewrite)?;
        let excl_file = temp.path().join("excludes");
        write_exclude_file(&excl_file, &raced.patterns).map_err(RewriteFailure::BeforeRewrite)?;
        self.restic
            .rewrite_exclude(
                self.config,
                &self.target.restic_arg(),
                snap_id,
                &excl_file,
                self.interrupt,
            )
            .map_err(RewriteFailure::BeforeRewrite)?;
        let updated = self.find_rewritten_app(app, host_name, run_time)?;
        self.verify_rewritten_tree(app, app_root, snap_id, &updated.snapshot.id, &matcher)?;
        archive.snapshot_id = Some(updated.snapshot.id.clone());
        archive.canonical_id = Some(updated.snapshot.canonical_id().to_owned());
        if let Some(summary) = &updated.snapshot.summary {
            archive.size = summary.data_added_packed;
            archive.bytes_read = summary.total_bytes_processed;
            archive.files = summary.total_files_processed;
        }
        Ok(true)
    }

    fn find_rewritten_app(
        &self,
        app: &App,
        host_name: &str,
        run_time: &str,
    ) -> std::result::Result<repo::AppSnapshot, RewriteFailure> {
        let snaps = self
            .restic
            .snapshots(
                self.config,
                &self.target.restic_arg(),
                Some(self.interrupt),
                None,
            )
            .map_err(RewriteFailure::AfterRewrite)?
            .unwrap_or_default();
        repo::group_snapshots(snaps)
            .into_iter()
            .find(|g| g.host == host_name && g.time == run_time)
            .and_then(|g| {
                g.apps
                    .into_iter()
                    .find(|a| a.app == app.name && a.stack == app.stack)
            })
            .ok_or_else(|| {
                RewriteFailure::AfterRewrite(anyhow::anyhow!(
                    "rewritten snapshot for {} was not found in repository",
                    app.name
                ))
            })
    }

    /// Re-checks the rewritten snapshot's tree before publication: non-UTF-8
    /// paths replaced with U+FFFD in `restic ls --json` can make `restic rewrite`
    /// exit 0 without removing the excluded entry.
    fn verify_rewritten_tree(
        &self,
        app: &App,
        app_root: &str,
        orig_snap_id: &str,
        new_snap_id: &str,
        matcher: &ignore::gitignore::Gitignore,
    ) -> std::result::Result<(), RewriteFailure> {
        let verified_nodes = self
            .restic
            .ls_exact_app_nodes(
                self.config,
                &self.target.restic_arg(),
                new_snap_id,
                app_root,
                Some(self.interrupt),
            )
            .map_err(RewriteFailure::AfterRewrite)?;
        let remaining = exclude_walk::find_raced_excludes(app_root, &verified_nodes, matcher)
            .map_err(|err| RewriteFailure::RemainingExcludes {
                snap_id: new_snap_id.to_owned(),
                err,
            })?;
        if new_snap_id == orig_snap_id || !remaining.patterns.is_empty() {
            return Err(RewriteFailure::RemainingExcludes {
                snap_id: new_snap_id.to_owned(),
                err: anyhow::anyhow!(
                    "excluded or special entries still remain after restic rewrite for {} \
                     (for example, a raced non-UTF-8 filename that cannot be matched)",
                    app.name
                ),
            });
        }
        Ok(())
    }

    fn cleanup_uncommitted_app(
        &self,
        host_name: &str,
        run_time: &str,
        app: &App,
        snap_id: Option<&str>,
    ) {
        let forget_id_res = self.forget_partial_app(snap_id);
        let stray_res = self.forget_stray_app_snapshots(host_name, run_time, app);
        if let Err(err) = forget_id_res.and(stray_res) {
            warn!(
                "could not forget uncommitted snapshot for {}: {}",
                restic::sanitize(self.config, None, self.restic.password(), &app.name),
                restic::sanitize(
                    self.config,
                    None,
                    self.restic.password(),
                    &format!("{err:#}")
                )
            );
        }
    }

    fn forget_stray_app_snapshots(&self, host_name: &str, run_time: &str, app: &App) -> Result<()> {
        let Some(snaps) = self.restic.snapshots_cleanup(
            self.config,
            &self.target.restic_arg(),
            self.interrupt,
        )?
        else {
            return Ok(());
        };
        let stray_ids = matching_app_snapshot_ids(snaps, host_name, run_time, app);
        if !stray_ids.is_empty() {
            self.restic.forget_cleanup(
                self.config,
                &self.target.restic_arg(),
                &stray_ids,
                self.interrupt,
            )?;
        }
        Ok(())
    }

    fn forget_partial_app(&self, snap_id: Option<&str>) -> Result<()> {
        if let Some(id) = snap_id {
            self.restic.forget_cleanup(
                self.config,
                &self.target.restic_arg(),
                &[id.to_owned()],
                self.interrupt,
            )?;
        }
        Ok(())
    }
}

enum RewriteFailure {
    BeforeRewrite(anyhow::Error),
    RemainingExcludes { snap_id: String, err: anyhow::Error },
    AfterRewrite(anyhow::Error),
}

fn matching_app_snapshot_ids(
    snaps: Vec<restic::Snapshot>,
    host_name: &str,
    run_time: &str,
    app: &App,
) -> Vec<String> {
    repo::group_snapshots(snaps)
        .into_iter()
        .filter(|g| g.host == host_name && g.time == run_time)
        .flat_map(|g| g.apps)
        .filter(|a| a.app == app.name && a.stack == app.stack)
        .map(|a| a.snapshot.id)
        .collect()
}

fn handle_helper_error(
    config: &Config,
    password: &str,
    target: &RepoTarget,
    archive: &mut Archive,
    err: &anyhow::Error,
) -> Result<bool> {
    let text = format!("{err:#}");
    let lower = text.to_ascii_lowercase();
    if !target.is_remote()
        && lower.contains("no space left on device")
        && !lower.contains("/var/tmp/holo")
    {
        bail!("backup_dir ran out of space during backup: {text}");
    }
    record_app_failure(config, password, archive, "backup", err);
    Ok(false)
}

fn record_app_failure(
    config: &Config,
    password: &str,
    archive: &mut Archive,
    stage: &'static str,
    err: &anyhow::Error,
) {
    let masked_name = restic::sanitize(config, None, password, &archive.name);
    let masked_err = restic::sanitize(config, None, password, &format!("{err:#}"));
    warn!("app {masked_name} failed: {masked_err}");
    archive.status = Status::Failed;
    archive.error = Some(masked_err);
    archive.failure_stage = Some(stage);
}

fn describe_exit3_error(
    config: &Config,
    restic: &Restic,
    app_root: &str,
    live_source: &Path,
    errors: &[restic::BackupErrorRecord],
) -> String {
    let fatal: Vec<&restic::BackupErrorRecord> = errors
        .iter()
        .filter(|rec| !restic::is_vanished_below_root(rec, app_root))
        .collect();
    let list: Vec<&restic::BackupErrorRecord> = if fatal.is_empty() {
        errors.iter().collect()
    } else {
        fatal
    };
    let Some(first) = list.first() else {
        return "incomplete backup (exit 3): one or more files could not be read".to_owned();
    };
    for extra in list.iter().skip(1) {
        let rewritten = rewrite_app_path(&extra.message, app_root, live_source);
        let msg = restic::sanitize(config, None, restic.password(), &rewritten);
        detail!("read error: {msg}");
    }
    let rewritten = rewrite_app_path(&first.message, app_root, live_source);
    let msg = restic::sanitize(config, None, restic.password(), &rewritten);
    if list.len() > 1 {
        let more = list.len() - 1;
        let noun = if more == 1 { "error" } else { "errors" };
        format!("incomplete backup (exit 3): {msg} (+{more} more read {noun})")
    } else {
        format!("incomplete backup (exit 3): {msg}")
    }
}

fn rewrite_app_path(text: &str, app_root: &str, live_source: &Path) -> String {
    let live = live_source.display().to_string();
    let replaced = text.replace(app_root, &live);
    let rel_root = app_root.trim_start_matches('/');
    if replaced == text && !rel_root.is_empty() {
        replaced.replace(rel_root, &live)
    } else {
        replaced
    }
}

/// Ensures `path` exists with mode `0700` for temporary per-app staging dirs.
pub(super) fn prepare_temp_root() -> Result<PathBuf> {
    let dir = repo::temp_dir();
    restic::ensure_private_dir(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(debug_assertions)]
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::restic::{BackupErrorRecord, Snapshot as ResticSnapshot};

    #[test]
    fn backup_mode_and_pure_helpers_cover_all_branches() {
        assert_eq!(
            (
                BackupMode::Snapshot.as_str(),
                BackupMode::Stopped.as_str(),
                BackupMode::Live.as_str(),
                BackupMode::Snapshot.stops(),
                BackupMode::Stopped.stops(),
                BackupMode::Live.stops(),
            ),
            ("snapshot", "stopped", "live", false, true, false)
        );

        let app = App::stub("plex", "media", PathBuf::from("/data/plex"));
        let make_snap = |id: &str, host: &str, run: &str, a: &str, s: &str| ResticSnapshot {
            id: id.into(),
            original: None,
            hostname: host.into(),
            tags: repo::build_app_tags(run, a, s, "live"),
            summary: None,
        };
        let snaps = vec![
            make_snap("match-1", "nuc", "20261220T030000Z", "plex", "media"),
            make_snap("wrong-host", "other", "20261220T030000Z", "plex", "media"),
            make_snap("wrong-time", "nuc", "20261219T030000Z", "plex", "media"),
            make_snap("wrong-app", "nuc", "20261220T030000Z", "radarr", "media"),
            make_snap("wrong-stack", "nuc", "20261220T030000Z", "plex", "apps"),
        ];
        assert_eq!(
            matching_app_snapshot_ids(snaps, "nuc", "20261220T030000Z", &app),
            vec!["match-1".to_owned()]
        );

        assert_eq!(
            (
                rewrite_app_path("/apps/plex/db.sqlite", "/apps/plex", Path::new("/opt/plex")),
                rewrite_app_path("apps/plex/db.sqlite", "/apps/plex", Path::new("/opt/plex")),
                rewrite_app_path("other/file", "/apps/plex", Path::new("/opt/plex")),
                rewrite_app_path("plain", "/", Path::new("/opt/plex")),
            ),
            (
                "/opt/plex/db.sqlite".to_owned(),
                "/opt/plex/db.sqlite".to_owned(),
                "other/file".to_owned(),
                "plain".to_owned(),
            )
        );
    }

    fn assert_helper_error_variants() {
        let tmp = crate::test_support::clean_tempdir();
        let cfg = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let local = RepoTarget::Local(tmp.path().join("repo"));
        let remote = RepoTarget::Remote {
            url: "rclone:r2:bucket/nuc/repo".into(),
            rclone_path: "r2:bucket/nuc/repo".into(),
        };

        let mut a1 = Archive::new(Kind::App, "plex".into(), Some("media".into()), "live");
        let enospc = anyhow::anyhow!("write failed: No space left on device");
        assert!(handle_helper_error(&cfg, "pw", &local, &mut a1, &enospc).is_err());

        let mut a2 = Archive::new(Kind::App, "plex".into(), Some("media".into()), "live");
        assert!(!handle_helper_error(&cfg, "pw", &remote, &mut a2, &enospc).unwrap());
        assert_eq!(
            (a2.status, a2.failure_stage),
            (Status::Failed, Some("backup"))
        );

        let mut a3 = Archive::new(Kind::App, "plex".into(), Some("media".into()), "live");
        let tmp_enospc = anyhow::anyhow!("write /var/tmp/holo/x: no space left on device");
        assert!(!handle_helper_error(&cfg, "pw", &local, &mut a3, &tmp_enospc).unwrap());
        assert_eq!(a3.status, Status::Failed);

        let mut a4 = Archive::new(Kind::App, "plex".into(), Some("media".into()), "live");
        let other = anyhow::anyhow!("secret-pw broke");
        assert!(!handle_helper_error(&cfg, "secret-pw", &local, &mut a4, &other).unwrap());
        assert_eq!(a4.error.as_deref(), Some("******** broke"));
    }

    fn assert_exit3_descriptions() {
        let tmp = crate::test_support::clean_tempdir();
        let cfg = Config::load_from(tmp.path().join("config.toml"), |_| None).unwrap();
        let restic = Restic::for_test(PathBuf::from("/bin/true"), "secret-pw", tmp.path().into());
        let src = Path::new("/opt/plex");
        assert!(
            describe_exit3_error(&cfg, &restic, "/apps/plex", src, &[])
                .contains("one or more files could not be read")
        );
        let vanished = BackupErrorRecord {
            item: "/apps/plex/tmp".into(),
            message: "lstat /apps/plex/tmp: no such file or directory".into(),
        };
        let fatal = |n: u8| BackupErrorRecord {
            item: format!("/apps/plex/f{n}"),
            message: format!("open /apps/plex/f{n}: permission denied"),
        };
        let only_van = describe_exit3_error(
            &cfg,
            &restic,
            "/apps/plex",
            src,
            std::slice::from_ref(&vanished),
        );
        assert!(
            only_van.contains("/opt/plex/tmp") && !only_van.contains("more read"),
            "{only_van}"
        );
        let one_fatal =
            describe_exit3_error(&cfg, &restic, "/apps/plex", src, &[vanished, fatal(1)]);
        assert!(
            one_fatal.contains("/opt/plex/f1") && !one_fatal.contains("more read"),
            "{one_fatal}"
        );
        let two_fatal =
            describe_exit3_error(&cfg, &restic, "/apps/plex", src, &[fatal(1), fatal(2)]);
        assert!(two_fatal.contains("(+1 more read error)"), "{two_fatal}");
        let three_fatal = describe_exit3_error(
            &cfg,
            &restic,
            "/apps/plex",
            src,
            &[fatal(1), fatal(2), fatal(3)],
        );
        assert!(
            three_fatal.contains("(+2 more read errors)"),
            "{three_fatal}"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn mode_for_snapshot_execute_and_prepare_temp_root_work_in_btrfs_probe() {
        const PROBE_ENV: &str = "HOLO_TEST_BACKUP_RUN_MODE_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            run_btrfs_mode_and_snapshot_probe();
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let work_dir = crate::test_support::clean_tempdir();
        let root = work_dir.path().canonicalize().unwrap();
        let cache = bin_root.join("cache");
        let data = root.join("data");
        let sub_mount = data.join("mounted");
        let child_mount = data.join("haschild/nested");
        fs::create_dir_all(&cache).unwrap();
        fs::create_dir_all(data.join("normal")).unwrap();
        fs::create_dir_all(&sub_mount).unwrap();
        fs::create_dir_all(&child_mount).unwrap();
        fs::create_dir_all(root.join("repo")).unwrap();
        let mi = root.join("mountinfo");
        fs::write(
            &mi,
            format!(
                "10 1 0:40 / / rw - btrfs /dev/sda1 rw,user_subvol_rm_allowed\n\
                 11 10 0:41 / {} rw - btrfs /dev/sda1 rw\n\
                 12 10 0:42 / {} rw - ext4 /dev/sda2 rw\n",
                sub_mount.display(),
                child_mount.display()
            ),
        )
        .unwrap();
        crate::test_support::write_exec_script(&bin_root.join("restic"), FAKE_RUN_RESTIC);
        crate::test_support::write_exec_script(&bin_root.join("docker"), FAKE_RUN_DOCKER);
        crate::test_support::write_exec_script(&bin_root.join("btrfs"), FAKE_RUN_BTRFS);

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "run::backup_run::tests::mode_for_snapshot_execute_and_prepare_temp_root_work_in_btrfs_probe",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", &cache)
            .env("XDG_RUNTIME_DIR", bin_root.join("rt"))
            .env("HOLO_TEST_ROOT", &root)
            .env("HOLO_TEST_MOUNTINFO", &mi)
            .env("HOLO_TEST_SNAPSHOT", "1")
            .env("RESTIC_PASSWORD", "run-pw")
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
    fn run_btrfs_mode_and_snapshot_probe() {
        let root = PathBuf::from(std::env::var_os("HOLO_TEST_ROOT").unwrap());
        let cache = PathBuf::from(std::env::var_os("XDG_CACHE_HOME").unwrap());
        let data = root.join("data");
        let normal = data.join("normal");
        let runtime = prepare_temp_root().unwrap();
        assert_eq!(
            fs::metadata(&runtime).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let cfg = Config::load_from(root.join("config.toml"), |k| match k {
            "HOLO_DATA_DIR" => Some(data.display().to_string()),
            "HOLO_HOSTNAME" => Some("nuc".into()),
            _ => None,
        })
        .unwrap();
        let host = Host::read(&data).unwrap();
        assert_eq!(
            (
                mode_for(&cfg, "pw", &host, &normal, false)
                    .unwrap()
                    .as_str(),
                mode_for(&cfg, "pw", &host, &normal, true).unwrap().as_str(),
                mode_for(&cfg, "pw", &host, &data.join("mounted"), true)
                    .unwrap()
                    .as_str(),
                mode_for(&cfg, "pw", &host, &data.join("haschild"), true)
                    .unwrap()
                    .as_str(),
            ),
            ("stopped", "snapshot", "stopped", "stopped")
        );

        let target = RepoTarget::Local(root.join("repo"));
        let restic = Restic::prepare(&cfg, cache.clone(), None, None).unwrap();
        let interrupt = Interrupt::new(&cfg).unwrap();
        let runner = BackupRun {
            config: &cfg,
            host: &host,
            target: &target,
            restic: &restic,
            existing_runs: &[],
            temp_dir: &runtime,
            live: false,
            interrupt: &interrupt,
        };
        let staged = config_snapshot::stage(&cfg, "run-pw").unwrap();
        let ok = runner
            .execute(
                &staged,
                make_manifest(&data),
                &Resolved {
                    apps: vec![App::stub("normal", "media", normal.clone())],
                    missing: Vec::new(),
                },
                None,
            )
            .unwrap();
        assert!(!ok.app_failed && !ok.had_failed_or_rewritten);
        let run_args = fs::read_to_string(cache.join("docker-run-args.txt")).unwrap();
        assert!(
            run_args.contains(".holo-snapshot-20261220T030000Z/normal"),
            "{run_args}"
        );

        fs::write(cache.join("btrfs-del-fail"), "").unwrap();
        let staged2 = config_snapshot::stage(&cfg, "run-pw").unwrap();
        let del_fail = runner
            .execute(
                &staged2,
                make_manifest(&data),
                &Resolved {
                    apps: vec![App::stub("normal", "media", normal)],
                    missing: Vec::new(),
                },
                None,
            )
            .unwrap();
        assert!(del_fail.app_failed);
    }

    const FAKE_RUN_RESTIC: &str = r#"#!/bin/sh
if [ "$1" = "version" ]; then printf 'restic 0.18.0\n'; exit 0; fi
cmd=""
snap=""
prev=""
for a in "$@"; do
  case "$a" in
    backup|tag|forget|ls|rewrite|snapshots|cat) cmd="$a" ;;
    *)
      if [ "$cmd" = "ls" ] || [ "$cmd" = "rewrite" ] || [ "$cmd" = "forget" ]; then
        case "$prev" in
          -r|--password-file|--retry-lock|--exclude-file) ;;
          *)
            case "$a" in
              -*) ;;
              *) snap="$a" ;;
            esac
            ;;
        esac
      fi
      ;;
  esac
  prev="$a"
done
case "$XDG_CACHE_HOME" in
  /*) [ -d "$XDG_CACHE_HOME" ] && printf '%s|%s\n' "$cmd" "$snap" >> "$XDG_CACHE_HOME/restic.log" ;;
esac
case "$cmd" in
  backup)
    printf '{"message_type":"summary","snapshot_id":"cfg-pend","data_added_packed":55,"total_bytes_processed":120}\n'
    exit 0
    ;;
  tag)
    printf '{"message_type":"changed","new_snapshot_id":"cfg-prom"}\n{"message_type":"summary","changed_snapshots":1}\n'
    exit 0
    ;;
  forget)
    if [ -f "$XDG_CACHE_HOME/forget-fail" ]; then exit 1; fi
    exit 0
    ;;
  rewrite)
    printf '1\n' > "$XDG_CACHE_HOME/rewrote"
    exit 0
    ;;
  ls)
    if [ "$snap" = "snap-v" ]; then
      printf '{"message_type":"node","path":"/apps/alpha","type":"dir"}\n{"message_type":"node","path":"/apps/alpha/ok.txt","type":"file","size":4}\n'
    elif [ "$snap" = "snap-raced" ] || [ -f "$XDG_CACHE_HOME/still-raced" ]; then
      printf '{"message_type":"node","path":"/apps/beta","type":"dir"}\n{"message_type":"node","path":"/apps/beta/cache","type":"dir"}\n{"message_type":"node","path":"/apps/beta/cache/drop.tmp","type":"file","size":10}\n{"message_type":"node","path":"/apps/beta/pipe","type":"fifo"}\n'
    else
      printf '{"message_type":"node","path":"/apps/beta","type":"dir"}\n{"message_type":"node","path":"/apps/beta/keep.txt","type":"file","size":5}\n'
    fi
    exit 0
    ;;
  snapshots)
    if [ -f "$XDG_CACHE_HOME/no-rewritten" ]; then
      printf '[]\n'
      exit 0
    fi
    if [ -f "$XDG_CACHE_HOME/rewrote" ]; then
      printf '[{"id":"decoy-time","hostname":"nuc","tags":["holo","run:20261221T030000Z","kind:app","app:beta","stack:media","mode:live"]},{"id":"decoy-host","hostname":"a-other","tags":["holo","run:20261220T030000Z","kind:app","app:beta","stack:media","mode:live"]},{"id":"decoy-app","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:app","app:other","stack:media","mode:live"]},{"id":"decoy-stack","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:app","app:beta","stack:other","mode:live"]},{"id":"snap-clean","original":"snap-raced","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:app","app:beta","stack:media","mode:live"],"summary":{"data_added_packed":12,"total_bytes_processed":34,"total_files_processed":2}},{"id":"stray-1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:app","app:alpha","stack:media","mode:stopped"]}]\n'
    else
      printf '[{"id":"snap-raced","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:app","app:beta","stack:media","mode:live"],"summary":{"data_added_packed":30,"total_bytes_processed":60,"total_files_processed":3}},{"id":"stray-1","hostname":"nuc","tags":["holo","run:20261220T030000Z","kind:app","app:alpha","stack:media","mode:stopped"]}]\n'
    fi
    exit 0
    ;;
esac
exit 1
"#;

    const FAKE_RUN_DOCKER: &str = r#"#!/bin/sh
case "$XDG_CACHE_HOME" in
  /*) [ -d "$XDG_CACHE_HOME" ] && printf '%s %s\n' "$1" "$2" >> "$XDG_CACHE_HOME/docker.log" ;;
esac
case "$1" in
  image) exit 0 ;;
  ps)
    if [ -f "$XDG_CACHE_HOME/has-container" ]; then printf 'aa11\n'; fi
    exit 0
    ;;
  inspect)
    /bin/cat "$XDG_CACHE_HOME/inspect.json" 2>/dev/null || printf '[]\n'
    exit 0
    ;;
  stop) exit 0 ;;
  start)
    if [ -f "$XDG_CACHE_HOME/start-fail" ]; then printf 'start failed\n' >&2; exit 1; fi
    exit 0
    ;;
  run)
    printf '%s\n' "$*" > "$XDG_CACHE_HOME/docker-run-args.txt"
    /bin/cat > "$XDG_CACHE_HOME/helper-req.json"
    if [ -f "$XDG_CACHE_HOME/helper-fail" ]; then
      printf 'helper boom\n' >&2
      exit 1
    fi
    if [ -f "$XDG_CACHE_HOME/helper-exit3-vanished" ]; then
      printf '{"message_type":"error","item":"/apps/alpha/tmp","error":{"message":"lstat /apps/alpha/tmp: no such file or directory"}}\n' >&2
      printf 'holo-helper-walk-warnings 2\n' >&2
      printf '{"message_type":"summary","snapshot_id":"snap-v","data_added_packed":5,"total_bytes_processed":9,"total_files_processed":1}\n'
      exit 3
    fi
    if [ -f "$XDG_CACHE_HOME/helper-exit3-fatal" ]; then
      printf '{"message_type":"error","item":"/apps/alpha/db","error":{"message":"open /apps/alpha/db: permission denied"}}\n' >&2
      printf '{"message_type":"summary","snapshot_id":"snap-f","data_added_packed":0,"total_bytes_processed":0,"total_files_processed":0}\n'
      exit 3
    fi
    if [ -f "$XDG_CACHE_HOME/helper-raced" ]; then
      printf 'holo-helper-walk-warnings 2\n' >&2
      printf '{"message_type":"summary","snapshot_id":"snap-raced","data_added_packed":30,"total_bytes_processed":60,"total_files_processed":3}\n'
      exit 0
    fi
    printf '{"message_type":"summary","snapshot_id":"snap-ok","data_added_packed":20,"total_bytes_processed":40,"total_files_processed":2}\n'
    exit 0
    ;;
esac
exit 1
"#;

    const FAKE_RUN_BTRFS: &str = r#"#!/bin/sh
case "$XDG_CACHE_HOME" in
  /*) [ -d "$XDG_CACHE_HOME" ] && printf '%s %s\n' "$1" "$2" >> "$XDG_CACHE_HOME/btrfs.log" ;;
esac
if [ "$1" = "subvolume" ] && [ "$2" = "delete" ] && [ -f "$XDG_CACHE_HOME/btrfs-del-fail" ]; then
  printf 'delete failed\n' >&2
  exit 1
fi
exit 0
"#;

    #[test]
    fn backup_run_execute_live_stopped_rewrites_and_failures_work_with_fake_tools() {
        const PROBE_ENV: &str = "HOLO_TEST_BACKUP_RUN_EXEC_PROBE";
        if crate::test_support::is_probe_child(PROBE_ENV) {
            let tmp = crate::test_support::clean_tempdir();
            run_backup_exec_probe(&tmp.path().canonicalize().unwrap());
            return;
        }
        let exe = std::env::current_exe().unwrap();
        let bin_dir = crate::test_support::exec_tempdir();
        let bin_root = bin_dir.path().canonicalize().unwrap();
        let cache_dir = crate::test_support::clean_tempdir();
        let cache = cache_dir.path().canonicalize().unwrap();
        let rt_dir = crate::test_support::clean_tempdir();
        crate::test_support::write_exec_script(&bin_root.join("restic"), FAKE_RUN_RESTIC);
        crate::test_support::write_exec_script(&bin_root.join("docker"), FAKE_RUN_DOCKER);
        crate::test_support::write_exec_script(&bin_root.join("btrfs"), FAKE_RUN_BTRFS);
        crate::test_support::write_exec_script(
            &bin_root.join("rclone"),
            "#!/bin/sh\n/bin/cat > /dev/null\nexit 0\n",
        );

        let out = std::process::Command::new(&exe)
            .args([
                "--exact",
                "run::backup_run::tests::backup_run_execute_live_stopped_rewrites_and_failures_work_with_fake_tools",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .env("PATH", &bin_root)
            .env("XDG_CACHE_HOME", &cache)
            .env("XDG_RUNTIME_DIR", rt_dir.path())
            .env("RESTIC_PASSWORD", "run-pw")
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

    fn run_backup_exec_probe(root: &Path) {
        let cache = PathBuf::from(std::env::var_os("XDG_CACHE_HOME").unwrap());
        let data = root.join("data");
        let repo_dir = root.join("repo");
        let temp_dir = root.join("tmp");
        fs::create_dir_all(data.join("alpha")).unwrap();
        fs::create_dir_all(data.join("beta")).unwrap();
        fs::create_dir_all(&repo_dir).unwrap();
        fs::create_dir_all(&temp_dir).unwrap();
        let cfg = Config::load_from(root.join("config.toml"), |k| match k {
            "HOLO_DATA_DIR" => Some(data.display().to_string()),
            "HOLO_HOSTNAME" => Some("nuc".into()),
            _ => None,
        })
        .unwrap();
        let host = Host::read(&data).unwrap();
        let target = RepoTarget::Local(repo_dir);
        let restic = Restic::prepare(&cfg, cache.clone(), None, None).unwrap();
        let interrupt = Interrupt::new(&cfg).unwrap();
        let runner = BackupRun {
            config: &cfg,
            host: &host,
            target: &target,
            restic: &restic,
            existing_runs: &[],
            temp_dir: &temp_dir,
            live: true,
            interrupt: &interrupt,
        };

        assert_helper_error_variants();
        assert_exit3_descriptions();
        verify_empty_and_live_rewrite(&runner, &cfg, &data, &cache);
        verify_stopped_exit3_and_rewrite_failures(&runner, &cfg, &data, &cache);
    }

    fn make_manifest(data: &Path) -> Manifest {
        Manifest {
            format: 2,
            version: "0.32.0".into(),
            time: "20261220T030000Z".into(),
            host: "nuc".into(),
            data_dir: data.to_path_buf(),
            stacks_dir: None,
            default_stacks_dir: false,
            uid: 1000,
            gid: 1000,
            stacks: Vec::new(),
            archives: Vec::new(),
        }
    }

    fn verify_empty_and_live_rewrite(
        runner: &BackupRun<'_>,
        cfg: &Config,
        data: &Path,
        cache: &Path,
    ) {
        let staged = config_snapshot::stage(cfg, "run-pw").unwrap();
        let empty = Resolved {
            apps: Vec::new(),
            missing: Vec::new(),
        };
        let out = runner
            .execute(&staged, make_manifest(data), &empty, None)
            .unwrap();
        assert!(!out.app_failed && !out.had_failed_or_rewritten);
        let cfg_arch = out
            .manifest
            .archives
            .iter()
            .find(|a| a.kind == Kind::Config)
            .unwrap();
        assert_eq!(
            (
                cfg_arch.snapshot_id.as_deref(),
                cfg_arch.size,
                cfg_arch.bytes_read,
            ),
            (Some("cfg-prom"), 55, 120)
        );

        // Live mode with raced excluded file triggers rewrite + verification.
        let log_path = cache.join("restic.log");
        let before_live = fs::read_to_string(&log_path).unwrap_or_default();
        let mut beta = App::stub("beta", "media", data.join("beta"));
        beta.rules.exclude.push(crate::manifest::Rule {
            pattern: "cache/*.tmp".into(),
            source: "backup.toml".into(),
        });
        fs::write(cache.join("helper-raced"), "").unwrap();
        let staged2 = config_snapshot::stage(cfg, "run-pw").unwrap();
        let out2 = runner
            .execute(
                &staged2,
                make_manifest(data),
                &Resolved {
                    apps: vec![beta],
                    missing: Vec::new(),
                },
                None,
            )
            .unwrap();
        fs::remove_file(cache.join("helper-raced")).unwrap();
        let after_live = fs::read_to_string(&log_path).unwrap();
        let live_ops: Vec<&str> = after_live[before_live.len()..].lines().collect();
        let ls_raced = live_ops.iter().position(|l| *l == "ls|snap-raced").unwrap();
        let rw_raced = live_ops
            .iter()
            .position(|l| *l == "rewrite|snap-raced")
            .unwrap();
        let ls_clean = live_ops.iter().position(|l| *l == "ls|snap-clean").unwrap();
        assert!(
            !out2.app_failed
                && out2.had_failed_or_rewritten
                && ls_raced < rw_raced
                && rw_raced < ls_clean,
            "live_ops={live_ops:?}"
        );
        let b_arch = out2
            .manifest
            .archives
            .iter()
            .find(|a| a.name == "beta")
            .unwrap();
        // 2 walk warnings + 1 special-file warning = 3
        assert_eq!(
            (
                b_arch.snapshot_id.as_deref(),
                b_arch.canonical_id.as_deref(),
                b_arch.size,
                b_arch.bytes_read,
                b_arch.files,
                b_arch.warnings,
            ),
            (Some("snap-clean"), Some("snap-raced"), 12, 34, 2, 3)
        );
    }

    fn verify_stopped_exit3_and_rewrite_failures(
        runner: &BackupRun<'_>,
        cfg: &Config,
        data: &Path,
        cache: &Path,
    ) {
        let mk_alpha = || App::stub("alpha", "media", data.join("alpha"));
        let stopped_runner = BackupRun {
            live: false,
            ..*runner
        };
        // Stopped mode + exit 3 vanished-only succeeds with warnings = walk(2) + errors(1) = 3.
        fs::write(cache.join("has-container"), "").unwrap();
        fs::write(
            cache.join("inspect.json"),
            format!(
                "\"aa11\" \"/alpha\" [{{\"Type\":\"bind\",\"Source\":\"{}\",\"RW\":true}}] \"bridge\" null false false\n",
                data.join("alpha").display()
            ),
        )
        .unwrap();
        fs::write(cache.join("helper-exit3-vanished"), "").unwrap();
        let staged = config_snapshot::stage(cfg, "run-pw").unwrap();
        let out = stopped_runner
            .execute(
                &staged,
                make_manifest(data),
                &Resolved {
                    apps: vec![mk_alpha()],
                    missing: Vec::new(),
                },
                None,
            )
            .unwrap();
        fs::remove_file(cache.join("helper-exit3-vanished")).unwrap();
        assert!(!out.app_failed);
        let a_arch = out
            .manifest
            .archives
            .iter()
            .find(|a| a.name == "alpha")
            .unwrap();
        assert_eq!(a_arch.warnings, 3);

        // Fatal exit 3 forgets partial snapshot `snap-f` and marks app failed.
        let log_path = cache.join("restic.log");
        let before_fatal = fs::read_to_string(&log_path).unwrap_or_default();
        fs::write(cache.join("helper-exit3-fatal"), "").unwrap();
        let staged2 = config_snapshot::stage(cfg, "run-pw").unwrap();
        let out2 = stopped_runner
            .execute(
                &staged2,
                make_manifest(data),
                &Resolved {
                    apps: vec![mk_alpha()],
                    missing: Vec::new(),
                },
                None,
            )
            .unwrap();
        fs::remove_file(cache.join("helper-exit3-fatal")).unwrap();
        let after_fatal = fs::read_to_string(&log_path).unwrap();
        assert!(
            out2.app_failed
                && out2.had_failed_or_rewritten
                && after_fatal[before_fatal.len()..].contains("forget|snap-f\n"),
            "{}",
            &after_fatal[before_fatal.len()..]
        );

        // Helper failure forgets stray snapshot `stray-1` and records failure.
        fs::write(cache.join("helper-fail"), "").unwrap();
        let staged3 = config_snapshot::stage(cfg, "run-pw").unwrap();
        let out3 = stopped_runner
            .execute(
                &staged3,
                make_manifest(data),
                &Resolved {
                    apps: vec![mk_alpha()],
                    missing: Vec::new(),
                },
                None,
            )
            .unwrap();
        fs::remove_file(cache.join("helper-fail")).unwrap();
        let after_fail = fs::read_to_string(&log_path).unwrap();
        assert!(
            out3.app_failed && after_fail[after_fatal.len()..].contains("forget|stray-1\n"),
            "{}",
            &after_fail[after_fatal.len()..]
        );

        verify_rewrite_error_variants(runner, &mk_alpha(), data, cache);
    }

    fn verify_rewrite_error_variants(
        runner: &BackupRun<'_>,
        alpha: &App,
        data: &Path,
        cache: &Path,
    ) {
        let mut beta = App::stub("beta", "media", data.join("beta"));
        beta.rules.exclude.push(crate::manifest::Rule {
            pattern: "cache/*.tmp".into(),
            source: "backup.toml".into(),
        });
        let matcher = rules::matcher(["cache/*.tmp"]).unwrap();

        assert!(matches!(
            runner.verify_rewritten_tree(&beta, "/apps/beta", "snap-clean", "snap-clean", &matcher),
            Err(RewriteFailure::RemainingExcludes { .. })
        ));
        fs::write(cache.join("still-raced"), "").unwrap();
        assert!(matches!(
            runner.verify_rewritten_tree(&beta, "/apps/beta", "snap-old", "snap-new", &matcher),
            Err(RewriteFailure::RemainingExcludes { .. })
        ));
        fs::remove_file(cache.join("still-raced")).unwrap();

        fs::write(cache.join("no-rewritten"), "").unwrap();
        assert!(matches!(
            runner.find_rewritten_app(&beta, "nuc", "20261220T030000Z"),
            Err(RewriteFailure::AfterRewrite(_))
        ));
        fs::remove_file(cache.join("no-rewritten")).unwrap();

        verify_handle_rewrite_and_restart_failure(runner, alpha, &beta, cache);
    }

    fn verify_handle_rewrite_and_restart_failure(
        runner: &BackupRun<'_>,
        alpha: &App,
        beta: &App,
        cache: &Path,
    ) {
        let mut arch = Archive::new(Kind::App, "beta".into(), Some("media".into()), "live");
        arch.snapshot_id = Some("s1".into());
        assert!(
            runner
                .handle_rewrite_failure(
                    beta,
                    "nuc",
                    "20261220T030000Z",
                    "s1",
                    &mut arch,
                    RewriteFailure::BeforeRewrite(anyhow::anyhow!("ls failed"))
                )
                .unwrap()
        );
        assert!(arch.snapshot_id.is_none() && arch.status == Status::Failed);

        assert!(
            runner
                .handle_rewrite_failure(
                    beta,
                    "nuc",
                    "20261220T030000Z",
                    "s1",
                    &mut arch,
                    RewriteFailure::AfterRewrite(anyhow::anyhow!("missing"))
                )
                .is_err()
        );

        fs::write(cache.join("forget-fail"), "").unwrap();
        assert!(
            runner
                .handle_rewrite_failure(
                    beta,
                    "nuc",
                    "20261220T030000Z",
                    "s1",
                    &mut arch,
                    RewriteFailure::RemainingExcludes {
                        snap_id: "s2".into(),
                        err: anyhow::anyhow!("still there"),
                    }
                )
                .is_err()
        );
        fs::remove_file(cache.join("forget-fail")).unwrap();

        let helper_req = fs::read_to_string(cache.join("helper-req.json")).unwrap();
        assert!(
            helper_req.contains("\"snapshot_mode\":false"),
            "{helper_req}"
        );

        let helper = Helper::prepare(runner.config, runner.interrupt).unwrap();
        runner
            .run_app_helper(
                &helper,
                alpha,
                &alpha.source,
                BackupMode::Snapshot,
                "nuc",
                &["holo".into()],
                None,
            )
            .unwrap();
        let snap_req = fs::read_to_string(cache.join("helper-req.json")).unwrap();
        assert!(snap_req.contains("\"snapshot_mode\":true"), "{snap_req}");

        let log_path = cache.join("restic.log");
        let before_restart = fs::read_to_string(&log_path).unwrap_or_default();
        fs::write(cache.join("start-fail"), "").unwrap();
        let stopped_runner = BackupRun {
            live: false,
            ..*runner
        };
        let mut fail_manifest = make_manifest(runner.host.data());
        let restart_res = stopped_runner.run_apps(std::slice::from_ref(alpha), &mut fail_manifest);
        fs::remove_file(cache.join("start-fail")).unwrap();
        fs::remove_file(cache.join("has-container")).unwrap();
        let after_restart = fs::read_to_string(&log_path).unwrap();
        let restart_ops = &after_restart[before_restart.len()..];
        assert!(
            restart_res.is_err()
                && fail_manifest.archives.len() == 1
                && fail_manifest.archives[0].status == Status::Failed
                && restart_ops.contains("forget|snap-ok\n")
                && restart_ops.contains("forget|stray-1\n"),
            "{restart_ops}"
        );

        verify_cancelled_backup_one_app(runner, alpha);
    }

    fn verify_cancelled_backup_one_app(runner: &BackupRun<'_>, alpha: &App) {
        let cancel_intr = Interrupt::new(runner.config).unwrap();
        cancel_intr.cancel_for_test();
        let cancel_helper = Helper::prepare(runner.config, &cancel_intr).unwrap();
        let cancel_runner = BackupRun {
            interrupt: &cancel_intr,
            ..*runner
        };

        // Cancelled error in run_apps omits the archive from manifest; directly calling
        // backup_one_app with a Cancelled error must leave archive.status unfailed (not Failed).
        let mut cancel_manifest = make_manifest(runner.host.data());
        assert!(
            cancel_runner
                .run_apps(std::slice::from_ref(alpha), &mut cancel_manifest)
                .is_err()
        );
        assert!(cancel_manifest.archives.is_empty());

        let mut warned = BTreeSet::new();
        let mut cancelled_arch =
            Archive::new(Kind::App, "alpha".into(), Some("media".into()), "live");
        let cancelled_err = cancel_runner
            .backup_one_app(
                &cancel_helper,
                alpha,
                BackupMode::Live,
                None,
                "20261220T030000Z",
                "nuc",
                &mut warned,
                &mut cancelled_arch,
            )
            .unwrap_err();
        assert!(cancelled_err.is::<crate::signals::Cancelled>());
        assert_eq!(cancelled_arch.status, Status::Complete);

        // Non-Cancelled error while interrupted still records archive failure.
        let bad_path_app = App::stub("bad:app", "media", runner.host.data().join("bad:app"));
        let mut bad_arch = Archive::new(Kind::App, "bad:app".into(), Some("media".into()), "live");
        assert!(
            cancel_runner
                .backup_one_app(
                    &cancel_helper,
                    &bad_path_app,
                    BackupMode::Live,
                    None,
                    "20261220T030000Z",
                    "nuc",
                    &mut warned,
                    &mut bad_arch,
                )
                .is_err()
        );
        assert_eq!(bad_arch.status, Status::Failed);
    }
}

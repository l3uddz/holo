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
